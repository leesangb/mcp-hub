use crate::gateway::management::{self, Request};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{self, IsTerminal, Read},
    os::unix::fs::symlink,
    path::{Path, PathBuf},
};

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
    install().map(|(path, _)| path)
}

fn install() -> Result<(PathBuf, bool)> {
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
    let mut changed = link_executable(&exe, &link)?;
    // Migrate existing CLI links only when they still identify our former bundle.
    for name in ["mcp-hub", "mcp-tui"] {
        let legacy = crate::home().join(".local/bin").join(name);
        if previous_cli_link(&exe, &legacy) {
            changed |= link_executable(&exe, &legacy)?;
        }
    }
    Ok((link, changed))
}

fn previous_cli_link(exe: &Path, link: &Path) -> bool {
    exe.ends_with("mcp-hub.app/Contents/MacOS/mcp-hub")
        && exe.ancestors().nth(4).is_some_and(|dir| {
            fs::read_link(link)
                .is_ok_and(|target| target == dir.join("MCP Hub.app/Contents/MacOS/mcp-hub"))
        })
}

fn link_executable(exe: &Path, link: &Path) -> Result<bool> {
    let dir = link.parent().context("Missing CLI directory")?;
    fs::create_dir_all(dir)?;
    if link.canonicalize().is_ok_and(|target| target == exe) {
        return Ok(false);
    }
    if let Err(e) = symlink(exe, link) {
        if e.kind() != io::ErrorKind::AlreadyExists {
            return Err(e.into());
        }
        if link.canonicalize().is_ok_and(|target| target == exe) {
            return Ok(false);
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
    Ok(true)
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
            return Ok(());
        }
        // Launch Services can return procNotFound while the first launch is registering the app.
        if !message.contains("-600") || std::time::Instant::now() >= deadline {
            bail!("macOS could not open {}: {}", app.display(), message.trim());
        }
        std::thread::sleep(std::time::Duration::from_millis(150));
    }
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

mod commands;
pub(crate) mod output;
use clap::{ArgMatches, Command};
use output::{Failure, Output, next, printable, usage, write_line};
use std::process::ExitCode;

fn value<'a>(m: &'a ArgMatches, key: &str) -> Option<&'a str> {
    m.get_one::<String>(key).map(String::as_str)
}

fn entry(m: &ArgMatches) -> Result<Value> {
    if let Some(mut args) = m.get_many::<String>("child") {
        return Ok(
            json!({"command":args.next(),"args":args.collect::<Vec<_>>(),"cwd":env::current_dir()?}),
        );
    }
    if let Some(url) = value(m, "url") {
        return Ok(json!({"url":url}));
    }
    if let Some(url) = value(m, "sse") {
        return Ok(json!({"type":"sse","url":url}));
    }
    let file = value(m, "config").context("Missing server configuration")?;
    let mut input: Box<dyn Read> = if file == "-" {
        ensure!(
            !io::stdin().is_terminal(),
            Failure(
                "missing_input",
                2,
                "Pipe a JSONC server object to stdin or supply --config FILE".into()
            )
        );
        Box::new(io::stdin())
    } else {
        let kind = fs::metadata(file).with_context(|| format!("Could not open {file}"))?;
        ensure!(
            kind.is_file(),
            usage("Supply a regular file or - for stdin")
        );
        Box::new(fs::File::open(file).with_context(|| format!("Could not open {file}"))?)
    };
    let mut bytes = Vec::new();
    (&mut input).take(1024 * 1024 + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= 1024 * 1024,
        usage("Server configuration exceeds 1 MiB")
    );
    crate::gateway::parse_settings(
        std::str::from_utf8(&bytes).map_err(|_| usage("Expected UTF-8 server settings"))?,
    )
    .map_err(|e| Failure("invalid_config", 2, format!("{file}: {e}")).into())
}

