use super::*;
use anyhow::{Context, Result, bail, ensure};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD as B64},
};
use p256::{
    ecdsa::{Signature, SigningKey, signature::Signer},
    pkcs8::{DecodePrivateKey, EncodePrivateKey, LineEnding},
};
use reqwest::{Client, Method, Response, header::HeaderMap};
use rmcp::transport::auth::{
    AuthorizationManager, InMemoryStateStore, OAuthClientConfig, StateStore,
};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    sync::Mutex,
};
use url::Url;
type Form = Vec<(String, String)>;
enum Payload<'a> {
    Message(Option<&'a V>),
    Token(&'a Form),
}

fn sha(s: &str) -> String {
    B64.encode(ring::digest::digest(&ring::digest::SHA256, s.as_bytes()))
}
fn param(form: &mut Form, k: &str, v: &str) {
    form.push((k.into(), v.into()));
}
fn val<'a>(v: &'a V, k: &str) -> Result<&'a str> {
    v[k].as_str().with_context(|| format!("Missing {k}"))
}
fn secret(e: &V, k: &str) -> Result<String> {
    config::env_value(val(e, k)?)
}
const GRANT: &str = "urn:ietf:params:oauth:grant-type:jwt-bearer";
struct State {
    saved: V,
    challenge: Option<(Option<String>, bool)>,
}
#[derive(Default)]
struct Proof {
    key: Option<SigningKey>,
    nonces: HashMap<String, String>,
}
pub struct Auth {
    entry: V,
    path: PathBuf,
    state: Mutex<State>,
    proof_state: std::sync::Mutex<Proof>,
    pub interactive: AtomicBool,
}
impl Auth {
    pub fn new(name: &str, e: &V, dir: &Path) -> Result<Self> {
        let mut entry = e.clone();
        if let Some(s) = e["url"].as_str() {
            entry["url"] = json!(config::expand(s)?);
        }
        let mut id = vec![
            json!(name),
            entry["url"].clone(),
            e["clientId"].clone(),
            e["scopes"].clone(),
        ];
        let extra = [
            "redirectUri",
            "clientMetadataUrl",
            "expectedIssuer",
            "clientSecretEnv",
            "tokenEndpointAuthMethod",
        ];
        if extra.iter().any(|k| !e[k].is_null()) {
            id.extend(extra.iter().map(|k| e[k].clone()));
        }
        let path = dir.join("oauth").join(format!(
            "{}{}.json",
            hash(&json!(id).to_string()),
            if e["dpop"] == true { ".dpop" } else { "" }
        ));
        let saved = if e["auth"] == "oauth" && path.exists() {
            serde_json::from_slice(&std::fs::read(&path)?)?
        } else {
            json!({})
        };
        Ok(Self {
            entry,
            path,
            state: Mutex::new(State {
                saved,
                challenge: None,
            }),
            interactive: AtomicBool::new(false),
            proof_state: Default::default(),
        })
    }
    fn jwk(&self, s: &mut Proof) -> Result<V> {
        if s.key.is_none() {
            let p = self.path.with_added_extension("pem");
            let key = if p.exists() {
                SigningKey::from_pkcs8_pem(&std::fs::read_to_string(&p)?)?
            } else {
                let k = SigningKey::random(&mut p256::elliptic_curve::rand_core::OsRng);
                config::write_private(&p, k.to_pkcs8_pem(LineEnding::LF)?.as_bytes())?;
                k
            };
            s.key = Some(key);
        }
        let q = s
            .key
            .as_ref()
            .unwrap()
            .verifying_key()
            .to_encoded_point(false);
        Ok(
            json!({"crv":"P-256","kty":"EC","x":B64.encode(q.x().unwrap()),"y":B64.encode(q.y().unwrap())}),
        )
    }
    fn proof(
        &self,
        s: &mut Proof,
        url: &Url,
        method: &Method,
        token: Option<&str>,
        role: &str,
    ) -> Result<String> {
        let jwk = self.jwk(s)?;
        let mut target = url.clone();
        target.set_query(None);
        target.set_fragment(None);
        let mut payload = json!({"htm":method.as_str(),"htu":target,"jti":uuid::Uuid::new_v4().to_string(),"iat":jiff::Timestamp::now().as_second()});
        if let Some(t) = token {
            payload["ath"] = json!(sha(t));
        }
        if let Some(n) = s
            .nonces
            .get(&format!("{role}{}", url.origin().ascii_serialization()))
        {
            payload["nonce"] = json!(n);
        }
        let data = format!(
            "{}.{}",
            B64.encode(json!({"alg":"ES256","typ":"dpop+jwt","jwk":jwk}).to_string()),
            B64.encode(payload.to_string())
        );
        let signature: Signature = s.key.as_ref().unwrap().sign(data.as_bytes());
        Ok(format!("{data}.{}", B64.encode(signature.to_bytes())))
    }
    async fn request(
        &self,
        c: &Client,
        m: Method,
        u: &Url,
        h: HeaderMap,
        payload: Payload<'_>,
        tokens: &V,
    ) -> Result<Response> {
        let token_request = matches!(payload, Payload::Token(_));
        let role = if token_request { "as" } else { "rs" };
        let token = tokens["access_token"].as_str();
        let dpop = self.entry["dpop"] == true
            && (token_request
                || tokens["token_type"]
                    .as_str()
                    .is_some_and(|s| s.eq_ignore_ascii_case("dpop")));
        for n in 0..2 {
            let mut q = c.request(m.clone(), u.clone()).headers(h.clone());
            if let Some(t) = token {
                q = q.header(
                    "authorization",
                    format!("{} {t}", if dpop { "DPoP" } else { "Bearer" }),
                );
            }
            if dpop {
                q = q.header(
                    "dpop",
                    self.proof(&mut self.proof_state.lock().unwrap(), u, &m, token, role)?,
                );
            }
            q = match payload {
                Payload::Message(Some(frame)) => q.json(frame),
                Payload::Token(form) => q.form(form),
                Payload::Message(None) => q,
            };
            let r = q.send().await?;
            if let Some(nonce) = r.headers().get("dpop-nonce").and_then(|v| v.to_str().ok()) {
                self.proof_state.lock().unwrap().nonces.insert(
                    format!("{role}{}", u.origin().ascii_serialization()),
                    nonce.into(),
                );
                if n == 0 && dpop && matches!(r.status().as_u16(), 400 | 401) {
                    continue;
                }
            }
            return Ok(r);
        }
        unreachable!()
    }
    pub async fn send(
        &self,
        c: &Client,
        m: Method,
        u: Url,
        h: HeaderMap,
        f: Option<&V>,
    ) -> Result<Response> {
        if self.entry["auth"].is_null() {
            let mut q = c.request(m, u).headers(h);
            if let Some(f) = f {
                q = q.json(f);
            }
            let r = q.send().await?;
            ensure!(r.status().as_u16() != 401, "Authentication required");
            return Ok(r);
        }
        let mut s = self.state.lock().await;
        if self.interactive.load(Ordering::Acquire)
            && let Some((challenge, step_up)) = s.challenge.take()
        {
            self.authorize(&mut s, c, challenge.as_deref(), step_up)
                .await?;
        }
        if self.entry["auth"] == "oauth"
            && !self.interactive.load(Ordering::Acquire)
            && !s.saved["tokens"]["issuer"].is_string()
        {
            bail!("Sign in required");
        }
        let tokens = s.saved["tokens"].clone();
        drop(s);
        let r = self
            .request(c, m.clone(), &u, h.clone(), Payload::Message(f), &tokens)
            .await?;
        if !matches!(r.status().as_u16(), 401 | 403) {
            return Ok(r);
        }
        let challenge = r
            .headers()
            .get("www-authenticate")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let mut s = self.state.lock().await;
        if tokens["access_token"] != s.saved["tokens"]["access_token"] {
            let current = s.saved["tokens"].clone();
            drop(s);
            return self
                .request(c, m, &u, h, Payload::Message(f), &current)
                .await;
        }
        let step_up = r.status().as_u16() == 403;
        if let Err(error) = self
            .authorize(&mut s, c, challenge.as_deref(), step_up)
            .await
        {
            if error.to_string() == "Sign in required" {
                s.challenge = Some((challenge, step_up));
            }
            return Err(error);
        }
        let current = s.saved["tokens"].clone();
        drop(s);
        let r = self
            .request(c, m, &u, h, Payload::Message(f), &current)
            .await?;
        ensure!(
            !matches!(r.status().as_u16(), 401 | 403),
            "Access denied after authorization"
        );
        Ok(r)
    }
    async fn authorize(
        &self,
        s: &mut State,
        c: &Client,
        challenge: Option<&str>,
        step_up: bool,
    ) -> Result<()> {
        let e = &self.entry;
        let browser = e["auth"] == "oauth";
        let resource = config::safe_url(val(e, "url")?)?;
        if browser
            && !self.interactive.load(Ordering::Acquire)
            && (s.saved["tokens"]["refresh_token"].is_null() || step_up)
        {
            bail!("Sign in required");
        }
        let loopback = matches!(
            resource.host_str(),
            Some("localhost" | "127.0.0.1" | "[::1]")
        );
        let mut mgr = if loopback {
            AuthorizationManager::new_allowing_private_addresses(resource.clone()).await?
        } else {
            AuthorizationManager::new(resource.clone()).await?
        };
        let discovery = mgr.resolve_metadata_from_challenge(challenge).await?;
        let meta = serde_json::to_value(&discovery.metadata)?;
        mgr.set_metadata(discovery.metadata);
        let issuer = meta["issuer"]
            .as_str()
            .context("Missing authorization server issuer")?;
        if let Some(expected) = e["expectedIssuer"].as_str() {
            ensure!(expected == issuer, "Authorization issuer mismatch");
        }
        let endpoint = config::safe_url(val(&meta, "token_endpoint")?)?;
        let defaults = arr(&e["scopes"])
            .iter()
            .filter_map(V::as_str)
            .collect::<Vec<_>>();
        let mut scopes = mgr.select_initial_scopes(&defaults).await;
        if step_up && s.saved["tokens"]["issuer"] == issuer {
            for item in s.saved["tokens"]["scope"]
                .as_str()
                .unwrap_or("")
                .split_whitespace()
            {
                if !scopes.iter().any(|v| v == item) {
                    scopes.push(item.into());
                }
            }
        }
        let scope = scopes.join(" ");
        let redirect = e["redirectUri"]
            .as_str()
            .unwrap_or("http://127.0.0.1:33419/callback");
        let auth_method =
            e["tokenEndpointAuthMethod"]
                .as_str()
                .unwrap_or(if e["clientSecretEnv"].is_string() {
                    "client_secret_basic"
                } else {
                    "none"
                });
        let mut registration = if let Some(id) = e["clientId"].as_str() {
            json!({"client_id":id,"token_endpoint_auth_method":auth_method})
        } else if s.saved["client"]["issuer"] == issuer {
            s.saved["client"].clone()
        } else {
            V::Null
        };
        if browser && registration.is_null() {
            if let Some(id) = e["clientMetadataUrl"]
                .as_str()
                .filter(|_| meta["client_id_metadata_document_supported"] == true)
            {
                registration = json!({"client_id":id})
            } else {
                let endpoint = config::safe_url(val(&meta, "registration_endpoint")?)?;
                let mut details = json!({"client_name":"MCP Hub","application_type":"native","redirect_uris":[redirect],"grant_types":["authorization_code","refresh_token"],"response_types":["code"],"token_endpoint_auth_method":auth_method});
                if !scope.is_empty() {
                    details["scope"] = json!(scope);
                }
                registration = c
                    .post(endpoint)
                    .json(&details)
                    .send()
                    .await?
                    .error_for_status()?
                    .json()
                    .await?;
                val(&registration, "client_id")?;
                registration["issuer"] = json!(issuer);
                s.saved["client"] = registration.clone();
                config::write_json(&self.path, &s.saved)?;
            }
        }
        let id = registration["client_id"].as_str().unwrap_or("");
        let mut form = vec![];
        let mut headers = HeaderMap::new();
        let mut audience = s.saved["tokens"]["resource"]
            .as_str()
            .filter(|_| s.saved["tokens"]["issuer"] == issuer)
            .unwrap_or(resource.as_str())
            .to_owned();
        let refresh = s.saved["tokens"]["refresh_token"]
            .as_str()
            .filter(|_| browser && !step_up && s.saved["tokens"]["issuer"] == issuer);
        if (!browser || refresh.is_some())
            && matches!(
                discovery.source,
                rmcp::transport::auth::AuthorizationMetadataSource::ProtectedResourceMetadata
            )
        {
            audience = resource_identifier(c, &resource, challenge, issuer).await?;
        }
        if let Some(t) = refresh {
            param(&mut form, "grant_type", "refresh_token");
            param(&mut form, "refresh_token", t);
        } else if browser {
            ensure!(self.interactive.load(Ordering::Acquire), "Sign in required");
            ensure!(
                arr(&meta["code_challenge_methods_supported"])
                    .iter()
                    .any(|v| v == "S256"),
                "Authorization server must support PKCE S256"
            );
            let states = InMemoryStateStore::new();
            mgr.set_state_store(states.clone());
            mgr.configure_client(OAuthClientConfig::new(id, redirect))?;
            let mut u = config::safe_url(
                &mgr.get_authorization_url(&scopes.iter().map(String::as_str).collect::<Vec<_>>())
                    .await?,
            )?;
            let query = u.query_pairs().into_owned().collect::<HashMap<_, _>>();
            let state = query.get("state").context("Missing OAuth state")?;
            let verifier = states
                .load(state)
                .await?
                .context("Missing PKCE verifier")?
                .pkce_verifier;
            audience = query.get("resource").context("Missing resource")?.clone();
            if e["dpop"] == true {
                u.query_pairs_mut().append_pair(
                    "dpop_jkt",
                    &sha(&self.jwk(&mut self.proof_state.lock().unwrap())?.to_string()),
                );
            }
            let code = callback(
                redirect,
                state,
                &u,
                issuer,
                meta["authorization_response_iss_parameter_supported"] == true,
            )
            .await?;
            for (k, v) in [
                ("grant_type", "authorization_code"),
                ("code", &code),
                ("redirect_uri", redirect),
                ("code_verifier", &verifier),
            ] {
                param(&mut form, k, v);
            }
        } else if e["auth"] == "client_credentials" {
            param(&mut form, "grant_type", "client_credentials");
        } else {
            let assertion = if e["auth"] == "workload" {
                ensure!(
                    arr(&meta["grant_types_supported"])
                        .iter()
                        .any(|s| s == GRANT),
                    "Workload grant unavailable"
                );
                let a = if let Some(p) = e["assertionFile"].as_str() {
                    std::fs::read_to_string(p)?.trim().to_owned()
                } else {
                    secret(e, "assertionEnv")?
                };
                if id.is_empty() {
                    let typ: V =
                        serde_json::from_slice(&B64.decode(a.split('.').next().unwrap_or(""))?)?;
                    ensure!(
                        typ["typ"] == "oauth-wag+jwt"
                            && arr(&meta["authorization_grant_profiles_supported"])
                                .iter()
                                .any(|v| v == "urn:ietf:params:oauth:grant-profile:wag"),
                        "Workload Authorization Grant profile required"
                    );
                }
                a
            } else {
                enterprise(c, e, issuer, &audience, &scope).await?
            };
            param(&mut form, "grant_type", GRANT);
            param(&mut form, "assertion", &assertion);
        }
        param(&mut form, "resource", &audience);
        if !scope.is_empty() {
            param(&mut form, "scope", &scope);
        }
        if e["privateKeyEnv"].is_string() {
            use jsonwebtoken::{Algorithm, EncodingKey, Header, encode};
            let alg: Algorithm = e["algorithm"].as_str().unwrap_or("RS256").parse()?;
            let pem = secret(e, "privateKeyEnv")?;
            let key = match alg {
                Algorithm::RS256
                | Algorithm::RS384
                | Algorithm::RS512
                | Algorithm::PS256
                | Algorithm::PS384
                | Algorithm::PS512 => EncodingKey::from_rsa_pem(pem.as_bytes())?,
                Algorithm::ES256 | Algorithm::ES384 => EncodingKey::from_ec_pem(pem.as_bytes())?,
                Algorithm::EdDSA => EncodingKey::from_ed_pem(pem.as_bytes())?,
                _ => bail!("Expected asymmetric client key"),
            };
            let now = jiff::Timestamp::now().as_second();
            param(&mut form, "client_id", id);
            param(
                &mut form,
                "client_assertion_type",
                "urn:ietf:params:oauth:client-assertion-type:jwt-bearer",
            );
            param(
                &mut form,
                "client_assertion",
                &encode(
                    &Header::new(alg),
                    &json!({"iss":id,"sub":id,"aud":issuer,"iat":now,"exp":now+300,"jti":uuid::Uuid::new_v4().to_string()}),
                    &key,
                )?,
            );
        } else {
            let pass = if e["clientSecretEnv"].is_string() {
                Some(secret(e, "clientSecretEnv")?)
            } else {
                registration["client_secret"].as_str().map(str::to_owned)
            };
            let supported = arr(&meta["token_endpoint_auth_methods_supported"]);
            let offered = |v: &str| supported.is_empty() || supported.iter().any(|m| m == v);
            let selected = registration["token_endpoint_auth_method"]
                .as_str()
                .filter(|k| offered(k))
                .unwrap_or_else(|| {
                    if pass.is_some() && offered("client_secret_basic") {
                        "client_secret_basic"
                    } else if pass.is_some() && offered("client_secret_post") {
                        "client_secret_post"
                    } else {
                        "none"
                    }
                });
            match selected {
                "none" => {
                    if !id.is_empty() {
                        param(&mut form, "client_id", id);
                    }
                }
                "client_secret_basic" => {
                    let pass = pass.context("Missing client secret")?;
                    headers.insert(
                        "authorization",
                        format!("Basic {}", STANDARD.encode(format!("{id}:{pass}"))).parse()?,
                    );
                }
                "client_secret_post" => {
                    param(&mut form, "client_id", id);
                    param(
                        &mut form,
                        "client_secret",
                        &pass.context("Missing client secret")?,
                    );
                }
                _ => bail!("Unsupported client authentication method"),
            }
        }
        let r = self
            .request(
                c,
                Method::POST,
                &endpoint,
                headers,
                Payload::Token(&form),
                &V::Null,
            )
            .await?;
        if !r.status().is_success() {
            let status = r.status();
            let response: V = r.json().await.unwrap_or_default();
            if browser
                && matches!(
                    response["error"].as_str(),
                    Some(
                        "invalid_client"
                            | "unauthorized_client"
                            | "invalid_grant"
                            | "invalid_dpop_proof"
                    )
                )
            {
                if matches!(
                    response["error"].as_str(),
                    Some("invalid_client" | "unauthorized_client")
                ) {
                    s.saved.as_object_mut().unwrap().shift_remove("client");
                }
                s.saved.as_object_mut().unwrap().shift_remove("tokens");
                config::write_json(&self.path, &s.saved)?;
                bail!("Sign in required")
            }
            bail!("Token endpoint returned HTTP {status}")
        }
        let mut tokens: V = r.json().await?;
        val(&tokens, "access_token")?;
        if tokens["refresh_token"].is_null()
            && form
                .iter()
                .any(|(k, v)| k == "grant_type" && v == "refresh_token")
        {
            tokens["refresh_token"] = s.saved["tokens"]["refresh_token"].clone();
        }
        tokens["issuer"] = json!(issuer);
        tokens["resource"] = json!(audience);
        if !tokens["scope"].is_string() && !scope.is_empty() {
            tokens["scope"] = json!(scope);
        }
        s.saved["tokens"] = tokens;
        if browser {
            config::write_json(&self.path, &s.saved)?;
        }
        Ok(())
    }
}
async fn callback(
    redirect: &str,
    state: &str,
    auth: &Url,
    issuer: &str,
    require_iss: bool,
) -> Result<String> {
    let base = Url::parse(redirect)?;
    let listener = TcpListener::bind(("127.0.0.1", base.port().context("Missing callback port")?))
        .await
        .context("Sign-in port busy")?;
    super::ui_message(&json!({"openUrl":auth.as_str()}))?;
    tokio::time::timeout(Duration::from_secs(180),async{loop{let(mut conn,_)=listener.accept().await?;let mut line=String::new();
 tokio::time::timeout(Duration::from_secs(3),BufReader::new(&mut conn).read_line(&mut line)).await??;
 let mut words=line.split_whitespace();let url=words.next().filter(|m|*m=="GET").and_then(|_|words.next()).and_then(|p|base.join(p).ok());
 let query=url.as_ref().map(|u|u.query_pairs().into_owned().collect::<HashMap<_,_>>()).unwrap_or_default();
 let valid=url.is_some_and(|u|u.origin()==base.origin()&&u.path()==base.path())&&query.get("state").is_some_and(|s|s==state);
 let status=if valid{"200 OK"}else{"400 Bad Request"};let _=conn.write_all(format!("HTTP/1.1 {status}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\nReturn to MCP Hub.").as_bytes()).await;if valid{ensure!(query.get("iss").map_or(!require_iss,|i|i==issuer),"Authorization issuer mismatch");return query.get("code").cloned().context("Authorization cancelled")}}}).await?
}
// The SDK validates the resource metadata but exposes the resource identifier only
// on its browser authorization URL. Refresh and machine grants need the exact
// published spelling too, including an origin without a trailing slash.
async fn resource_identifier(
    c: &Client,
    url: &Url,
    challenge: Option<&str>,
    issuer: &str,
) -> Result<String> {
    static PARAM: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r#"(?i)resource_metadata\s*=\s*"([^"]+)""#).unwrap());
    let mut candidates = vec![];
    if let Some(v) = challenge.and_then(|s| PARAM.captures(s)) {
        candidates.push(config::safe_url(url.join(&v[1])?.as_str())?);
    }
    let suffix = url.path().trim_end_matches('/');
    for path in [
        format!("/.well-known/oauth-protected-resource{suffix}"),
        format!("{suffix}/.well-known/oauth-protected-resource"),
        "/.well-known/oauth-protected-resource".into(),
    ] {
        let u = url.join(&path)?;
        if !candidates.contains(&u) {
            candidates.push(u);
        }
    }
    for candidate in candidates {
        let r = c
            .get(candidate.clone())
            .timeout(Duration::from_secs(10))
            .send()
            .await?;
        if !r.status().is_success() {
            continue;
        }
        let Ok(doc) = r.json::<V>().await else {
            continue;
        };
        let Some(raw) = doc["resource"].as_str() else {
            continue;
        };
        let id = config::safe_url(raw)?;
        ensure!(
            id.origin() == url.origin()
                && (url.path() == id.path()
                    || url
                        .path()
                        .strip_prefix(id.path().trim_end_matches('/'))
                        .is_some_and(|s| s.starts_with('/'))),
            "Resource metadata mismatch"
        );
        let accepted = arr(&doc["authorization_servers"])
            .iter()
            .chain(doc.get("authorization_server"))
            .filter_map(V::as_str)
            .any(|s| s == issuer || candidate.join(s).is_ok_and(|u| u.as_str() == issuer));
        ensure!(accepted, "Authorization server changed during discovery");
        return Ok(raw.into());
    }
    bail!("Protected resource metadata unavailable")
}
async fn enterprise(
    c: &Client,
    e: &V,
    issuer: &str,
    resource: &str,
    scope: &str,
) -> Result<String> {
    let idp = config::safe_url(val(e, "idpUrl")?)?;
    let endpoint = if let Some(u) = e["idpTokenEndpoint"].as_str() {
        config::safe_url(u)?
    } else {
        let u = format!(
            "{}/.well-known/openid-configuration",
            idp.as_str().trim_end_matches('/')
        );
        let meta: V = c.get(u).send().await?.error_for_status()?.json().await?;
        ensure!(
            meta["issuer"] == val(e, "idpUrl")?,
            "Identity provider issuer mismatch"
        );
        config::safe_url(val(&meta, "token_endpoint")?)?
    };
    let mut f = vec![];
    for (k, v) in [
        (
            "grant_type",
            "urn:ietf:params:oauth:grant-type:token-exchange",
        ),
        (
            "subject_token_type",
            "urn:ietf:params:oauth:token-type:id_token",
        ),
        (
            "requested_token_type",
            "urn:ietf:params:oauth:token-type:id-jag",
        ),
        ("subject_token", &secret(e, "idTokenEnv")?),
        ("audience", issuer),
        ("resource", resource),
    ] {
        param(&mut f, k, v);
    }
    if !scope.is_empty() {
        param(&mut f, "scope", scope);
    }
    param(&mut f, "client_id", val(e, "idpClientId")?);
    if e["idpClientSecretEnv"].is_string() {
        param(&mut f, "client_secret", &secret(e, "idpClientSecretEnv")?);
    }
    let r: V = c
        .post(endpoint)
        .form(&f)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    ensure!(
        r["issued_token_type"] == "urn:ietf:params:oauth:token-type:id-jag",
        "Unexpected identity grant type"
    );
    Ok(val(&r, "access_token")?.into())
}
