# mh CLI

Run `mh` to start the broker for this profile. Run `mh status` to check its state without starting it. Use `mh app` or `mh tui` to manage tools interactively. Closing an interface leaves the broker running. Use `mh stop` to shut it down.

## Register and inspect a server

```sh
mh servers import --file .mcp.json
mh servers import docs --file .mcp.json
mh servers inspect docs --json
```

Listing import candidates exposes their names, source labels, and paths. Importing one copies its settings into the hub. If two clients have a server with the same name, select the source with `--file` or `--source`. To keep both, give one a new name with `--as`.

Use `mh servers add docs --url https://example.com/mcp` for HTTP or replace `--url` with `--sse` for legacy SSE. For stdio, everything following `--` belongs to the program, including options such as `--help`. Its working directory is the invocation's directory.

Use `mh servers add docs --config - < server.jsonc` to supply a UTF-8 server object with headers or environment settings. Input is limited to 1 MiB. `mh servers import --file - < client.json` reads a UTF-8 client configuration from stdin with the same limit. Prefer a file path for client-specific parsing and path resolution. A relative path in a stream uses the invocation's directory.

## Scripts

- `--json` writes a result to stdout. Redirected JSON occupies one line. JSON on a terminal uses two-space indentation. Errors go to stderr as one JSON document with a stable `reason` and a `next` array. Debug output appears only with `--debug`.
- `--fields` selects top-level JSON fields and implies JSON output. For example, `mh status --fields running` returns an object with a boolean `running` field. Separate multiple names with commas.
- A human-format mutation writes its receipt to stderr. In a pipe or non-interactive session, stdout contains the identifier. For example, `name=$(mh add docs --url https://example.com/mcp)` sets `name` to `docs`. Pipe output from a list is TSV with one header row, including when empty.
- `mh servers list` sorts by server name. `mh servers import` follows discovery order. Each defaults to 50 rows. Set `--limit` up to 1000, continue with `--next`, or request `--all`. A JSON page returns a string cursor or null in `pagination.next`. A cursor retains the filter and page size and checks the profile and collection on reuse. When paging streamed input, supply the same input again.
- `--global-config DIR` selects the profile ahead of `MCP_HUB_HOME` and the default `~/.mcp-hub`. `--cwd DIR` sets the base for relative paths. Both apply to this invocation. `status`, `list`, help and completion can all run with the broker stopped.
- Use `--non-interactive` for unattended runs. CI, recognized agent environments, and redirected stdin or stderr disable interactive UI. On a terminal, an agent can explicitly select `--non-interactive=false`. `MCP_HUB_ACCESSIBLE=1` gives line-oriented output. `--no-color`, `NO_COLOR`, or `FORCE_COLOR=0` disable color.
- Exit 0 means success, including empty lists and lifecycle no-ops. Exit 1 means an operational failure. Exit 2 means invalid usage or missing input. Interrupting a command exits 130 for SIGINT, 143 for SIGTERM, or 129 for SIGHUP. After interrupting a write, inspect the profile before retrying.
- The TUI, shell completion script, and MCP stdio transport each have their own output format. Register the hub with agents using the sole argument `--stdio`.

## Discover commands

```sh
mh servers add --help
mh help search import
mh help --all --json
mh cli completion zsh
```

Machine help lists arguments, options, examples and top-level result fields. The import reference also includes the result fields for a named import. To enable completions, load the generated script using your shell's usual completion setup.

## Moving scripts from 0.5 to 1.0

The existing `mh list`, `mh add`, `mh import`, `mh status`, and `mh stop` invocations still work. The list and import shortcuts retain their original unbounded default. `mh status --json` retains the `running` boolean and `servers` array. Existing profiles and agent registrations carry over.

Scripts that parsed a sentence such as `Added docs` from stdout should read the bare server name, or use `--json` and read `server.name`. Repeated starts and stops report `outcome: "unchanged"`. Scripts that read the human gateway summary from piped stdout should use `mh status --json`. Empty tables now return only their headers on stdout. Usage errors exit 2, and explicitly selected unreadable or malformed import files fail. JSON error consumers should read the final stderr line and branch on `reason`.

The [Vercel CLI Design Guidelines](https://vercel.com/design/cli) informed these conventions for local gateway commands.