fn resolve_context(m: &ArgMatches) -> Result<()> {
    if let Some(cwd) = value(m, "cwd") {
        env::set_current_dir(cwd)
            .with_context(|| format!("Could not use working directory {cwd}"))?;
    }
    ensure!(
        env::var_os("HOME").is_some_and(|s| !s.is_empty()),
        usage("Set HOME to your home directory")
    );
    let profile = value(m, "global-config")
        .map(std::ffi::OsString::from)
        .or_else(|| env::var_os("MCP_HUB_HOME"));
    if let Some(dir) = profile {
        ensure!(
            !dir.is_empty(),
            usage("Supply a nonempty profile directory")
        );
        let dir = std::path::absolute(dir)?;
        // CLI dispatch runs on the main thread before the gateway, AppKit, or TUI starts.
        unsafe { env::set_var("MCP_HUB_HOME", dir) }
    }
    Ok(())
}

fn run_command(path: &str, m: &ArgMatches, out: &Output) -> Result<()> {
    let named = m
        .try_get_one::<String>("name")
        .ok()
        .flatten()
        .map(String::as_str);
    out.validate(commands::fields(path, named.is_some()))?;
    if matches!(path, "completion" | "cli completion") && out.json {
        return Err(usage("This command uses its own output format"));
    }
    if matches!(path, "completion" | "cli completion") {
        let shell = *m.get_one::<clap_complete::Shell>("shell").unwrap();
        let mut bytes = Vec::new();
        clap_complete::generate(shell, &mut commands::tree(), "mh", &mut bytes);
        use std::io::Write;
        io::stdout()
            .lock()
            .write_all(&bytes)
            .map_err(output::stdout_error)?;
        return Ok(());
    }
    if path == "tui" && !(out.interactive && out.rich) {
        return Err(Failure(
            "interactive_required",
            2,
            "The TUI needs an interactive terminal. Use mh status or mh servers list in scripts."
                .into(),
        )
        .into());
    }
    resolve_context(m)?;
    let paging = matches!(path, "servers list" | "list" | "import" | "servers import");
    let page = if paging {
        Some(Page::parse(m, named.is_some(), path)?)
    } else {
        None
    };
    signals(path, out)?;
    if commands::enabled(m, "debug") {
        eprintln!("Debug: mh {path}");
    }
    let dir = crate::directory();
    let mut warnings = vec![];
    match path {
        "start" | "stop" => {
            let running = path == "start";
            if running && dir.join("config.json").try_exists()? {
                crate::gateway::read_config(&dir)
                    .map_err(|e| Failure("invalid_config", 1, e.to_string()))?;
            }
            out.begin_mutation();
            let changed = if running {
                crate::daemon::ensure_running()?
            } else {
                crate::daemon::stop()?
            };
            let state = if running { "running" } else { "stopped" };
            let outcome = if !changed {
                "unchanged"
            } else if running {
                "started"
            } else {
                "stopped"
            };
            let id = dir.display().to_string();
            out.mutation(json!({"gateway":{"profile":id,"running":running},"outcome":outcome,"next":[next(&["mh","status"],&out.context)]}),&id,
                &format!("Gateway {}{state}.",if changed{""}else{"already "}),&[])
        }
        "cli install" | "install-cli" => {
            out.begin_mutation();
            let (installed, changed) = install()?;
            let linked = !changed;
            let id = installed.display().to_string();
            if !env::split_paths(&env::var_os("PATH").unwrap_or_default())
                .any(|p| Some(p.as_path()) == installed.parent())
            {
                warnings.push(json!({"reason":"path_missing","message":"Add ~/.local/bin to PATH to run mh by name."}));
            }
            out.mutation(
                json!({"cli":{"path":id},"outcome":if linked{"unchanged"}else{"installed"}}),
                &id,
                &format!(
                    "CLI {} at {id}",
                    if linked {
                        "already installed"
                    } else {
                        "installed"
                    }
                ),
                &warnings,
            )
        }
        "app" => {
            out.begin_mutation();
            open_app()?;
            out.mutation(
                json!({"app":{"name":"MCP Hub"},"outcome":"accepted"}),
                "MCP Hub",
                "Requested the MCP Hub window.",
                &[],
            )
        }
        "tui" => {
            out.begin_mutation();
            crate::tui::run()
        }
        "add" | "servers add" => add(named.unwrap(), entry(m)?, out, &[], false),
        "import" | "servers import" => {
            let page = page.unwrap();
            ensure!(
                page.file.as_deref() != Some("-") || !io::stdin().is_terminal(),
                Failure(
                    "missing_input",
                    2,
                    "Pipe a client configuration to stdin or supply --file FILE".into()
                )
            );
            let (mut candidates, notes) = management::import_candidates(&dir, page.file.as_deref())
                .map_err(|e| Failure("invalid_config", 1, e.to_string()))?;
            warnings.extend(
                notes
                    .into_iter()
                    .map(|message| json!({"reason":"import_warning","message":message})),
            );
            candidates.retain(|c| page.source.as_deref().is_none_or(|s| c["source"] == s));
            if let Some(name) = named {
                let mut matches = candidates.into_iter().filter(|c| c["name"] == name);
                let mut target = matches.next().ok_or_else(|| {
                    Failure("not_found", 1, "No matching import candidate".into())
                })?;
                ensure!(
                    matches.next().is_none(),
                    Failure(
                        "ambiguous_server",
                        2,
                        "Multiple candidates match. Select one with --file or --source.".into()
                    )
                );
                return add(
                    value(m, "as").unwrap_or(name),
                    target["entry"].take(),
                    out,
                    &warnings,
                    true,
                );
            }
            let mut rows = candidates
                .into_iter()
                .map(|c| json!({"name":c["name"],"source":c["source"],"path":c["path"]}))
                .collect();
            let pagination = page.apply(&mut rows, &dir, "import", &mut warnings)?;
            if out.json {
                let mut doc = json!({"candidates":rows,"pagination":pagination});
                if !warnings.is_empty() {
                    doc["warnings"] = warnings.into();
                }
                return out.document(doc);
            }
            out.warnings(&warnings);
            if rows.is_empty() {
                eprintln!(
                    "No import candidates found. Select a client configuration with --file FILE."
                );
            }
            out.table(
                &["SERVER", "SOURCE", "FILE"],
                &columns(&rows, &["name", "source", "path"]),
            )?;
            page_hint("import", &pagination, out);
            Ok(())
        }
        "list" | "servers list" | "status" | "servers inspect" => {
            let mut report = management::execute(&dir, Request::Inspect).map_err(|e| {
                if dir.join("config.json").is_file()
                    && let Err(cause) = crate::gateway::read_config(&dir)
                {
                    Failure("invalid_config", 1, cause.to_string()).into()
                } else {
                    e
                }
            })?;
            let running = report["running"] == true;
            let servers = report["servers"]
                .as_array_mut()
                .context("Invalid gateway response")?;
            if let Some(name) = named {
                servers.retain(|s| s["name"] == name);
                ensure!(
                    !servers.is_empty(),
                    Failure("not_found", 1, format!("Unknown server: {name}"))
                );
            }
            if let Some(page) = page {
                servers.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
                let pagination = page.apply(servers, &dir, "list", &mut warnings)?;
                if out.json {
                    report["pagination"] = pagination;
                    if !warnings.is_empty() {
                        report["warnings"] = warnings.into();
                    }
                    return out.document(report);
                }
                out.warnings(&warnings);
                if servers.is_empty() {
                    eprintln!("No registered servers. Register one with mh servers add.");
                }
                let rows = servers
                    .iter()
                    .map(|s| {
                        vec![
                            cell(s, "name"),
                            cell(s, "transport"),
                            if s["enabled"] == true {
                                "yes".into()
                            } else {
                                "no".into()
                            },
                        ]
                    })
                    .collect::<Vec<_>>();
                out.table(&["SERVER", "TRANSPORT", "ENABLED"], &rows)?;
                page_hint("list", &pagination, out);
                return Ok(());
            }
            if out.json {
                return out.document(if path == "servers inspect" {
                    json!({"running":running,"server":servers[0]})
                } else {
                    report
                });
            }
            if path == "servers inspect" {
                let s = &servers[0];
                let tools = match (s["enabledTools"].as_u64(), s["totalTools"].as_u64()) {
                    (Some(on), Some(total)) => format!("{on}/{total}"),
                    _ => "-".into(),
                };
                let detail = [
                    ("Server", cell(s, "name")),
                    ("Transport", cell(s, "transport")),
                    ("Enabled", s["enabled"].to_string()),
                    ("Status", cell(s, "status")),
                    ("Tools (on/total)", tools),
                    ("Last checked UTC", cell(s, "lastChecked")),
                ];
                for (label, val) in detail {
                    write_line(&format!("{label:<16}  {val}"))?;
                }
                return Ok(());
            }
            let status = format!(
                "Gateway {} · {}/{} connected",
                if running { "running" } else { "stopped" },
                servers
                    .iter()
                    .filter(|s| s["status"] == "Connected")
                    .count(),
                servers.len()
            );
            if out.rich {
                write_line(&status)?;
            } else {
                eprintln!("{status}");
            }
            let rows = servers
                .iter()
                .map(|s| {
                    let tools = match (s["enabledTools"].as_u64(), s["totalTools"].as_u64()) {
                        (Some(on), Some(total)) => format!("{on}/{total}"),
                        _ => "-".into(),
                    };
                    vec![
                        cell(s, "name"),
                        cell(s, "status"),
                        tools,
                        cell(s, "lastChecked"),
                    ]
                })
                .collect::<Vec<_>>();
            out.table(
                &["SERVER", "STATUS", "TOOLS (ON/TOTAL)", "LAST CHECKED (UTC)"],
                &rows,
            )
        }
        _ => Err(usage("Unknown command")),
    }
}

