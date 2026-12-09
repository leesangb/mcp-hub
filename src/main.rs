mod cli;
mod daemon;
mod gateway;
mod tui;
mod ui;

use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::env;
use std::fs;
use std::io;
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};

fn home() -> PathBuf {
    PathBuf::from(env::var_os("HOME").expect("HOME is required"))
}
fn directory() -> PathBuf {
    env::var_os("MCP_HUB_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join("Library/Application Support/MCP Hub"))
}
fn agent_entry() -> Result<Value> {
    let mut entry = serde_json::json!({"command": env::current_exe()?, "args":["--stdio"]});
    let dir = directory();
    if dir != home().join("Library/Application Support/MCP Hub") {
        entry["env"] = serde_json::json!({"MCP_HUB_HOME": dir});
    }
    Ok(entry)
}
const UPSTREAM_SOCKET: &str = "MCP_HUB_UPSTREAM_SOCKET";

fn bridge() -> Result<()> {
    let endpoint = directory().join("agent.sock");
    if let Some(parent) = env::var_os(UPSTREAM_SOCKET)
        && endpoint
            .canonicalize()
            .is_ok_and(|path| path == PathBuf::from(parent))
    {
        bail!("Cannot connect an upstream process back to the same hub");
    }
    daemon::ensure_running()?;
    let mut socket =
        UnixStream::connect(endpoint).context("Could not connect to the MCP gateway")?;
    let mut input = socket.try_clone()?;
    std::thread::spawn(move || {
        let _ = io::copy(&mut io::stdin().lock(), &mut input);
        let _ = input.shutdown(Shutdown::Write);
    });
    io::copy(&mut socket, &mut io::stdout().lock())?;
    Ok(())
}

fn login_path() -> PathBuf {
    home().join("Library/LaunchAgents/local.mcp-hub.desktop.plist")
}

fn login_item(path: &Path, exe: &Path, enable: bool) -> Result<()> {
    if !enable {
        if path.is_file() {
            fs::remove_file(path)?;
        }
        return Ok(());
    }
    let mut data = plist::Dictionary::new();
    data.insert("Label".into(), "local.mcp-hub.desktop".into());
    data.insert(
        "ProgramArguments".into(),
        plist::Value::Array(vec![
            exe.to_string_lossy().into_owned().into(),
            "--background".into(),
        ]),
    );
    data.insert("RunAtLoad".into(), true.into());
    fs::create_dir_all(path.parent().unwrap())?;
    let temp = path.with_extension("plist.new");
    plist::to_file_xml(&temp, &plist::Value::Dictionary(data))?;
    fs::rename(temp, path)?;
    Ok(())
}

fn main() -> Result<()> {
    let arg = env::args().nth(1);
    match arg.as_deref() {
        Some("--stdio") => bridge(),
        Some("--broker" | "--daemon") => tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?
            .block_on(gateway::run(
                directory(),
                arg.as_deref() == Some("--daemon"),
            )),
        None => {
            let invocation = env::args_os().next().unwrap_or_default();
            match Path::new(&invocation).file_name().and_then(|n| n.to_str()) {
                Some("mh") => cli::start_gateway(),
                Some("mcp-tui") => tui::run(),
                _ => {
                    ui::run(false);
                    Ok(())
                }
            }
        }
        Some("--background") => {
            ui::run(true);
            Ok(())
        }
        _ => cli::run(&env::args().skip(1).collect::<Vec<_>>()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_item_starts_this_app_in_background_and_can_be_disabled() -> Result<()> {
        let dir = env::temp_dir().join(format!("mcp-hub-plist-{}", std::process::id()));
        let path = dir.join("local.mcp-hub.desktop.plist");
        let exe = Path::new("/Applications/mcp-hub.app/Contents/MacOS/mcp-hub");
        login_item(&path, exe, true)?;
        let plist = plist::Value::from_file(&path)?;
        let keys = plist.as_dictionary().unwrap();
        assert_eq!(keys["RunAtLoad"].as_boolean(), Some(true));
        assert_eq!(
            keys["ProgramArguments"].as_array().unwrap(),
            &[
                plist::Value::String(exe.display().to_string()),
                plist::Value::String("--background".into()),
            ]
        );
        login_item(&path, exe, false)?;
        assert!(!path.exists());
        fs::remove_dir(dir)?;
        Ok(())
    }
}
