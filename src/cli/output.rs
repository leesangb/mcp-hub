use anyhow::{Result, ensure};
use clap::ArgMatches;
use serde_json::{Value, json};
use std::{
    env, fmt,
    io::{self, IsTerminal, Write},
};
use unicode_width::UnicodeWidthStr;

pub fn printable(s: &str) -> String {
    let mut out = String::new();
    for ch in s.chars() {
        if ch.is_control()
            || matches!(ch,'\u{ad}'|'\u{61c}'|'\u{200b}'..='\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2060}'..='\u{206f}'|'\u{feff}')
        {
            out.extend(ch.escape_default());
        } else {
            out.push(ch);
        }
    }
    out
}

#[derive(Debug)]
pub struct Failure(pub &'static str, pub u8, pub String);
impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.2)
    }
}
impl std::error::Error for Failure {}
pub fn usage(msg: impl Into<String>) -> anyhow::Error {
    Failure("invalid_arguments", 2, msg.into()).into()
}

pub fn stdout_error(e: io::Error) -> anyhow::Error {
    if e.kind() == io::ErrorKind::BrokenPipe {
        Failure("closed_stdout", 0, String::new()).into()
    } else {
        e.into()
    }
}

pub fn write_line(text: &str) -> Result<()> {
    writeln!(io::stdout().lock(), "{text}").map_err(stdout_error)?;
    Ok(())
}

pub fn interactive(args: &ArgMatches) -> bool {
    let forced = args.get_one::<bool>("non-interactive").copied();
    let agent = [
        "CODEX_CI",
        "CODEX_THREAD_ID",
        "CLAUDECODE",
        "CURSOR_AGENT",
        "OPENCODE",
        "AI_AGENT",
    ]
    .iter()
    .any(|k| env::var_os(k).is_some());
    !super::commands::enabled(args, "json")
        && forced != Some(true)
        && (!agent || forced == Some(false))
        && env::var_os("CI").is_none()
        && io::stdin().is_terminal()
        && io::stderr().is_terminal()
}

pub struct Output {
    pub json: bool,
    pub rich: bool,
    pub interactive: bool,
    pub color: bool,
    pub styled_stderr: bool,
    pub rich_stderr: bool,
    pub effect_started: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub context: Vec<String>,
    fields: Vec<String>,
}
impl Output {
    pub fn new(m: &ArgMatches) -> Self {
        let rich = env::var("TERM").as_deref() != Ok("dumb")
            && env::var("MCP_HUB_ACCESSIBLE").as_deref() != Ok("1");
        let color = !super::commands::enabled(m, "no-color")
            && env::var_os("NO_COLOR").is_none_or(|s| s.is_empty())
            && env::var("FORCE_COLOR").as_deref() != Ok("0");
        let mut context = vec![];
        for key in ["cwd", "global-config"] {
            if let Some(value) = m.get_one::<String>(key) {
                context.extend([format!("--{key}"), value.clone()]);
            }
        }
        Self {
            effect_started: Default::default(),
            rich_stderr: rich && io::stderr().is_terminal(),
            styled_stderr: rich && color && io::stderr().is_terminal(),
            context,
            json: super::commands::enabled(m, "json") || m.contains_id("fields"),
            rich: rich && io::stdout().is_terminal(),
            interactive: interactive(m) && !m.contains_id("fields"),
            color,
            fields: m
                .get_one::<String>("fields")
                .into_iter()
                .flat_map(|s| s.split(','))
                .map(|s| s.trim().to_owned())
                .collect(),
        }
    }

    pub fn validate(&self, valid: &[(&str, &str)]) -> Result<()> {
        for field in &self.fields {
            ensure!(
                valid.iter().any(|(k, _)| k == field) || (field == "warnings" && !valid.is_empty()),
                usage(format!(
                    "Unknown field. Valid fields: {}",
                    valid.iter().map(|(k, _)| *k).collect::<Vec<_>>().join(", ")
                ))
            );
        }
        Ok(())
    }

    pub fn document(&self, mut value: Value) -> Result<()> {
        if !self.fields.is_empty()
            && let Some(obj) = value.as_object_mut()
        {
            obj.retain(|k, _| self.fields.contains(k));
        }
        write_line(&if io::stdout().is_terminal() {
            serde_json::to_string_pretty(&value)?
        } else {
            serde_json::to_string(&value)?
        })
    }

