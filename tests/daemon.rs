use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    os::unix::net::UnixStream,
    path::PathBuf,
    process::{Command, Stdio},
    time::Duration,
};

struct Profile(PathBuf);
impl Profile {
    fn command(&self, name: &str) -> Command {
        let mut cmd = Command::new(name);
        cmd.env("HOME", &self.0)
            .env("MCP_HUB_HOME", self.0.join("hub"));
        cmd
    }
}
impl Drop for Profile {
    fn drop(&mut self) {
        let _ = self
            .command(env!("CARGO_BIN_EXE_mcp-hub"))
            .arg("stop")
            .output();
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn simultaneous_clients_share_one_service_until_explicit_stop() -> Result<()> {
    let profile =
        Profile(PathBuf::from("/tmp").join(format!("hub-life-{}", uuid::Uuid::new_v4().simple())));
    fs::create_dir(&profile.0)?;
    let exe = env!("CARGO_BIN_EXE_mcp-hub");
    let cli = |args: &[&str]| -> Result<Value> {
        let out = profile.command(exe).args(args).output()?;
        ensure!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(serde_json::from_slice(&out.stdout).unwrap_or(Value::Null))
    };
    cli(&["install-cli"])?;
    let alias = profile.0.join(".local/bin/mh");
    assert_eq!(cli(&["status", "--json"])?["running"], false);
    assert!(!profile.0.join("hub/daemon.plist").exists());

    let mut starters = Vec::new();
    for _ in 0..5 {
        starters.push(
            profile
                .command(alias.to_str().unwrap())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()?,
        );
    }
    for child in starters {
        let out = child.wait_with_output()?;
        ensure!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let socket_path = profile.0.join("hub/desktop.sock");
    let mut connection = UnixStream::connect(&socket_path)?;
    connection.set_read_timeout(Some(Duration::from_secs(4)))?;
    let mut events = BufReader::new(connection.try_clone()?).lines();
    assert!(
        serde_json::from_str::<Value>(&events.next().context("Missing snapshot")??)?["servers"]
            .is_array()
    );
    cli(&["daemon"])?;
    // An existing client must remain usable when another client asks to start the gateway.
    writeln!(
        connection,
        "{}",
        json!({"op":"setHealthInterval","minutes":15})
    )?;
    loop {
        let event: Value =
            serde_json::from_str(&events.next().context("Desktop connection interrupted")??)?;
        if event["healthCheckIntervalMinutes"] == 15 {
            break;
        }
    }
    drop(connection);
    drop(events);
    assert_eq!(cli(&["status", "--json"])?["running"], true);
    for _ in 0..2 {
        assert!(
            profile
                .command(alias.to_str().unwrap())
                .arg("stop")
                .status()?
                .success()
        );
        assert_eq!(cli(&["status", "--json"])?["running"], false);
        assert!(!socket_path.exists());
    }
    Ok(())
}
