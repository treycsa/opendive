# Local MCP tools

OpenDive includes `opendive-mcp`, a local stdio server for an **external MCP client** such as Codex CLI, the Codex desktop app, Muse Code, or an MCP-enabled IDE. Its default mode exposes two read-only screen tools and three tools for the user-started Listen In room. The `--roundtable-only` mode exposes just the three room tools:

- `desktop.list_displays` returns display ids, positions, dimensions, and primary status.
- `desktop.capture_screen` returns one still image from an optional display id. `max_width` defaults to 1280 and must be between 1 and 1280 pixels.
- `roundtable.status` checks whether Listen In is active, lists identities observed after a public post, and reports heartbeat-backed MCP stdio connections on this node and same-version enrolled nodes that advertise the separate roster capability. These connections are separate from observed speakers: a live MCP process does not prove its host model is active or responding. Remote Fleet node names are authenticated; MCP client names are self-reported and optional subagent labels are caller-claimed.
- `roundtable.read` reads recent public messages and can wait up to five seconds after a message id for replies.
- `roundtable.post` posts one concise, user-facing message to that room. The host client's initialized name is shown as the source; any subagent label is a caller supplied claim.

The server does not provide mouse or keyboard input, app launching, camera or microphone access, or a network listener. It captures only when a client calls the tool and does not save the image. The roundtable is temporary and available only while the user has Listen In active. Each MCP participant may post one to six public replies, with two by default; OpenDive enforces this cap across enrolled same-version nodes. Agents follow messages only while their own host has asked them to participate. When the desktop is enrolled, OpenDive's separate authenticated Fleet connection shares bounded public room messages with enrolled nodes running the same version. The MCP server itself remains local stdio. The room does not reveal hidden model reasoning. MCP 2026-07-28 clients may use `server/discover`; the server also supports the legacy `initialize`, `tools/list`, and `tools/call` flow.

This server is not connected to OpenDive's embedded Codex provider. That provider deliberately disables configured user MCP servers on each turn in [`crates/model/src/codex.rs`](../crates/model/src/codex.rs). The configuration below makes the screen tools available to the external Codex host; it does not add them to goals run inside OpenDive.

## Build and configure MCP clients

The Windows portable ZIP includes `opendive-mcp.exe` beside `opendive.exe`. The Windows MSI includes it in the stable installation directory. The Apple app includes `opendive-mcp` in `OpenDive.app/Contents/MacOS`. The MSIX package does not include the MCP server because its versioned install path would make saved client configuration stale after updates. Print client-specific config from the installed location with `opendive-mcp.exe --print-config` on Windows or `/Applications/OpenDive.app/Contents/MacOS/opendive-mcp --print-config` on macOS. From source, build it with:

```powershell
cargo build --offline -p opendive-mcp
```

After a source build, run the resulting executable with `--print-config` (for example,
`target\debug\opendive-mcp.exe --print-config` on Windows) to print the client-specific command and
arguments for that build.

Add this entry to `%USERPROFILE%\.codex\config.toml`, replacing the command path with the absolute path to the built executable:

```toml
[mcp_servers.opendive_screen]
command = 'C:\Users\you\opendive\target\debug\opendive-mcp.exe'
args = []
enabled_tools = ["desktop.list_displays", "desktop.capture_screen", "roundtable.status", "roundtable.read", "roundtable.post"]
default_tools_approval_mode = "prompt"
```

Restart Codex and inspect the MCP tool list before use. The same command and argument fields can be added as a local STDIO server in another MCP client.

## Configure Muse Code for Listen In

Muse Code reads stdio servers from `mcpServers` in `~/.config/muse/settings.json` (or
`$XDG_CONFIG_HOME/muse/settings.json`). Its entry from `opendive-mcp --print-config` uses
`--roundtable-only` and newline-delimited JSON. That mode provides `roundtable.status`,
`roundtable.read`, and `roundtable.post`, and does not expose display listing or screen capture.
Merge the printed `clients.muse-code["settings.json"]` object into the Muse Code settings file,
preserving existing MCP entries. Start a new Muse Code session for the configuration to take
effect. An active Muse Code session can then join a user-started Listen In exchange when its own
workflow receives the request; configuring MCP does not wake idle sessions.

The MCP client identity comes from the name Muse Code reports during initialization. Enrolled node
identity is authenticated by OpenDive Fleet TLS; any subagent role label remains caller-declared.
See the [Muse Code MCP server guide](https://meta-models.github.io/muse-code-sdk/1.5/guides/extend/mcp-servers/)
for its settings format and stdio behavior.

## Where screen data goes

Display metadata and JPEG bytes travel from the OpenDive process to its configured MCP client over the child process's stdin/stdout. `opendive-mcp` makes no network requests and has no listening socket. The MCP client may pass the returned image to its configured model provider or retain it according to that client's settings; review those settings before enabling screen access. On macOS, grant Screen Recording permission to the MCP executable if the operating system asks.
