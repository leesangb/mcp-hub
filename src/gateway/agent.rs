use super::*;
use reqwest::header::HeaderMap;
use tokio::{
    io::AsyncWriteExt,
    net::UnixStream,
    sync::{mpsc, oneshot},
};
pub(super) type Sink = mpsc::UnboundedSender<V>;
type Answer = oneshot::Sender<Rpc>;
struct Round {
    id: V,
    out: Sink,
    stop: CancellationToken,
    progress: V,
}
struct Forward<'a> {
    capabilities: &'a V,
    modern: bool,
    round: Round,
    headers: HeaderMap,
    public_name: V,
}
enum Incoming {
    Callback(V),
    Notification(V),
    Frame(V),
}
struct Continue {
    original: V,
    resume: oneshot::Sender<(V, Answer, Round)>,
}
pub(super) struct Session {
    pub hub: Arc<Hub>,
    pub scope: Option<String>,
    pub stop: CancellationToken,
    init: Mutex<V>,
    local_bridge: bool,
    level: Mutex<V>,
    private: AsyncMutex<HashMap<String, Arc<Peer>>>,
    responses: Mutex<HashMap<String, Answer>>,
    running: Mutex<HashMap<String, CancellationToken>>,
    turns: Mutex<HashMap<String, Continue>>,
    pub sink: Sink,
    pub unsolicited: broadcast::Sender<V>,
    watches: Mutex<HashMap<String, String>>,
    leases: AsyncMutex<HashMap<String, watches::Lease>>,
    jobs: Mutex<HashMap<String, Arc<Peer>>>,

