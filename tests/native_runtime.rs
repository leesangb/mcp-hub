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
          *'"tools/list"'*) result='{"tools":[{"name":"hello","description":"Return a greeting","inputSchema":{"type":"object","properties":{"text":{"type":"string"}}}}]}';;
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
            Some("Connected") => {
                assert_eq!(snapshot["healthCheckIntervalMinutes"], 5);
                snapshot["servers"][0]["checked"]
                    .as_str()
                    .context("Missing check date")?
                    .parse::<jiff::Timestamp>()?;
                assert_eq!(
                    snapshot["servers"][0]["tools"][0]["description"],
                    "Return a greeting"
                );
                assert_eq!(
                    snapshot["servers"][0]["tools"][0]["inputSchema"]["properties"]["text"]["type"],
                    "string"
                );
                break;
            }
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
    let test_call =
        json!({"op":"testTool","name":"local","tool":"hello","arguments":{},"requestId":"panel"});
    for enabled in [true, false] {
        let input = broker.child.stdin.as_mut().unwrap();
        if !enabled {
            writeln!(
                input,
                "{}",
                json!({"op":"toggle","name":"local","tool":"hello","enabled":false})
            )?;
        }
        writeln!(input, "{test_call}")?;
        loop {
            let event: Value = serde_json::from_str(&rx.recv_timeout(Duration::from_secs(5))?)?;
            if event["toolCall"] != "panel" {
                continue;
            }
            if enabled {
                assert_eq!(
                    event["result"]["content"][0]["text"],
                    "hello from native hub"
                );
            } else {
                assert_eq!(event["error"]["code"], -32602);
            }
            break;
        }
        let mut control = UnixStream::connect(broker.dir.join("cli.sock"))?;
        control.set_read_timeout(Some(Duration::from_secs(5)))?;
        let request =
            json!({"TestTool":{"server":"local","tool":"hello","arguments":{"text":"terminal"}}});
        serde_json::to_writer(&mut control, &request)?;
        control.shutdown(std::net::Shutdown::Write)?;
        let reply: Value = serde_json::from_reader(control)?;
        if enabled {
            assert_eq!(reply["Ok"]["content"][0]["text"], "hello from native hub");
        } else {
            assert_eq!(reply["Err"], "Tool is unavailable or disabled");
        }
    }
    for (entry, expected_error) in [
        (json!({"url":"not-a-url"}), true),
        (json!({"command":"/bin/sh","args":["-c",script]}), false),
        (json!({"command":"/bin/false"}), true),
    ] {
        let add = json!({"op":"addServer","name":"manual","entry":entry});
        writeln!(broker.child.stdin.as_mut().unwrap(), "{add}")?;
        loop {
            let event: Value = serde_json::from_str(&rx.recv_timeout(Duration::from_secs(5))?)?;
            if event["addServer"] != "manual" {
                continue;
            }
            assert_eq!(event["error"].is_string(), expected_error, "{event}");
            break;
        }
    }
    let saved: Value = serde_json::from_slice(&fs::read(broker.dir.join("config.json"))?)?;
    assert_eq!(saved["mcpServers"]["manual"]["command"], "/bin/sh");
    assert!(saved["mcpServers"]["local"].is_object());
    for enabled in [false, true] {
        writeln!(
            broker.child.stdin.as_mut().unwrap(),
            "{}",
            json!({
                "op":"setServerEnabled", "name":"local", "enabled":enabled
            })
        )?;
        let expected = if enabled { "Connected" } else { "Disabled" };
        loop {
            let event: Value = serde_json::from_str(&rx.recv_timeout(Duration::from_secs(5))?)?;
            let local = &event["servers"][0];
            if local["name"] != "local" || local["status"] != expected {
                continue;
            }
            assert_eq!(local["enabled"], enabled);
            if enabled {
                assert_eq!(local["tools"][0]["name"], "hello");
                assert_eq!(local["tools"][0]["enabled"], false);
            } else {
                assert_eq!(local["tools"], json!([]));
            }
            break;
        }
        let cfg: Value = serde_json::from_slice(&fs::read(broker.dir.join("config.json"))?)?;
        assert_eq!(
            cfg["mcpServers"]["local"]["enabled"]
                .as_bool()
                .unwrap_or(true),
            enabled
        );
        assert_eq!(
            cfg["mcpServers"]["local"]["disabledTools"],
            json!(["hello"])
        );
        assert_eq!(cfg["mcpServers"]["manual"], saved["mcpServers"]["manual"]);
    }
    for minutes in [15, 0] {
        writeln!(
            broker.child.stdin.as_mut().unwrap(),
            "{}",
            json!({"op":"setHealthInterval", "minutes":minutes})
        )?;
        loop {
            let event: Value = serde_json::from_str(&rx.recv_timeout(Duration::from_secs(5))?)?;
            if event["healthCheckIntervalMinutes"] == minutes {
                break;
            }
        }
        let cfg: Value = serde_json::from_slice(&fs::read(broker.dir.join("config.json"))?)?;
        assert_eq!(cfg["healthCheckIntervalMinutes"], minutes);
        assert_eq!(cfg["mcpServers"]["manual"], saved["mcpServers"]["manual"]);
    }
    drop(broker.child.stdin.take());
    assert!(broker.child.wait()?.success());
    assert!(!broker.dir.join("agent.sock").exists());
    Ok(())
}

