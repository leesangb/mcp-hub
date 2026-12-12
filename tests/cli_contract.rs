use anyhow::Result;
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    os::fd::{FromRawFd, OwnedFd},
    path::Path,
    process::{Command, Output, Stdio},
};

fn cli(home: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_mcp-hub"));
    cmd.env_clear().env("HOME", home).current_dir(home);
    cmd
}
fn result(out: Output) -> Result<Value> {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.stderr.is_empty());
    assert_eq!(out.stdout.iter().filter(|b| **b == b'\n').count(), 1);
    Ok(serde_json::from_slice(&out.stdout)?)
}
fn error(out: Output, code: i32) -> Result<Value> {
    assert_eq!(out.status.code(), Some(code), "{out:?}");
    assert!(out.stdout.is_empty());
    assert_eq!(out.stderr.iter().filter(|b| **b == b'\n').count(), 1);
    Ok(serde_json::from_slice(&out.stderr)?)
}

#[test]
fn offline_discovery_and_errors_never_start_the_gateway() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let home = dir.path();
    let help = result(
        cli(home)
            .args(["servers", "add", "--invalid", "--help", "--json"])
            .output()?,
    )?;
    assert_eq!(help["path"], "mh servers add");
    assert!(help["resultSchema"]["outcome"].is_object());
    let catalog = result(cli(home).args(["help", "--all", "--json"]).output()?)?;
    assert!(
        catalog["commands"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c == &help)
    );
    let found = result(
        cli(home)
            .args(["help", "search", "stdio", "--json"])
            .output()?,
    )?;
    assert!(found["commands"].is_array());
    let version = result(
        cli(home)
            .args(["servers", "inspect", "-v", "--json"])
            .output()?,
    )?;
    assert_eq!(version, json!({"version":env!("CARGO_PKG_VERSION")}));
    assert_eq!(
        error(
            cli(home)
                .args(["servers", "missing", "--help", "--json"])
                .output()?,
            2
        )?["next"][0]["argv"],
        json!(["mh", "servers", "--help"])
    );
    for args in [
        ["servers", "list", "--unknown=fixture-secret", "--json"],
        ["--json", "--fields", "bogus", "stop"],
    ] {
        let failure = error(cli(home).args(args).output()?, 2)?;
        assert!(!failure.to_string().contains("fixture-secret"));
    }
    assert_eq!(
        error(cli(home).args(["tui", "--json"]).output()?, 2)?["reason"],
        "interactive_required"
    );
    assert_eq!(
        error(
            cli(home)
                .args(["add", "bad", "--url", "invalid", "--json"])
                .output()?,
            2
        )?["reason"],
        "invalid_config"
    );
    assert!(!home.join(".mcp-hub").exists());
    Ok(())
}

#[test]
fn explicit_import_reports_bad_files_and_returns_only_public_candidate_fields() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let home = dir.path();
    fs::write(
        home.join("client.json"),
        "{\n\"secret\": \"fixture-secret\",\n]",
    )?;
    let failure = error(
        cli(home)
            .args(["import", "--file", "client.json", "--json"])
            .output()?,
        1,
    )?;
    assert_eq!(failure["reason"], "invalid_config");
    assert!(failure["message"].as_str().unwrap().contains("line"));
    assert!(!failure.to_string().contains("fixture-secret"));
    fs::write(
        home.join("client.json"),
        r#"{"mcpServers":{"docs":{"url":"https://example.test/mcp","headers":{"Authorization":"fixture-secret"}}}}"#,
    )?;
    let listed = result(
        cli(home)
            .args(["servers", "import", "--file=client.json", "--json"])
            .output()?,
    )?;
    assert_eq!(listed["candidates"][0]["name"], "docs");
    assert_eq!(listed["candidates"][0].as_object().unwrap().len(), 3);
    assert!(!listed.to_string().contains("fixture-secret"));
    let saved = result(
        cli(home)
            .args(["import", "docs", "--file", "client.json", "--json"])
            .output()?,
    )?;
    assert_eq!(saved["outcome"], "imported");
    assert!(!saved.to_string().contains("fixture-secret"));
    let conflict = error(
        cli(home)
            .args(["import", "docs", "--file", "client.json", "--json"])
            .output()?,
        1,
    )?;
    assert_eq!(conflict["reason"], "conflict");
    Ok(())
}

