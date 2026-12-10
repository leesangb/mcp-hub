use crate::gateway::management::{self, Request};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{self, Read},
    os::unix::fs::symlink,
    path::{Path, PathBuf},
};

const HELP: &str = "mh · MCP Hub

  mh                               Start the shared gateway if needed
  mh tui                           Browse servers, inspect tools and run test calls
  mh app                           Launch MCP Hub or show its window
  mh stop                          Stop the gateway for this profile
  mh status [NAME] [--json]        Gateway and last observed server health
  mh list [--json]                 Registered servers and enabled state
  mh add NAME -- COMMAND [ARGS…]   Register a stdio server from this directory
  mh add NAME --url URL            Register a streamable HTTP server
  mh add NAME --sse URL            Register a legacy SSE server
  mh add NAME --config FILE        Read a hub server JSONC object (- for stdin)
  mh import [NAME] [--file FILE]   List candidates, or copy NAME into the hub
            [--source SOURCE] [--as NEW_NAME]
  mh install-cli                   Link mh into ~/.local/bin";

pub fn installed_path() -> Option<PathBuf> {
    let exe = env::current_exe().and_then(fs::canonicalize).ok()?;
    let path = env::var_os("PATH").unwrap_or_default();
    let directories = [
        crate::home().join(".local/bin"),
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
    ];
    directories
        .into_iter()
        .chain(env::split_paths(&path))
        .map(|dir| dir.join("mh"))
        .find(|link| link.canonicalize().is_ok_and(|target| target == exe))
}

pub fn install_link() -> Result<PathBuf> {
    let exe = env::current_exe()?.canonicalize()?;
    let staged = exe
        .ancestors()
        .any(|p| p.file_name().is_some_and(|n| n == "AppTranslocation"))
        || exe.ancestors().nth(4).is_some_and(|dir| {
            dir.starts_with("/Volumes")
                && fs::read_link(dir.join("Applications"))
                    .is_ok_and(|p| p == Path::new("/Applications"))
        });
    ensure!(
        !staged,
        "Move mcp-hub.app to Applications and reopen it before installing the CLI."
    );
    let link = crate::home().join(".local/bin/mh");
    link_executable(&exe, &link)?;
    // Migrate existing CLI links only when they still identify our former bundle.
    for name in ["mcp-hub", "mcp-tui"] {
        let legacy = crate::home().join(".local/bin").join(name);
        if previous_cli_link(&exe, &legacy) {
            link_executable(&exe, &legacy)?;
        }
    }
    Ok(link)
}

fn previous_cli_link(exe: &Path, link: &Path) -> bool {
    exe.ends_with("mcp-hub.app/Contents/MacOS/mcp-hub")
        && exe.ancestors().nth(4).is_some_and(|dir| {
            fs::read_link(link)
                .is_ok_and(|target| target == dir.join("MCP Hub.app/Contents/MacOS/mcp-hub"))
        })
}

fn link_executable(exe: &Path, link: &Path) -> Result<()> {
    let dir = link.parent().context("Missing CLI directory")?;
    fs::create_dir_all(dir)?;
    if link.canonicalize().is_ok_and(|target| target == exe) {
        return Ok(());
    }
    if let Err(e) = symlink(exe, link) {
        if e.kind() != io::ErrorKind::AlreadyExists {
            return Err(e.into());
        }
        ensure!(
            previous_cli_link(exe, link),
            "Another file already exists at {}.",
            link.display()
        );
        let tmp = dir.join(format!(".mcp-hub-{}", uuid::Uuid::new_v4()));
        symlink(exe, &tmp)?;
        if let Err(err) = fs::rename(&tmp, link) {
            let _ = fs::remove_file(tmp);
            return Err(err.into());
        }
    }
    Ok(())
}

fn install() -> Result<()> {
    let link = install_link()?;
    let dir = link.parent().unwrap();
    println!("CLI installed at {}", link.display());
    if !env::split_paths(&env::var_os("PATH").unwrap_or_default()).any(|p| p == dir) {
        println!(
            r#"Add this line to ~/.zshrc and run it in this shell:
export PATH="$HOME/.local/bin:$PATH""#
        );
    }
    Ok(())
}