    pub fn begin_mutation(&self) {
        self.effect_started
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn warnings(&self, warnings: &[Value]) {
        for w in warnings {
            eprintln!(
                "Warning: {}",
                printable(w["message"].as_str().unwrap_or(""))
            );
        }
    }

    pub fn mutation(
        &self,
        mut result: Value,
        id: &str,
        receipt: &str,
        warnings: &[Value],
    ) -> Result<()> {
        if self.json {
            if !warnings.is_empty() {
                result["warnings"] = json!(warnings);
            }
            return self.document(result);
        }
        self.warnings(warnings);
        let glyph = if self.styled_stderr {
            "\x1b[32m✓\x1b[0m "
        } else if self.rich_stderr {
            "✓ "
        } else {
            ""
        };
        eprintln!("{glyph}{}", printable(receipt));
        if !self.interactive || !io::stdout().is_terminal() {
            write_line(&printable(id))?;
        }
        Ok(())
    }

    pub fn table(&self, headers: &[&str], rows: &[Vec<String>]) -> Result<()> {
        let mut out = io::stdout().lock();
        let mut widths: Vec<_> = headers.iter().map(|s| s.width()).collect();
        if self.rich {
            for row in rows {
                for (width, cell) in widths.iter_mut().zip(row) {
                    *width = (*width).max(cell.width());
                }
            }
        }
        let width =
            terminal_size::terminal_size_of(io::stdout()).map_or(80, |(w, _)| usize::from(w.0));
        if self.rich && widths.iter().sum::<usize>() + 2 * headers.len().saturating_sub(1) > width {
            for (i, row) in rows.iter().enumerate() {
                if i > 0 {
                    writeln!(out).map_err(stdout_error)?;
                }
                for (key, cell) in headers.iter().zip(row) {
                    writeln!(out, "{key}  {cell}").map_err(stdout_error)?;
                }
            }
            return Ok(());
        }
        if self.rich && rows.is_empty() {
            return Ok(());
        }
        let headers = headers.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        for row in std::iter::once(&headers).chain(rows) {
            if !self.rich {
                writeln!(out, "{}", row.join("\t")).map_err(stdout_error)?;
                continue;
            }
            for (i, cell) in row.iter().enumerate() {
                if i + 1 == row.len() {
                    writeln!(out, "{cell}").map_err(stdout_error)?;
                } else {
                    write!(out, "{cell}{}", " ".repeat(widths[i] - cell.width() + 2))
                        .map_err(stdout_error)?;
                }
            }
        }
        Ok(())
    }
}

pub fn next(args: &[&str], context: &[String]) -> Value {
    let mut argv = args.to_vec();
    argv.extend(context.iter().map(String::as_str));
    let command = argv
        .iter()
        .map(|s| {
            if !s.is_empty()
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_@%+=:,./-".contains(&b))
            {
                s.to_string()
            } else if printable(s) != *s {
                "<PATH>".to_string()
            } else {
                format!("'{}'", s.replace('\'', "'\\''"))
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    json!({"command":command,"argv":argv})
}

pub fn fail(err: anyhow::Error, json_mode: bool, help: &[&str], context: &[String]) -> u8 {
    let (reason, code) = err
        .downcast_ref::<Failure>()
        .map(|f| (f.0, f.1))
        .unwrap_or(("operation_failed", 1));
    if code == 0 {
        return 0;
    }
    let message = printable(&format!("{err:#}"));
    let recovery = match reason {
        "not_found" | "conflict" => next(&["mh", "servers", "list"], context),
        "ambiguous_server" => next(&["mh", "servers", "import"], context),
        _ => next(help, context),
    };
    if code == 130 {
        eprintln!("{message}");
        return code;
    }
    if json_mode {
        eprintln!(
            "{}",
            json!({"status":if code==2 || reason=="interactive_required" {"action_required"}else{"error"},"reason":reason,"message":message,"next":[recovery]})
        );
    } else {
        eprintln!(
            "Error: {message}\n  {}",
            recovery["command"].as_str().unwrap_or("mh --help")
        );
    }
    code
}
