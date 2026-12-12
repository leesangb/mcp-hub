# MCP Hub

MCP Hub lets Codex, Claude, Cursor, and other agents share MCP servers on your Mac. Register each server once, connect your agents to the hub, and choose which tools they can use.

## Install and use

On an Apple Silicon Mac, install the app and the `mh` CLI from the latest GitHub release:

```sh
curl -fsSL https://github.com/leesangb/mcp-hub/releases/latest/download/install.sh | /bin/sh
```

If your shell can't find `mh`, add `~/.local/bin` to your `PATH`. To install from source, install Rust and the Xcode Command Line Tools, then run `./scripts/dmg.sh && /bin/sh dist/install.sh dist/MCP-Hub-macOS-arm64.dmg` from this repository.

```sh
mh app      # Open the Mac app
mh tui      # Open the terminal UI
mh status   # Show server health and enabled tool counts
```

For scripting, see the [CLI reference and 0.5 migration notes](docs/cli.md).

In the app, open **Import Servers** to bring in existing servers. Under **Harnesses**, choose **Install Hub** for each agent you use. The app and TUI share the same background service. Server settings live in `~/.mcp-hub/config.json` and OAuth credentials in `~/.mcp-hub/credentials.json`.

When upgrading from 0.3.x, re-import your servers and sign in again. Version 0.4 starts with a fresh default profile.

`config.json` accepts JSONC comments and trailing commas. For a trusted private IP, you can also enable headers over plain HTTP per server:

```jsonc
{
  "mcpServers": {
    "internal": {
      "url": "http://10.0.0.10:9849/mcp",
      "allowPrivateHttp": true, // The token travels unencrypted on this network.
      "bearerTokenEnv": "INTERNAL_MCP_TOKEN",
    },
  },
}
```

Set the token in the broker’s environment. Private HTTP accepts RFC 1918 IPv4 or IPv6 ULA literals. OAuth still requires HTTPS or loopback.

## Migration prompt

Copy this prompt into an agent that can access your local MCP settings.

```text
Migrate my existing MCP servers to MCP Hub.

1. Run mh import to find servers and their source files. Run mh list to see what's
   already in the hub. If this project has a .mcp.json, inspect it with
   mh import --file .mcp.json. Ask before sharing project-only servers with other agents.
2. Copy each server with mh import "<name>" --file "<source path>". The default
   destination is the mcpServers object in ~/.mcp-hub/config.json.
   Skip the hub itself, use --as if the same name refers to different settings,
   and keep credentials out of your output.
3. Run mh to start the broker and mh status to check connectivity. Back up each
   agent's settings before editing. Reuse its hub entry or register the absolute
   path to mh with args ["--stdio"] in that agent's format. Remove a direct entry
   only after you can see that server's tools through the hub.
4. Tell me which servers moved, which still use their original connection, and
   where you saved the backups.
```
