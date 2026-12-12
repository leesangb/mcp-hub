use clap::{Arg, ArgAction, Command, ValueHint, builder::NonEmptyStringValueParser};
use serde_json::{Value, json};

pub const DOCS: &str = "https://github.com/leesangb/mcp-hub/blob/main/docs/cli.md";

fn option(name: &'static str, hint: &'static str, help: &'static str) -> Arg {
    Arg::new(name)
        .long(name)
        .value_name(hint)
        .value_parser(NonEmptyStringValueParser::new())
        .help(help)
}

fn flag(name: &'static str, help: &'static str) -> Arg {
    Arg::new(name)
        .long(name)
        .num_args(0..=1)
        .require_equals(true)
        .default_missing_value("true")
        .default_value("false")
        .value_parser(clap::value_parser!(bool))
        .help(help)
}

fn page(command: Command) -> Command {
    command
        .arg(
            option(
                "limit",
                "COUNT",
                "Maximum rows per page (default: 50, cap: 1000)",
            )
            .conflicts_with("all"),
        )
        .arg(option("next", "CURSOR", "Continue a previous page"))
        .arg(flag("all", "Return every matching row"))
        .arg(negation("no-all", "all"))
}

fn negation(name: &'static str, positive: &'static str) -> Arg {
    flag(name, "Negate the corresponding option")
        .overrides_with(positive)
        .hide(true)
}

pub fn enabled(m: &clap::ArgMatches, id: &str) -> bool {
    let negative = match id {
        "json" => "no-json",
        "debug" => "no-debug",
        "help" => "no-help",
        "version" => "no-version",
        "all" => "no-all",
        "no-color" => "color",
        _ => return m.get_flag(id),
    };
    if m.try_get_one::<bool>(negative).is_ok()
        && m.value_source(negative) == Some(clap::parser::ValueSource::CommandLine)
    {
        return !m.get_flag(negative);
    }
    m.get_flag(id)
}

fn server_name() -> Arg {
    Arg::new("name")
        .value_name("NAME")
        .value_parser(NonEmptyStringValueParser::new())
        .help("Registered server name")
}

fn servers() -> Command {
    Command::new("servers")
        .alias("server")
        .about("Manage registered MCP servers")
        .subcommand(page(
            Command::new("list")
                .alias("ls")
                .about("List registered servers by name"),
        ))
        .subcommand(
            Command::new("inspect")
                .about("Show the last observed health and tool counts for one server")
                .arg(server_name().required(true)),
        )
        .subcommand(
            Command::new("add")
                .override_usage("mh servers add <NAME> [OPTIONS] [-- <COMMAND> [ARGS]...]")
                .about("Register a server in this profile")
                .arg(server_name().allow_hyphen_values(true).required(true))
                .arg(option("url", "URL", "Streamable HTTP endpoint").value_hint(ValueHint::Url))
                .arg(option("sse", "URL", "Legacy SSE endpoint").value_hint(ValueHint::Url))
                .arg(
                    option(
                        "config",
                        "FILE",
                        "Read a JSONC server object from a file, or - for stdin",
                    )
                    .value_hint(ValueHint::FilePath),
                )
                .arg(
                    Arg::new("child")
                        .value_name("COMMAND")
                        .last(true)
                        .num_args(1..)
                        .help("Stdio program and its literal arguments"),
                )
                .group(
                    clap::ArgGroup::new("transport")
                        .args(["url", "sse", "config", "child"])
                        .required(true),
                ),
        )
        .subcommand(page(
            Command::new("import")
                .about("List import candidates in discovery order, or copy one named server")
                .arg(server_name())
                .arg(
                    option(
                        "file",
                        "FILE",
                        "Read a client configuration file, or - for stdin",
                    )
                    .value_hint(ValueHint::FilePath),
                )
                .arg(option("source", "SOURCE", "Select a discovery source"))
                .arg(option("as", "NAME", "Register the server under this name").requires("name")),
        ))
}

