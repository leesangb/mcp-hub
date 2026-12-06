mod ui;

use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::env;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::net::Shutdown;
use std::os::unix::{fs::DirBuilderExt, net::UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};

fn home() -> PathBuf {
    PathBuf::from(env::var_os("HOME").expect("HOME is required"))
}
fn directory() -> PathBuf {
    env::var_os("MCP_HUB_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join("Library/Application Support/MCP Hub"))
}
fn bridge() -> Result<()> {
    let mut socket = UnixStream::connect(directory().join("agent.sock"))
        .context("Open MCP Hub to connect the agent")?;
    let mut input = socket.try_clone()?;
    std::thread::spawn(move || {
        let _ = io::copy(&mut io::stdin().lock(), &mut input);
        let _ = input.shutdown(Shutdown::Write);
    });
    io::copy(&mut socket, &mut io::stdout().lock())?;
    Ok(())
}

struct Broker {
    child: Child,
    input: Option<ChildStdin>,
    _lock: File,
}
impl Broker {
    fn start() -> Result<(Self, async_channel::Receiver<String>)> {
        let dir = directory();
        DirBuilder::new().recursive(true).mode(0o700).create(&dir)?;
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join("hub.lock"))?;
        lock.try_lock().context("Another MCP Hub is running")?;
        let exe = env::current_exe()?;
        let bundled = exe.parent().unwrap().join("../Resources/broker.cjs");
        let script = if bundled.is_file() {
            bundled
        } else {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("broker/main.mjs")
        };
        let mut paths: Vec<_> =
            env::split_paths(&env::var_os("PATH").unwrap_or_default()).collect();
        paths.extend([
            home().join(".volta/bin"),
            home().join(".local/bin"),
            home().join(".bun/bin"),
            "/opt/homebrew/bin".into(),
            "/usr/local/bin".into(),
        ]);
        let mut child = Command::new("node")
            .arg(script)
            .env("PATH", env::join_paths(paths)?)
            .env("MCP_HUB_HOME", &dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .context("Could not start Node.js. Install Node.js 22 or later")?;
        let input = child.stdin.take();
        let output = child.stdout.take().unwrap();
        let (tx, rx) = async_channel::unbounded();
        std::thread::spawn(move || {
            for line in BufReader::new(output).lines().map_while(Result::ok) {
                if tx.send_blocking(line).is_err() {
                    break;
                }
            }
        });
        Ok((
            Self {
                child,
                input,
                _lock: lock,
            },
            rx,
        ))
    }
    fn send(&mut self, action: Value) -> Result<()> {
        writeln!(self.input.as_mut().context("Gateway stopped")?, "{action}")?;
        Ok(())
    }
}
impl Drop for Broker {
    fn drop(&mut self) {
        drop(self.input.take());
        let _ = self.child.wait();
    }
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
    match env::args().nth(1).as_deref() {
        Some("--stdio") => bridge(),
        None => {
            ui::run(false);
            Ok(())
        }
        Some("--background") => {
            ui::run(true);
            Ok(())
        }
        _ => bail!("Usage: mcp-hub [--stdio | --background]"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_item_starts_this_app_in_background_and_can_be_disabled() -> Result<()> {
        let dir = env::temp_dir().join(format!("mcp-hub-plist-{}", std::process::id()));
        let path = dir.join("local.mcp-hub.desktop.plist");
        let exe = Path::new("/Applications/MCP Hub.app/Contents/MacOS/mcp-hub");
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