#[test]
fn pagination_preserves_filters_order_and_page_size_and_refuses_a_changed_collection() -> Result<()>
{
    let tmp = tempfile::tempdir()?;
    let home = tmp.path();
    fs::write(
        home.join("client.json"),
        r#"{"mcpServers":{"one":{"command":"true"},"two":{"command":"true"},"three":{"command":"true"}}}"#,
    )?;
    let first = result(
        cli(home)
            .args([
                "server",
                "import",
                "--file",
                "client.json",
                "--limit=1",
                "--json",
            ])
            .output()?,
    )?;
    let cursor = first["pagination"]["next"].as_str().unwrap();
    let second = result(
        cli(home)
            .args(["servers", "import", "--next", cursor, "--json"])
            .output()?,
    )?;
    assert_eq!(second["candidates"].as_array().unwrap().len(), 1);
    assert_ne!(first["candidates"][0], second["candidates"][0]);
    error(
        cli(home)
            .args([
                "servers",
                "import",
                "--next",
                cursor,
                "--source",
                "Elsewhere",
                "--json",
            ])
            .output()?,
        2,
    )?;
    fs::write(home.join("client.json"), r#"{"mcpServers":{}}"#)?;
    error(
        cli(home)
            .args(["servers", "import", "--next", cursor, "--json"])
            .output()?,
        2,
    )?;
    let empty = cli(home).args(["list"]).output()?;
    assert!(empty.status.success());
    assert_eq!(empty.stdout, b"SERVER\tTRANSPORT\tENABLED\n");
    assert!(String::from_utf8(empty.stderr)?.contains("No registered servers"));
    Ok(())
}

#[test]
fn stdio_arguments_profiles_and_machine_receipts_round_trip() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path();
    fs::create_dir(home.join("working dir"))?;
    let added = cli(home)
        .args([
            "--cwd",
            "working dir",
            "-Q",
            "profile",
            "add",
            "tool",
            "--",
            "/bin/echo",
            "two words",
            "--json",
            "--help",
            "$(pwd)",
        ])
        .output()?;
    assert!(added.status.success());
    assert_eq!(added.stdout, b"tool\n");
    assert_eq!(added.stderr, b"Added tool\n");
    let config: Value =
        serde_json::from_slice(&fs::read(home.join("working dir/profile/config.json"))?)?;
    assert_eq!(
        config["mcpServers"]["tool"]["args"],
        json!(["two words", "--json", "--help", "$(pwd)"])
    );
    assert!(
        config["mcpServers"]["tool"]["cwd"]
            .as_str()
            .unwrap()
            .ends_with("/working dir")
    );
    let list = result(
        cli(home)
            .args([
                "servers",
                "ls",
                "--cwd",
                "working dir",
                "-Q",
                "profile",
                "--fields",
                "servers",
            ])
            .output()?,
    )?;
    assert_eq!(list.as_object().unwrap().len(), 1);
    assert_eq!(list["servers"][0]["name"], "tool");
    let stop = result(cli(home).args(["stop", "--json"]).output()?)?;
    assert_eq!(stop["outcome"], "unchanged");
    assert!(!home.join(".mcp-hub").exists());
    Ok(())
}

