use super::*;
use clap::error::{ContextKind, ContextValue, ErrorKind};

// Discover only the output format and the help target even when full parsing fails.
// The command tree determines which tokens are options, values, or subcommands.
struct Discovery<'a> {
    cmd: &'a Command,
    path: Vec<&'a str>,
    unknown: Option<String>,
    help: bool,
    version: bool,
    json: bool,
}
fn discover<'a>(root: &'a Command, argv: &[String]) -> Discovery<'a> {
    let mut d = Discovery {
        cmd: root,
        path: vec![],
        unknown: None,
        help: false,
        version: false,
        json: false,
    };
    let tokens = clap_lex::RawArgs::new(argv);
    let mut cursor = tokens.cursor();
    while let Some(token) = tokens.next(&mut cursor) {
        if token.is_escape() {
            break;
        }
        let mut options = vec![];
        if let Some((Ok(name), attached)) = token.to_long() {
            if let Some(arg) = d.cmd.get_arguments().find(|a| a.get_long() == Some(name)) {
                options.push((arg, attached));
            }
        } else if let Some(mut cluster) = token.to_short() {
            while let Some(Ok(short)) = cluster.next_flag() {
                if let Some(arg) = d.cmd.get_arguments().find(|a| a.get_short() == Some(short)) {
                    let value = if arg.is_require_equals_set() {
                        None
                    } else {
                        cluster.next_value_os()
                    };
                    options.push((arg, value));
                }
            }
        } else if let Ok(name) = token.to_value() {
            if d.unknown.is_none()
                && let Some(child) = d.cmd.find_subcommand(name)
            {
                d.cmd = child;
                d.path.push(child.get_name());
            } else if d.cmd.has_subcommands()
                && d.cmd.get_positionals().next().is_none()
                && d.unknown.is_none()
            {
                d.unknown = Some(printable(name));
            }
        }
        for (arg, attached) in options {
            let enabled = attached != Some(std::ffi::OsStr::new("false"));
            match arg.get_id().as_str() {
                "json" => d.json = enabled,
                "no-json" => d.json = !enabled,
                "fields" => d.json = true,
                "help" => d.help = enabled,
                "no-help" => d.help = !enabled,
                "version" => d.version = enabled,
                "no-version" => d.version = !enabled,
                _ => {}
            }
            if !arg.is_require_equals_set()
                && attached.is_none()
                && tokens.peek(&cursor).is_some_and(|t| {
                    !t.is_escape() && t.to_long().is_none() && t.to_short().is_none()
                })
            {
                tokens.next(&mut cursor);
            }
        }
    }
    d
}