    task_answers: Mutex<HashMap<String, V>>,
}
fn bad(s: &str) -> V {
    rpc_error(-32602, s)
}
fn apply_defaults(schema: &V, answer: &mut V) {
    if !answer.is_object() {
        return;
    }
    for (k, prop) in obj(&schema["properties"]) {
        if answer.get(k).is_none()
            && let Some(value) = prop.get("default")
        {
            answer[k] = value.clone();
        }
        if let Some(child) = answer.get_mut(k) {
            apply_defaults(prop, child);
        }
    }
    for branch in arr(&schema["oneOf"]).iter().chain(arr(&schema["anyOf"])) {
        apply_defaults(branch, answer);
    }
}
fn stamp(mut v: V) -> V {
    if v.get("resultType").is_none() {
        v["resultType"] = json!("complete");
    }
    v["_meta"][INFO] = identity();
    v
}
fn cache(mut v: V) -> V {
    v["ttlMs"] = json!(0);
    v["cacheScope"] = json!("private");
    v
}
fn rewrite(s: &str, v: &mut V, k: &str) {
    if let Some(u) = v[k].as_str() {
        v[k] = json!(uri(s, u));
    }
}
fn skill(s: &str, v: &mut V) {
    rewrite(s, v, "uri");
    if let Some(r) = v.get_mut("resources").and_then(V::as_array_mut) {
        for i in r {
            rewrite(s, i, "uri");
        }
    }
}
fn with_status(mut v: V, modern: bool) -> V {
    let Some(map) = v.as_object_mut() else {
        return v;
    };
    for (old, new) in if modern {
        [("ttl", "ttlMs"), ("pollInterval", "pollIntervalMs")]
    } else {
        [("ttlMs", "ttl"), ("pollIntervalMs", "pollInterval")]
    } {
        if let Some(t) = map.shift_remove(old) {
            map.insert(new.into(), t);
        }
    }
    v
}
fn harness_name(info: &V, local_bridge: bool) -> Option<&'static str> {
    match info["name"].as_str()?.trim().to_ascii_lowercase().as_str() {
        "codex" | "codex-mcp-client" | "openai-mcp (codex)" => Some("Codex"),
        "claude-code" | "claude code" => Some("Claude Code"),
        "claude-desktop" | "claude desktop" => Some("Claude Desktop"),
        // The hosted Claude connector also reports claude-ai over HTTP.
        "claude-ai" if local_bridge => Some("Claude Desktop"),
        "opencode" => Some("OpenCode"),
        "cursor" | "cursor-vscode" => Some("Cursor"),
        "vscode" | "visual studio code" | "visual studio code - insiders" => Some("VS Code"),
        "windsurf" | "windsurf-client" => Some("Windsurf"),
        _ => None,
    }
}
impl Session {
    pub fn new(h: Arc<Hub>, scope: Option<String>, sink: Sink) -> Arc<Self> {
        Self::with_transport(h, scope, sink, false)
    }
    fn with_transport(
        h: Arc<Hub>,
        scope: Option<String>,
        sink: Sink,
        local_bridge: bool,
    ) -> Arc<Self> {
        let s = Arc::new(Self {
            local_bridge,
            stop: h.stop.child_token(),
            hub: h,
            scope,
            sink,
            unsolicited: broadcast::channel(128).0,
            init: Default::default(),
            level: Default::default(),
            private: Default::default(),
            responses: Default::default(),
            running: Default::default(),
            turns: Default::default(),
            watches: Default::default(),
            jobs: Default::default(),
            leases: Default::default(),

            task_answers: Default::default(),
        });
        let mut rx = s.hub.events.subscribe();
        let weak = Arc::downgrade(&s);
        let stop = s.stop.clone();
        tokio::spawn(async move {
            loop {
                let (source, mut frame) = tokio::select! {
                    _=stop.cancelled()=>break,
                    event=rx.recv()=>match event{Ok(event)=>event,Err(broadcast::error::RecvError::Lagged(_))=>continue,_=>break},
                };
                let Some(s) = weak.upgrade() else { break };
                if s.scope
                    .as_ref()
                    .is_some_and(|n| !source.is_empty() && n != &source)
                    || s.init.lock().unwrap().is_null()
                {
                    continue;
                }
                if frame["method"] == "notifications/resources/updated" {
                    let key = uri(&source, frame["params"]["uri"].as_str().unwrap_or(""));
                    let Some(public) = s.watches.lock().unwrap().get(&key).cloned() else {
                        continue;
                    };
                    frame["params"]["uri"] = json!(public);
                }
                if matches!(
                    frame["method"].as_str(),
                    Some(
                        "notifications/tools/list_changed"
                            | "notifications/resources/list_changed"
                            | "notifications/prompts/list_changed"
                            | "notifications/resources/updated"
                    )
                ) {
                    s.push(frame);
                }
            }
        });
        s
    }
    fn push(&self, frame: V) {
        let _ = self.unsolicited.send(frame.clone());
        let _ = self.sink.send(frame);
    }
    pub fn handle(self: &Arc<Self>, f: V, out: Sink) {
        self.handle_request(f, out, None);
    }
    pub fn handle_request(self: &Arc<Self>, f: V, out: Sink, exchange: Option<CancellationToken>) {
        if f["jsonrpc"] != "2.0" || (!f["method"].is_null() && !f["method"].is_string()) {
            let _ = out.send(response(
                &f["id"],
                Err(rpc_error(-32600, "Invalid JSON-RPC message")),
            ));
            return;
        }
        if f["method"].is_null() {
            if let Some(cb) = self.responses.lock().unwrap().remove(&f["id"].to_string()) {
                let _ = cb.send(frame_result(f));
            }
            return;
        }
        let id = f["id"].clone();
        let m = f["method"].as_str().unwrap().to_owned();
        let p = f.get("params").cloned().unwrap_or_else(|| json!({}));
        if id.is_null() {
            if m == "notifications/initialized" {
                let init = self.init.lock().unwrap();
                if let Some(harness) = harness_name(&init["clientInfo"], self.local_bridge) {
                    self.hub.confirm_harness(harness);
                }
            } else if m == "notifications/cancelled" {
                if let Some(t) = self
                    .running
                    .lock()
                    .unwrap()
                    .get(&p["requestId"].to_string())
                {
                    t.cancel();
                }
            } else if m == "notifications/roots/list_changed" {
                let s = self.clone();
                tokio::spawn(async move {
                    for peer in s.private.lock().await.values() {
                        let _ = peer
                            .send(
                                notice("notifications/roots/list_changed", json!({})),
                                HeaderMap::new(),
                            )
                            .await;
                    }
                });
            }
            return;
        }
        let modern = p["_meta"].get(VERSION).is_some() || m == "server/discover";
        let harness = if modern {
            harness_name(&p["_meta"][CLIENT], self.local_bridge)
        } else if m != "initialize" {
            harness_name(&self.init.lock().unwrap()["clientInfo"], self.local_bridge)
        } else {
            None
        };
        let tracked = exchange.is_none();
        let token = exchange.unwrap_or_else(|| self.stop.child_token());
        if tracked {
            self.running
                .lock()
                .unwrap()
                .insert(id.to_string(), token.clone());
        }
        let s = self.clone();
        tokio::spawn(async move {
            let answer = s
                .dispatch(&m, p, &id, modern, &out, &token, None)
                .await
                .map(|v| if modern { stamp(v) } else { v });
            if tracked {
                s.running.lock().unwrap().remove(&id.to_string());
            }
            let confirmed = harness.filter(|_| answer.is_ok());
            if out.send(response(&id, answer)).is_ok()
                && let Some(harness) = confirmed
            {
                s.hub.confirm_harness(harness);
            }
        });
    }
    pub async fn release(&self) {
        let leases = std::mem::take(&mut *self.leases.lock().await);
        for (_, lease) in leases {
            lease.release().await;
        }
    }
    fn online(&self) -> Vec<(SourceRef, Arc<Peer>)> {
        self.hub
            .sources(self.scope.as_deref())
            .into_iter()
            .filter_map(|s| Some((s.clone(), s.peer()?)))
            .collect()
    }
    fn caps(&self, modern: bool) -> V {
        let mut v = json!({"tools":{"listChanged":true},"resources":{"listChanged":true,"subscribe":true},"prompts":{"listChanged":true},"completions":{},"logging":{}});
        let mut directory = true;
        for (_, p) in self.online() {
            let c = p.capabilities();
            for (k, a) in obj(&c["extensions"]) {
                match k.as_str() {
                    SKILLS => {
                        directory &= a["directoryRead"] == true;
                        v["extensions"][k] = json!({"directoryRead":directory});
                    }
                    EVENTS if modern => {
                        let changed =
                            v["extensions"][k]["listChanged"] == true || a["listChanged"] == true;
                        v["extensions"][k] = json!({"listChanged":changed});
                    }
                    UI => v["extensions"][k] = a.clone(),
                    _ => {}
                }
            }
            if c["tasks"].is_object() || c["extensions"][TASK].is_object() {
                if modern {
                    v["extensions"][TASK] = json!({});
                } else {
                    v["tasks"] = json!({"list":{},"cancel":{},"requests":{"tools":{"call":{}}}});
                }
            }
        }
        if modern {
            v["subscriptions"] = json!({"listen":true});
        }
        v
    }
    async fn collection(
        &self,
        m: &str,
        key: &str,
        cap: &str,
        p: &V,
    ) -> std::result::Result<Vec<(SourceRef, V)>, V> {
        let mut out = vec![];
        for (s, peer) in self.online() {
            let caps = peer.capabilities();
            if caps.get(cap).is_some() || caps["extensions"].get(cap).is_some() {
                for item in pages(&peer, m, key, p.clone()).await? {
                    out.push((s.clone(), item));
                }
            }
        }
        Ok(out)
    }
    async fn prompt(&self, n: &str) -> std::result::Result<(SourceRef, String), V> {
        let mut found = vec![];
        for (s, t) in self
            .collection("prompts/list", "prompts", "prompts", &json!({}))
            .await?
        {
            if let Some(k) = t["name"].as_str() {
                if alias(&s.name, k) == n {
                    return Ok((s, k.into()));
                }
                if k == n {
                    found.push((s, k.into()));
                }
            }
        }
        if found.len() == 1 {
            Ok(found.pop().unwrap())
        } else {
            Err(bad("Unknown prompt"))
        }
    }
    fn resource(&self, u: &str) -> std::result::Result<(SourceRef, String), V> {
        let mut matches = vec![];
        for (s, p) in self.online() {
            if let Some(raw) = original_uri(&s.name, u) {
                return Ok((s, raw.into()));
            }
            if p.capabilities()["resources"].is_object() {
                matches.push(s)
            }
        }
        if matches.len() == 1 && !u.starts_with("mcp-hub://") {
            Ok((matches.pop().unwrap(), u.into()))
        } else {
            Err(bad("Unknown resource"))
        }
    }
    pub(super) async fn event_types(
        &self,
        p: &V,
    ) -> std::result::Result<Vec<(SourceRef, V, String)>, V> {
        let all = self.collection("events/list", "events", EVENTS, p).await?;
        let mut out = vec![];
        for (s, e) in &all {
            let Some(raw) = e["name"].as_str() else {
                continue;
            };
            if mirrored(&e["inputSchema"], &V::Null).is_err() {
                continue;
            }
            let mut e = e.clone();
            let public = if all.iter().filter(|(_, e)| e["name"] == raw).count() > 1 {
                if let Some(d) = e.get_mut("delivery").and_then(V::as_array_mut) {
                    d.retain(|v| v != "webhook");
                }
                alias(&s.name, raw)
            } else {
                raw.into()
            };
            if !arr(&e["delivery"]).is_empty() {
                e["name"] = json!(public);
                out.push((s.clone(), e, raw.into()));
            }
        }
        Ok(out)
    }
    async fn ask(&self, out: &Sink, mut f: V, t: &CancellationToken) -> Rpc {
        let id = json!(uuid::Uuid::new_v4().to_string());
        f["id"] = id.clone();
        f["jsonrpc"] = json!("2.0");
        let (tx, rx) = oneshot::channel();
        self.responses.lock().unwrap().insert(id.to_string(), tx);
        let _ = out.send(f);
        let ret = tokio::select! {_=t.cancelled()=>Err(bad("Cancelled")),v=rx=>v.unwrap_or_else(|_|Err(bad("Agent disconnected")))};
        self.responses.lock().unwrap().remove(&id.to_string());
        ret
    }
    pub(super) async fn test_tool(hub: Arc<Hub>, command: &V) -> Rpc {
        let server = command["name"]
            .as_str()
            .ok_or_else(|| bad("Missing server"))?;
        let raw = command["tool"]
            .as_str()
            .ok_or_else(|| bad("Missing tool"))?;
        if !command["arguments"].is_object() {
            return Err(bad("Arguments must be a JSON object"));
        }
        hub.sync();
        let tool = hub
            .tools(Some(server))
            .into_iter()
            .find(|t| t.raw == raw)
            .ok_or_else(|| bad("Tool is unavailable or disabled"))?;
        let params = json!({"name":tool.tool["name"],"arguments":command["arguments"],
            "_meta":{VERSION:CURRENT,CAPS:{}}});
        let (out, _) = mpsc::unbounded_channel();
        let session = Self::new(hub, Some(server.to_owned()), out.clone());
        let result = session
            .dispatch(
                "tools/call",
                params,
                &command["requestId"],
                true,
                &out,
                &session.stop,
                Some(tool),
            )
            .await;
        session.stop.cancel();
        session.release().await;
        result
    }
    async fn dispatch(
        self: &Arc<Self>,
        m: &str,
        mut p: V,
        id: &V,
        modern: bool,
        out: &Sink,
        t: &CancellationToken,
        selected_tool: Option<Tool>,
    ) -> Rpc {
        self.hub.ready().await;
        if let Some(v) = p["_meta"][VERSION].as_str()
            && v != CURRENT
        {
            let mut e = rpc_error(-32022, "Unsupported protocol version");
            e["data"] = json!({"supported":[CURRENT],"requested":v});
            return Err(e);
        }
        if modern && m != "server/discover" && p["_meta"][VERSION].is_null() {
            return Err(bad("Missing protocol version"));
        }
        if modern
            && matches!(
                m,
                "initialize"
                    | "ping"
                    | "logging/setLevel"
                    | "resources/subscribe"
                    | "resources/unsubscribe"
                    | "tasks/list"
                    | "tasks/result"
            )
        {
            return Err(rpc_error(-32601, "Unknown method"));
        }
        if modern && !p["_meta"][CAPS].is_object() {
            return Err(bad("Missing client capabilities"));
        }
        if !p.is_object() {
            return Err(bad("Expected request parameters"));
        }
        match m {
            "initialize" | "server/discover" => {
                let mut info = json!({"capabilities":self.caps(modern),"serverInfo":identity()});
                let guidance = self
                    .online()
                    .into_iter()
                    .filter_map(|(s, p)| {
                        Some(format!(
                            "{}\n{}",
                            s.name,
                            p.info.lock().unwrap()["instructions"].as_str()?
                        ))
                    })
                    .collect::<Vec<_>>()
                    .join("\n\n");
                if !guidance.is_empty() {
                    info["instructions"] = json!(guidance);
                }
                if modern {
                    info["supportedVersions"] = json!([CURRENT]);
                    return Ok(cache(info));
                }
                let v = p["protocolVersion"].as_str().unwrap_or("");
                info["protocolVersion"] = json!(if VERSIONS[1..].contains(&v) {
                    v
                } else {
                    "2025-11-25"
                });
                *self.init.lock().unwrap() = p;
                return Ok(info);
            }
            "ping" => return Ok(json!({})),
            "logging/setLevel" => {
                *self.level.lock().unwrap() = p["level"].clone();
                return Ok(json!({}));
            }
            "tools/list" => {
                return Ok(cache(
                    json!({"tools":self.hub.tools(self.scope.as_deref()).into_iter().map(|t|{let mut tool=t.tool;if !modern && tool["outputSchema"].is_object()&&tool["outputSchema"]["type"]!="object"{tool["outputSchema"]=legacy_output_schema(&tool["outputSchema"]);}tool}).collect::<Vec<_>>()}),
                ));
            }
            "subscriptions/listen" => return self.listen(&p, id, out, t).await,
            "events/list" => {
                return Ok(cache(
                    json!({"events":self.event_types(&p).await?.into_iter().map(|(_,e,_)|e).collect::<Vec<_>>()}),
                ));
            }
            "tasks/list" => {
                let mut tasks = vec![];
                for (s, peer) in self.online() {
                    if !peer.capabilities()["tasks"]["list"].is_object() {
                        continue;
                    }
                    for mut v in pages(&peer, m, "tasks", p.clone()).await? {
                        v["taskId"] = json!(self.hub.handles.seal(&s.fingerprint, &v["taskId"]));
                        tasks.push(v);
                    }
                }
                return Ok(json!({"tasks":tasks}));
            }
            "prompts/list" | "resources/list" | "resources/templates/list" | "skills/list" => {
                let (key, cap) = match m {
                    "prompts/list" => ("prompts", "prompts"),
                    "resources/list" => ("resources", "resources"),
                    "skills/list" => ("skills", SKILLS),
                    _ => ("resourceTemplates", "resources"),
                };
                let mut list = vec![];
                for (s, mut item) in self.collection(m, key, cap, &p).await? {
                    match m {
                        "prompts/list" => {
                            item["name"] =
                                json!(alias(&s.name, item["name"].as_str().unwrap_or("")))
                        }
                        "skills/list" => skill(&s.name, &mut item),
                        "resources/list" => rewrite(&s.name, &mut item, "uri"),
                        _ => rewrite(&s.name, &mut item, "uriTemplate"),
                    };
                    list.push(item);
                }
                return Ok(cache(json!({key:list})));
            }
            _ => {}
        }
        let original = p.clone();
        let caps = if modern {
            p["_meta"][CAPS].clone()
        } else {
            self.init.lock().unwrap()["capabilities"].clone()
        };
        let mut nonobject_schema = false;
        let mut task_support = None;
        let mut headers = HeaderMap::new();
        let s = match m {
            "tools/call" => {
                let r = match selected_tool {
                    Some(tool) => tool,
                    None => self
                        .hub
                        .lookup(p["name"].as_str().unwrap_or(""), self.scope.as_deref())?,
                };
                task_support = r.tool["execution"]["taskSupport"]
                    .as_str()
                    .map(str::to_owned);
                nonobject_schema = r.tool["outputSchema"].is_object()
                    && r.tool["outputSchema"]["type"] != "object";
                p["name"] = json!(r.raw);
                headers = mirrored(&r.tool["inputSchema"], &p["arguments"])
                    .map_err(|e| bad(&e.to_string()))?;
                r.source
            }
            "prompts/get" => {
                let (s, n) = self.prompt(p["name"].as_str().unwrap_or("")).await?;
                p["name"] = json!(n);
                s
            }
            "completion/complete" => {
                let r = &mut p["ref"];
                if r["type"] == "ref/prompt" {
                    let (s, n) = self.prompt(r["name"].as_str().unwrap_or("")).await?;
                    r["name"] = json!(n);
                    s
                } else {
                    let (s, u) = self.resource(r["uri"].as_str().unwrap_or(""))?;
                    r["uri"] = json!(u);
                    s
                }
            }
            "resources/read"
            | "skills/get"
            | "resources/directory/read"
            | "resources/subscribe"
            | "resources/unsubscribe" => {
                let public = p["uri"]
                    .as_str()
                    .ok_or_else(|| bad("Expected resource URI"))?;
                let (s, u) = self.resource(public)?;
                if m == "resources/subscribe" {
                    self.watches
                        .lock()
                        .unwrap()
                        .insert(uri(&s.name, &u), public.to_owned());
                }
                if m == "resources/unsubscribe" {
                    self.watches.lock().unwrap().remove(&uri(&s.name, &u));
                }
                p["uri"] = json!(u);
                s
            }
            "tasks/get" | "tasks/update" | "tasks/cancel" | "tasks/result" => {
                return self.task(m, p, modern, out, t).await;
            }
            "events/poll" | "events/subscribe" | "events/unsubscribe" | "events/stream" => {
                let (s, event, raw) = self
                    .event_types(&p)
                    .await?
                    .into_iter()
                    .find(|(_, e, _)| e["name"] == p["name"])
                    .ok_or_else(|| rpc_error(-32023, "Unknown event type"))?;
                let delivery = match m {
                    "events/poll" => "poll",
                    "events/stream" => "push",
                    _ => "webhook",
                };
                if !arr(&event["delivery"]).iter().any(|x| x == delivery) {
                    return Err(bad("Unsupported delivery mode"));
                }
                headers = mirrored(&event["inputSchema"], &p["arguments"])
                    .map_err(|e| bad(&e.to_string()))?;
                p["name"] = json!(raw);
                s
            }
            _ => return Err(rpc_error(-32601, "Unknown method")),
        };
        let public_name = &original["name"];
        let peer = s.peer().ok_or_else(|| bad("Disconnected"))?;
        if modern
            && !peer.modern()
            && task_support.as_deref() == Some("required")
            && caps["extensions"][TASK].is_null()
        {
            let mut e = rpc_error(-32021, "Client must declare Tasks");
            e["data"] = json!({"requiredCapabilities":{"extensions":{TASK:{}}}});
            return Err(e);
        }
        let legacy_job = matches!(task_support.as_deref(), Some("optional" | "required"))
            && m == "tools/call"
            && modern
            && peer.capabilities()["tasks"]["requests"]["tools"]["call"].is_object()
            && caps["extensions"][TASK].is_object();
        if legacy_job {
            p["task"] = json!({});
        }
        if peer.modern() {
            p["_meta"][CAPS] = s.caps(if caps.is_object() {
                caps.clone()
            } else {
                json!({})
            });
            if !modern && original["task"].is_object() {
                p["_meta"][CAPS]["extensions"][TASK] = json!({});
                p.as_object_mut().unwrap().shift_remove("task");
            }
        }
        let mut r = self
            .invoke(
                s.clone(),
                m,
                p.clone(),
                Forward {
                    capabilities: &caps,
                    modern,
                    round: Round {
                        id: id.clone(),
                        out: out.clone(),
                        stop: t.clone(),
                        progress: p["_meta"]["progressToken"].clone(),
                    },
                    headers,
                    public_name: public_name.clone(),
                },
            )
            .await?;
        if let Some(value) = r.get("structuredContent").cloned() {
            if !value.is_object() && !arr(&r["content"]).iter().any(|b| b["type"] == "text") {
                let mut content = arr(&r["content"]).to_vec();
                content.push(json!({"type":"text","text":value.to_string()}));
                r["content"] = json!(content);
            }
            if !modern && (nonobject_schema || !value.is_object()) {
                r["structuredContent"] = json!({"result":value});
            }
        }
        if r["resultType"] == "input_required" {
            return Ok(r);
        }
        if let Some(task) = r.get_mut("task") {
            if let Some(raw) = task.get("taskId").cloned() {
                let handle = self.hub.handles.seal(&s.fingerprint, &raw);
                task["taskId"] = json!(handle);
                if modern {
                    r = with_status(task.clone(), true);
                    r["resultType"] = json!("task");
                }
            }
        } else if r["resultType"] == "task" {
            let handle = self.hub.handles.seal(&s.fingerprint, &r["taskId"]);
            r["taskId"] = json!(handle);
            if !modern {
                r = json!({"task":with_status(r,false)});
            }
        }
        if let Some(c) = r.get_mut("content").and_then(V::as_array_mut) {
            for v in c {
                wrapped_block(&s.name, v);
            }
        }
        if let Some(msgs) = r.get_mut("messages").and_then(V::as_array_mut) {
            for v in msgs {
                wrapped_block(&s.name, &mut v["content"]);
            }
        }
        if let Some(contents) = r.get_mut("contents").and_then(V::as_array_mut) {
            for v in contents {
                if original["uri"] != p["uri"] || v["uri"] != p["uri"] {
                    rewrite(&s.name, v, "uri");
                }
            }
        }
        if let Some(v) = r.get_mut("skill") {
            skill(&s.name, v);
        }
        if let Some(items) = r.get_mut("resources").and_then(V::as_array_mut) {
            for v in items {
                rewrite(&s.name, v, "uri");
            }
        }
        if let Some(items) = r.get_mut("events").and_then(V::as_array_mut) {
            for v in items {
                v["name"] = public_name.clone();
            }
        }
        if m == "events/stream" {
            r["_meta"][SUB] = id.clone();
        }
        Ok(
            if matches!(
                m,
                "resources/read" | "skills/get" | "resources/directory/read"
            ) {
                cache(r)
            } else {
                r
            },
        )
    }
    async fn invoke(
        self: &Arc<Self>,
        s: SourceRef,
        m: &str,
        mut p: V,
        forward: Forward<'_>,
    ) -> Rpc {
        let Forward {
            capabilities: caps,
            modern,
            mut round,
            headers,
            public_name,
        } = forward;
        let shared = s.peer().ok_or_else(|| bad("Disconnected"))?;
        let mut signature = p.clone();
        for k in ["_meta", "requestState", "inputResponses"] {
            signature.as_object_mut().unwrap().shift_remove(k);
        }
        let signature = json!([s.fingerprint, m, signature]);
        if !shared.modern()
            && let Some(token) = p["requestState"].as_str()
        {
            let (tx, rx) = oneshot::channel();
            {
                let mut turns = self.turns.lock().unwrap();
                if !turns.get(token).is_some_and(|turn| {
                    turn.original == signature && p["inputResponses"]["answer"].is_object()
                }) {
                    return Err(bad("Invalid or expired input continuation"));
                }
                let turn = turns.remove(token).unwrap();
                turn.resume
                    .send((p["inputResponses"]["answer"].clone(), tx, round))
                    .map_err(|_| bad("Expired input continuation"))?;
            }
            return rx.await.unwrap_or_else(|_| Err(bad("Continuation ended")));
        }
        let level = self.level.lock().unwrap().clone();
        let interactive = ["elicitation", "roots", "sampling"]
            .iter()
            .any(|k| caps[k].is_object())
            || level.is_string();
        let isolated_job =
            modern && !shared.modern() && m == "tools/call" && p["task"].is_object() && interactive;
        let peer = if interactive
            && (!shared.modern() || !modern)
            && matches!(
                m,
                "tools/call"
                    | "prompts/get"
                    | "resources/read"
                    | "resources/subscribe"
                    | "resources/unsubscribe"
            ) {
            let key = json!([s.fingerprint, caps, level]).to_string();
            let mut map = self.private.lock().await;
            if let Some(p) = map
                .get(&key)
                .filter(|p| !isolated_job && !p.stopped.is_cancelled())
            {
                p.clone()
            } else {
                let mut caps = s.caps(caps.clone());
                if modern && caps["extensions"][TASK].is_object() {
                    for (k, m) in [("elicitation", "create"), ("sampling", "createMessage")] {
                        if caps[k].is_object() {
                            caps["tasks"]["requests"][k][m] = json!({});
                        }
                    }
                }
                let auth = s.auth(&self.hub).map_err(|e| bad(&e.to_string()))?;
                let peer = match Peer::open(&s.config(), caps, true, auth, s.stop.clone()).await {
                    Ok(p) => p,
                    Err(_) if shared.modern() => shared.clone(),
                    Err(e) => return Err(bad(&e.to_string())),
                };
                if !isolated_job && !Arc::ptr_eq(&peer, &shared) {
                    let mut events = peer.events.subscribe();
                    let weak = Arc::downgrade(self);
                    let source = s.name.clone();
                    let stop = peer.stopped.clone();
                    tokio::spawn(async move {
                        loop {
                            tokio::select! {_=stop.cancelled()=>break,msg=events.recv()=>if let Ok(mut f)=msg&&f["method"]=="notifications/resources/updated"{let Some(s)=weak.upgrade() else{break};let key=uri(&source,f["params"]["uri"].as_str().unwrap_or(""));if let Some(public)=s.watches.lock().unwrap().get(&key){f["params"]["uri"]=json!(public);s.push(f);}}}
                        }
                    });
                    let stop = self.stop.clone();
                    let token = peer.stopped.clone();
                    tokio::spawn(async move {
                        tokio::select! {_=stop.cancelled()=>token.cancel(),_=token.cancelled()=>{}}
                    });
                }
                if !peer.modern() && level.is_string() && peer.capabilities()["logging"].is_object()
                {
                    peer.simple(
                        "logging/setLevel",
                        json!({"level":level}),
                        Duration::from_secs(5),
                    )
                    .await?;
                }
                if !isolated_job {
                    map.insert(key, peer.clone());
                }
                peer
            }
        } else {
            shared.clone()
        };
        if matches!(m, "resources/subscribe" | "resources/unsubscribe") {
            let raw = p["uri"]
                .as_str()
                .ok_or_else(|| bad("Expected resource URI"))?;
            let key = uri(&s.name, raw);
            let mut leases = self.leases.lock().await;
            if m == "resources/subscribe" && !leases.contains_key(&key) {
                let lease =
                    watches::Lease::acquire(&s, &peer, raw, !Arc::ptr_eq(&peer, &shared)).await?;
                leases.insert(key, lease);
            } else if m == "resources/unsubscribe"
                && let Some(lease) = leases.remove(&key)
            {
                lease.release().await;
            }
            return Ok(json!({}));
        }
        if !peer.modern()
            && let Some(meta) = p.get_mut("_meta").and_then(V::as_object_mut)
        {
            for k in [CAPS, VERSION, CLIENT] {
                meta.shift_remove(k);
            }
        }
        let private = !Arc::ptr_eq(&peer, &shared);
        let (tx, rx) = oneshot::channel();
        let mut answer = Some(tx);
        let sself = self.clone();
        let m = m.to_owned();
        let defaults = caps["elicitation"]["form"]["applyDefaults"] == true;
        tokio::spawn(async move {
            let job:Rpc=async{
                let _permit=if private{Some(peer.exclusive.acquire().await.map_err(|_|bad("Disconnected"))?)}else{None};
                if m=="tools/call"{
                    sself.hub.sync();
                    let current=sself.hub.lookup(public_name.as_str().unwrap_or(""),sself.scope.as_deref())?;
                    if !Arc::ptr_eq(&current.source,&s)||current.raw!=p["name"].as_str().unwrap_or(""){return Err(bad("Unknown or disabled tool"));}
                }
                let(tx,mut callbacks)=mpsc::unbounded_channel();
                if private{*peer.callback.lock().unwrap()=Some(tx);}
                let mut events=peer.events.subscribe();
                let deadline=tokio::time::sleep(Duration::from_secs_f64(s.config()["tool_timeout_sec"].as_f64().unwrap_or(60.0)));
                tokio::pin!(deadline);
                loop{
                    let mut call=peer.call(&m,p.clone(),headers.clone());
                    let result=loop{
                        let incoming=tokio::select!{
                            biased;
                            _=round.stop.cancelled()=>{
                                let _=peer.send(notice("notifications/cancelled",json!({"requestId":call.id})),HeaderMap::new()).await;
                                return Err(bad("Cancelled"));
                            }
                            _=peer.stopped.cancelled()=>return Err(bad("Upstream disconnected")),
                            _=&mut deadline, if m!="events/stream"=>return Err(rpc_error(-32000,"Request timed out")),
                            callback=callbacks.recv(), if private=>Incoming::Callback(callback.ok_or_else(||bad("Callback channel closed"))?),
                            event=events.recv(), if private=>match event{Ok(frame)=>Incoming::Notification(frame),Err(broadcast::error::RecvError::Lagged(_))=>continue,_=>return Err(bad("Disconnected"))},
                            frame=call.rx.recv()=>Incoming::Frame(frame.ok_or_else(||bad("Disconnected"))?),
                        };
                        match incoming{
                            Incoming::Notification(frame)=>{
                                if matches!(frame["method"].as_str(),Some("notifications/message"|"notifications/elicitation/complete")){let _=round.out.send(frame);}
                            }
                            Incoming::Frame(mut frame)=>{
                                if frame["method"].is_null(){break frame_result(frame)?;}
                                if frame["method"]=="notifications/progress"{frame["params"]["progressToken"]=round.progress.clone();}
                                else if frame["method"].as_str().is_some_and(|m|m.starts_with("notifications/events/")){
                                    frame["params"]["_meta"][SUB]=round.id.clone();
                                    if frame["params"].get("name").is_some(){frame["params"]["name"]=public_name.clone();}
                                }
                                let _=round.out.send(frame);
                            }
                            Incoming::Callback(frame)=>{
                                let mut req=json!({"method":frame["method"],"params":frame["params"]});
                                let augmented=req["params"].as_object_mut().and_then(|p|p.shift_remove("task")).is_some();
                                let mut result=if frame["method"]=="tasks/result"{
                                    sself.task_answers.lock().unwrap().remove(frame["params"]["taskId"].as_str().unwrap_or("")).ok_or_else(||bad("Unknown task"))
                                }else if modern{
                                    let state=uuid::Uuid::new_v4().to_string();let(tx,rx)=oneshot::channel();
                                    sself.turns.lock().unwrap().insert(state.clone(),Continue{original:signature.clone(),resume:tx});
                                    let _=answer.take().unwrap().send(Ok(json!({"resultType":"input_required","inputRequests":{"answer":req},"requestState":state})));
                                    let next=tokio::select!{r=rx=>r.ok(),_=sself.stop.cancelled()=>None,_=&mut deadline=>None};
                                    sself.turns.lock().unwrap().remove(&state);
                                    let(value,reply,context)=next.ok_or_else(||bad("Input expired"))?;answer=Some(reply);round=context;Ok(value)
                                }else{sself.ask(&round.out,req,&round.stop).await};
                                if defaults&&frame["method"]=="elicitation/create"&&let Ok(v)=&mut result&&v["action"]=="accept"&&let Some(content)=v.get_mut("content"){apply_defaults(&frame["params"]["requestedSchema"],content);}
                                if augmented{result=result.map(|value|{let id=uuid::Uuid::new_v4().to_string();sself.task_answers.lock().unwrap().insert(id.clone(),value);let now=jiff::Timestamp::now().to_string();json!({"task":{"taskId":id,"status":"completed","createdAt":now,"lastUpdatedAt":now,"ttl":null}})});}
                                peer.send(response(&frame["id"],result),HeaderMap::new()).await.map_err(|e|bad(&e.to_string()))?;
                            }
                        }
                    };
                    if !modern&&result["resultType"]=="input_required"{
                        let mut inputs=json!({});for(k,req)in obj(&result["inputRequests"]){inputs[k]=sself.ask(&round.out,req.clone(),&round.stop).await?;}
                        p["inputResponses"]=inputs;if let Some(state)=result.get("requestState"){p["requestState"]=state.clone();}else{p.as_object_mut().unwrap().shift_remove("requestState");}continue;
                    }
                    if let Some(raw)=result["task"]["taskId"].as_str().filter(|_|private){
                        if isolated_job{
                            let binding=json!({"native":raw,"connection":uuid::Uuid::new_v4().to_string()});
                            let handle=sself.hub.handles.seal(&s.fingerprint,&binding);
                            let job=jobs::Job::new(peer.clone(),&result["task"],callbacks);
                            s.jobs.lock().unwrap().insert(handle,job);
                            let mut result=result;result["task"]["taskId"]=binding;return Ok(result);
                        }else{
                            let handle=sself.hub.handles.seal(&s.fingerprint,&json!(raw));
                            sself.jobs.lock().unwrap().insert(handle,peer.clone());
                        }
                    }
                    return Ok(result)
                }
            }.await;
            if let Some(tx) = answer {
                let _ = tx.send(job);
            }
        });
        rx.await.unwrap_or_else(|_| Err(bad("Upstream closed")))
    }
    async fn task(
        &self,
        m: &str,
        mut p: V,
        modern: bool,
        out: &Sink,
        t: &CancellationToken,
    ) -> Rpc {
        if modern && !p["_meta"][CAPS]["extensions"][TASK].is_object() {
            let mut e = rpc_error(-32021, "Client must declare Tasks");
            e["data"] = json!({"requiredCapabilities":{"extensions":{TASK:{}}}});
            return Err(e);
        }
        let handle = p["taskId"]
            .as_str()
            .ok_or_else(|| bad("Unknown task"))?
            .to_owned();
        let (owner, raw) = self
            .hub
            .handles
            .decode(&handle)
            .ok_or_else(|| bad("Unknown task"))?;
        let (s, shared) = self
            .online()
            .into_iter()
            .find(|(s, _)| s.fingerprint == owner)
            .ok_or_else(|| bad("Unknown task"))?;
        let retained = if raw.is_object() {
            let jobs = s.jobs.lock().unwrap();
            Some(
                jobs.get(&handle)
                    .filter(|j| !j.expired())
                    .cloned()
                    .ok_or_else(|| bad("Expired task connection"))?,
            )
        } else {
            None
        };
        if let Some(job) = &retained
            && let Some(snapshot) = job.snapshot.lock().unwrap().clone()
        {
            return Ok(if m == "tasks/get" {
                snapshot
            } else {
                json!({})
            });
        }
        let raw = raw.get("native").unwrap_or(&raw).clone();
        let peer = self
            .jobs
            .lock()
            .unwrap()
            .get(&handle)
            .cloned()
            .or_else(|| retained.as_ref().map(|j| j.peer.clone()))
            .unwrap_or(shared);
        p["taskId"] = raw.clone();
        let args = json!({"taskId":raw});
        let limit = Duration::from_secs(60);
        if modern && !peer.modern() && m == "tasks/update" {
            if let Some(job) = retained {
                return job.update(&p["inputResponses"]).await;
            }
            return Ok(json!({}));
        }
        let _guard = if !modern && peer.modern() && m == "tasks/result" {
            {
                let gate = {
                    let mut gates = s.task_gates.lock().unwrap();
                    gates.retain(|_, v| v.strong_count() > 0);
                    let gate = gates
                        .get(&handle)
                        .and_then(std::sync::Weak::upgrade)
                        .unwrap_or_default();
                    gates.insert(handle.clone(), Arc::downgrade(&gate));
                    gate
                };
                Some(gate.lock_owned().await)
            }
        } else {
            None
        };
        let method = if !modern && peer.modern() && matches!(m, "tasks/result" | "tasks/cancel") {
            "tasks/get"
        } else {
            m
        };
        if method != m && m == "tasks/cancel" {
            peer.simple(m, p.clone(), limit).await?;
        }
        if !modern && peer.modern() {
            p["_meta"][CAPS]["extensions"][TASK] = json!({});
        }
        loop {
            let mut v = peer.simple(method, p.clone(), limit).await?;
            if m == "tasks/result" && !modern && peer.modern() {
                if v["result"].is_object() {
                    let mut result = v["result"].take();
                    result["_meta"]["io.modelcontextprotocol/related-task"] =
                        json!({"taskId":handle});
                    return Ok(result);
                }
                if v["status"] == "input_required" {
                    let mut inputs = json!({});
                    for (k, req) in obj(&v["inputRequests"]) {
                        inputs[k] = self.ask(out, req.clone(), t).await?;
                    }
                    let mut update = p.clone();
                    update["inputResponses"] = inputs;
                    peer.simple("tasks/update", update, limit).await?;
                } else if matches!(v["status"].as_str(), Some("failed" | "cancelled")) {
                    return Err(v.get("error").cloned().unwrap_or_else(|| bad("Task ended")));
                }
                tokio::select! {_=t.cancelled()=>return Err(bad("Cancelled")),_=tokio::time::sleep(Duration::from_millis(50))=>{}}
                continue;
            }
            if modern && !peer.modern() {
                if m == "tasks/cancel" {
                    if let Some(job) = &retained {
                        let mut snapshot = with_status(v, true);
                        snapshot["taskId"] = json!(handle);
                        job.finish(&snapshot);
                    }
                    return Ok(json!({}));
                }
                v = with_status(v, true);
                if v["status"] == "completed" {
                    let mut result = if let Some(job) = &retained {
                        let mut rx = job.result();
                        let result = tokio::select! {_=t.cancelled()=>return Err(bad("Cancelled")),r=rx.wait_for(Option::is_some)=>r.map_err(|_|bad("Task connection closed"))?.clone().unwrap()};
                        result?
                    } else {
                        peer.simple("tasks/result", args.clone(), limit).await?
                    };
                    if let Some(meta) = result.get_mut("_meta").and_then(V::as_object_mut) {
                        meta.shift_remove("io.modelcontextprotocol/related-task");
                    }
                    v["result"] = result;
                } else if v["status"] == "input_required" {
                    let inputs = retained.as_ref().map(|j| j.requests()).unwrap_or_default();
                    if obj(&inputs).is_empty() {
                        if let Some(j) = &retained {
                            j.result();
                        }
                        v["status"] = json!("working");
                    } else {
                        v["inputRequests"] = inputs;
                    }
                } else if v["status"] == "failed" {
                    v["error"] = rpc_error(
                        -32603,
                        v["statusMessage"]
                            .as_str()
                            .unwrap_or("Upstream task failed"),
                    );
                }
            } else if !modern && peer.modern() {
                v = with_status(v, false);
            }
            if v.get("taskId").is_some() {
                v["taskId"] = json!(handle);
            }
            if let Some(meta) = v.get_mut("_meta")
                && meta.get("io.modelcontextprotocol/related-task").is_some()
            {
                meta["io.modelcontextprotocol/related-task"]["taskId"] = json!(handle);
            }
            if !modern && m == "tasks/cancel" {
                let _ = out.send(notice("notifications/tasks/status", v.clone()));
            }
            if let Some(content) = v.pointer_mut("/result/content").and_then(V::as_array_mut) {
                for b in content {
                    wrapped_block(&s.name, b);
                }
            }
            if let Some(job) = &retained
                && matches!(
                    v["status"].as_str(),
                    Some("completed" | "failed" | "cancelled")
                )
            {
                job.finish(&v);
            }
            return Ok(v);
        }
    }
    async fn listen(&self, p: &V, id: &V, out: &Sink, t: &CancellationToken) -> Rpc {
        let filter = &p["notifications"];
        let mut accepted = json!({});
        let mut releases = vec![];
        let mut leases = vec![];
        let mut events = self.hub.events.subscribe();
        for k in [
            "toolsListChanged",
            "resourcesListChanged",
            "promptsListChanged",
        ] {
            if filter[k] == true {
                accepted[k] = json!(true);
            }
        }
        for (s, peer) in self.online() {
            let mut f = json!({});
            let caps = peer.capabilities();
            if p["_meta"][CAPS]["extensions"][EVENTS].is_object()
                && filter["eventsListChanged"] == true
                && caps["extensions"][EVENTS]["listChanged"] == true
            {
                f["eventsListChanged"] = json!(true);
            }
            let mut handles = HashMap::new();
            for handle in arr(&filter["taskIds"]).iter().filter_map(V::as_str) {
                if let Some((owner, raw)) = self.hub.handles.decode(handle)
                    && owner == s.fingerprint
                    && p["_meta"][CAPS]["extensions"][TASK].is_object()
                {
                    if !peer.modern() {
                        let up = if raw.is_object() {
                            s.jobs
                                .lock()
                                .unwrap()
                                .get(handle)
                                .filter(|j| !j.expired())
                                .map(|j| j.peer.clone())
                        } else {
                            Some(peer.clone())
                        };
                        if let Some(up) = up {
                            if !accepted["taskIds"].is_array() {
                                accepted["taskIds"] = json!([]);
                            }
                            accepted["taskIds"]
                                .as_array_mut()
                                .unwrap()
                                .push(json!(handle));
                            let mut updates = up.events.subscribe();
                            let stop = t.clone();
                            let native = raw.get("native").unwrap_or(&raw).clone();
                            let handle = handle.to_owned();
                            let id = id.clone();
                            let out = out.clone();
                            tokio::spawn(async move {
                                loop {
                                    tokio::select! {_=stop.cancelled()=>break,_=up.stopped.cancelled()=>break,event=updates.recv()=>if let Ok(f)=event&&f["method"]=="notifications/tasks/status"&&f["params"]["taskId"]==native{let _=out.send(notice("notifications/tasks",json!({"taskId":handle,"status":f["params"]["status"],"_meta":{SUB:id}})));}}
                                }
                            });
                        }
                    } else if let Some(raw) = raw.as_str() {
                        handles.insert(raw.into(), handle.into());
                    }
                }
            }
            if !handles.is_empty() {
                f["taskIds"] = json!(handles.keys().collect::<Vec<_>>());
            }
            let uris = arr(&filter["resourceSubscriptions"])
                .iter()
                .filter_map(V::as_str)
                .filter_map(|u| {
                    let (source, raw) = self.resource(u).ok()?;
                    (source.name == s.name).then(|| (raw, u.to_owned()))
                })
                .collect::<HashMap<_, _>>();

            for (raw, v) in &uris {
                if let Ok(lease) = watches::Lease::acquire(&s, &peer, raw, false).await {
                    leases.push(lease);
                    if !accepted["resourceSubscriptions"].is_array() {
                        accepted["resourceSubscriptions"] = json!([]);
                    }
                    accepted["resourceSubscriptions"]
                        .as_array_mut()
                        .unwrap()
                        .push(json!(v));
                    releases.push((s.clone(), raw.clone(), v.clone()));
                }
            }
            if peer.modern() && !obj(&f).is_empty() {
                let mut call = peer.call(
                    "subscriptions/listen",
                    json!({"notifications":f,"_meta":p["_meta"]}),
                    HeaderMap::new(),
                );
                let Ok(Some(ack)) =
                    tokio::time::timeout(Duration::from_secs(4), call.rx.recv()).await
                else {
                    continue;
                };
                if ack["method"] != "notifications/subscriptions/acknowledged" {
                    continue;
                }
                let a = &ack["params"]["notifications"];
                if a["eventsListChanged"] == true {
                    accepted["eventsListChanged"] = json!(true);
                }
                for (k, map) in [("resourceSubscriptions", &uris), ("taskIds", &handles)] {
                    for raw in arr(&a[k]).iter().filter_map(V::as_str) {
                        if let Some(v) = map.get(raw) {
                            if accepted[k].is_null() {
                                accepted[k] = json!([]);
                            }
                            accepted[k].as_array_mut().unwrap().push(json!(v));
                        }
                    }
                }
                let t = t.clone();
                let out = out.clone();
                let id = id.clone();
                tokio::spawn(async move {
                    loop {
                        let Some(mut n) = (tokio::select! {_=t.cancelled()=>None,_=peer.stopped.cancelled()=>None,f=call.rx.recv()=>f})
                        else {
                            break;
                        };
                        if n["method"].is_null() {
                            break;
                        }
                        n["params"]["_meta"][SUB] = id.clone();
                        if let Some(raw) = n["params"]["taskId"].as_str() {
                            let Some(v) = handles.get(raw) else { continue };
                            n["params"]["taskId"] = json!(v);
                        }
                        if let Some(raw) = n["params"]["uri"].as_str() {
                            let Some(v) = uris.get(raw) else { continue };
                            n["params"]["uri"] = json!(v);
                        }
                        let _ = out.send(n);
                    }
                    let _ = peer
                        .send(
                            notice("notifications/cancelled", json!({"requestId":call.id})),
                            HeaderMap::new(),
                        )
                        .await;
                });
            }
        }
        let _ = out.send(notice(
            "notifications/subscriptions/acknowledged",
            json!({"notifications":accepted,"_meta":{SUB:id}}),
        ));
        loop {
            tokio::select! {_=t.cancelled()=>break,n=events.recv()=>if let Ok((source,mut f))=n{if self.scope.as_ref().is_some_and(|n|!source.is_empty()&&n!=&source){continue}let key=match f["method"].as_str(){Some("notifications/tools/list_changed")=>"toolsListChanged",Some("notifications/resources/list_changed")=>"resourcesListChanged",Some("notifications/prompts/list_changed")=>"promptsListChanged",Some("notifications/resources/updated")=>{let Some((_,_,u))=releases.iter().find(|(s,raw,_)|s.name==source&&f["params"]["uri"]==raw.as_str())else{continue};f["params"]["uri"]=json!(u);"resourceSubscriptions"},_=>continue};if accepted.get(key).is_some(){f["params"]["_meta"][SUB]=id.clone();let _=out.send(f);}}}
        }
        for lease in leases {
            lease.release().await;
        }
        Ok(json!({}))
    }
}
pub fn socket(h: Arc<Hub>, socket: UnixStream) {
    let (r, mut w) = socket.into_split();
    let (tx, mut out) = mpsc::unbounded_channel();
    let s = Session::with_transport(h, None, tx.clone(), true);
    let t = s.stop.clone();
    tokio::spawn(async move {
        let mut lines = BufReader::new(r).lines();
        loop {
            tokio::select! {_=t.cancelled()=>break,line=lines.next_line()=>match line{Ok(Some(line))=>match serde_json::from_str(&line){Ok(v)=>s.handle(v,tx.clone()),Err(_)=>{let _=tx.send(response(&V::Null,Err(rpc_error(-32700,"Parse error"))));}},_=>break},n=out.recv()=>match n{Some(v)=>if w.write_all(format!("{v}\n").as_bytes()).await.is_err(){break},None=>break}}
        }
        t.cancel();
        s.release().await;
    });
}