#[test]
fn terminal_presentation_and_ci_interaction_are_independent() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path();
    for (args, vars, code, color) in [
        (vec!["--help"], vec![], 0, true),
        (vec!["--help", "--no-color"], vec![], 0, false),
        (vec!["--help"], vec![("TERM", "dumb")], 0, false),
        (vec!["tui"], vec![("CI", "1")], 2, false),
        (vec!["tui"], vec![("CLAUDECODE", "1")], 2, false),
        (vec!["tui", "--non-interactive"], vec![], 2, false),
        (vec!["status", "--json"], vec![], 0, false),
    ] {
        let (mut master, mut slave) = (-1, -1);
        let rc = unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if rc != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let mut reader = unsafe { fs::File::from_raw_fd(master) };
        let terminal = unsafe { OwnedFd::from_raw_fd(slave) };
        let mut prog = cli(home);
        prog.args(&args)
            .env("TERM", "xterm-256color")
            .envs(vars)
            .stdin(terminal.try_clone()?)
            .stdout(terminal.try_clone()?)
            .stderr(terminal);
        let mut child = prog.spawn()?;
        drop(prog);
        let mut bytes = Vec::new();
        // Darwin can leave an idle PTY master readable only after its slave is reopened.
        unsafe {
            libc::fcntl(master, libc::F_SETFL, libc::O_NONBLOCK);
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let exit = loop {
            match reader.read_to_end(&mut bytes) {
                Err(e)
                    if e.kind() == std::io::ErrorKind::WouldBlock
                        || e.raw_os_error() == Some(libc::EIO) => {}
                r => {
                    r?;
                }
            }
            if let Some(exit) = child.try_wait()? {
                let _ = reader.read_to_end(&mut bytes);
                break exit;
            }
            if std::time::Instant::now() > deadline {
                child.kill()?;
                child.wait()?;
                panic!("TTY command did not exit: {args:?}");
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        let text = String::from_utf8(bytes)?;
        assert_eq!(exit.code(), Some(code), "{text}");
        assert_eq!(text.contains('\x1b'), color, "{args:?}");
        if args.contains(&"--json") {
            assert!(text.lines().count() > 1);
            assert_eq!(serde_json::from_str::<Value>(&text)?["running"], false);
        }
    }
    assert!(!home.join(".mcp-hub").exists());
    Ok(())
}

#[test]
fn canceled_payload_has_one_machine_error_and_no_side_effects() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut child = cli(tmp.path())
        .args(["add", "docs", "--config", "-", "--json", "--debug"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    use std::io::{BufRead, BufReader};
    let mut stderr = BufReader::new(child.stderr.take().unwrap());
    let mut line = String::new();
    stderr.read_line(&mut line)?;
    assert!(line.contains("Debug:"));
    child.stdin.as_mut().unwrap().write_all(b"{")?;
    unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
    let exit = child.wait()?;
    assert_eq!(exit.code(), Some(143));
    line.clear();
    stderr.read_to_string(&mut line)?;
    let canceled: Value = serde_json::from_str(&line)?;
    assert_eq!(canceled["reason"], "canceled");
    assert_eq!(canceled["data"]["remote"], "none");
    assert!(!tmp.path().join(".mcp-hub").exists());
    Ok(())
}

#[test]
fn closed_stdout_keeps_a_successful_mutation_and_a_quiet_read() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    for args in [
        vec!["add", "docs", "--url", "https://example.test/mcp", "--json"],
        vec!["list", "--json"],
    ] {
        let mut fds = [-1; 2];
        if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        drop(unsafe { OwnedFd::from_raw_fd(fds[0]) });
        let writer = unsafe { OwnedFd::from_raw_fd(fds[1]) };
        let out = cli(tmp.path())
            .args(args)
            .stdout(writer)
            .stderr(Stdio::piped())
            .spawn()?
            .wait_with_output()?;
        assert!(out.status.success());
        assert!(out.stderr.is_empty());
    }
    let row = result(
        cli(tmp.path())
            .args(["servers", "inspect", "docs", "--json"])
            .output()?,
    )?;
    assert_eq!(row["server"]["name"], "docs");
    Ok(())
}

#[test]
fn streamed_import_selects_a_candidate_without_leaking_its_environment() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut child = cli(tmp.path())
        .args(["servers", "import", "docs", "--file", "-", "--json"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    child.stdin.take().unwrap().write_all(
        br#"{"mcpServers":{"docs":{"command":"true","env":{"KEY":"fixture-secret"}}}}"#,
    )?;
    let saved = result(child.wait_with_output()?)?;
    assert_eq!(saved["server"]["name"], "docs");
    assert!(!saved.to_string().contains("fixture-secret"));
    Ok(())
}