fn add(name: &str, entry: Value, out: &Output, warnings: &[Value], import: bool) -> Result<()> {
    crate::gateway::validate_server(name, &entry)
        .map_err(|e| Failure("invalid_config", 2, e.to_string()))?;
    out.begin_mutation();
    management::execute(
        &crate::directory(),
        Request::Add {
            name: name.into(),
            entry,
        },
    )
    .map_err(|e| {
        if e.to_string() == "Server already registered" {
            Failure("conflict", 1, e.to_string()).into()
        } else {
            e
        }
    })?;
    let outcome = if import { "imported" } else { "added" };
    let inspect = if !name.starts_with('-')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    {
        next(&["mh", "servers", "inspect", name], &out.context)
    } else {
        next(&["mh", "servers", "list"], &out.context)
    };
    out.mutation(
        json!({"server":{"name":name},"outcome":outcome,"next":[inspect]}),
        name,
        &format!("{} {name}", if import { "Imported" } else { "Added" }),
        warnings,
    )
}

fn cell(row: &Value, k: &str) -> String {
    printable(row[k].as_str().unwrap_or("-"))
}
fn columns(rows: &[Value], keys: &[&str]) -> Vec<Vec<String>> {
    rows.iter()
        .map(|r| keys.iter().map(|k| cell(r, k)).collect())
        .collect()
}

mod page;
use page::{Page, page_hint};

mod dispatch;
pub use dispatch::run;

fn signals(path: &str, out: &Output) -> Result<()> {
    use signal_hook::{
        consts::{SIGHUP, SIGINT, SIGTERM},
        iterator::Signals,
    };
    let mut signals = Signals::new([SIGINT, SIGTERM, SIGHUP])?;
    let tui = path == "tui";
    let json_mode = out.json;
    let effects = out.effect_started.clone();
    let recovery = next(&["mh", "status"], &out.context);
    std::thread::spawn(move || {
        if let Some(signal) = signals.forever().next() {
            if tui {
                let _ = ratatui::try_restore();
            }
            let may_change = effects.load(std::sync::atomic::Ordering::SeqCst);
            let remote = if may_change { "unknown" } else { "none" };
            let message = if may_change {
                "Interrupted. Check the current state before retrying."
            } else {
                "Interrupted."
            };
            if json_mode {
                eprintln!(
                    "{}",
                    json!({"status":"error","reason":"canceled","message":message,"data":{"remote":remote},"next":if may_change{vec![recovery]}else{vec![]}})
                );
            } else {
                eprintln!("{message}");
            }
            std::process::exit(128 + signal);
        }
    });
    Ok(())
}
