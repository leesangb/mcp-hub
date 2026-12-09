use super::*;
use agent::Session;
use axum::{
    Router,
    body::{Body, Bytes},
    extract::{Request, State},
    http::{HeaderMap, Method, StatusCode},
    response::{IntoResponse, Response},
};
use p256::elliptic_curve::subtle::ConstantTimeEq;
use std::convert::Infallible;
use tokio::{net::TcpListener, sync::mpsc};
use url::Url;
struct Http {
    hub: Arc<Hub>,
    origin: String,
    expected: ring::digest::Digest,
    sessions: Mutex<HashMap<String, Arc<Session>>>,
    modern: Mutex<HashMap<Option<String>, Arc<Session>>>,
}
fn empty(n: u16) -> Response {
    StatusCode::from_u16(n).unwrap().into_response()
}
fn json_response(n: u16, v: V) -> Response {
    (StatusCode::from_u16(n).unwrap(), axum::Json(v)).into_response()
}
fn err(n: u16, id: &V, code: i64, s: &str) -> Response {
    json_response(n, response(id, Err(rpc_error(code, s))))
}
fn header<'a>(h: &'a HeaderMap, k: &str) -> &'a str {
    h.get(k).and_then(|v| v.to_str().ok()).unwrap_or("")
}
fn stream(
    rx: mpsc::UnboundedReceiver<V>,
    first: Option<String>,
    id: Option<V>,
    close: Option<CancellationToken>,
) -> Response {
    let body = futures_util::stream::unfold(
        (first, false, rx, close.map(|c| c.drop_guard())),
        move |(first, done, mut rx, guard)| {
            let id = id.clone();
            async move {
                if done {
                    return None;
                }
                let (data, last) = if let Some(f) = first {
                    (f, false)
                } else {
                    let v = rx.recv().await?;
                    let done = id
                        .as_ref()
                        .is_some_and(|id| v["id"] == *id && v["method"].is_null());
                    (format!("event: message\ndata: {v}\n\n"), done)
                };
                Some((
                    Ok::<_, Infallible>(Bytes::from(data)),
                    (None, last, rx, guard),
                ))
            }
        },
    );
    Response::builder()
        .header("content-type", "text/event-stream")
        .header("cache-control", "no-cache")
        .body(Body::from_stream(body))
        .unwrap()
}
pub async fn listen(h: Arc<Hub>, opts: V, t: CancellationToken) -> Result<()> {
    let port = opts["port"].as_u64().unwrap() as u16;
    let token = config::env_value(opts["tokenEnv"].as_str().unwrap())?;
    ensure!(!token.is_empty(), "Empty bearer token");
    let listener = TcpListener::bind(("127.0.0.1", port)).await?;
    let state = Arc::new(Http {
        origin: format!("http://127.0.0.1:{port}"),
        hub: h,
        expected: ring::digest::digest(&ring::digest::SHA256, format!("Bearer {token}").as_bytes()),
        sessions: Default::default(),
        modern: Default::default(),
    });
    let app = Router::new().fallback(route).with_state(state.clone());
    tokio::select! {_=t.cancelled()=>{},r=axum::serve(listener,app)=>r?}
    for s in state
        .sessions
        .lock()
        .unwrap()
        .values()
        .chain(state.modern.lock().unwrap().values())
    {
        s.stop.cancel();
    }
    Ok(())
}
fn notifications(s: &Arc<Session>) -> Response {
    let mut events = s.unsolicited.subscribe();
    let (tx, rx) = mpsc::unbounded_channel();
    let stop = s.stop.child_token();
    let closed = stop.clone();
    tokio::spawn(async move {
        loop {
            tokio::select! {_=closed.cancelled()=>break,v=events.recv()=>match v{Ok(frame)=>if tx.send(frame).is_err(){break},Err(broadcast::error::RecvError::Lagged(_))=>continue,_=>break}}
        }
    });
    stream(rx, Some(": connected\n\n".into()), None, Some(stop))
}
async fn route(State(st): State<Arc<Http>>, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let h = &parts.headers;
    let method = parts.method;
    let Ok(url) = Url::parse(&st.origin).and_then(|u| u.join(&parts.uri.to_string())) else {
        return empty(400);
    };
    if !header(h, "host")
        .parse::<axum::http::uri::Authority>()
        .is_ok_and(|a| matches!(a.host(), "127.0.0.1" | "localhost" | "[::1]"))
    {
        return empty(403);
    }
    if method == Method::GET
        && matches!(
            url.path(),
            "/mcp/server-card" | "/.well-known/ai-catalog.json"
        )
    {
        let card = "application/mcp-server-card+json";
        let (content, v) = if url.path() == "/mcp/server-card" {
            (
                card,
                json!({"$schema":"https://static.modelcontextprotocol.io/schemas/v1/server-card.schema.json","name":"local.mcp-hub/desktop","version":env!("CARGO_PKG_VERSION"),"description":"Local mcp-hub","remotes":(["http","sse"].map(|k|json!({"type":if k=="http"{"streamable-http"}else{"sse"},"url":format!("{}/{}",st.origin,if k=="http"{"mcp"}else{"sse"}),"headers":[{"name":"Authorization","isRequired":true,"isSecret":true}]}))) }),
            )
        } else {
            (
                "application/ai-catalog+json",
                json!({"specVersion":"1.0","entries":[{"identifier":"urn:air:localhost:mcp:hub","type":card,"url":format!("{}/mcp/server-card",st.origin)}]}),
            )
        };
        let mut r = json_response(200, v);
        r.headers_mut()
            .insert("content-type", content.parse().unwrap());
        r.headers_mut()
            .insert("access-control-allow-origin", "*".parse().unwrap());
        return r;
    }
    if h.contains_key("origin")
        && !Url::parse(header(h, "origin")).is_ok_and(|u| {
            u.scheme() == "http"
                && matches!(u.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"))
        })
    {
        return empty(403);
    }
    if !matches!(url.path(), "/sse" | "/messages" | "/mcp") {
        return empty(404);
    }
    let presented =
        ring::digest::digest(&ring::digest::SHA256, header(h, "authorization").as_bytes());
    if !bool::from(st.expected.as_ref().ct_eq(presented.as_ref())) {
        let mut r = empty(401);
        r.headers_mut().insert(
            "www-authenticate",
            "Bearer realm=\"mcp-hub\"".parse().unwrap(),
        );
        return r;
    }
    let query: HashMap<_, _> = url.query_pairs().into_owned().collect();
    let scope = query.get("server").cloned();
    if let Some(n) = scope.as_deref()
        && st.hub.sources(Some(n)).is_empty()
    {
        return empty(404);
    }
    let (tx, rx) = mpsc::unbounded_channel();
    let mut f = V::Null;
    if method == Method::POST {
        if !header(h, "content-type").starts_with("application/json") {
            return empty(415);
        }
        let Ok(bytes) = axum::body::to_bytes(body, 16 * 1024 * 1024).await else {
            return empty(413);
        };
        let Ok(v) = serde_json::from_slice(&bytes) else {
            return err(400, &V::Null, -32700, "Invalid JSON");
        };
        f = v;
    }
    if url.path() == "/sse" {
        if method != Method::GET {
            return empty(405);
        }
        let id = uuid::Uuid::new_v4().to_string();
        let s = Session::new(st.hub.clone(), None, tx);
        st.sessions.lock().unwrap().insert(id.clone(), s.clone());
        let weak = Arc::downgrade(&st);
        let sid = id.clone();
        let t = s.stop.clone();
        tokio::spawn(async move {
            t.cancelled().await;
            if let Some(st) = weak.upgrade() {
                let session = st.sessions.lock().unwrap().remove(&sid);
                if let Some(s) = session {
                    s.release().await;
                }
            }
        });
        return stream(
            rx,
            Some(format!(
                "event: endpoint\ndata: /messages?sessionId={id}\n\n"
            )),
            None,
            Some(s.stop.clone()),
        );
    }
    if url.path() == "/messages" {
        if method != Method::POST {
            return empty(405);
        }
        let sessions = st.sessions.lock().unwrap();
        let Some(s) = query.get("sessionId").and_then(|id| sessions.get(id)) else {
            return empty(404);
        };
        s.handle(f, s.sink.clone());
        return empty(202);
    }
    let version = f["params"]["_meta"][VERSION].as_str();
    let modern = version.is_some() || header(h, "mcp-protocol-version") == CURRENT;
    let sid = header(h, "mcp-session-id");
    let (s, new) = if modern {
        if method != Method::POST {
            return empty(405);
        }
        let accept = header(h, "accept");
        if !accept.contains("application/json") || !accept.contains("text/event-stream") {
            return empty(406);
        }
        let m = f["method"].as_str().unwrap_or("");
        if !f["id"].is_null() && (version.is_none() || !f["params"]["_meta"][CAPS].is_object()) {
            return err(400, &f["id"], -32602, "Invalid request envelope");
        }

        if !f["id"].is_null()
            && (version != Some(header(h, "mcp-protocol-version"))
                || header(h, "mcp-method") != m
                || name_field(m)
                    .and_then(|k| f["params"][k].as_str())
                    .is_some_and(|v| decoded(header(h, "mcp-name")).as_deref() != Some(v)))
        {
            return err(
                400,
                &f["id"],
                -32020,
                "MCP request headers do not match the message",
            );
        }
        let mut sessions = st.modern.lock().unwrap();
        (
            sessions
                .entry(scope.clone())
                .or_insert_with(|| Session::new(st.hub.clone(), scope, mpsc::unbounded_channel().0))
                .clone(),
            None,
        )
    } else if sid.is_empty() {
        if f["method"] != "initialize" {
            return if method == Method::GET {
                empty(405)
            } else {
                err(400, &f["id"], -32000, "Initialize the connection")
            };
        }
        let id = uuid::Uuid::new_v4().to_string();
        let s = Session::new(st.hub.clone(), scope, mpsc::unbounded_channel().0);
        st.sessions.lock().unwrap().insert(id.clone(), s.clone());
        (s, Some(id))
    } else {
        let mut sessions = st.sessions.lock().unwrap();
        let Some(s) = sessions.get(sid).filter(|s| s.scope == scope).cloned() else {
            return err(404, &f["id"], -32001, "Unknown session");
        };
        if method == Method::DELETE {
            sessions.remove(sid);
            s.stop.cancel();
            let closing = s.clone();
            tokio::spawn(async move {
                closing.release().await;
            });
            return empty(200);
        }
        if method == Method::GET {
            return notifications(&s);
        }
        if method != Method::POST {
            return empty(405);
        }
        (s, None)
    };
    let id = f["id"].clone();
    if modern {
        let m = f["method"].as_str().unwrap_or("");
        let schema = if m == "tools/call" {
            st.hub.sync();
            st.hub
                .lookup(
                    f["params"]["name"].as_str().unwrap_or(""),
                    s.scope.as_deref(),
                )
                .ok()
                .map(|v| v.tool["inputSchema"].clone())
        } else if matches!(
            m,
            "events/poll" | "events/subscribe" | "events/unsubscribe" | "events/stream"
        ) {
            match s.event_types(&f["params"]).await {
                Ok(items) => items
                    .into_iter()
                    .find(|(_, e, _)| e["name"] == f["params"]["name"])
                    .map(|(_, e, _)| e["inputSchema"].clone()),
                Err(e) => return json_response(200, response(&id, Err(e))),
            }
        } else {
            None
        };
        if let Some(schema) = schema {
            let Ok(expect) = mirrored(&schema, &f["params"]["arguments"]) else {
                return err(400, &id, -32020, "Invalid mirrored header");
            };
            if expect.iter().any(|(k, v)| {
                h.get(k).and_then(|v| v.to_str().ok()).and_then(decoded)
                    != v.to_str().ok().and_then(decoded)
            }) || h
                .keys()
                .any(|k| k.as_str().starts_with("mcp-param-") && !expect.contains_key(k))
            {
                return err(400, &f["id"], -32020, "Invalid mirrored header");
            }
        }
    }
    let notification = id.is_null() || f["method"].is_null();
    let exchange = modern.then(|| s.stop.child_token());
    let mut guard = exchange.clone().map(CancellationToken::drop_guard);
    s.handle_request(f, tx, exchange.clone());
    if notification {
        return empty(202);
    }
    let mut rx = rx;
    let Some(first) = rx.recv().await else {
        return empty(500);
    };
    let mut r = if first["id"] == id && first["method"].is_null() {
        let status = if modern {
            match first["error"]["code"].as_i64() {
                Some(-32601) => 404,
                Some(-32022..=-32020) => 400,
                _ => 200,
            }
        } else {
            200
        };
        json_response(status, first)
    } else {
        let close = guard.take().map(|g| g.disarm());
        stream(
            rx,
            Some(format!("event: message\ndata: {first}\n\n")),
            Some(id),
            close,
        )
    };
    if let Some(id) = new {
        r.headers_mut()
            .insert("mcp-session-id", id.parse().unwrap());
    }
    r
}
