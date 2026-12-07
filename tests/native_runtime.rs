use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    os::unix::net::UnixStream,
    path::PathBuf,
    process::{Child, Command, Stdio},
    time::Duration,
};

struct RunningBroker {
    child: Child,
    dir: PathBuf,
}
impl Drop for RunningBroker {
    fn drop(&mut self) {
        drop(self.child.stdin.take());
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn native_broker_serves_a_tool_with_an_empty_executable_search_path() -> Result<()> {
    let dir = PathBuf::from("/tmp").join(format!("mcp-native-{}", uuid::Uuid::new_v4().simple()));
    fs::create_dir(&dir)?;
    // No executable can be found through PATH, including child interpreters.
    let script = r#"while IFS= read -r frame; do
        id=${frame#*\"id\":}; id=${id%%,*}
        case "$frame" in
          *'"server/discover"'*) result='{"supportedVersions":["2026-07-28"],"capabilities":{"tools":{}}}';;
          *'"tools/list"'*) result='{"tools":[{"name":"hello","inputSchema":{"type":"object"}}]}';;
          *'"tools/call"'*) result='{"content":[{"type":"text","text":"hello from native hub"}]}';;
          *) continue;;
        esac
        printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$id" "$result"
      done"#;
    fs::write(
        dir.join("config.json"),
        json!({"mcpServers":{"local":{"command":"/bin/sh","args":["-c",script]}}}).to_string(),
    )?;
    let child = Command::new(env!("CARGO_BIN_EXE_mcp-hub"))
        .arg("--broker")
        .env("MCP_HUB_HOME", &dir)
        .env("PATH", dir.join("no-executables"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut broker = RunningBroker { dir, child };
    let output = broker.child.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(output)
            .lines()
            .map_while(std::result::Result::ok)
        {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    loop {
        let snapshot: Value = serde_json::from_str(&rx.recv_timeout(Duration::from_secs(5))?)?;
        match snapshot["servers"][0]["status"].as_str() {
            Some("Connected") => break,
            Some("Connecting") => {}
            _ => anyhow::bail!("Unexpected gateway state: {snapshot}"),
        }
    }
    let mut socket = UnixStream::connect(broker.dir.join("agent.sock"))?;
    socket.set_read_timeout(Some(Duration::from_secs(3)))?;
    let req = json!({"jsonrpc":"2.0","id":"caller","method":"tools/call","params":{"name":"local__hello","arguments":{},"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}}}});
    writeln!(socket, "{req}")?;
    let result = BufReader::new(socket)
        .lines()
        .next()
        .context("Socket closed")??;
    let result: Value = serde_json::from_str(&result)?;
    ensure!(
        result["result"]["content"][0]["text"] == "hello from native hub",
        "Unexpected reply: {result}"
    );
    drop(broker.child.stdin.take());
    assert!(broker.child.wait()?.success());
    assert!(!broker.dir.join("agent.sock").exists());
    Ok(())
}