fn help(root: &Command, cmd: &Command, path: &str, out: &Output) -> Result<()> {
    if out.json {
        let info = commands::describe(cmd, path);
        let keys = info
            .as_object()
            .unwrap()
            .keys()
            .map(|s| (s.as_str(), ""))
            .collect::<Vec<_>>();
        out.validate(&keys)?;
        return out.document(info);
    }
    let mut cmd = cmd.clone();
    let usage = cmd.render_usage().to_string();
    let mut lines = vec![
        usage.trim_start_matches("Usage: ").to_owned(),
        cmd.get_about().map(ToString::to_string).unwrap_or_default(),
    ];
    if path.is_empty() {
        for (heading, names) in [
            ("Gateway", vec!["start", "status", "stop"]),
            ("Server management", vec!["servers"]),
            ("Interfaces", vec!["app", "tui", "cli"]),
            ("Reference", vec!["help"]),
        ] {
            lines.push(format!("\n{heading}:"));
            for n in names {
                let c = root.find_subcommand(n).unwrap();
                lines.push(format!("  {n:<14}{}", c.get_about().unwrap()));
            }
        }
    } else if cmd.has_subcommands() {
        lines.push("\nCommands:".into());
        for c in cmd.get_subcommands().filter(|c| !c.is_hide_set()) {
            let n = c.get_name();
            let shortcut = if ["list", "add", "import"].contains(&n) {
                format!(" (mh {n})")
            } else {
                String::new()
            };
            lines.push(format!("  {n:<10}{}{shortcut}", c.get_about().unwrap()));
        }
    }
    for (heading, pos, global) in [
        ("Arguments", true, false),
        ("Options", false, false),
        ("Global options", false, true),
    ] {
        if global && !path.is_empty() {
            lines.push("\nGlobal options:\n  See mh --help".into());
            continue;
        }
        let mut args: Vec<_> = cmd
            .get_arguments()
            .filter(|a| !a.is_hide_set() && a.is_positional() == pos && a.is_global_set() == global)
            .collect();
        args.sort_by_key(|a| a.get_long().unwrap_or(a.get_id().as_str()));
        if !args.is_empty() {
            lines.push(format!("\n{heading}:"));
        }
        for a in args {
            let mut spec = if pos {
                String::new()
            } else {
                format!(
                    "{}--{}",
                    a.get_short().map(|s| format!("-{s}, ")).unwrap_or_default(),
                    a.get_long().unwrap()
                )
            };
            if a.get_action().takes_values() && !a.is_require_equals_set() {
                if !pos {
                    spec.push(' ')
                }
                spec.push_str(&format!(
                    "<{}>",
                    a.get_value_names()
                        .and_then(|n| n.first())
                        .map(|s| s.as_str())
                        .unwrap_or(a.get_id().as_str())
                ));
            }
            let msg = a.get_help().map(ToString::to_string).unwrap_or_default();
            if spec.len().max(24) + msg.len() > 76 {
                lines.push(format!("  {spec}\n    {msg}"))
            } else {
                lines.push(format!("  {spec:<24}{msg}"))
            }
        }
    }
    let examples = commands::examples(path);
    if !examples.is_empty() {
        lines.push("\nExamples:".into());
        for example in examples {
            lines.push(format!("    {example}"));
        }
    }
    lines.push(format!("\nLearn more: {}", commands::DOCS));
    if out.rich && out.color {
        for line in &mut lines {
            if line.starts_with('\n') && line.ends_with(':') {
                *line = format!("\n\x1b[1;35m{}\x1b[0m", line.trim_start());
            }
        }
    }
    write_line(&lines.join("\n"))
}

fn reference<'a>(
    root: &'a Command,
    m: &ArgMatches,
    out: &Output,
    recovery: &mut Vec<&'a str>,
) -> Result<()> {
    let path = m
        .get_many::<String>("path")
        .into_iter()
        .flatten()
        .map(String::as_str)
        .collect::<Vec<_>>();
    if super::commands::enabled(m, "all") {
        out.validate(commands::fields("help", false))?;
        ensure!(path.is_empty(), usage("Use either --all or a command path"));
        let rows = commands::catalog(root, "");
        if out.json {
            return out.document(json!({"commands":rows}));
        }
        for row in rows {
            write_line(&format!(
                "{}  {}",
                row["path"].as_str().unwrap(),
                row["summary"].as_str().unwrap()
            ))?;
        }
        return Ok(());
    }
    let mut cmd = root;
    let mut names = vec![];
    for part in path {
        recovery.clear();
        recovery.push("mh");
        recovery.extend(&names);
        recovery.push("--help");
        cmd = cmd
            .find_subcommand(part)
            .ok_or_else(|| usage(format!("Unknown command: {}", printable(part))))?;
        names.push(cmd.get_name());
    }
    help(root, cmd, &names.join(" "), out)
}

