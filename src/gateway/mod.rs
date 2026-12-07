mod config;
mod names;
use names::*;
use serde_json::{Value as V, json};
use std::sync::LazyLock;
fn obj(v: &V) -> &serde_json::Map<String, V> {
    static EMPTY: LazyLock<serde_json::Map<String, V>> = LazyLock::new(Default::default);
    v.as_object().unwrap_or(&EMPTY)
}
fn arr(v: &V) -> &[V] {
    v.as_array().map(Vec::as_slice).unwrap_or(&[])
}
fn ui_message(value: &V) -> std::io::Result<()> {
    use std::io::Write;
    writeln!(std::io::stdout().lock(), "{value}")
}
mod agent;
mod auth;
mod cards;
mod http;
mod jobs;
mod watches;
mod wire;
use anyhow::{Context, Result, bail, ensure};
use std::{
    collections::{HashMap, HashSet},
    fs,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::PathBuf,
    sync::{Arc, Mutex, RwLock, atomic::Ordering},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    net::UnixListener,
    sync::{Mutex as AsyncMutex, broadcast},
};
use tokio_util::sync::CancellationToken;
use wire::*;
const TASK: &str = "io.modelcontextprotocol/tasks";
const SKILLS: &str = "io.modelcontextprotocol/skills";
const EVENTS: &str = "io.modelcontextprotocol/events";
const UI: &str = "io.modelcontextprotocol/ui";
type SourceRef = Arc<Source>;
struct Status {
    status: String,
    peer: Option<Arc<Peer>>,
    tools: Vec<V>,
    latency: Option<u64>,
    checked: Option<String>,
}
struct Source {
    name: String,
    entry: RwLock<V>,
    state: RwLock<Status>,
    gate: AsyncMutex<()>,
    stop: CancellationToken,
    auth: std::sync::OnceLock<Arc<auth::Auth>>,
    fingerprint: String,
    watches: AsyncMutex<HashMap<String, usize>>,
    jobs: Mutex<HashMap<String, Arc<jobs::Job>>>,
    task_gates: Mutex<HashMap<String, std::sync::Weak<AsyncMutex<()>>>>,
}
impl Source {
    fn config(&self) -> V {
        self.entry.read().unwrap().clone()
    }
    fn peer(&self) -> Option<Arc<Peer>> {
        self.state
            .read()
            .unwrap()
            .peer
            .clone()
            .filter(|p| !p.stopped.is_cancelled())
    }
    fn auth(&self, h: &Hub) -> Result<Arc<auth::Auth>> {
        if let Some(a) = self.auth.get() {
            return Ok(a.clone());
        }
        let a = Arc::new(auth::Auth::new(&self.name, &self.config(), &h.dir)?);
        Ok(self.auth.get_or_init(|| a).clone())
    }
    fn caps(&self, mut caps: V) -> V {
        if let Some(ext) = match self.config()["auth"].as_str() {
            Some("client_credentials") => Some("io.modelcontextprotocol/oauth-client-credentials"),
            Some("enterprise") => Some("io.modelcontextprotocol/enterprise-managed-authorization"),
            _ => None,
        } {
            caps["extensions"][ext] = json!({});
        }
        caps
    }
    async fn check(self: &Arc<Self>, hub: &Arc<Hub>, interactive: bool) {
        let _guard = self.gate.lock().await;
        let e = self.config();
        if self.stop.is_cancelled() || e["enabled"] == false {
            return;
        }
        self.jobs.lock().unwrap().retain(|_, j| !j.expired());
        let start = Instant::now();
        let res: Result<_> = async {
            let auth = self.auth(hub)?;
            auth.interactive.store(interactive, Ordering::Release);
            let p = if let Some(p) = self.peer() {
                p
            } else {
                let mut opts = e.clone();
                if interactive {
                    opts["startup_timeout_sec"] = json!(190);
                }
                let result = Peer::open(
                    &opts,
                    self.caps(
                        json!({"extensions":{UI:{"mimeTypes":["text/html;profile=mcp-app"]}}}),
                    ),
                    false,
                    auth.clone(),
                    self.stop.clone(),
                )
                .await;

                let p = result?;
                self.monitor(hub, &p);
                for raw in self.watches.lock().await.keys() {
                    let _ = p.watch(raw).await;
                }
                p
            };
            let failed_connection = p.stopped.clone().drop_guard();
            let mut tools = if p.capabilities()["tools"].is_object() {
                pages(&p, "tools/list", "tools", json!({}))
                    .await
                    .map_err(rpc_anyhow)?
            } else {
                p.simple(
                    if p.modern() {
                        "server/discover"
                    } else {
                        "ping"
                    },
                    json!({}),
                    Duration::from_secs(8),
                )
                .await
                .map_err(rpc_anyhow)?;
                vec![]
            };
            tools
                .retain(|t| t["name"].is_string() && mirrored(&t["inputSchema"], &V::Null).is_ok());
            failed_connection.disarm();
            Ok((p, tools))
        }
        .await;
        if let Some(a) = self.auth.get() {
            a.interactive.store(false, Ordering::Release);
        }
        if self.stop.is_cancelled() {
            return;
        }
        {
            let mut s = self.state.write().unwrap();
            s.checked = Some(jiff::Zoned::now().strftime("%H:%M:%S").to_string());
            match res {
                Ok((p, tools)) => {
                    s.peer = Some(p);
                    s.tools = tools;
                    s.status = "Connected".into();
                    s.latency = Some(start.elapsed().as_millis() as u64);
                }
                Err(e) => {
                    if let Some(p) = s.peer.take() {
                        p.stopped.cancel();
                    }
                    s.tools.clear();
                    s.latency = None;
                    s.status = match e.to_string().as_str() {
                        "Sign-in port busy" | "Sign in required" | "Authentication required" => {
                            e.to_string()
                        }
                        reason if reason.starts_with("Missing environment variable ") => {
                            reason.to_owned()
                        }
                        _ if e
                            .chain()
                            .filter_map(|e| e.downcast_ref::<std::io::Error>())
                            .any(|e| e.kind() == std::io::ErrorKind::NotFound) =>
                        {
                            "Executable not found".into()
                        }
                        _ => "Unavailable".into(),
                    };
                }
            }
        }
        hub.publish();
    }
    fn monitor(self: &Arc<Self>, h: &Arc<Hub>, p: &Arc<Peer>) {
        let mut rx = p.events.subscribe();
        if p.modern() {
            let caps = p.capabilities();
            let mut filter = json!({});
            for (k, f) in [
                ("tools", "toolsListChanged"),
                ("resources", "resourcesListChanged"),
                ("prompts", "promptsListChanged"),
            ] {
                if caps[k]["listChanged"] == true {
                    filter[f] = json!(true);
                }
            }
            if !obj(&filter).is_empty() {
                let peer = p.clone();
                tokio::spawn(async move {
                    let mut call = peer.call(
                        "subscriptions/listen",
                        json!({"notifications":filter}),
                        Default::default(),
                    );
                    loop {
                        tokio::select! {_=peer.stopped.cancelled()=>break,n=call.rx.recv()=>match n{Some(mut f) if f["method"].is_string()=>{if matches!(f["method"].as_str(),Some("notifications/tools/list_changed"|"notifications/resources/list_changed"|"notifications/prompts/list_changed")){if let Some(m)=f["params"].get_mut("_meta").and_then(V::as_object_mut){m.shift_remove(SUB);}let _=peer.events.send(f);}},_=>break}}
                    }
                });
            }
        }
        let stop = p.stopped.clone();
        let hub = Arc::downgrade(h);
        let source = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                tokio::select! {_=stop.cancelled()=>break,n=rx.recv()=>match n{Ok(f)=>if let (Some(h),Some(s))=(hub.upgrade(),source.upgrade()){if f["method"]=="notifications/tools/list_changed"{h.refresh(s.clone(),false);}let _=h.events.send((s.name.clone(),f));}else{break},Err(broadcast::error::RecvError::Lagged(_))=>continue,_=>break}}
            }
            if let (Some(h), Some(s)) = (hub.upgrade(), source.upgrade()) {
                let mut state = s.state.write().unwrap();
                if state
                    .peer
                    .as_ref()
                    .is_some_and(|p| p.stopped.is_cancelled())
                {
                    state.peer = None;
                    state.tools.clear();
                    state.status = "Disconnected".into();
                    drop(state);
                    h.publish();
                }
            }
        });
    }
}
pub async fn pages(
    p: &Arc<Peer>,
    m: &str,
    k: &str,
    mut params: V,
) -> std::result::Result<Vec<V>, V> {
    let mut out = vec![];
    let mut seen = HashSet::new();
    loop {
        let page = p.simple(m, params.clone(), Duration::from_secs(15)).await?;
        out.extend(arr(&page[k]).iter().cloned());
        let Some(cursor) = page["nextCursor"].as_str() else {
            break;
        };
        if !seen.insert(cursor.to_owned()) {
            return Err(rpc_error(-32603, "Repeated pagination cursor"));
        }
        params["cursor"] = json!(cursor);
    }
    Ok(out)
}
#[derive(Clone)]
struct Tool {
    source: SourceRef,
    raw: String,
    tool: V,
}
struct Hub {
    dir: PathBuf,
    handles: Handles,
    sources: RwLock<Vec<SourceRef>>,
    config: Mutex<Option<V>>,
    discovered: Mutex<(Vec<V>, Vec<String>)>,
    discovery_id: std::sync::atomic::AtomicU64,
    previous: Mutex<(V, V)>,
    stop: CancellationToken,
    events: broadcast::Sender<(String, V)>,
    http: Mutex<Option<CancellationToken>>,
}
impl Hub {
    fn sources(&self, scope: Option<&str>) -> Vec<SourceRef> {
        self.sources
            .read()
            .unwrap()
            .iter()
            .filter(|s| scope.is_none_or(|n| n == s.name))
            .cloned()
            .collect()
    }
    fn refresh(self: &Arc<Self>, s: SourceRef, i: bool) {
        let h = self.clone();
        tokio::spawn(async move {
            s.check(&h, i).await;
        });
    }
    fn sync(self: &Arc<Self>) {
        let mut prev = self.config.lock().unwrap();
        let cfg = config::load(&self.dir).ok();
        if prev.as_ref() == cfg.as_ref() && self.previous.lock().unwrap().0 != V::Null {
            return;
        }
        let was_http = prev.as_ref().and_then(|v| v.get("agentHttp")).cloned();
        *prev = cfg.clone();
        let defs = cfg.as_ref().map(|v| obj(&v["mcpServers"]));
        let mut sources = self.sources.write().unwrap();
        let mut old = std::mem::take(&mut *sources);
        if let Some(defs) = defs {
            for (n, e) in defs {
                if let Some(pos) = old.iter().position(|s| {
                    s.name == *n && config::connection_key(&s.config()) == config::connection_key(e)
                }) {
                    let s = old.remove(pos);
                    *s.entry.write().unwrap() = e.clone();
                    sources.push(s);
                } else {
                    let s = Arc::new(Source {
                        name: n.clone(),
                        entry: RwLock::new(e.clone()),
                        state: RwLock::new(Status {
                            status: if e["enabled"] == false {
                                "Disabled"
                            } else {
                                "Connecting"
                            }
                            .into(),
                            peer: None,
                            tools: vec![],
                            checked: None,
                            latency: None,
                        }),
                        stop: self.stop.child_token(),
                        auth: Default::default(),
                        gate: Default::default(),
                        watches: Default::default(),
                        jobs: Default::default(),
                        task_gates: Default::default(),
                        fingerprint: hash(&json!([n, config::connection_key(e)]).to_string()),
                    });
                    sources.push(s.clone());
                    self.refresh(s, false);
                }
            }
        }
        for s in old {
            s.stop.cancel();
        }
        drop(sources);
        let http = cfg.as_ref().and_then(|v| v.get("agentHttp"));
        if was_http.as_ref() != http {
            let mut active = self.http.lock().unwrap();
            if let Some(t) = active.take() {
                t.cancel();
            }
            if let Some(opts) = http {
                let t = self.stop.child_token();
                *active = Some(t.clone());
                let h = self.clone();
                let opts = opts.clone();
                tokio::spawn(async move {
                    if http::listen(h, opts, t).await.is_err() {
                        let _ = ui_message(
                            &json!({"notice":"HTTP listener unavailable. Check the port and token environment variable."}),
                        );
                    }
                });
            }
        }
        drop(prev);
        self.publish();
    }
    fn tools(&self, scope: Option<&str>) -> Vec<Tool> {
        let all = self.sources(None);
        let mut owners: HashMap<String, HashSet<String>> = HashMap::new();
        for s in &all {
            let e = s.config();
            let state = s.state.read().unwrap();
            for (k, v) in obj(&e["toolNames"]) {
                owners
                    .entry(v.as_str().unwrap().into())
                    .or_default()
                    .insert(alias(&s.name, k));
            }
            for n in state
                .tools
                .iter()
                .filter_map(|t| t["name"].as_str())
                .chain(arr(&e["disabledTools"]).iter().filter_map(V::as_str))
            {
                owners
                    .entry(n.into())
                    .or_default()
                    .insert(alias(&s.name, n));
            }
        }
        let mut out = vec![];
        for s in all {
            if scope.is_some_and(|n| n != s.name) {
                continue;
            }
            let e = s.config();
            let st = s.state.read().unwrap();
            let mut ui_names = json!({});
            let mut listed = vec![];
            for t in &st.tools {
                let Some(n) = t["name"].as_str().filter(|n| config::allowed(&e, n)) else {
                    continue;
                };
                let mut t = t.clone();
                let public = e["toolNames"][n]
                    .as_str()
                    .filter(|k| owners.get(*k).is_some_and(|v| v.len() == 1))
                    .map(str::to_owned)
                    .unwrap_or_else(|| alias(&s.name, n));
                t["name"] = json!(public);
                if t["_meta"]["ui"]["visibility"].is_null()
                    || arr(&t["_meta"]["ui"]["visibility"])
                        .iter()
                        .any(|v| v == "app")
                {
                    ui_names[n] = json!(public);
                }
                listed.push((n.to_owned(), t));
            }
            for (n, mut t) in listed {
                for path in ["/_meta/ui/resourceUri", "/_meta/ui~1resourceUri"] {
                    if let Some(v) = t.pointer_mut(path)
                        && let Some(u) = v.as_str()
                    {
                        *v = json!(uri(&s.name, u));
                        t["_meta"]["local.mcp-hub/toolNames"] = ui_names.clone();
                    }
                }
                out.push(Tool {
                    source: s.clone(),
                    raw: n,
                    tool: t,
                });
            }
        }
        out
    }
    fn lookup(&self, n: &str, scope: Option<&str>) -> std::result::Result<Tool, V> {
        let tools = self.tools(scope);
        for t in &tools {
            if t.tool["name"] == n
                || alias(&t.source.name, &t.raw) == n
                || old_alias(&t.source.name, &t.raw) == n
            {
                return Ok(t.clone());
            }
        }
        let sources = self.sources(scope);
        let owners = sources
            .iter()
            .filter(|s| {
                let e = s.config();
                s.state.read().unwrap().tools.iter().any(|t| t["name"] == n)
                    || arr(&e["disabledTools"]).iter().any(|v| v == n)
                    || obj(&e["toolNames"]).values().any(|v| v == n)
            })
            .count();
        let mut matches = tools
            .into_iter()
            .filter(|t| t.raw == n || t.source.config()["toolNames"][&t.raw] == n);
        if let Some(t) = matches.next() {
            if owners == 1
                && matches.next().is_none()
                && (scope.is_some() || sources.iter().all(|s| s.peer().is_some()))
            {
                return Ok(t);
            }
            let mut options = self
                .tools(scope)
                .into_iter()
                .filter(|r| r.raw == n || r.source.config()["toolNames"][&r.raw] == n)
                .filter_map(|r| r.tool["name"].as_str().map(str::to_owned))
                .collect::<Vec<_>>();
            options.sort();
            return Err(rpc_error(
                -32602,
                format!("Ambiguous tool name. Use {}", options.join(" or ")),
            ));
        }
        Err(rpc_error(-32602, "Unknown or disabled tool"))
    }
    fn publish(&self) {
        let error = self.config.lock().unwrap().is_none();
        let catalog = self.tools(None);
        let mut state = vec![];
        for s in self.sources(None) {
            let e = s.config();
            let st = s.state.read().unwrap();
            let tools=st.tools.iter().filter_map(|t|{let n=t["name"].as_str()?;Some(json!({"name":n,"public_name":catalog.iter().find(|x|x.source.name==s.name&&x.raw==n).map(|x|x.tool["name"].clone()).unwrap_or_else(||json!(alias(&s.name,n))),"enabled":config::allowed(&e,n)}))}).collect::<Vec<_>>();
            state.push(json!({"name":s.name,"status":st.status,"latency":st.latency,"checked":st.checked,"transport":if e["command"].is_string(){"stdio"}else if e["type"]=="sse"{"SSE"}else{"HTTP"},"oauth":e["auth"]=="oauth"||st.status=="Authentication required","tools":tools}));
        }
        let d = self.discovered.lock().unwrap();
        let candidates=d.0.iter().enumerate().map(|(i,v)|{let e=&v["entry"];let target=e["command"].as_str().map(str::to_owned).or_else(||url::Url::parse(e["url"].as_str()?).ok().map(|u|u.origin().ascii_serialization()));json!({"index":i,"name":v["name"],"source":v["source"],"target":target,"exists":state.iter().any(|s|s["name"]==v["name"])})}).collect::<Vec<_>>();
        let snap = json!({"error":if error{"Invalid config.json. Fix the file to reconnect."}else{""},"warnings":d.1,"servers":state,"candidates":candidates});
        let list = json!(catalog.into_iter().map(|r| r.tool).collect::<Vec<_>>());
        let mut prev = self.previous.lock().unwrap();
        let _ = ui_message(&snap);
        prev.0 = snap;
        if prev.1 != list {
            prev.1 = list;
            let _ = self.events.send((
                String::new(),
                notice("notifications/tools/list_changed", json!({})),
            ));
        }
    }
    async fn ready(self: &Arc<Self>) {
        self.sync();
        for s in self.sources(None) {
            if s.state.read().unwrap().status == "Connecting" {
                let _g = s.gate.lock().await;
            }
        }
    }
    async fn action(self: &Arc<Self>, a: V) -> Result<()> {
        let op = a["op"].as_str().unwrap_or("");
        if op == "discover" {
            let generation = self.discovery_id.fetch_add(1, Ordering::AcqRel) + 1;
            let hub = self.clone();
            tokio::spawn(async move {
                let found = if let Some(u) = a["url"].as_str() {
                    cards::discover(u).await
                } else {
                    tokio::task::spawn_blocking(move || config::discover_file(a["path"].as_str()))
                        .await
                        .map_err(anyhow::Error::from)
                };
                if !hub.stop.is_cancelled()
                    && hub.discovery_id.load(Ordering::Acquire) == generation
                {
                    match found {
                        Ok(found) => {
                            *hub.discovered.lock().unwrap() = found;
                            hub.publish();
                        }
                        Err(_) => {
                            let _ = ui_message(&json!({"notice":"Could not read server catalog."}));
                        }
                    }
                }
            });
            return Ok(());
        }
        let mut cfg = config::load(&self.dir)?;
        let name = a["name"].as_str().unwrap_or("");
        match op {
            "refresh" | "authorize" => {
                if op == "authorize" {
                    let e = &mut cfg["mcpServers"][name];
                    ensure!(
                        e["url"].is_string() && (e["auth"].is_null() || e["auth"] == "oauth"),
                        "Expected browser OAuth"
                    );
                    if e["auth"].is_null() {
                        e["auth"] = json!("oauth");
                        config::validate(name, e)?;
                        config::write_json(&self.dir.join("config.json"), &cfg)?;
                    }
                }
                self.sync();
                if let Some(s) = self.sources(Some(name)).pop() {
                    self.refresh(s, op == "authorize");
                }
                return Ok(());
            }
            "import" => {
                let d = self.discovered.lock().unwrap();
                let v =
                    d.0.get(a["index"].as_u64().context("Missing candidate")? as usize)
                        .context("Unknown candidate")?;
                let n = v["name"].as_str().unwrap();
                ensure!(
                    cfg["mcpServers"].get(n).is_none(),
                    "Server already registered"
                );
                cfg["mcpServers"][n] = v["entry"].clone();
            }
            "toggle" => {
                let n = a["tool"].as_str().context("Expected tool")?;
                let s = self.sources(Some(name)).pop().context("Unknown server")?;
                ensure!(
                    s.state.read().unwrap().tools.iter().any(|t| t["name"] == n),
                    "Unknown tool"
                );
                let e = cfg["mcpServers"].get_mut(name).context("Server removed")?;
                let mut disabled = arr(&e["disabledTools"]).to_vec();
                disabled.retain(|v| v != n);
                if a["enabled"] == true {
                    if let Some(l) = e.get_mut("enabledTools").and_then(V::as_array_mut)
                        && !l.iter().any(|v| v == n)
                    {
                        l.push(json!(n));
                    }
                } else {
                    disabled.push(json!(n));
                }
                e["disabledTools"] = json!(disabled);
            }
            _ => bail!("Unknown action"),
        }
        config::write_json(&self.dir.join("config.json"), &cfg)?;
        self.sync();
        Ok(())
    }
}
pub async fn run(dir: PathBuf) -> Result<()> {
    unsafe {
        libc::umask(0o077);
    }
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)?;
    let lock = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("broker.lock"))?;
    lock.try_lock().context("Another gateway is running")?;
    let path = dir.join("agent.sock");
    if path.exists() {
        fs::remove_file(&path)?;
    }
    let listener = UnixListener::bind(&path)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    if !dir.join("config.json").exists() {
        config::write_json(&dir.join("config.json"), &json!({"mcpServers":{}}))?;
    }
    let h = Arc::new(Hub {
        handles: Handles::open(&dir)?,
        dir,
        events: broadcast::channel(256).0,
        config: Default::default(),
        discovered: Default::default(),
        discovery_id: Default::default(),
        sources: Default::default(),
        previous: Default::default(),
        stop: CancellationToken::new(),
        http: Default::default(),
    });
    h.sync();
    let mut signals = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let (lines_tx, mut lines) = tokio::sync::mpsc::channel(32);
    std::thread::spawn(move || {
        use std::io::BufRead;
        for line in std::io::stdin()
            .lock()
            .lines()
            .map_while(std::result::Result::ok)
        {
            if lines_tx.blocking_send(line).is_err() {
                break;
            }
        }
    });
    let mut poll = tokio::time::interval(Duration::from_secs(1));
    let mut health = Instant::now();
    loop {
        tokio::select! {
            _=signals.recv()=>break,
            client=listener.accept()=>{let(socket,_)=client?;agent::socket(h.clone(),socket);}
            line=lines.recv()=>{
                let Some(line)=line else{break};
                if let Ok(action)=serde_json::from_str(&line) && h.action(action).await.is_err(){
                    let _=ui_message(&json!({"notice":"Could not apply change. Check config.json and refresh."}));
                }
            }
            _=poll.tick()=>{
                h.sync();
                if health.elapsed()>=Duration::from_secs(30){
                    for s in h.sources(None){h.refresh(s,false);}
                    health=Instant::now();
                }
            }
        }
    }
    h.stop.cancel();
    drop(listener);
    if path.exists() {
        fs::remove_file(path)?;
    }
    wire::wait_children().await;
    Ok(())
}
