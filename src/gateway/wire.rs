use super::auth::Auth;
use super::*;
use anyhow::{Context, Result, bail, ensure};
use futures_util::StreamExt;
use reqwest::{
    Client, Method, Response,
    header::{HeaderMap, HeaderName, HeaderValue},
};
use std::{
    collections::HashMap,
    process::Stdio,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::Command,
    sync::{Semaphore, broadcast, mpsc, watch},
    time::timeout,
};
use tokio_util::sync::CancellationToken;
use url::Url;

pub const CURRENT: &str = "2026-07-28";
pub const VERSION: &str = "io.modelcontextprotocol/protocolVersion";
pub const CAPS: &str = "io.modelcontextprotocol/clientCapabilities";
pub const CLIENT: &str = "io.modelcontextprotocol/clientInfo";
pub const INFO: &str = "io.modelcontextprotocol/serverInfo";
pub const SUB: &str = "io.modelcontextprotocol/subscriptionId";
pub const VERSIONS: [&str; 6] = [
    CURRENT,
    "2025-11-25",
    "2025-06-18",
    "2025-03-26",
    "2024-11-05",
    "2024-10-07",
];
pub fn identity() -> V {
    json!({"name":"mcp-hub","version":env!("CARGO_PKG_VERSION")})
}
pub fn rpc_error(code: i64, msg: impl Into<String>) -> V {
    json!({"code":code,"message":msg.into()})
}
pub type Rpc = std::result::Result<V, V>;
pub fn response(id: &V, r: Rpc) -> V {
    match r {
        Ok(v) => json!({"jsonrpc":"2.0","id":id,"result":v}),
        Err(e) => json!({"jsonrpc":"2.0","id":id,"error":e}),
    }
}
pub fn notice(method: &str, p: V) -> V {
    json!({"jsonrpc":"2.0","method":method,"params":p})
}
pub fn field(s: &str) -> String {
    use base64::Engine;
    if !s.is_empty()
        && s.trim() == s
        && s.bytes().all(|c| c == 9 || (32..127).contains(&c))
        && !(s.starts_with("=?base64?") && s.ends_with("?="))
    {
        s.into()
    } else {
        format!(
            "=?base64?{}?=",
            base64::engine::general_purpose::STANDARD.encode(s)
        )
    }
}
pub fn decoded(s: &str) -> Option<String> {
    use base64::Engine;
    match s
        .strip_prefix("=?base64?")
        .and_then(|v| v.strip_suffix("?="))
    {
        Some(b) => {
            String::from_utf8(base64::engine::general_purpose::STANDARD.decode(b).ok()?).ok()
        }
        None => Some(s.to_owned()),
    }
}
pub fn mirrored(schema: &V, args: &V) -> Result<HeaderMap> {
    fn visit(
        schema: &V,
        value: &V,
        out: &mut HeaderMap,
        allowed: bool,
        path: bool,
        seen: &mut Vec<HeaderName>,
    ) -> Result<()> {
        if let Some(name) = schema.get("x-mcp-header") {
            ensure!(
                allowed
                    && path
                    && matches!(
                        schema["type"].as_str(),
                        Some("string" | "integer" | "boolean")
                    ),
                "Invalid header declaration"
            );
            let suffix = name.as_str().context("Header name")?;
            ensure!(!suffix.is_empty(), "Empty header");
            let key = HeaderName::from_bytes(format!("Mcp-Param-{suffix}").as_bytes())?;
            ensure!(!seen.contains(&key), "Duplicate mirrored header");
            seen.push(key.clone());
            if value.is_string() || value.is_number() || value.is_boolean() {
                out.insert(
                    key,
                    HeaderValue::from_str(&field(
                        &value
                            .as_str()
                            .map(str::to_owned)
                            .unwrap_or_else(|| value.to_string()),
                    ))?,
                );
            }
        }
        for (k, v) in obj(schema) {
            if k == "properties" {
                for (key, child) in obj(v) {
                    visit(child, &value[key], out, allowed, true, seen)?;
                }
            } else if v.is_object() || v.is_array() {
                visit(v, &V::Null, out, false, path, seen)?;
            }
        }
        for v in arr(schema) {
            visit(v, &V::Null, out, false, path, seen)?;
        }
        Ok(())
    }
    let mut out = HeaderMap::new();
    visit(schema, args, &mut out, true, false, &mut vec![])?;
    Ok(out)
}
pub fn resource_headers(e: &V) -> Result<HeaderMap> {
    let mut h = HeaderMap::new();
    for (k, v) in obj(&e["headers"]) {
        h.insert(
            HeaderName::from_bytes(k.as_bytes())?,
            config::expand(v.as_str().unwrap())?.parse()?,
        );
    }
    for (k, v) in obj(&e["envHeaders"]) {
        h.insert(
            HeaderName::from_bytes(k.as_bytes())?,
            config::env_value(v.as_str().unwrap())?.parse()?,
        );
    }
    if let Some(k) = e["bearerTokenEnv"].as_str() {
        h.insert(
            "authorization",
            format!("Bearer {}", config::env_value(k)?).parse()?,
        );
    }
    Ok(h)
}
pub fn name_field(method: &str) -> Option<&'static str> {
    match method {
        "tools/call" | "prompts/get" | "events/subscribe" | "events/unsubscribe"
        | "events/poll" | "events/stream" => Some("name"),
        "resources/read" => Some("uri"),
        "tasks/get" | "tasks/update" | "tasks/cancel" => Some("taskId"),
        _ => None,
    }
}
pub struct Remote {
    pub client: Client,
    url: Url,
    legacy_sse: bool,
    session: Mutex<Option<String>>,
    post: watch::Sender<Option<Url>>,
    headers: HeaderMap,
    pub auth: Arc<Auth>,
}
impl Remote {
    async fn transmit(
        &self,
        method: Method,
        url: Url,
        frame: Option<&V>,
        mut extra: HeaderMap,
        version: &str,
    ) -> Result<Response> {
        ensure!(
            url.origin() == self.url.origin(),
            "Upstream endpoint changed origin"
        );
        for (k, v) in &self.headers {
            extra.insert(k, v.clone());
        }
        extra.insert("accept", "application/json, text/event-stream".parse()?);
        if let Some(f) = frame {
            extra.insert("content-type", "application/json".parse()?);
            if let Some(m) = f["method"].as_str() {
                extra.insert("mcp-method", m.parse()?);
                if let Some(n) = name_field(m).and_then(|k| f["params"][k].as_str()) {
                    extra.insert("mcp-name", field(n).parse()?);
                }
            }
        }
        if !version.is_empty() {
            extra.insert("mcp-protocol-version", version.parse()?);
        }
        if let Some(s) = self.session.lock().unwrap().as_ref() {
            extra.insert("mcp-session-id", s.parse()?);
        }
        self.auth
            .send(&self.client, method, url, extra, frame)
            .await
    }
    async fn send(&self, peer: &Arc<Peer>, f: &V, headers: HeaderMap) -> Result<()> {
        let url = if self.legacy_sse {
            self.post.borrow().clone().context("No SSE endpoint")?
        } else {
            self.url.clone()
        };
        let version = f
            .pointer(&format!("/params/_meta/{}", VERSION.replace('/', "~1")))
            .and_then(V::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| peer.version());
        let r = self
            .transmit(Method::POST, url, Some(f), headers, &version)
            .await?;
        if let Some(s) = r
            .headers()
            .get("mcp-session-id")
            .and_then(|h| h.to_str().ok())
        {
            *self.session.lock().unwrap() = Some(s.into());
        }
        let status = r.status();
        if status.as_u16() == 202 || status.as_u16() == 204 {
            return Ok(());
        }
        if r.headers()
            .get("content-type")
            .and_then(|h| h.to_str().ok())
            .unwrap_or("")
            .contains("text/event-stream")
        {
            return peer.stream(r, Some(f.clone())).await;
        }
        let b = r.bytes().await?;
        if let Ok(mut v) = serde_json::from_slice::<V>(&b)
            && v["jsonrpc"] == "2.0"
            && (v.get("result").is_some() || v.get("error").is_some() || v.get("method").is_some())
        {
            if v["error"].is_object() && v["id"].is_null() {
                v["id"] = f["id"].clone();
            }
            peer.receive(v);
            return Ok(());
        }
        ensure!(status.is_success(), "MCP endpoint returned HTTP {status}");
        ensure!(b.is_empty(), "Invalid MCP response");
        Ok(())
    }
}
enum Channel {
    Pipe(mpsc::UnboundedSender<V>),
    Http(Remote),
}
type Sink = mpsc::UnboundedSender<V>;
pub struct Peer {
    channel: Channel,
    seq: AtomicU64,
    pending: Mutex<HashMap<String, Sink>>,
    pub events: broadcast::Sender<V>,
    pub stopped: CancellationToken,
    version: Mutex<String>,
    pub info: Mutex<V>,
    caps: V,
    pub exclusive: Arc<Semaphore>,
    pub callback: Mutex<Option<Sink>>,
    watches: tokio::sync::Mutex<HashMap<String, (usize, CancellationToken)>>,
}
pub struct Exchange {
    pub id: V,
    pub rx: mpsc::UnboundedReceiver<V>,
    peer: Weak<Peer>,
    cancel: CancellationToken,
}
impl Drop for Exchange {
    fn drop(&mut self) {
        self.cancel.cancel();
        if let Some(p) = self.peer.upgrade() {
            p.pending.lock().unwrap().remove(&self.id.to_string());
        }
    }
}
impl Peer {
    pub async fn watch(self: &Arc<Self>, uri: &str) -> Rpc {
        let mut watches = self.watches.lock().await;
        if let Some((count, _)) = watches.get_mut(uri) {
            *count += 1;
            return Ok(json!({}));
        }
        let stop = self.stopped.child_token();
        if self.modern() {
            let mut x = self.call(
                "subscriptions/listen",
                json!({"notifications":{"resourceSubscriptions":[uri]}}),
                HeaderMap::new(),
            );
            let ack = timeout(Duration::from_secs(5), x.rx.recv())
                .await
                .ok()
                .flatten()
                .ok_or_else(|| rpc_error(-32603, "Subscription timed out"))?;
            if ack["method"] != "notifications/subscriptions/acknowledged"
                || !arr(&ack["params"]["notifications"]["resourceSubscriptions"])
                    .iter()
                    .any(|x| x == uri)
            {
                return Err(rpc_error(-32602, "Upstream declined subscription"));
            }
            let peer = self.clone();
            let cancel = stop.clone();
            let requested = uri.to_owned();
            tokio::spawn(async move {
                loop {
                    tokio::select! {_=cancel.cancelled()=>break,frame=x.rx.recv()=>match frame{Some(mut v) if v["method"]=="notifications/resources/updated" && v["params"]["uri"]==requested=>{if let Some(meta)=v["params"].get_mut("_meta").and_then(V::as_object_mut){meta.shift_remove(SUB);}let _=peer.events.send(v);},Some(v) if v["method"].is_string()=>{},_=>break}}
                }
                if !peer.stopped.is_cancelled() {
                    let _ = peer
                        .send(
                            notice("notifications/cancelled", json!({"requestId":x.id})),
                            HeaderMap::new(),
                        )
                        .await;
                }
            });
        } else {
            self.simple(
                "resources/subscribe",
                json!({"uri":uri}),
                Duration::from_secs(10),
            )
            .await?;
        }
        watches.insert(uri.into(), (1, stop));
        Ok(json!({}))
    }
    pub async fn unwatch(self: &Arc<Self>, uri: &str) -> Rpc {
        let mut watches = self.watches.lock().await;
        if let Some((count, t)) = watches.get_mut(uri) {
            *count -= 1;
            if *count == 0 {
                t.cancel();
                watches.remove(uri);
                if !self.modern() && !self.stopped.is_cancelled() {
                    self.simple(
                        "resources/unsubscribe",
                        json!({"uri":uri}),
                        Duration::from_secs(5),
                    )
                    .await?;
                }
            }
        }
        Ok(json!({}))
    }
    pub fn version(&self) -> String {
        self.version.lock().unwrap().clone()
    }
    pub fn modern(&self) -> bool {
        self.version() == CURRENT
    }
    pub fn capabilities(&self) -> V {
        self.info.lock().unwrap()["capabilities"].clone()
    }
    pub async fn open(
        e: &V,
        caps: V,
        legacy: bool,
        auth: Arc<Auth>,
        stop: CancellationToken,
    ) -> Result<Arc<Self>> {
        let mut child = None;
        let mut pipe = None;
        let channel = if let Some(cmd) = e["command"].as_str() {
            let mut c = Command::new(cmd);
            c.args(arr(&e["args"]).iter().filter_map(V::as_str));
            if let Some(cwd) = e["cwd"].as_str() {
                c.current_dir(cwd);
            }
            c.env_clear();
            for k in [
                "HOME", "LOGNAME", "PATH", "SHELL", "TERM", "USER", "TMPDIR", "LANG",
            ]
            .into_iter()
            .chain(arr(&e["envVars"]).iter().filter_map(V::as_str))
            {
                if let Some(v) = std::env::var_os(k) {
                    c.env(k, v);
                }
            }
            for (k, v) in obj(&e["env"]) {
                c.env(k, config::expand(v.as_str().unwrap())?);
            }
            if let Ok(endpoint) = crate::directory().join("agent.sock").canonicalize() {
                c.env(crate::UPSTREAM_SOCKET, endpoint);
            }
            child = Some(
                c.stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .kill_on_drop(true)
                    .spawn()
                    .context("Could not start upstream executable")?,
            );
            let (tx, rx) = mpsc::unbounded_channel();
            pipe = Some(rx);
            Channel::Pipe(tx)
        } else {
            let url = Url::parse(&config::expand(e["url"].as_str().unwrap())?)?;
            let mut actual = e.clone();
            actual["url"] = json!(url.as_str());
            config::validate("server", &actual)?;
            let client = http_client_builder();
            let client = if actual["allowPrivateHttp"] == true {
                client.no_proxy()
            } else {
                client
            };
            Channel::Http(Remote {
                client: client.build()?,
                url,
                legacy_sse: e["type"] == "sse",
                session: Mutex::new(None),
                post: watch::channel(None).0,
                headers: resource_headers(e)?,
                auth,
            })
        };
        let p = Arc::new(Self {
            channel,
            seq: AtomicU64::new(1),
            pending: Default::default(),
            events: broadcast::channel(256).0,
            stopped: stop.child_token(),
            version: Default::default(),
            info: Mutex::new(V::Null),
            caps,
            exclusive: Arc::new(Semaphore::new(1)),
            callback: Default::default(),
            watches: Default::default(),
        });
        if let Some(mut child) = child {
            CHILDREN.fetch_add(1, Ordering::AcqRel);
            let mut reader = BufReader::new(child.stdout.take().unwrap()).lines();
            let mut writer = child.stdin.take().unwrap();
            let mut rx = pipe.unwrap();
            let weak = Arc::downgrade(&p);
            let stop = p.stopped.clone();
            tokio::spawn(async move {
                loop {
                    tokio::select! {_ = stop.cancelled()=>break,line=reader.next_line()=>match line{Ok(Some(s))=>if let (Ok(v),Some(p))=(serde_json::from_str(&s),weak.upgrade()){p.receive(v)},_=>break},frame=rx.recv()=>match frame{Some(v)=>if writer.write_all(format!("{v}\n").as_bytes()).await.is_err(){break},None=>break}}
                }
                stop.cancel();
                drop(writer);
                let _ = child.kill().await;
                let _ = child.wait().await;
                CHILDREN.fetch_sub(1, Ordering::AcqRel);
            });
        }
        let limit = Duration::from_secs_f64(e["startup_timeout_sec"].as_f64().unwrap_or(10.0));
        let result = tokio::select! {
            _=p.stopped.cancelled()=>bail!("Upstream disconnected"),
            r=timeout(limit,p.handshake(legacy,limit))=>r,
        };
        match result {
            Ok(Ok(())) => Ok(p),
            other => {
                p.stopped.cancel();
                match other {
                    Err(_) => bail!("Connection timed out"),
                    Ok(Err(e)) => Err(e),
                    _ => unreachable!(),
                }
            }
        }
    }
    async fn handshake(self: &Arc<Self>, legacy: bool, limit: Duration) -> Result<()> {
        let sse = matches!(&self.channel,Channel::Http(r) if r.legacy_sse);
        if sse && let Channel::Http(r) = &self.channel {
            let mut ready = r.post.subscribe();
            let response = r
                .transmit(Method::GET, r.url.clone(), None, HeaderMap::new(), "")
                .await?
                .error_for_status()?;
            let p = self.clone();
            tokio::spawn(async move {
                let _ = p.stream(response, None).await;
                p.stopped.cancel();
            });
            ready.wait_for(|v| v.is_some()).await?;
        }
        if !legacy && !sse {
            *self.version.lock().unwrap() = CURRENT.into();
            let attempt = self
                .simple(
                    "server/discover",
                    json!({}),
                    if matches!(self.channel, Channel::Pipe(_)) {
                        limit.min(Duration::from_millis(1000))
                    } else {
                        limit
                    },
                )
                .await;
            let attempt = if attempt.as_ref().err().is_some_and(|e| {
                e["code"] == -32022 && arr(&e["data"]["supported"]).iter().any(|v| v == CURRENT)
            }) {
                self.simple("server/discover", json!({}), limit).await
            } else {
                attempt
            };
            match attempt {
                Ok(info) if arr(&info["supportedVersions"]).iter().any(|v| v == CURRENT) => {
                    *self.info.lock().unwrap() = info;
                    return Ok(());
                }
                Err(err)
                    if matches!(
                        err["message"].as_str(),
                        Some("Sign in required" | "Sign-in port busy" | "Authentication required")
                    ) =>
                {
                    bail!("{}", err["message"].as_str().unwrap())
                }
                Err(e)
                    if e["code"] == -32603
                        && !e["message"].as_str().unwrap_or("").contains("HTTP") =>
                {
                    return Err(rpc_anyhow(e));
                }
                _ => {}
            }
        }
        *self.version.lock().unwrap() = String::new();
        let result=self.simple("initialize",json!({"protocolVersion":"2025-11-25","clientInfo":identity(),"capabilities":self.caps}),limit).await.map_err(rpc_anyhow)?;
        let version = result["protocolVersion"]
            .as_str()
            .context("No negotiated revision")?;
        ensure!(VERSIONS.contains(&version), "Unsupported protocol");
        *self.version.lock().unwrap() = version.into();
        *self.info.lock().unwrap() = result;
        self.send(
            notice("notifications/initialized", json!({})),
            HeaderMap::new(),
        )
        .await?;
        if let Channel::Http(r) = &self.channel
            && !sse
            && r.session.lock().unwrap().is_some()
        {
            let p = self.clone();
            let (listening, ready) = tokio::sync::oneshot::channel();
            tokio::spawn(async move {
                let Channel::Http(r) = &p.channel else { return };
                let version = p.version();
                let response = tokio::select! {
                    _=p.stopped.cancelled()=>return,
                    res=r.transmit(Method::GET,r.url.clone(),None,HeaderMap::new(),&version)=>res,
                };
                let _ = listening.send(());
                if let Ok(response) = response
                    && response.status().is_success()
                {
                    let _ = p.stream(response, None).await;
                }
            });
            // A server may hold GET headers until its first event. Keep the
            // connection alive, but do not spend the whole handshake on it.
            let _ = timeout((limit / 4).min(Duration::from_secs(1)), ready).await;
        }
        Ok(())
    }
    pub async fn send(self: &Arc<Self>, f: V, headers: HeaderMap) -> Result<()> {
        match &self.channel {
            Channel::Pipe(tx) => tx.send(f).map_err(|_| anyhow::anyhow!("Disconnected")),
            Channel::Http(r) => r.send(self, &f, headers).await,
        }
    }
    fn fail(&self, id: &V, msg: String) {
        self.receive(response(id, Err(rpc_error(-32603, msg))));
    }
    fn receive(&self, f: V) {
        if f["jsonrpc"] != "2.0"
            || f.get("method").is_some_and(|m| !m.is_string())
            || f.get("params")
                .is_some_and(|p| !p.is_object() || p.get("_meta").is_some_and(|m| !m.is_object()))
        {
            return;
        }
        if f["method"].is_null() {
            if let Some(tx) = self.pending.lock().unwrap().get(&f["id"].to_string()) {
                let _ = tx.send(f);
            }
            return;
        }
        if f.get("id").is_some()
            && let Some(tx) = self.callback.lock().unwrap().as_ref()
        {
            let _ = tx.send(f);
            return;
        }
        let correlated = f["params"]["_meta"]
            .get(SUB)
            .or_else(|| f["params"].get("progressToken"));
        if let Some(id) = correlated
            && let Some(tx) = self.pending.lock().unwrap().get(&id.to_string())
        {
            let _ = tx.send(f);
            return;
        }
        let _ = self.events.send(f);
    }
    pub fn call(self: &Arc<Self>, method: &str, mut params: V, h: HeaderMap) -> Exchange {
        let id = json!(self.seq.fetch_add(1, Ordering::Relaxed));
        if !params.is_object() {
            params = json!({});
        }
        if self.modern() {
            let meta = &mut params["_meta"];
            if !meta.is_object() {
                *meta = json!({});
            }
            meta[VERSION] = json!(CURRENT);
            meta[CLIENT] = identity();
            if meta.get(CAPS).is_none() {
                meta[CAPS] = self.caps.clone();
            }
        }
        if params["_meta"].get("progressToken").is_some() {
            params["_meta"]["progressToken"] = id.clone();
        }
        let (tx, rx) = mpsc::unbounded_channel();
        self.pending.lock().unwrap().insert(id.to_string(), tx);
        let f = json!({"jsonrpc":"2.0","id":id,"method":method,"params":params});
        let p = self.clone();
        let cancel = self.stopped.child_token();
        let token = cancel.clone();
        tokio::spawn(async move {
            tokio::select! {_=token.cancelled()=>{},res=p.send(f.clone(),h)=>if let Err(e)=res{p.fail(&f["id"],e.to_string());}}
        });
        Exchange {
            id,
            rx,
            peer: Arc::downgrade(self),
            cancel,
        }
    }
    pub async fn simple(self: &Arc<Self>, m: &str, p: V, limit: Duration) -> Rpc {
        let mut x = self.call(m, p, HeaderMap::new());
        tokio::select! {_=self.stopped.cancelled()=>Err(rpc_error(-32603,"Upstream disconnected")),res=timeout(limit,async{while let Some(f)=x.rx.recv().await{if f["method"].is_null(){return frame_result(f)}}Err(rpc_error(-32603,"Upstream disconnected"))})=>res.unwrap_or_else(|_|Err(rpc_error(-32000,"Request timed out")))}
    }
    async fn stream(self: &Arc<Self>, mut response: Response, resume: Option<V>) -> Result<()> {
        let mut last = String::new();
        let mut delay = Duration::from_secs(1);
        loop {
            let mut bytes = response.bytes_stream();
            let mut buffer = Vec::new();
            let (mut event, mut data) = (String::new(), String::new());
            loop {
                let chunk =
                    tokio::select! {_=self.stopped.cancelled()=>return Ok(()),v=bytes.next()=>v};
                let Some(chunk) = chunk else { break };
                buffer.extend_from_slice(&chunk?);
                let mut offset = 0;
                while let Some(pos) = buffer[offset..].iter().position(|c| *c == b'\n') {
                    let line =
                        std::str::from_utf8(&buffer[offset..offset + pos])?.trim_end_matches('\r');
                    offset += pos + 1;
                    if line.is_empty() {
                        if event == "endpoint" {
                            if let Channel::Http(r) = &self.channel {
                                let url = r.url.join(data.trim())?;
                                ensure!(
                                    url.origin() == r.url.origin(),
                                    "Cross-origin SSE endpoint"
                                );
                                r.post.send_replace(Some(url));
                            }
                        } else if !data.trim().is_empty() {
                            let f: V = serde_json::from_str(data.trim_end())?;
                            let terminal = resume
                                .as_ref()
                                .is_some_and(|r| f["id"] == r["id"] && f["method"].is_null());
                            // A notification on the request SSE stream belongs to this
                            // exchange. Queue it with the reply to preserve wire order.
                            if f.get("id").is_none()
                                && matches!(
                                    f["method"].as_str(),
                                    Some(
                                        "notifications/message"
                                            | "notifications/progress"
                                            | "notifications/elicitation/complete"
                                    )
                                )
                                && let Some(request) = resume.as_ref()
                            {
                                if let Some(sink) =
                                    self.pending.lock().unwrap().get(&request["id"].to_string())
                                {
                                    let _ = sink.send(f);
                                }
                            } else {
                                self.receive(f);
                            }

                            if terminal {
                                return Ok(());
                            }
                        }
                        event.clear();
                        data.clear();
                    } else if let Some((key, val)) = line.split_once(':') {
                        let val = val.strip_prefix(' ').unwrap_or(val);
                        match key {
                            "event" => event = val.into(),
                            "id" => last = val.into(),
                            "retry" => {
                                if let Ok(ms) = val.parse() {
                                    delay = Duration::from_millis(ms)
                                }
                            }
                            "data" => {
                                data.push_str(val);
                                data.push('\n');
                            }
                            _ => {}
                        }
                    }
                }
                buffer.drain(..offset);
            }
            if resume.is_none() {
                return Ok(());
            }
            ensure!(
                !last.is_empty(),
                "MCP response stream closed before its reply"
            );
            tokio::select! {_=self.stopped.cancelled()=>return Ok(()),_=tokio::time::sleep(delay)=>{}}
            let Channel::Http(r) = &self.channel else {
                return Ok(());
            };
            let mut h = HeaderMap::new();
            h.insert("last-event-id", last.parse()?);
            response = r
                .transmit(Method::GET, r.url.clone(), None, h, &self.version())
                .await?
                .error_for_status()?;
        }
    }
}
impl Drop for Peer {
    fn drop(&mut self) {
        self.stopped.cancel();
    }
}
pub fn frame_result(mut f: V) -> Rpc {
    if let Some(e) = f.get_mut("error") {
        return Err(e.take());
    }
    if !f["result"].is_object() || f["result"].get("_meta").is_some_and(|m| !m.is_object()) {
        return Err(rpc_error(-32603, "Invalid MCP result"));
    }
    Ok(f["result"].take())
}
pub fn rpc_anyhow(e: V) -> anyhow::Error {
    anyhow::anyhow!("{}", e["message"].as_str().unwrap_or("Upstream error"))
}
pub fn http_client_builder() -> reqwest::ClientBuilder {
    Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(10))
}
static CHILDREN: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
pub async fn wait_children() {
    let _ = timeout(Duration::from_secs(5), async {
        while CHILDREN.load(Ordering::Acquire) > 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
}
