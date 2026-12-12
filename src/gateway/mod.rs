mod clients;
mod config;
pub(crate) use config::{
    jsonc::parse as parse_settings, load as read_config, validate as validate_server, write_private,
};
mod desktop;
pub(crate) mod management;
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
use desktop::emit as ui_message;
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
    os::unix::fs::{DirBuilderExt, FileTypeExt, PermissionsExt},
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
pub(crate) const HEALTH_INTERVALS: [u64; 6] = [0, 5, 15, 60, 180, 1440];

fn health_minutes(config: Option<&V>) -> u64 {
    config
        .and_then(|v| v["healthCheckIntervalMinutes"].as_u64())
        .filter(|v| HEALTH_INTERVALS.contains(v))
        .unwrap_or(5)
}

struct HealthSchedule {
    minutes: u64,
    last: Instant,
}

impl HealthSchedule {
    fn due(&mut self, now: Instant, minutes: u64) -> bool {
        if minutes != self.minutes {
            self.minutes = minutes;
            self.last = now;
        }
        if minutes == 0 || now.duration_since(self.last) < Duration::from_secs(minutes * 60) {
            return false;
        }
        self.last = now;
        true
    }
}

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
            s.checked = Some(
                jiff::Timestamp::now()
                    .strftime("%Y-%m-%dT%H:%M:%SZ")
                    .to_string(),
            );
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
fn import_target(entry: &V) -> Option<String> {
    entry["command"].as_str().map(str::to_owned).or_else(|| {
        url::Url::parse(entry["url"].as_str()?)
            .ok()
            .map(|u| u.origin().ascii_serialization())
    })
}

fn review_target(entry: &V) -> Option<String> {
    if let Some(url) = entry["url"].as_str() {
        let mut target = url::Url::parse(url).ok()?;
        target.set_query(None);
        target.set_fragment(None);
        return Some(target.to_string());
    }
    import_target(entry)
}

struct Hub {
    dir: PathBuf,
    handles: Handles,
    sources: RwLock<Vec<SourceRef>>,
    config: Mutex<Option<V>>,
    discovered: Mutex<(Vec<V>, Vec<String>)>,
    switch_undo: Mutex<Option<clients::SwitchUndo>>,
    discovery_id: std::sync::atomic::AtomicU64,
    harness_connections: Mutex<HashMap<&'static str, String>>,
    previous: Mutex<(V, V)>,
    stop: CancellationToken,
    events: broadcast::Sender<(String, V)>,
    http: Mutex<Option<CancellationToken>>,
}
impl Hub {
    fn confirm_harness(&self, harness: &'static str) {
        let mut last = self.harness_connections.lock().unwrap();
        let time = jiff::Timestamp::now()
            .strftime("%Y-%m-%dT%H:%M:%SZ")
            .to_string();
        if last.get(harness) != Some(&time) {
            last.insert(harness, time);
            let _ = ui_message(&json!({"harnessConnections":*last}));
        }
    }
    fn report_harnesses(&self) -> std::io::Result<()> {
        let reports = clients::reports(&self.dir);
        let last = self.harness_connections.lock().unwrap();
        ui_message(&json!({"harnesses":reports,"harnessConnections":*last}))
    }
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
        let mut matches = tools
            .into_iter()
            .filter(|tool| tool.raw == n || tool.source.config()["toolNames"][&tool.raw] == n)
            .peekable();
        let first = matches
            .next()
            .ok_or_else(|| rpc_error(-32602, "Unknown or disabled tool"))?;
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
        if owners == 1
            && matches.peek().is_none()
            && (scope.is_some() || sources.iter().all(|s| s.peer().is_some()))
        {
            return Ok(first);
        }

