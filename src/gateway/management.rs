use super::{Hub, V, arr, config, json};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{self, Write},
    net::Shutdown,
    os::fd::AsRawFd,
    os::unix::{
        fs::{DirBuilderExt, OpenOptionsExt},
        net::UnixStream as ClientSocket,
    },
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
    sync::{mpsc, oneshot},
    time::timeout,
};

const SOCKET: &str = "cli.sock";
const MAX_REQUEST: u64 = 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(10);
type Reply = std::result::Result<V, String>;

pub(crate) fn import_candidates(dir: &Path, file: Option<&str>) -> Result<(Vec<V>, Vec<String>)> {
    let stdin = file == Some("-");
    let file = file
        .filter(|f| *f != "-")
        .map(std::path::absolute)
        .transpose()?;
    if let Some(path) = &file {
        let kind =
            fs::metadata(path).with_context(|| format!("Could not read {}", path.display()))?;
        ensure!(
            kind.is_file(),
            "Expected a regular configuration file: {}",
            path.display()
        );
    }
    let cfg = if dir.join("config.json").try_exists()? {
        config::load(dir)?
    } else {
        V::Null
    };
    let (mut candidates, warnings) = if stdin {
        use std::io::{IsTerminal, Read};
        ensure!(
            !io::stdin().is_terminal(),
            "Pipe a client configuration to stdin or supply --file FILE"
        );
        let mut data = Vec::new();
        io::stdin()
            .lock()
            .take(MAX_REQUEST + 1)
            .read_to_end(&mut data)?;
        ensure!(
            data.len() as u64 <= MAX_REQUEST,
            "Client configuration exceeds 1 MiB"
        );
        let text = std::str::from_utf8(&data).context("Expected UTF-8 client configuration")?;
        let doc = super::clients::parse(text, !text.trim_start().starts_with(['{', '/']))?;
        let client = if doc.get("mcp_servers").is_some() {
            Some("Codex")
        } else if doc.get("mcp").is_some() {
            Some("OpenCode")
        } else {
            None
        };
        let (mut rows, notes) = config::candidates_from_document(
            &std::env::current_dir()?.join("-"),
            "stdin",
            client,
            &doc,
        )?;
        for r in &mut rows {
            r["path"] = json!("-");
            r["client"] = V::Null;
        }
        (rows, notes)
    } else {
        config::discover_file(file.as_deref())?
    };
    candidates
        .retain(|c| !config::points_to_http_hub(&c["entry"], cfg["agentHttp"]["port"].as_u64()));
    Ok((candidates, warnings))
}