fn open_app() -> Result<()> {
    let exe = env::current_exe()?.canonicalize()?;
    let app = exe
        .ancestors()
        .nth(3)
        .filter(|p| {
            p.extension().is_some_and(|ext| ext == "app") && p.join("Contents/MacOS/mcp-hub") == exe
        })
        .context("Install the macOS app and run its bundled CLI to open the desktop window")?;
    crate::daemon::ensure_running()?;
    let mut open = std::process::Command::new("/usr/bin/open");
    if let Some(profile) = env::var_os("MCP_HUB_HOME") {
        let mut setting = std::ffi::OsString::from("MCP_HUB_HOME=");
        setting.push(std::path::absolute(profile)?);
        open.arg("--env").arg(setting);
    }
    open.arg(app);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(4);
    loop {
        let result = open.output()?;
        let message = String::from_utf8_lossy(&result.stderr);
        if result.status.success() {
            eprint!("{message}");
            return Ok(());
        }
        // Launch Services can return procNotFound while the first launch is registering the app.
        if !message.contains("-600") || std::time::Instant::now() >= deadline {
            bail!("macOS could not open {}: {}", app.display(), message.trim());
        }
        std::thread::sleep(std::time::Duration::from_millis(150));
    }
}

fn entry(args: &[String]) -> Result<Value> {
    match args {
        [flag, cmd, rest @ ..] if flag == "--" => {
            Ok(json!({"command":cmd,"args":rest,"cwd":env::current_dir()?}))
        }
        [flag, url] if flag == "--url" => Ok(json!({"url":url})),
        [flag, url] if flag == "--sse" => Ok(json!({"type":"sse","url":url})),
        [flag, file] if flag == "--config" => {
            let mut src: Box<dyn Read> = if file == "-" {
                Box::new(io::stdin())
            } else {
                Box::new(
                    fs::File::open(Path::new(file)).context("Could not open server JSON file")?,
                )
            };
            let mut data = Vec::new();
            (&mut src).take(1024 * 1024 + 1).read_to_end(&mut data)?;
            ensure!(data.len() <= 1024 * 1024, "Server JSON exceeds 1 MiB");
            crate::gateway::parse_settings(
                std::str::from_utf8(&data).context("Expected UTF-8 server settings")?,
            )
        }
        _ => bail!("Expected -- COMMAND [ARGS…], --url URL, --sse URL or --config FILE"),
    }
}

fn printable(s: &str) -> String {
    let mut text = String::new();
    for ch in s.chars() {
        if ch.is_control() {
            text.extend(ch.escape_default());
        } else {
            text.push(ch);
        }
    }
    text
}

fn import(args: &[String]) -> Result<()> {
    let (mut name, mut file, mut source, mut rename) = (None, None, None, None);
    let mut args = args.iter().map(String::as_str);
    while let Some(arg) = args.next() {
        let slot = match arg {
            "--" if name.is_none() => {
                name = Some(args.next().context("Expected a server name after --")?);
                ensure!(args.next().is_none(), "Expected one server name after --");
                break;
            }
            "--file" => &mut file,
            "--source" => &mut source,
            "--as" => &mut rename,
            _ if !arg.starts_with('-') && name.is_none() => {
                name = Some(arg);
                continue;
            }
            _ => bail!("Unexpected argument. Run mh import --help."),
        };
        ensure!(slot.is_none(), "Duplicate option {arg}");
        *slot = Some(
            args.next()
                .filter(|v| !v.starts_with("--"))
                .with_context(|| format!("Missing value for {arg}"))?,
        );
    }
    ensure!(
        name.is_some() || rename.is_none(),
        "--as requires a server name"
    );
    let dir = crate::directory();
    let (mut candidates, warnings) = management::import_candidates(&dir, file)?;
    for warning in warnings {
        eprintln!("{}", printable(&warning));
    }
    candidates.retain(|c| source.is_none_or(|s| c["source"] == s));
    let Some(name) = name else {
        if candidates.is_empty() {
            println!("No import candidates found.");
        } else {
            println!("SERVER\tSOURCE\tFILE");
            for c in candidates {
                println!(
                    "{}\t{}\t{}",
                    printable(c["name"].as_str().unwrap_or("")),
                    printable(c["source"].as_str().unwrap_or("")),
                    printable(c["path"].as_str().unwrap_or(""))
                );
            }
        }
        return Ok(());
    };
    let mut matches = candidates.into_iter().filter(|c| c["name"] == name);
    let mut candidate = matches
        .next()
        .context("No matching server. Run mh import to list candidates.")?;
    ensure!(
        matches.next().is_none(),
        "Multiple servers match. Select the FILE with --file or the SOURCE with --source."
    );
    let destination = rename.unwrap_or(name);
    management::execute(
        &dir,
        Request::Add {
            name: destination.into(),
            entry: candidate["entry"].take(),
        },
    )?;
    println!("Imported {}", printable(destination));
    Ok(())
}

pub fn start_gateway() -> Result<()> {
    crate::daemon::ensure_running()?;
    println!("Gateway running.");
    Ok(())
}