#[test]
fn harness_connection_evidence_requires_identified_successful_mcp_traffic() -> Result<()> {
    let dir = PathBuf::from("/tmp").join(format!("hub-client-{}", uuid::Uuid::new_v4().simple()));
    fs::create_dir(&dir)?;
    let child = Command::new(env!("CARGO_BIN_EXE_mcp-hub"))
        .arg("--broker")
        .env("HOME", &dir)
        .env("MCP_HUB_HOME", &dir)
        .env("CODEX_HOME", dir.join(".codex"))
        .env_remove("OPENCODE_CONFIG")
        .env("XDG_CONFIG_HOME", dir.join(".config"))
        .env("CLAUDE_CONFIG_DIR", dir.join(".claude"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut broker = RunningBroker { dir, child };
    let (tx, rx) = std::sync::mpsc::channel();
    let output = broker.child.stdout.take().unwrap();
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
    let next = || -> Result<Value> {
        Ok(serde_json::from_str(
            &rx.recv_timeout(Duration::from_secs(5))?,
        )?)
    };
    while next()?.get("servers").is_none() {}
    let mut socket = UnixStream::connect(broker.dir.join("agent.sock"))?;
    socket.set_read_timeout(Some(Duration::from_secs(4)))?;
    let mut replies = BufReader::new(socket.try_clone()?).lines();

    let invalid = json!({"jsonrpc":"2.0","id":1,"method":"server/discover","params":{"_meta":{
        "io.modelcontextprotocol/clientInfo":{"name":"cursor-vscode"},
        "io.modelcontextprotocol/protocolVersion":"invalid","io.modelcontextprotocol/clientCapabilities":{}}}});
    writeln!(socket, "{invalid}")?;
    let failed: Value = serde_json::from_str(&replies.next().context("Socket closed")??)?;
    assert!(failed["error"].is_object());
    let initialize = json!({"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"codex-mcp-client","version":"1"}}});
    writeln!(socket, "{initialize}")?;
    let initialized: Value = serde_json::from_str(&replies.next().context("Socket closed")??)?;
    assert_eq!(initialized["result"]["protocolVersion"], "2025-11-25");
    writeln!(
        broker.child.stdin.as_mut().unwrap(),
        "{}",
        json!({"op":"checkClients"})
    )?;
    let report = loop {
        let v = next()?;
        if v.get("harnesses").is_some() {
            break v;
        }
    };
    assert_eq!(report["harnessConnections"], json!({}));

    writeln!(
        socket,
        "{}",
        json!({"jsonrpc":"2.0","method":"notifications/initialized"})
    )?;
    let event = loop {
        let v = next()?;
        if v.get("harnessConnections").is_some() {
            break v;
        }
    };
    event["harnessConnections"]["Codex"]
        .as_str()
        .context("Missing legacy confirmation")?
        .parse::<jiff::Timestamp>()?;
    assert!(event["harnessConnections"].get("Cursor").is_none());

    let list = json!({"jsonrpc":"2.0","id":3,"method":"tools/list","params":{"_meta":{
        "io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{},
        "io.modelcontextprotocol/clientInfo":{"name":"cursor-vscode","version":"1"}}}});
    writeln!(socket, "{list}")?;
    let listed: Value = serde_json::from_str(&replies.next().context("Socket closed")??)?;
    assert!(listed["result"]["tools"].is_array());
    let event = loop {
        let v = next()?;
        if v.get("harnessConnections").is_some() {
            break v;
        }
    };
    event["harnessConnections"]["Cursor"]
        .as_str()
        .context("Missing modern confirmation")?
        .parse::<jiff::Timestamp>()?;
    drop(replies);
    drop(socket);
    writeln!(
        broker.child.stdin.as_mut().unwrap(),
        "{}",
        json!({"op":"checkClients"})
    )?;
    let refreshed = loop {
        let v = next()?;
        if v.get("harnesses").is_some() {
            break v;
        }
    };
    assert_eq!(refreshed["harnessConnections"], event["harnessConnections"]);
    Ok(())
}

#[test]
fn cli_import_selects_one_source_and_preserves_client_settings() -> Result<()> {
    let home = PathBuf::from("/tmp").join(format!("hub-import-{}", uuid::Uuid::new_v4().simple()));
    fs::create_dir_all(home.join(".cursor"))?;
    fs::create_dir_all(home.join(".codex"))?;
    let old_profile = home.join("Library/Application Support/MCP Hub");
    fs::create_dir_all(&old_profile)?;
    fs::write(
        old_profile.join("config.json"),
        r#"{"mcpServers":{"legacy":{"command":"true"}}}"#,
    )?;
    let cursor = r#"{"mcpServers":{"docs":{"command":"/usr/bin/true"},"hub":{"command":"mcp-hub","args":["--stdio"]}}}"#;
    let codex = "[mcp_servers.docs]\nurl = 'https://example.test/mcp'\nhttp_headers = { Authorization = 'fixture-secret' }";
    fs::write(home.join(".cursor/mcp.json"), cursor)?;
    fs::write(home.join(".codex/config.toml"), codex)?;
    let cli = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_mcp-hub"))
            .args(args)
            .env_clear()
            .env("HOME", &home)
            .current_dir(&home)
            .output()
    };

    let listing = cli(&["import"])?;
    assert!(listing.status.success());
    let listed = String::from_utf8(listing.stdout)?;
    assert!(listed.contains("docs\tCursor"));
    assert!(listed.contains("docs\tCodex"));
    assert!(!listed.contains("fixture-secret"));
    assert!(!listed.contains("hub\tCursor"));
    assert!(!cli(&["import", "docs"])?.status.success());
    assert!(!home.join(".mcp-hub/config.json").exists());
    assert!(
        cli(&["import", "docs", "--source", "Codex"])?
            .status
            .success()
    );
    assert!(
        !cli(&["import", "docs", "--file", ".cursor/mcp.json"])?
            .status
            .success()
    );
    assert!(
        cli(&[
            "import",
            "docs",
            "--file",
            ".cursor/mcp.json",
            "--as",
            "local-docs"
        ])?
        .status
        .success()
    );
    let config: Value = serde_json::from_slice(&fs::read(home.join(".mcp-hub/config.json"))?)?;
    assert!(config["mcpServers"].get("legacy").is_none());
    assert_eq!(
        config["mcpServers"]["docs"]["headers"]["Authorization"],
        "fixture-secret"
    );
    assert_eq!(
        config["mcpServers"]["local-docs"]["command"],
        "/usr/bin/true"
    );
    assert_eq!(fs::read_to_string(home.join(".cursor/mcp.json"))?, cursor);
    assert_eq!(fs::read_to_string(home.join(".codex/config.toml"))?, codex);
    fs::remove_dir_all(home)?;
    Ok(())
}

#[test]
fn cli_manages_one_profile_offline_and_in_the_running_gateway() -> Result<()> {
    let exe = env!("CARGO_BIN_EXE_mcp-hub");
    let dir = PathBuf::from("/tmp").join(format!("hub-cli-{}", uuid::Uuid::new_v4().simple()));
    fs::create_dir(&dir)?;
    let cli = |args: &[&str]| {
        Command::new(exe)
            .args(args)
            .env("MCP_HUB_HOME", &dir)
            .env("HOME", &dir)
            .current_dir(&dir)
            .output()
    };
    let status = cli(&["status", "--json"])?;
    assert!(status.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&status.stdout)?,
        json!({"running":false,"servers":[]})
    );
    assert!(!dir.join("config.json").exists());
    assert!(cli(&["install-cli"])?.status.success());
    assert!(cli(&["install-cli"])?.status.success());
    assert_eq!(
        fs::canonicalize(dir.join(".local/bin/mh"))?,
        fs::canonicalize(exe)?
    );
    assert!(
        cli(&["add", "docs", "--url", "http://127.0.0.1:1/mcp"])?
            .status
            .success()
    );
    let saved = fs::read(dir.join("config.json"))?;
    assert!(!cli(&["add", "docs", "--", "/bin/false"])?.status.success());
    assert!(
        !cli(&["add", "loop", "--", exe, "--stdio"])?
            .status
            .success()
    );
    assert_eq!(fs::read(dir.join("config.json"))?, saved);
    fs::write(
        dir.join("paused.json"),
        r#"{"command":"/bin/false","enabled":false,"env":{"TOKEN":"fixture-secret"}}"#,
    )?;
    let profile_for_cleanup = dir.clone();
    let child = Command::new(exe)
        .arg("--broker")
        .env("MCP_HUB_HOME", &dir)
        .env("HOME", &dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut broker = RunningBroker {
        dir: profile_for_cleanup,
        child,
    };
    let mut events = BufReader::new(broker.child.stdout.take().unwrap()).lines();
    let first: Value = serde_json::from_str(&events.next().context("Gateway stopped")??)?;
    assert_eq!(first["servers"][0]["name"], "docs");
    assert!(
        cli(&["add", "--paused", "--config", "paused.json"])?
            .status
            .success()
    );
    let result = cli(&["status", "--json", "--", "--paused"])?;
    assert!(result.status.success());
    let status: Value = serde_json::from_slice(&result.stdout)?;
    assert_eq!(status["running"], true);
    assert_eq!(status["servers"].as_array().unwrap().len(), 1);
    assert_eq!(status["servers"][0]["status"], "Disabled");
    assert!(status["servers"][0]["totalTools"].is_null());
    let listed = cli(&["list", "--json"])?;
    assert_eq!(
        serde_json::from_slice::<Value>(&listed.stdout)?["servers"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert!(!String::from_utf8(listed.stdout)?.contains("fixture-secret"));
    loop {
        let snapshot: Value = serde_json::from_str(&events.next().context("Gateway stopped")??)?;
        if snapshot["servers"]
            .as_array()
            .is_some_and(|ss| ss.iter().any(|s| s["name"] == "--paused"))
        {
            break;
        }
    }
    drop(broker.child.stdin.take());
    assert!(broker.child.wait()?.success());
    assert!(!dir.join("cli.sock").exists());
    let result = cli(&["status", "--json"])?;
    let status: Value = serde_json::from_slice(&result.stdout)?;
    assert_eq!(status["running"], false);
    assert_eq!(status["servers"].as_array().unwrap().len(), 2);
    Ok(())
}
