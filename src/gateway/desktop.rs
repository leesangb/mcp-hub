use super::{Hub, V, json, ui_message};
use anyhow::{Context, Result, ensure};
use std::{
    fs,
    os::unix::fs::{FileTypeExt, PermissionsExt},
    path::Path,
    sync::{Arc, OnceLock},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{UnixListener, UnixStream},
    sync::{broadcast, mpsc},
};

struct Feed {
    events: broadcast::Sender<Arc<str>>,
    stdout: bool,
}
static FEED: OnceLock<Feed> = OnceLock::new();

pub(super) fn listen(dir: &Path, stdout: bool) -> Result<UnixListener> {
    let path = dir.join("desktop.sock");
    if let Ok(meta) = fs::symlink_metadata(&path) {
        ensure!(
            meta.file_type().is_socket(),
            "Unexpected file at {}",
            path.display()
        );
        fs::remove_file(&path)?;
    }
    let listener = UnixListener::bind(&path)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    FEED.set(Feed {
        events: broadcast::channel(64).0,
        stdout,
    })
    .map_err(|_| anyhow::anyhow!("Desktop feed already initialized"))?;
    Ok(listener)
}

pub(super) fn emit(event: &V) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(feed) = FEED.get() {
        if feed.events.receiver_count() > 0 {
            let _ = feed.events.send(Arc::from(format!("{event}\n")));
        }
        if !feed.stdout {
            return Ok(());
        }
    }
    writeln!(std::io::stdout().lock(), "{event}")
}

pub(super) fn accept(socket: UnixStream, hub: &Arc<Hub>, actions: mpsc::Sender<V>) -> Result<()> {
    ensure!(
        socket.peer_cred()?.uid() == unsafe { libc::geteuid() },
        "Unexpected desktop peer"
    );
    let mut events = FEED
        .get()
        .context("Missing desktop feed")?
        .events
        .subscribe();
    let initial = format!("{}\n", hub.previous.lock().unwrap().0);
    tokio::spawn(async move {
        let (read, mut write) = socket.into_split();
        let mut reader = BufReader::new(read);
        let incoming = async {
            loop {
                let mut line = Vec::new();
                let size = (&mut reader)
                    .take(1024 * 1024 + 1)
                    .read_until(b'\n', &mut line)
                    .await?;
                if size == 0 {
                    break;
                }
                ensure!(line.last() == Some(&b'\n'), "Incomplete desktop action");
                actions.send(serde_json::from_slice(&line)?).await?;
            }
            Ok::<(), anyhow::Error>(())
        };
        let outgoing = async {
            write.write_all(initial.as_bytes()).await?;
            while let Ok(event) = events.recv().await {
                write.write_all(event.as_bytes()).await?;
            }
            Ok::<(), anyhow::Error>(())
        };
        tokio::select! { _=incoming=>{},_=outgoing=>{} }
    });
    Ok(())
}

pub(super) async fn action(h: &Arc<Hub>, action: V) {
    let adding = action["op"] == "addServer";
    let client_edit = matches!(
        action["op"].as_str(),
        Some("installClient" | "importAndSwitch" | "undoSwitch")
    );
    let importing = matches!(action["op"].as_str(), Some("import" | "previewImport"));
    let name = action["name"].clone();
    let result = h.action(action).await;
    if client_edit {
        let _ = h.report_harnesses();
    }
    if adding {
        let _ = ui_message(&json!({"addServer":name,"error":result.err().map(|e|e.to_string())}));
    } else if let Err(error) = result {
        let message = if client_edit || importing {
            error.to_string()
        } else {
            "Could not apply change. Check config.json and refresh.".into()
        };
        let _ = ui_message(&json!({"notice":message}));
    }
}