        let mut options: Vec<_> = std::iter::once(first)
            .chain(matches)
            .filter_map(|tool| tool.tool["name"].as_str().map(str::to_owned))
            .collect();
        options.sort();
        Err(rpc_error(
            -32602,
            format!("Ambiguous tool name. Use {}", options.join(" or ")),
        ))
    }
    fn publish(&self) {
        // Serialize the snapshot with config changes so an older server list cannot follow a newer one.
        let cfg = self.config.lock().unwrap();
        let (error, minutes) = (cfg.is_none(), health_minutes(cfg.as_ref()));
        let catalog = self.tools(None);
        let mut state = vec![];
        for s in self.sources(None) {
            let e = s.config();
            let st = s.state.read().unwrap();
            let tools = st.tools.iter().filter_map(|definition| {
                let raw = definition["name"].as_str()?;
                let public = catalog.iter().find(|t| t.source.name == s.name && t.raw == raw)
                    .map(|t| t.tool["name"].clone()).unwrap_or_else(|| json!(alias(&s.name, raw)));
                Some(json!({"name":raw, "public_name":public, "enabled":config::allowed(&e, raw),
                    "description":definition["description"], "inputSchema":definition["inputSchema"],
                    "outputSchema":definition["outputSchema"]}))
            }).collect::<Vec<_>>();
            state.push(json!({"name":s.name,"enabled":e["enabled"] != false,"status":st.status,"latency":st.latency,"checked":st.checked,"transport":config::transport(&e),"oauth":e["auth"]=="oauth"||st.status=="Authentication required","tools":tools}));
        }
        let upstreams = cfg.as_ref().map(|c| obj(&c["mcpServers"]));
        let d = self.discovered.lock().unwrap();
        let candidates =
            d.0.iter()
                .enumerate()
                .filter(|(_,v)| !config::points_to_http_hub(&v["entry"],cfg.as_ref().and_then(|c|c["agentHttp"]["port"].as_u64())))
                .map(|(i, v)| {
                    let e = &v["entry"];
                    let target = import_target(e);
                    let name = v["name"].as_str().unwrap_or("");
                    let same_name = upstreams.and_then(|u|u.get(name));
                    let conflict = same_name.is_some_and(|registered|!config::accepts_import(registered,e));
                    let matches: Vec<_> = upstreams.into_iter().flat_map(|u|u.iter())
                        .filter(|(_,registered)| config::accepts_import(registered,e))
                        .map(|(k,_)|k).collect();
                    let reuse = if same_name.is_none() && matches.len()==1 {Some(matches[0])} else {None};
                    let ambiguous = same_name.is_none() && matches.len()>1;
                    let registered = same_name.is_some();
                    let different: std::collections::BTreeSet<_> = same_name.into_iter().flat_map(|old|
                        obj(old).keys().chain(obj(e).keys()).filter(|k| old.get(*k) != e.get(*k))).collect();
                    let mut suffix = 2;
                    let mut suggested = format!("{name}-{suffix}");
                    while upstreams.is_some_and(|map|map.contains_key(&suggested)) {
                        suffix += 1; suggested = format!("{name}-{suffix}");
                    }
                    json!({"index":i, "id":v["id"], "name":v["name"], "source":v["source"],
                "target":target,"file":v["path"],"registeredTarget":same_name.and_then(import_target),"differentFields":different,"suggestedName":suggested,"matches":matches,"exists":registered,"reuse":reuse,"conflict":conflict,"ambiguous":ambiguous,"canSwitch":v["client"].is_string()})
                })
                .collect::<Vec<_>>();
        let snap = json!({"healthCheckIntervalMinutes":minutes,"error":if error{"Invalid config.json. Fix the file to reconnect."}else{""},"warnings":d.1,"servers":state,"candidates":candidates});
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
        if op == "checkClients" {
            self.report_harnesses()?;
            return Ok(());
        }
        if op == "undoSwitch" {
            let mut last = self.switch_undo.lock().unwrap();
            let receipt = last
                .as_ref()
                .filter(|r| {
                    a["id"].as_str().and_then(|s| uuid::Uuid::parse_str(s).ok()) == Some(r.id)
                })
                .context("This switch is no longer available to undo.")?;
            receipt.restore()?;
            *last = None;
            ui_message(
                &json!({"switchUndo":null,"notice":"Direct connection restored. The server remains registered in MCP Hub. Reload the client to reconnect."}),
            )?;
            return Ok(());
        }
        if op == "testTool" {
            let hub = self.clone();
            tokio::spawn(async move {
                let id = &a["requestId"];
                let event = match agent::Session::test_tool(hub, &a).await {
                    Ok(value) => json!({"toolCall":id,"result":value}),
                    Err(error) => json!({"toolCall":id,"error":error}),
                };
                let _ = ui_message(&event);
            });
            return Ok(());
        }
        if op == "discover" {
            let request = a["requestId"].clone();
            let generation = self.discovery_id.fetch_add(1, Ordering::AcqRel) + 1;
            let hub = self.clone();
            tokio::spawn(async move {
                let found = if let Some(u) = a["url"].as_str() {
                    cards::discover(u).await
                } else {
                    tokio::task::spawn_blocking(move || {
                        config::discover_file(a["path"].as_str().map(std::path::Path::new))
                    })
                    .await
                    .map_err(anyhow::Error::from)
                    .and_then(|found| found)
                };
                if !hub.stop.is_cancelled()
                    && hub.discovery_id.load(Ordering::Acquire) == generation
                {
                    match found {
                        Ok(mut found) => {
                            for candidate in &mut found.0 {
                                candidate["id"] = json!(uuid::Uuid::new_v4().to_string());
                            }
                            *hub.discovered.lock().unwrap() = found;
                            hub.publish();
                            let _ = ui_message(&json!({"discoveryFinished":request}));
                        }
                        Err(_) => {
                            *hub.discovered.lock().unwrap() = Default::default();
                            hub.publish();
                            let _ = ui_message(
                                &json!({"discoveryFinished":request,"discoveryFailed":true}),
                            );
                        }
                    }
                }
            });
            return Ok(());
        }
        let previous = config::load(&self.dir)?;
        let mut cfg = previous.clone();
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
                        config::jsonc::save(&self.dir, Some(&previous), &cfg)?;
                    }
                }
                self.sync();
                if let Some(s) = self.sources(Some(name)).pop() {
                    self.refresh(s, op == "authorize");
                }
                return Ok(());
            }
            "addServer" => config::add_server(&mut cfg, name, &a["entry"])?,
            "installClient" => {
                let client = a["client"].as_str().context("Missing client")?;
                let (message, _) = clients::install(
                    &self.dir,
                    client,
                    &clients::path(client)?,
                    None,
                    a["registrationName"].as_str(),
                    || Ok(()),
                )?;
                ui_message(&json!({"notice":message}))?;
                return Ok(());
            }
            "import" | "importAndSwitch" | "previewImport" => {
                let candidate = {
                    let d = self.discovered.lock().unwrap();
                    if let Some(id) = a["id"].as_str() {
                        d.0.iter().find(|v| v["id"] == id)
                    } else if op == "import" {
                        a["index"].as_u64().and_then(|i| d.0.get(i as usize))
                    } else {
                        None
                    }
                    .cloned()
                    .context("The server list changed. Scan again.")?
                };
                let original_name = candidate["name"].as_str().context("Missing server name")?;
                if op == "previewImport" {
                    let registered = cfg["mcpServers"].get(original_name);
                    let mut preview = json!({"id":candidate["id"],"target":review_target(&candidate["entry"]),
                        "registeredTarget":registered.and_then(review_target)});
                    if candidate["client"].is_string() {
                        match clients::switch_registration(&self.dir, &candidate, &cfg) {
                            Ok(name) => preview["registrationName"] = json!(name),
                            Err(error) => preview["switchError"] = json!(error.to_string()),
                        }
                    }
                    ui_message(&json!({"importPreview":preview}))?;
                    return Ok(());
                }
                let rename = a
                    .get("destinationName")
                    .map(|v| {
                        v.as_str()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .context("Enter a server name")
                    })
                    .transpose()?;
                let name = rename.unwrap_or(original_name);
                ensure!(
                    rename.is_none() || a["reuse"].is_null(),
                    "Choose a new name or an existing registration"
                );
                ensure!(
                    rename.is_none() || !cfg["mcpServers"].as_object().unwrap().contains_key(name),
                    "Server name is already in use"
                );
                config::validate_upstream(name, &candidate["entry"], &cfg)?;
                let existing = cfg["mcpServers"].get(name);
                if op == "importAndSwitch" {
                    let client = candidate["client"]
                        .as_str()
                        .context("Choose a local client configuration")?;
                    let file = candidate["path"].as_str().context("Missing source file")?;
                    let result = clients::install(
                        &self.dir,
                        client,
                        file.as_ref(),
                        Some(&candidate),
                        a["registrationName"].as_str(),
                        || {
                            let mut latest = config::load(&self.dir)?;
                            config::validate_upstream(name, &candidate["entry"], &latest)?;
                            ensure!(
                                rename.is_none() || latest["mcpServers"].get(name).is_none(),
                                "Server name is already in use"
                            );
                            if let Some(reuse) = a["reuse"].as_str() {
                                ensure!(
                                    latest["mcpServers"].get(reuse).is_some_and(|e| {
                                        config::accepts_import(e, &candidate["entry"])
                                    }),
                                    "Client configuration changed. Try again."
                                );
                            } else if let Some(registered) = latest["mcpServers"].get(name) {
                                ensure!(
                                    config::accepts_import(registered, &candidate["entry"]),
                                    "A different server or tool policy is registered under this name"
                                );
                            } else {
                                let previous = latest.clone();
                                latest["mcpServers"][name] = candidate["entry"].clone();
                                config::jsonc::save(&self.dir, Some(&previous), &latest)?;
                            }
                            Ok(())
                        },
                    );
                    self.sync();
                    let (message, undo) = result?;
                    let descriptor = undo.as_ref().map(|r|json!({"id":r.id.to_string(),"client":client,"name":candidate["name"],"path":file,"backup":r.backup}));
                    *self.switch_undo.lock().unwrap() = undo;
                    self.discovered
                        .lock()
                        .unwrap()
                        .0
                        .retain(|v| v["id"] != candidate["id"]);
                    self.publish();
                    ui_message(&json!({"notice":message,"switchUndo":descriptor}))?;
                    return Ok(());
                }
                ensure!(existing.is_none(), "Server already registered");
                cfg["mcpServers"][name] = candidate["entry"].clone();
                config::jsonc::save(&self.dir, Some(&previous), &cfg)?;
                self.sync();
                ui_message(&json!({"importedAs":name}))?;
                return Ok(());
            }
            "setHealthInterval" => {
                let minutes = a["minutes"]
                    .as_u64()
                    .filter(|v| HEALTH_INTERVALS.contains(v))
                    .context("Unsupported health check interval")?;
                cfg["healthCheckIntervalMinutes"] = json!(minutes);
            }
            "setServerEnabled" => {
                let enabled = a["enabled"]
                    .as_bool()
                    .context("Expected boolean for enabled")?;
                let entry = cfg["mcpServers"].get_mut(name).context("Server removed")?;
                if enabled && entry["enabled"] == false {
                    entry
                        .as_object_mut()
                        .context("Expected server object")?
                        .shift_remove("enabled");
                } else if !enabled {
                    entry["enabled"] = json!(false);
                }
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
        config::jsonc::save(&self.dir, Some(&previous), &cfg)?;
        self.sync();
        Ok(())
    }
}
fn bind_socket(path: &std::path::Path) -> Result<UnixListener> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_socket() => fs::remove_file(path)?,
        Ok(_) => bail!("Unexpected file at {}", path.display()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    let listener = UnixListener::bind(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

pub async fn run(dir: PathBuf, daemon: bool) -> Result<()> {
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
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match lock.try_lock() {
            Ok(()) => break,
            Err(std::fs::TryLockError::WouldBlock) if Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
            Err(e) => return Err(e).context("Another gateway is running"),
        }
    }
    let path = dir.join("agent.sock");
    let control = management::listen(&dir)?;
    let (control_tx, mut calls) = tokio::sync::mpsc::channel(32);
    let listener = bind_socket(&path)?;
    if !dir.join("config.json").exists() {
        config::jsonc::save(&dir, None, &json!({"mcpServers":{}}))?;
    }
    let h = Arc::new(Hub {
        handles: Handles::open(&dir)?,
        dir,
        events: broadcast::channel(256).0,
        config: Default::default(),
        discovered: Default::default(),
        switch_undo: Default::default(),
        discovery_id: Default::default(),
        harness_connections: Default::default(),
        sources: Default::default(),
        previous: Default::default(),
        stop: CancellationToken::new(),
        http: Default::default(),
    });
    let desktop = desktop::listen(&h.dir, !daemon)?;
    h.sync();
    let mut signals = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let (desktop_tx, mut commands) = tokio::sync::mpsc::channel(32);
    let (lines_tx, mut lines) = tokio::sync::mpsc::channel(32);
    if !daemon {
        std::thread::spawn(move || {
            use std::io::BufRead;
            for line in std::io::stdin()
                .lock()
                .lines()
                .map_while(std::result::Result::ok)
            {
                if let Ok(action) = serde_json::from_str(&line)
                    && lines_tx.blocking_send(action).is_err()
                {
                    break;
                }
            }
        });
    }
    let mut poll = tokio::time::interval(Duration::from_secs(1));
    let mut health = HealthSchedule {
        minutes: health_minutes(h.config.lock().unwrap().as_ref()),
        last: Instant::now(),
    };
    loop {
        tokio::select! {
            _=signals.recv()=>break,
            client=control.accept()=>{let(socket,_)=client?;management::receive(socket,control_tx.clone(),h.stop.clone());}
            Some(call)=calls.recv()=>management::handle(&h,call).await,
            client=listener.accept()=>{let(socket,_)=client?;agent::socket(h.clone(),socket);}
            _=h.stop.cancelled()=>break,
            client=desktop.accept()=>{let(socket,_)=client?;let _=desktop::accept(socket,&h,desktop_tx.clone());}
            Some(action)=commands.recv()=>desktop::action(&h,action).await,
            line=lines.recv(), if !daemon => {
                let Some(action)=line else{break};
                desktop::action(&h,action).await;
            }
            _=poll.tick()=>{
                h.sync();
                let minutes = health_minutes(h.config.lock().unwrap().as_ref());
                if health.due(Instant::now(), minutes) {
                    for s in h.sources(None) {
                        if s.entry.read().unwrap()["enabled"] != false { h.refresh(s, false); }
                    }
                }
            }
        }
    }
    h.stop.cancel();
    drop(desktop);
    fs::remove_file(h.dir.join("desktop.sock"))?;
    drop(control);
    management::close(&h.dir)?;
    drop(listener);
    if path.exists() {
        fs::remove_file(path)?;
    }
    wire::wait_children().await;
    Ok(())
}

#[cfg(test)]
mod health_tests {
    use super::*;

    #[test]
    fn health_checks_follow_the_selected_period_without_catching_up_after_manual_mode() {
        assert_eq!(health_minutes(Some(&json!({"mcpServers":{}}))), 5);
        let start = Instant::now();
        let mut schedule = HealthSchedule {
            minutes: 0,
            last: start,
        };
        let mut now = start;
        for minutes in [5, 15, 60, 180, 1440] {
            assert!(!schedule.due(now, minutes));
            now += Duration::from_secs(minutes * 60 - 1);
            assert!(!schedule.due(now, minutes));
            now += Duration::from_secs(1);
            assert!(schedule.due(now, minutes));
            assert!(!schedule.due(now, minutes));
        }
        assert!(!schedule.due(now, 0));
        now += Duration::from_secs(2 * 86400);
        assert!(!schedule.due(now, 0));
        assert!(!schedule.due(now, 5));
        assert!(schedule.due(now + Duration::from_secs(300), 5));
    }
}