pub fn tree() -> Command {
    let servers = servers();
    let mut root = Command::new("mh")
        .about("Run a shared MCP gateway on this Mac")
        .max_term_width(80)
        .disable_help_flag(true)
        .disable_version_flag(true)
        .disable_help_subcommand(true)
        .arg(
            flag("help", "Show help without performing the operation")
                .short('h')
                .global(true),
        )
        .arg(
            flag("version", "Print the installed version")
                .short('v')
                .global(true),
        )
        .arg(flag("json", "Write one JSON document").global(true))
        .arg(
            option(
                "fields",
                "FIELDS",
                "Select comma-separated top-level JSON fields",
            )
            .global(true),
        )
        .arg(
            option("cwd", "DIR", "Resolve relative paths from this directory")
                .global(true)
                .value_hint(ValueHint::DirPath),
        )
        .arg(
            option(
                "global-config",
                "DIR",
                "Use this hub profile (default: MCP_HUB_HOME or ~/.mcp-hub)",
            )
            .short('Q')
            .global(true)
            .value_hint(ValueHint::DirPath),
        )
        .arg(
            flag("debug", "Write the resolved command path to stderr")
                .short('d')
                .global(true),
        )
        .arg(flag("no-color", "Disable terminal colors").global(true))
        .arg(
            Arg::new("non-interactive")
                .long("non-interactive")
                .global(true)
                .num_args(0..=1)
                .require_equals(true)
                .default_missing_value("true")
                .value_parser(clap::value_parser!(bool))
                .help("Disable interactive UI"),
        )
        .arg(negation("no-json", "json").global(true))
        .arg(negation("no-debug", "debug").global(true))
        .arg(negation("no-help", "help").global(true))
        .arg(negation("no-version", "version").global(true))
        .arg(negation("color", "no-color").global(true))
        .subcommand(
            Command::new("start")
                .alias("daemon")
                .about("Start the shared gateway if needed (default)"),
        )
        .subcommand(
            Command::new("stop")
                .alias("close")
                .about("Stop the gateway for this profile"),
        )
        .subcommand(
            Command::new("status")
                .about("Read gateway status and last observed server health")
                .arg(server_name()),
        )
        .subcommand(Command::new("tui").about("Open the interactive terminal UI"))
        .subcommand(
            Command::new("app")
                .alias("open")
                .about("Show the desktop application"),
        )
        .subcommand(Command::new("install-cli").about("Link mh into ~/.local/bin"))
        .subcommand(
            Command::new("completion")
                .about("Print a shell completion script")
                .arg(
                    Arg::new("shell")
                        .required(true)
                        .value_parser(clap::value_parser!(clap_complete::Shell)),
                ),
        )
        .subcommand(
            Command::new("help")
                .about("Browse or search the offline command reference")
                .subcommand(
                    Command::new("search")
                        .about("Find up to ten commands by path, summary, or example")
                        .arg(Arg::new("query").value_name("QUERY").required(true)),
                )
                .arg(flag("all", "Show the complete command reference"))
                .arg(negation("no-all", "all"))
                .arg(Arg::new("path").num_args(0..).value_name("PATH")),
        );
    for name in ["add", "list", "import"] {
        let mut shortcut = servers.find_subcommand(name).unwrap().clone().hide(true);
        if name != "add" {
            shortcut = shortcut.mut_arg("limit", |a| {
                a.help("Maximum rows (default: all, explicit cap: 1000)")
            });
        }
        root = root.subcommand(shortcut);
    }
    let cli = Command::new("cli")
        .about("Install the command-line link and generate completions")
        .subcommand(
            root.find_subcommand("install-cli")
                .unwrap()
                .clone()
                .name("install"),
        )
        .subcommand(root.find_subcommand("completion").unwrap().clone());
    root.mut_subcommand("install-cli", |c| c.hide(true))
        .mut_subcommand("completion", |c| c.hide(true))
        .subcommand(cli)
        .subcommand(servers)
}