fn search(root: &Command, input: &str, out: &Output) -> Result<()> {
    out.validate(commands::fields("help search", false))?;
    let query = input.to_lowercase();
    let rows: Vec<_> = commands::catalog(root, "")
        .into_iter()
        .filter(|r| {
            ["path", "summary", "examples"]
                .iter()
                .any(|k| r[k].to_string().to_lowercase().contains(&query))
        })
        .take(10)
        .map(|r| json!({"path":r["path"],"summary":r["summary"]}))
        .collect();
    if out.json {
        return out.document(json!({"commands":rows}));
    }
    if rows.is_empty() {
        return write_line(&format!("No commands match \"{}\".", printable(input)));
    }
    for r in rows {
        write_line(&format!(
            "{}  {}",
            r["path"].as_str().unwrap(),
            r["summary"].as_str().unwrap()
        ))?;
    }
    Ok(())
}

pub fn run(args: &[String]) -> ExitCode {
    let mut root = commands::tree();
    root.build();
    let parsed = root
        .clone()
        .try_get_matches_from(std::iter::once("mh").chain(args.iter().map(String::as_str)));
    let mut cmd = &root;
    let mut names = vec![];
    let mut leaf = parsed.as_ref().ok();
    while let Some((name, child)) = leaf.and_then(ArgMatches::subcommand) {
        cmd = cmd.find_subcommand(name).unwrap();
        names.push(cmd.get_name());
        leaf = Some(child);
    }
    // Clap validates required values before returning matches. If parsing failed,
    // recover only the reference target and output mode, never execute the input.
    let fallback = parsed.as_ref().err().map(|_| discover(&root, args));
    if let Some(d) = &fallback {
        cmd = d.cmd;
        names = d.path.clone();
    }
    let path = names.join(" ");
    let mut recovery = vec!["mh"];
    recovery.extend(&names);
    recovery.push("--help");
    let defaults = root
        .clone()
        .try_get_matches_from(if fallback.as_ref().is_some_and(|d| d.json) {
            vec!["mh", "--json"]
        } else {
            vec!["mh"]
        })
        .expect("root has no required options");
    let m = leaf.unwrap_or(&defaults);
    let out = Output::new(m);
    let result = (|| -> Result<()> {
        if let Some(unknown) = fallback.as_ref().and_then(|d| d.unknown.as_ref()) {
            return Err(usage(format!("Unknown command: {unknown}")));
        }
        if super::commands::enabled(m, "help") || fallback.as_ref().is_some_and(|d| d.help) {
            return help(&root, cmd, &path, &out);
        }
        if super::commands::enabled(m, "version") || fallback.as_ref().is_some_and(|d| d.version) {
            out.validate(&[("version", "string")])?;
            return if out.json {
                out.document(json!({"version":env!("CARGO_PKG_VERSION")}))
            } else {
                write_line(env!("CARGO_PKG_VERSION"))
            };
        }
        if let Err(e) = &parsed {
            let detail = match e.kind() {
                ErrorKind::MissingRequiredArgument => {
                    let input = match e.get(ContextKind::InvalidArg) {
                        Some(ContextValue::Strings(v)) => v.join(", "),
                        _ => "an argument".into(),
                    };
                    format!("Missing {input} for mh {path}.")
                }
                ErrorKind::ArgumentConflict => "The supplied options conflict.".into(),
                ErrorKind::UnknownArgument => {
                    let key = match e.get(ContextKind::InvalidArg) {
                        Some(ContextValue::String(s)) => s.split('=').next().unwrap_or(""),
                        _ => "",
                    };
                    if key.starts_with('-') {
                        format!("Unknown option: {key}")
                    } else {
                        "Unexpected positional argument.".into()
                    }
                }
                _ => "Invalid command arguments.".into(),
            };
            return Err(usage(detail));
        }
        match path.as_str() {
            "help search" => search(&root, value(m, "query").unwrap(), &out),
            "help" => reference(&root, m, &out, &mut recovery),
            "servers" | "cli" => help(&root, cmd, &path, &out),
            _ => run_command(if path.is_empty() { "start" } else { &path }, m, &out),
        }
    })();
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => ExitCode::from(output::fail(e, out.json, &recovery, &out.context)),
    }
}