#[derive(Serialize, Deserialize)]
pub(crate) enum Request {
    Ping,
    Shutdown,
    Inspect,
    Catalog,
    Harnesses,
    Manage(Change),
    TestTool {
        server: String,
        tool: String,
        arguments: V,
    },
    Add {
        name: String,
        entry: V,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
pub(crate) enum Change {
    SetHealthInterval {
        minutes: u64,
    },
    SetServerEnabled {
        name: String,
        enabled: bool,
    },
    Toggle {
        name: String,
        tool: String,
        enabled: bool,
    },
    Refresh {
        name: String,
    },
    InstallClient {
        client: String,
        #[serde(rename = "registrationName")]
        registration_name: String,
    },
}

pub(super) struct Call {
    request: Request,
    response: oneshot::Sender<Reply>,
}

pub(super) fn listen(dir: &Path) -> Result<UnixListener> {
    super::bind_socket(&dir.join(SOCKET))
}

pub(super) fn close(dir: &Path) -> Result<()> {
    Ok(fs::remove_file(dir.join(SOCKET))?)
}

pub(super) fn receive(
    mut socket: UnixStream,
    sender: mpsc::Sender<Call>,
    stop: tokio_util::sync::CancellationToken,
) {
    tokio::spawn(async move {
        let _ = async {
            ensure!(
                socket.peer_cred()?.uid() == unsafe { libc::geteuid() },
                "Unexpected control peer"
            );
            let mut bytes = Vec::new();
            timeout(
                TIMEOUT,
                (&mut socket).take(MAX_REQUEST + 1).read_to_end(&mut bytes),
            )
            .await??;
            let mut shutdown = false;
            let reply: Reply = if bytes.len() as u64 > MAX_REQUEST {
                Err("Request exceeds 1 MiB".into())
            } else {
                match serde_json::from_slice::<Request>(&bytes) {
                    Ok(Request::Shutdown) => {
                        shutdown = true;
                        Ok(V::Null)
                    }
                    Ok(request) => {
                        let (response, rx) = oneshot::channel();
                        let tool_call = matches!(request, Request::TestTool { .. });
                        timeout(TIMEOUT, sender.send(Call { request, response }))
                            .await?
                            .context("Gateway stopped")?;
                        if tool_call {
                            rx.await
                        } else {
                            timeout(TIMEOUT, rx).await?
                        }
                        .context("Gateway stopped")?
                    }
                    Err(_) => Err("Invalid management request".into()),
                }
            };
            let sent = timeout(TIMEOUT, socket.write_all(&serde_json::to_vec(&reply)?)).await;
            drop(socket);
            if shutdown {
                stop.cancel();
            }
            sent??;
            Ok::<(), anyhow::Error>(())
        }
        .await;
    });
}

pub(super) async fn handle(hub: &Arc<Hub>, call: Call) {
    let result = match call.request {
        Request::Ping => Ok(json!(true)),
        Request::Shutdown => unreachable!("shutdown is handled by the control connection"),
        Request::Harnesses => Ok(json!(super::clients::reports(&hub.dir))),
        Request::Manage(change) => hub.action(json!(change)).await.map(|_| V::Null),
        Request::TestTool {
            server,
            tool,
            arguments,
        } => {
            let hub = hub.clone();
            tokio::spawn(async move {
                let command = json!({"name":server,"tool":tool,"arguments":arguments,"requestId":uuid::Uuid::new_v4().to_string()});
                let result = super::agent::Session::test_tool(hub, &command)
                    .await
                    .map_err(|error| {
                        error["message"]
                            .as_str()
                            .unwrap_or("Tool call failed")
                            .to_owned()
                    });
                let _ = call.response.send(result);
            });
            return;
        }
        Request::Add { name, entry } => hub
            .action(json!({"op":"addServer","name":name,"entry":entry}))
            .await
            .map(|_| json!({"name":name})),
        Request::Inspect | Request::Catalog => {
            hub.sync();
            let previous = hub.previous.lock().unwrap();
            let snapshot = &previous.0;
            if snapshot["error"].as_str().is_some_and(|e| !e.is_empty()) {
                Err(config::load(&hub.dir).err().unwrap_or_else(|| {
                    anyhow::anyhow!(
                        "Invalid hub configuration: {}",
                        hub.dir.join("config.json").display()
                    )
                }))
            } else {
                let servers: Vec<_> = arr(&snapshot["servers"]).iter().map(|s| {
                    let mut row = json!({"name":s["name"],"enabled":s["enabled"],"transport":s["transport"],"status":s["status"],"lastChecked":s["checked"],"enabledTools":null,"totalTools":null});
                    if matches!(call.request, Request::Catalog) {
                        row["tools"] = s["tools"].clone();
                    }
                    if s["status"] == "Connected" {
                        let tools = arr(&s["tools"]);
                        row["enabledTools"] = json!(tools.iter().filter(|t|t["enabled"]==true).count());
                        row["totalTools"] = json!(tools.len());
                    }
                    row
                }).collect();
                let mut report = json!({"running":true,"servers":servers});
                if matches!(call.request, Request::Catalog) {
                    report["healthCheckIntervalMinutes"] =
                        snapshot["healthCheckIntervalMinutes"].clone();
                }
                Ok(report)
            }
        }
    };
    let _ = call.response.send(result.map_err(|e| e.to_string()));
}

fn offline(dir: &Path, request: Request) -> Result<V> {
    let path = dir.join("config.json");
    let exists = path.try_exists()?;
    let mut cfg = if exists {
        config::load(dir)?
    } else {
        json!({"mcpServers":{}})
    };
    match request {
        Request::Ping | Request::Shutdown => Ok(V::Null),
        Request::Manage(_) => bail!("Open mcp-hub.app to apply this change"),
        Request::Harnesses => Ok(json!(super::clients::reports(dir))),
        Request::Add { name, entry } => {
            let previous = exists.then(|| cfg.clone());
            config::add_server(&mut cfg, &name, &entry)?;
            config::jsonc::save(dir, previous.as_ref(), &cfg)?;
            Ok(json!({"name":name}))
        }
        Request::TestTool { .. } => bail!("Start the gateway with mh to test a tool"),
        Request::Inspect | Request::Catalog => {
            let servers: Vec<_> = super::obj(&cfg["mcpServers"]).iter().map(|(name,e)| {
                let enabled = e["enabled"] != false;
                json!({"name":name,"enabled":enabled,"transport":config::transport(e),
                    "status":if enabled {"Hub stopped"} else {"Disabled"},"lastChecked":null,"enabledTools":null,"totalTools":null})
            }).collect();
            let mut report = json!({"running":false,"servers":servers});
            if matches!(request, Request::Catalog) {
                report["healthCheckIntervalMinutes"] = json!(super::health_minutes(Some(&cfg)));
            }
            Ok(report)
        }
    }
}

pub(crate) fn verify_peer(socket: &ClientSocket) -> Result<()> {
    let mut uid = 0;
    let mut gid = 0;
    if unsafe { libc::getpeereid(socket.as_raw_fd(), &mut uid, &mut gid) } != 0 {
        return Err(io::Error::last_os_error().into());
    }
    ensure!(
        uid == unsafe { libc::geteuid() },
        "Unexpected gateway owner"
    );
    Ok(())
}

fn exchange(mut socket: ClientSocket, data: &[u8], read_timeout: Option<Duration>) -> Result<V> {
    verify_peer(&socket)?;
    socket.set_write_timeout(Some(TIMEOUT))?;
    socket.set_read_timeout(read_timeout)?;
    socket.write_all(data)?;
    socket.shutdown(Shutdown::Write)?;
    let reply: Reply = serde_json::from_reader(io::BufReader::new(socket))
        .context("Gateway did not return a complete reply")?;
    reply.map_err(anyhow::Error::msg)
}

pub(crate) fn probe(socket: ClientSocket) -> Result<bool> {
    let reply = exchange(socket, &serde_json::to_vec(&Request::Ping)?, Some(TIMEOUT));
    match reply {
        Ok(v) => Ok(v == true),
        Err(e) if e.to_string() == "Invalid management request" => Ok(true),
        Err(e) => Err(e),
    }
}

pub(crate) fn execute(dir: &Path, request: Request) -> Result<V> {
    let data = serde_json::to_vec(&request)?;
    ensure!(data.len() as u64 <= MAX_REQUEST, "Request exceeds 1 MiB");
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match ClientSocket::connect(dir.join(SOCKET)) {
            Ok(socket) => {
                let read_timeout =
                    (!matches!(request, Request::TestTool { .. })).then_some(TIMEOUT);
                return exchange(socket, &data, read_timeout);
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                ) => {}
            Err(e) => return Err(e.into()),
        }
        // The broker owns this same lock for its lifetime. Never edit behind a running broker.
        let lock_path = dir.join("broker.lock");
        let lock = match &request {
            Request::Ping
            | Request::Shutdown
            | Request::Inspect
            | Request::Catalog
            | Request::Harnesses
            | Request::Manage(_)
            | Request::TestTool { .. } => match File::open(&lock_path) {
                Ok(lock) => lock,
                Err(e) if e.kind() == io::ErrorKind::NotFound => return offline(dir, request),
                Err(e) => return Err(e.into()),
            },
            Request::Add { name, entry } => {
                if !lock_path.try_exists()? {
                    let path = dir.join("config.json");
                    let mut cfg = if path.try_exists()? {
                        config::load(dir)?
                    } else {
                        json!({"mcpServers":{}})
                    };
                    config::add_server(&mut cfg, name, entry)?;
                }
                fs::DirBuilder::new()
                    .recursive(true)
                    .mode(0o700)
                    .create(dir)?;
                fs::OpenOptions::new()
                    .write(true)
                    .create(true)
                    .truncate(false)
                    .mode(0o600)
                    .open(lock_path)?
            }
        };
        match lock.try_lock() {
            Ok(()) => return offline(dir, request),
            Err(std::fs::TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(30))
            }
            Err(std::fs::TryLockError::WouldBlock) => bail!(
                "Gateway is busy or running an older version. Reopen the updated MCP Hub app and retry."
            ),
            Err(std::fs::TryLockError::Error(e)) => return Err(e.into()),
        }
    }
}
