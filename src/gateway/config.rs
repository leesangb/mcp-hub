pub(super) mod jsonc;
use super::*;
use anyhow::{Context, Result, bail, ensure};
use regex::Regex;
use std::{
    fs,
    io::Write,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::LazyLock,
};
use url::Url;

pub fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    write_private_checked(path, bytes, || Ok(()))
}

pub(super) fn write_private_checked(
    path: &Path,
    bytes: &[u8],
    before_replace: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let parent = path.parent().context("Missing parent directory")?;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(parent)?;
    let tmp = parent.join(format!(".mcp-hub-{}", uuid::Uuid::new_v4()));
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    let result = (|| {
        f.write_all(bytes)?;
        f.sync_all()?;
        before_replace()?;
        Ok(fs::rename(&tmp, path)?)
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}
pub fn write_json(path: &Path, v: &V) -> Result<()> {
    let mut data = serde_json::to_vec_pretty(v)?;
    data.push(b'\n');
    write_private(path, &data)
}
pub fn secure(url: &Url) -> bool {
    url.scheme() == "https"
        || url.scheme() == "http"
            && matches!(url.host_str(), Some("127.0.0.1" | "[::1]" | "localhost"))
}
pub fn safe_url(s: &str) -> Result<Url> {
    let u = Url::parse(s)?;
    ensure!(
        secure(&u) && u.username().is_empty() && u.password().is_none() && u.fragment().is_none(),
        "Expected HTTPS or a loopback URL"
    );
    Ok(u)
}
pub fn env_value(k: &str) -> Result<String> {
    std::env::var(k).with_context(|| format!("Missing environment variable {k}"))
}
static ENV_REFERENCE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\$\{(?:env:)?([A-Za-z_][A-Za-z_0-9]*)\}").unwrap());
pub fn expand(s: &str) -> Result<String> {
    let mut out = String::new();
    let mut offset = 0;
    for cap in ENV_REFERENCE.captures_iter(s) {
        let m = cap.get(0).unwrap();
        out.push_str(&s[offset..m.start()]);
        out.push_str(&env_value(&cap[1])?);
        offset = m.end();
    }
    out.push_str(&s[offset..]);
    Ok(out)
}
pub(super) fn points_to_http_hub(entry: &V, port: Option<u64>) -> bool {
    let Some(port) = port else { return false };
    let Some(url) = ["url", "serverUrl", "baseUrl"]
        .iter()
        .find_map(|k| entry[*k].as_str())
        .and_then(|s| expand(s).ok())
        .and_then(|s| Url::parse(&s).ok())
    else {
        return false;
    };
    url.scheme() == "http"
        && matches!(
            url.host_str(),
            Some("localhost" | "localhost." | "127.0.0.1" | "[::1]")
        )
        && url.port_or_known_default().map(u64::from) == Some(port)
        && matches!(url.path(), "/mcp" | "/sse")
}

pub(super) fn hub_executable(cmd: &str, entry: &V) -> bool {
    let executable = Path::new(cmd);
    let named_hub = |p: &Path| {
        p.file_name()
            .is_some_and(|n| n == "mcp-hub" || n == "mcp-tui")
    };
    if named_hub(executable) {
        return true;
    }
    let resolves_to_hub = |p: &Path| p.canonicalize().is_ok_and(|target| named_hub(&target));
    let cwd = Path::new(entry["cwd"].as_str().unwrap_or("."));
    if cmd.contains('/') {
        return resolves_to_hub(&cwd.join(executable));
    }
    let search = entry["env"]["PATH"]
        .as_str()
        .and_then(|s| expand(s).ok())
        .map(std::ffi::OsString::from)
        .or_else(|| std::env::var_os("PATH"));
    search.is_some_and(|paths| {
        std::env::split_paths(&paths)
            .map(|dir| cwd.join(dir).join(cmd))
            .find(|p| p.is_file())
            .is_some_and(|p| resolves_to_hub(&p))
    })
}

pub fn validate_upstream(name: &str, entry: &V, cfg: &V) -> Result<()> {
    validate(name, entry)?;
    ensure!(
        !points_to_http_hub(entry, cfg["agentHttp"]["port"].as_u64()),
        "Cannot register the hub as an upstream"
    );
    Ok(())
}
pub fn validate(name: &str, e: &V) -> Result<()> {
    ensure!(!name.trim().is_empty(), "Empty server name");
    let map = e.as_object().context("Expected server object")?;
    for (k, v) in map {
        match k.as_str() {
            "args" | "scopes" | "envVars" | "enabledTools" | "disabledTools" => ensure!(
                v.as_array().is_some_and(|v| v.iter().all(V::is_string)),
                "Expected string array for {k}"
            ),
            "headers" | "envHeaders" | "env" | "toolNames" => ensure!(
                v.as_object().is_some_and(|m| m.values().all(V::is_string)),
                "Expected string map for {k}"
            ),
            "enabled" | "dpop" | "allowPrivateHttp" => {
                ensure!(v.is_boolean(), "Expected boolean for {k}")
            }
            "startup_timeout_sec" | "tool_timeout_sec" => ensure!(
                v.as_f64().is_some_and(|n| n > 0.0 && n <= 86400.0),
                "Invalid timeout"
            ),
            "type"
            | "description"
            | "command"
            | "cwd"
            | "url"
            | "bearerTokenEnv"
            | "auth"
            | "clientId"
            | "redirectUri"
            | "tokenEndpointAuthMethod"
            | "clientMetadataUrl"
            | "expectedIssuer"
            | "clientSecretEnv"
            | "privateKeyEnv"
            | "assertionEnv"
            | "assertionFile"
            | "algorithm"
            | "idpTokenEndpoint"
            | "idpUrl"
            | "idpClientId"
            | "idpClientSecretEnv"
            | "idTokenEnv" => ensure!(v.is_string(), "Expected string for {k}"),
            _ => bail!("Unsupported key in server configuration"),
        }
    }
    for label in obj(&e["toolNames"]).values().filter_map(V::as_str) {
        ensure!(
            valid_label(label) && !label.contains("__") && !hash_suffix(label),
            "Reserved tool name"
        );
    }
    let command = e["command"].as_str().filter(|s| !s.is_empty());
    ensure!(
        command.is_some() ^ e["url"].is_string(),
        "Set one command or URL"
    );
    let allow_private_http = e["allowPrivateHttp"] == true;
    if let Some(cmd) = command {
        ensure!(
            !allow_private_http,
            "allowPrivateHttp requires a private IP over HTTP"
        );
        ensure!(
            !hub_executable(cmd, e),
            "Cannot register the hub as an upstream"
        );
        ensure!(
            matches!(e["type"].as_str(), None | Some("stdio")) && !e["auth"].is_string(),
            "Invalid stdio options"
        );
    }
    if let Some(url) = e["url"].as_str() {
        let u = Url::parse(url)?;
        ensure!(
            matches!(u.scheme(), "http" | "https")
                && u.username().is_empty()
                && u.password().is_none(),
            "Invalid resource URL"
        );
        ensure!(
            matches!(
                e["type"].as_str(),
                None | Some("http" | "sse" | "streamable-http")
            ),
            "Invalid transport"
        );
        if allow_private_http {
            let private_ip = match u.host() {
                Some(url::Host::Ipv4(ip)) => ip.is_private(),
                Some(url::Host::Ipv6(ip)) => ip.is_unique_local(),
                _ => false,
            };
            ensure!(
                u.scheme() == "http" && private_ip,
                "allowPrivateHttp requires a private IP over HTTP"
            );
            ensure!(e["auth"].is_null(), "OAuth requires HTTPS or loopback");
        }
        if e["auth"].is_string()
            || e["bearerTokenEnv"].is_string()
            || !obj(&e["headers"]).is_empty()
            || !obj(&e["envHeaders"]).is_empty()
        {
            ensure!(
                secure(&u) || allow_private_http,
                "Credentials require HTTPS or loopback"
            );
        }
    }
    if let Some(mode) = e["auth"].as_str() {
        ensure!(
            !e["bearerTokenEnv"].is_string()
                && !["headers", "envHeaders"].iter().any(|k| obj(&e[k])
                    .keys()
                    .any(|h| matches!(h.to_ascii_lowercase().as_str(), "authorization" | "dpop"))),
            "OAuth owns the authorization headers"
        );
        match mode {
            "oauth" => {}
            "client_credentials" => ensure!(
                e["clientId"].is_string()
                    && e["expectedIssuer"].is_string()
                    && (e["privateKeyEnv"].is_string() ^ e["clientSecretEnv"].is_string()),
                "Missing client credentials"
            ),
            "enterprise" => ensure!(
                [
                    "clientId",
                    "expectedIssuer",
                    "idpUrl",
                    "idpClientId",
                    "idTokenEnv",
                    "clientSecretEnv"
                ]
                .iter()
                .all(|k| e[k].is_string()),
                "Missing enterprise registration"
            ),
            "workload" => ensure!(
                e["expectedIssuer"].is_string()
                    && (e["assertionFile"].is_string() ^ e["assertionEnv"].is_string()),
                "Missing workload issuer or assertion"
            ),
            _ => bail!("Invalid authentication mode"),
        }
    }
    ensure!(
        !e["clientSecretEnv"].is_string() || e["expectedIssuer"].is_string(),
        "Confidential clients require expectedIssuer"
    );
    ensure!(
        e["dpop"].is_null() || e["auth"] == "oauth",
        "DPoP requires browser OAuth"
    );
    ensure!(
        matches!(
            e["tokenEndpointAuthMethod"].as_str(),
            None | Some("client_secret_basic" | "client_secret_post" | "none")
        ),
        "Invalid client authentication method"
    );
    for k in [
        "expectedIssuer",
        "idpUrl",
        "idpTokenEndpoint",
        "clientMetadataUrl",
    ] {
        if let Some(v) = e[k].as_str() {
            safe_url(v)?;
        }
    }
    if let Some(s) = e["redirectUri"].as_str() {
        let u = safe_url(s)?;
        ensure!(
            u.scheme() == "http"
                && u.host_str() == Some("127.0.0.1")
                && u.port().is_some()
                && u.query().is_none(),
            "Invalid OAuth callback"
        );
    }
    Ok(())
}
pub fn load(dir: &Path) -> Result<V> {
    let path = dir.join("config.json");
    read_profile(&path).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))
}
fn read_profile(path: &Path) -> Result<V> {
    let cfg = jsonc::parse(&fs::read_to_string(path)?)?;
    for (name, e) in cfg["mcpServers"]
        .as_object()
        .context("Missing mcpServers")?
    {
        validate_upstream(name, e, &cfg)?;
    }
    if let Some(h) = cfg.get("agentHttp") {
        ensure!(
            h["port"].as_u64().is_some_and(|p| p > 0 && p <= 65535)
                && h["tokenEnv"].as_str().is_some_and(|s| !s.is_empty()),
            "Invalid agentHttp"
        );
    }
    Ok(cfg)
}
pub fn add_server(cfg: &mut V, name: &str, entry: &V) -> Result<()> {
    ensure!(
        cfg["mcpServers"].get(name).is_none(),
        "Server already registered"
    );
    validate_upstream(name, entry, cfg)?;
    cfg["mcpServers"][name] = entry.clone();
    Ok(())
}
pub fn transport(entry: &V) -> &'static str {
    if entry["command"].is_string() {
        "stdio"
    } else if entry["type"] == "sse" {
        "SSE"
    } else {
        "HTTP"
    }
}
pub fn allowed(e: &V, name: &str) -> bool {
    !arr(&e["disabledTools"]).iter().any(|n| n == name)
        && (e["enabledTools"].is_null() || arr(&e["enabledTools"]).iter().any(|n| n == name))
}
pub fn connection_key(e: &V) -> V {
    let mut e = e.clone();
    for k in ["toolNames", "enabledTools", "disabledTools"] {
        e.as_object_mut().unwrap().shift_remove(k);
    }
    e
}
pub fn accepts_import(registered: &V, source: &V) -> bool {
    let transport = |entry: &V| {
        let mut normalized = connection_key(entry);
        let map = normalized.as_object_mut().unwrap();
        if matches!(
            map.get("type").and_then(V::as_str),
            Some("stdio" | "http" | "streamable-http")
        ) {
            map.shift_remove("type");
        }
        for key in ["args", "env", "headers"] {
            if map.get(key).is_some_and(|v| {
                v.as_array().is_some_and(Vec::is_empty)
                    || v.as_object().is_some_and(|m| m.is_empty())
            }) {
                map.shift_remove(key);
            }
        }
        if map.get("enabled").is_some_and(|v| v == true) {
            map.shift_remove("enabled");
        }
        normalized
    };
    transport(registered) == transport(source)
        && ["disabledTools", "enabledTools", "toolNames"]
            .iter()
            .all(|key| {
                source
                    .get(*key)
                    .is_none_or(|policy| registered.get(*key) == Some(policy))
            })
}
pub(super) fn import_entry(path: &Path, client: &str, name: &str, raw: &V) -> Result<V> {
    let mut e = raw.as_object().context("Invalid server")?.clone();
    if client == "OpenCode" {
        match e.get("type").and_then(V::as_str) {
            Some("local") => {
                let cmd = e
                    .get("command")
                    .and_then(V::as_array)
                    .context("Expected command array")?;
                ensure!(
                    !cmd.is_empty() && cmd.iter().all(V::is_string),
                    "Invalid command"
                );
                let cwd = e.get("cwd").and_then(V::as_str);
                let workspace_path =
                    |s: &str| s == "." || s == ".." || s.starts_with("./") || s.starts_with("../");
                ensure!(
                    cwd.is_none_or(|v| Path::new(v).is_absolute())
                        && (cwd.is_some() || !cmd.iter().filter_map(V::as_str).any(workspace_path)),
                    "Requires the OpenCode workspace directory"
                );
                let (program, args) = (cmd[0].clone(), json!(&cmd[1..]));
                e.insert("command".into(), program);
                e.insert("args".into(), args);
                e.insert("type".into(), json!("stdio"));
            }
            Some("remote") => {
                e.insert("type".into(), json!("http"));
            }
            _ => bail!("Unknown OpenCode transport"),
        }
        if let Some(env) = e.shift_remove("environment") {
            e.insert("env".into(), env);
        }
        for key in ["headers", "env"] {
            if let Some(map) = e.get_mut(key).and_then(V::as_object_mut) {
                for value in map.values_mut() {
                    if let Some(text) = value.as_str() {
                        static ENV: LazyLock<Regex> = LazyLock::new(|| {
                            Regex::new(r"\{env:([A-Za-z_][A-Za-z_0-9]*)\}").unwrap()
                        });
                        *value = json!(
                            ENV.replace_all(text, |c: &regex::Captures| format!("${{{}}}", &c[1]))
                        );
                    }
                }
            }
        }
        let text = serde_json::to_string(&e)?;
        ensure!(
            !text.contains("{file:") && !text.contains("{env:"),
            "Unsupported OpenCode substitution"
        );
    }
    e.shift_remove("disabled");
    for (old, new) in [
        ("env_vars", "envVars"),
        ("http_headers", "headers"),
        ("env_http_headers", "envHeaders"),
        ("bearer_token_env_var", "bearerTokenEnv"),
        ("baseUrl", "url"),
        ("serverUrl", "url"),
        ("enabled_tools", "enabledTools"),
        ("disabled_tools", "disabledTools"),
    ] {
        if let Some(v) = e.shift_remove(old) {
            e.insert(new.into(), v);
        }
    }
    let base = std::path::absolute(path)?.parent().unwrap().to_owned();
    if let Some(cwd) = e.get("cwd").and_then(V::as_str) {
        e.insert("cwd".into(), json!(base.join(cwd)));
    } else if e.contains_key("command")
        && e.get("args").and_then(V::as_array).is_some_and(|a| {
            a.iter()
                .filter_map(V::as_str)
                .any(|s| s.starts_with("./") || s.starts_with("../"))
        })
    {
        e.insert("cwd".into(), json!(base));
    }
    if let Some(cmd) = e
        .get("command")
        .and_then(V::as_str)
        .filter(|s| s.starts_with("./") || s.starts_with("../"))
    {
        let p = e
            .get("cwd")
            .and_then(V::as_str)
            .map(Path::new)
            .unwrap_or(&base)
            .join(cmd);
        e.insert("command".into(), json!(p));
    }
    let e = V::Object(e);
    for (field, value) in obj(&e) {
        let text = value.to_string();
        let expandable = matches!(field.as_str(), "env" | "headers" | "url");
        ensure!(
            if expandable {
                !ENV_REFERENCE.replace_all(&text, "").contains("${")
            } else {
                !text.contains("${")
            },
            "Unsupported substitution"
        );
    }
    validate(name, &e)?;
    Ok(e)
}
pub fn discover_file(selected: Option<&Path>) -> Result<(Vec<V>, Vec<String>)> {
    let home = super::super::home();
    let files: Vec<(&str, PathBuf)> = if let Some(p) = selected {
        vec![("Selected file", p.into())]
    } else {
        let mut paths: Vec<_> = clients::CLIENTS
            .iter()
            .filter_map(|&label| clients::path(label).ok().map(|path| (label, path)))
            .collect();
        paths.extend(
            [
                (
                    "Claude Desktop",
                    "Library/Application Support/Claude/settings.json",
                ),
                ("Claude Code", ".claude/mcp.json"),
                ("Cursor", "Library/Application Support/Cursor/User/mcp.json"),
                ("mcporter", ".mcporter/mcporter.json"),
                ("mcporter", ".mcporter/mcporter.jsonc"),
            ]
            .map(|(label, p)| (label, home.join(p))),
        );
        paths
    };
    let mut out = vec![];
    let mut warnings = vec![];
    for (label, path) in files {
        let raw = match fs::read_to_string(&path) {
            Ok(s) => s,
            Err(e) if selected.is_some() => {
                return Err(e).with_context(|| format!("Could not read {}", path.display()));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => {
                warnings.push(format!("Could not read {label}"));
                continue;
            }
        };
        let client = clients::identify(&path);
        let doc = clients::parse(&raw, path.extension().is_some_and(|e| e == "toml"));
        let doc = match doc {
            Ok(doc) => doc,
            Err(e) if selected.is_some() => bail!("{}: {e}", path.display()),
            Err(_) => {
                warnings.push(format!("Could not read {label}"));
                continue;
            }
        };
        match candidates_from_document(&path, label, client, &doc) {
            Ok((mut rows, mut notes)) => {
                out.append(&mut rows);
                warnings.append(&mut notes);
            }
            Err(e) if selected.is_some() => bail!("{}: {e}", path.display()),
            Err(_) => warnings.push(format!("Could not read {label}")),
        }
    }
    Ok((out, warnings))
}

pub(super) fn candidates_from_document(
    path: &Path,
    label: &str,
    client: Option<&str>,
    doc: &V,
) -> Result<(Vec<V>, Vec<String>)> {
    let mut out = vec![];
    let mut warnings = vec![];
    ensure!(doc.is_object(), "Expected a client configuration object");
    let map = if let Some(client) = client {
        clients::keys(client, doc)
            .iter()
            .try_fold(doc, |v, k| v.get(*k))
    } else {
        doc.get("mcpServers")
            .or(doc.get("mcp_servers"))
            .or(doc.get("servers"))
    };
    ensure!(map.is_none_or(V::is_object), "Expected a server map");
    let label = client.unwrap_or(label);
    let mut scopes = vec![(None, map)];
    if client == Some("Claude Code") {
        for (project, settings) in obj(&doc["projects"]) {
            scopes.push((Some(project.as_str()), settings.get("mcpServers")));
        }
    }
    for (project, map) in scopes {
        let Some(map) = map.and_then(V::as_object) else {
            continue;
        };
        let source = project.map_or_else(|| label.to_owned(), |p| format!("{label} · {p}"));
        for (name, v) in map {
            let program = v["command"]
                .as_str()
                .or_else(|| v["command"].get(0)?.as_str());
            if program.is_some_and(|p| hub_executable(p, v))
                || v["enabled"] == false
                || v["disabled"] == true
            {
                continue;
            }
            let base = project.map(|p| Path::new(p).join(".mcp.json"));
            let project_substitution = client == Some("Claude Code")
                && (project.is_some() || path.ends_with(".mcp.json"))
                && ["url", "headers"]
                    .iter()
                    .any(|key| v[*key].to_string().contains("${"));
            let entry = if project_substitution {
                Err(anyhow::anyhow!("Project credential substitution"))
            } else {
                import_entry(base.as_deref().unwrap_or(path), label, name, v)
            };
            match entry {
                Ok(entry) => out.push(json!({"source":source,"name":name,"entry":entry,
                        "client":client,"path":path,"raw":v,"project":project})),
                Err(_) => warnings.push(format!("{source} / {name} has an unsupported setting")),
            }
        }
    }
    Ok((out, warnings))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_http_headers_require_an_explicit_private_ip_opt_in() {
        let mut entry = json!({"url":"http://192.168.1.10:9849/mcp","headers":{"Authorization":"Bearer fixture"}});
        assert!(validate("internal", &entry).is_err());
        entry["allowPrivateHttp"] = json!(true);
        for url in [
            "http://192.168.1.10:9849/mcp",
            "http://10.1.2.3/mcp",
            "http://172.31.0.1/mcp",
            "http://[fd00::1]/mcp",
        ] {
            entry["url"] = json!(url);
            assert!(validate("internal", &entry).is_ok(), "{url}");
        }
        for url in [
            "http://203.0.113.1/mcp",
            "http://example.com/mcp",
            "http://169.254.169.254/mcp",
            "http://172.32.0.1/mcp",
        ] {
            entry["url"] = json!(url);
            assert!(validate("internal", &entry).is_err(), "{url}");
        }
        entry["url"] = json!("http://10.0.0.1/mcp");
        entry["headers"] = json!({});
        entry["auth"] = json!("oauth");
        assert!(validate("internal", &entry).is_err());
    }

    #[test]
    fn upstream_validation_rejects_the_hubs_own_transports() -> Result<()> {
        let cfg = json!({"agentHttp":{"port":4180}});
        let dir = std::env::temp_dir().join(format!("hub-alias-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&dir)?;
        fs::File::create(dir.join("mcp-hub"))?;
        std::os::unix::fs::symlink(dir.join("mcp-hub"), dir.join("bridge"))?;
        let alias = json!({"command":"./bridge","cwd":dir,"args":["--stdio"]});
        assert!(validate_upstream("alias", &alias, &cfg).is_err());
        for url in [
            "http://localhost:4180/mcp?server=example",
            "http://127.0.0.1:4180/sse",
        ] {
            assert!(validate_upstream("itself", &json!({"url":url}), &cfg).is_err());
        }
        validate_upstream("another", &json!({"url":"http://localhost:4181/mcp"}), &cfg)?;
        validate_upstream(
            "other-path",
            &json!({"url":"http://localhost:4180/other"}),
            &cfg,
        )?;
        fs::remove_dir_all(dir)?;
        Ok(())
    }
}