pub fn fields(path: &str, named: bool) -> &'static [(&'static str, &'static str)] {
    match path {
        "" => fields("start", false),
        "help search" | "help" => &[("commands", "Command[]")],
        "status" => &[("running", "boolean"), ("servers", "Server[]")],
        "servers list" | "list" => &[
            ("running", "boolean"),
            ("servers", "Server[]"),
            ("pagination", "Pagination"),
        ],
        "servers inspect" => &[("server", "Server"), ("running", "boolean")],
        "servers import" | "import" if !named => {
            &[("candidates", "Candidate[]"), ("pagination", "Pagination")]
        }
        "servers import" | "import" | "servers add" | "add" => &[
            ("server", "ServerIdentity"),
            ("outcome", "string"),
            ("next", "Next[]"),
        ],
        "start" | "stop" => &[
            ("gateway", "Gateway"),
            ("outcome", "string"),
            ("next", "Next[]"),
        ],
        "cli install" | "install-cli" => &[("cli", "Cli"), ("outcome", "string")],
        "app" => &[("app", "App"), ("outcome", "string")],
        _ => &[],
    }
}

pub fn examples(path: &str) -> &'static [&'static str] {
    match path {
        "servers add" | "add" => &[
            "mh servers add docs --url https://example.com/mcp",
            "mh servers add local -- /usr/bin/true",
            "mh servers add local --config -",
        ],
        "servers import" | "import" => &[
            "mh servers import --file .mcp.json",
            "mh servers import docs --file .mcp.json",
        ],
        "servers list" | "list" => &["mh servers list --limit 10 --json"],
        "servers inspect" => &["mh servers inspect docs --json"],
        "status" => &["mh status --json"],
        "cli completion" | "completion" => &["mh cli completion zsh"],
        "help" => &["mh help search server", "mh help --all --json"],
        _ => &[],
    }
}

pub fn describe(cmd: &Command, path: &str) -> Value {
    let params = |pos: bool| {
        cmd.get_arguments()
            .filter(|a| a.is_positional() == pos && !a.is_hide_set())
            .map(|a| {
                let defaults = a
                    .get_default_values()
                    .iter()
                    .map(|s| s.to_string_lossy())
                    .collect::<Vec<_>>();
                let values = a.get_possible_values();
                json!({
                    "name":a.get_long().unwrap_or(a.get_id().as_str()),
                    "short":a.get_short(),
                    "type":if a.is_require_equals_set(){"boolean"}else{"string"},
                    "valueHint":a.get_value_names().and_then(|v|v.first()).map(|s|s.as_str()),
                    "required":a.is_required_set(),
                    "description":a.get_help().map(ToString::to_string),
                    "default":defaults.first(),
                    "acceptedValues":values.iter().map(|v|v.get_name()).collect::<Vec<_>>(),
                    "repeatable":matches!(a.get_action(),ArgAction::Append),
                    "deprecated":false
                })
            })
            .collect::<Vec<_>>()
    };
    let schema = |named| {
        fields(path, named)
            .iter()
            .map(|(k, t)| ((*k).to_owned(), json!({"type":t,"secret":false})))
            .collect::<serde_json::Map<_, _>>()
    };
    let mut info = json!({"path":format!("mh {path}").trim_end(),"summary":cmd.get_about().map(ToString::to_string),"lifecycle":null,
        "subcommands":cmd.get_subcommands().filter(|c|!c.is_hide_set()).map(|c|c.get_name()).collect::<Vec<_>>(),
        "arguments":params(true),"options":params(false),"resultSchema":schema(false),"examples":examples(path)});
    if path.ends_with("import") {
        info["namedResultSchema"] = schema(true).into();
    }
    info["shortcuts"] = match path {
        "servers list" => json!(["mh list"]),
        "servers import" => json!(["mh import"]),
        "servers add" => json!(["mh add"]),
        "start" => json!(["mh"]),
        "cli install" => json!(["mh install-cli"]),
        "cli completion" => json!(["mh completion"]),
        _ => json!([]),
    };
    info
}

pub fn catalog(cmd: &Command, path: &str) -> Vec<Value> {
    let mut rows = vec![describe(cmd, path)];
    for child in cmd.get_subcommands().filter(|c| !c.is_hide_set()) {
        rows.extend(catalog(
            child,
            format!("{path} {}", child.get_name()).trim_start(),
        ));
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_published_example_parses_without_running_the_command() {
        let mut tree = tree();
        tree.build();
        for command in catalog(&tree, "") {
            for example in command["examples"].as_array().unwrap() {
                let example = example.as_str().unwrap();
                tree.clone()
                    .try_get_matches_from(example.split_ascii_whitespace())
                    .unwrap_or_else(|e| panic!("{example}: {e}"));
            }
        }
    }
}