pub fn run(args: &[String]) -> Result<()> {
    let (cmd, tail) = args.split_first().context("Missing command")?;
    match cmd.as_str() {
        _ if tail == ["--help"] || tail == ["-h"] => {
            println!("{HELP}");
            return Ok(());
        }
        "--help" | "-h" | "help" => {
            println!("{HELP}");
            return Ok(());
        }
        "daemon" if tail.is_empty() => return start_gateway(),
        "stop" | "close" if tail.is_empty() => {
            crate::daemon::stop()?;
            println!("Gateway stopped.");
            return Ok(());
        }
        "install-cli" if tail.is_empty() => return install(),
        "app" | "open" if tail.is_empty() => return open_app(),
        "import" => return import(tail),
        "tui" if tail.is_empty() => return crate::tui::run(),
        "add" => {
            let (name, options) = tail.split_first().context(
                "Usage: mh add NAME -- COMMAND [ARGS…] | --url URL | --sse URL | --config FILE",
            )?;
            management::execute(
                &crate::directory(),
                Request::Add {
                    name: name.clone(),
                    entry: entry(options)?,
                },
            )?;
            println!("Added {}", printable(name));
            return Ok(());
        }
        "list" | "status" => {}
        _ => bail!("Unknown command or arguments. Run mh --help."),
    }
    let mut name = None;
    let mut as_json = false;
    let mut positional = false;
    for arg in tail {
        if !positional && arg == "--" {
            positional = true;
        } else if !positional && arg == "--json" {
            as_json = true;
        } else if cmd == "status" && name.is_none() && (positional || !arg.starts_with("--")) {
            name = Some(arg);
        } else {
            bail!("Unexpected argument. Run mh --help.");
        }
    }
    let mut report = management::execute(&crate::directory(), Request::Inspect)?;
    let running = report["running"] == true;
    let servers = report["servers"]
        .as_array_mut()
        .context("Invalid gateway response")?;
    if let Some(name) = name {
        servers.retain(|s| s["name"].as_str() == Some(name));
        ensure!(!servers.is_empty(), "Unknown server: {}", printable(name));
    }
    if as_json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else if cmd == "list" {
        if servers.is_empty() {
            println!("No registered servers.");
        } else {
            println!("SERVER\tTRANSPORT\tENABLED");
            for s in servers {
                println!(
                    "{}\t{}\t{}",
                    printable(s["name"].as_str().unwrap_or("")),
                    s["transport"].as_str().unwrap_or("-"),
                    if s["enabled"] == true { "yes" } else { "no" }
                );
            }
        }
    } else {
        println!(
            "Gateway {}{}",
            if running { "running" } else { "stopped" },
            if name.is_none() {
                format!(
                    " · {}/{} connected",
                    servers
                        .iter()
                        .filter(|s| s["status"] == "Connected")
                        .count(),
                    servers.len()
                )
            } else {
                String::new()
            }
        );
        if !servers.is_empty() {
            println!("SERVER\tSTATUS\tTOOLS (ON/TOTAL)\tLAST CHECKED (UTC)");
        }
        for s in servers {
            let tools = match (s["enabledTools"].as_u64(), s["totalTools"].as_u64()) {
                (Some(on), Some(total)) => format!("{on}/{total}"),
                _ => "-".into(),
            };
            println!(
                "{}\t{}\t{}\t{}",
                printable(s["name"].as_str().unwrap_or("")),
                printable(s["status"].as_str().unwrap_or("-")),
                tools,
                s["lastChecked"].as_str().unwrap_or("-")
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod install_tests {
    use super::*;

    #[test]
    fn renamed_bundle_claims_only_its_previous_cli_link() -> Result<()> {
        let root = env::temp_dir()
            .canonicalize()?
            .join(format!("cli-link-{}", uuid::Uuid::new_v4()));
        let exe = root.join("mcp-hub.app/Contents/MacOS/mcp-hub");
        let old = root.join("MCP Hub.app/Contents/MacOS/mcp-hub");
        let link = root.join("bin/mcp-hub");
        fs::create_dir_all(exe.parent().unwrap())?;
        fs::write(&exe, b"new binary")?;
        fs::create_dir_all(link.parent().unwrap())?;
        symlink(&old, &link)?;
        link_executable(&exe, &link)?;
        assert_eq!(fs::read_link(&link)?, exe);
        link_executable(&exe, &link)?;
        fs::remove_file(&link)?;
        fs::write(&link, b"unrelated")?;
        assert!(link_executable(&exe, &link).is_err());
        assert_eq!(fs::read(&link)?, b"unrelated");
        fs::remove_dir_all(root)?;
        Ok(())
    }
}
