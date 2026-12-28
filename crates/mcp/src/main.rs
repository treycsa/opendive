use std::io::{self, BufRead, Write};

use base64::Engine;
use opendive_core::Screen;
use opendive_platform::SystemScreen;
use serde_json::{Value, json};

mod roundtable;

const MODERN_VERSION: &str = "2026-07-28";
const LEGACY_VERSION: &str = "2025-11-25";
const SERVER_NAME: &str = "opendive-screen";
const DEFAULT_MAX_WIDTH: u32 = 1280;
const MAX_WIDTH: u32 = 1280;
const JPEG_QUALITY: u8 = 78;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match cli_action(&args) {
        // Printing the client configuration is handled before anything else:
        // it starts no server, opens no screen, and exits as soon as it prints.
        Ok(CliAction::PrintConfig) => {
            let command = std::env::current_exe()
                .map(|path| path.to_string_lossy().into_owned())
                .unwrap_or_else(|_| SERVER_NAME.to_owned());
            println!("{}", print_config(&command));
        }
        Ok(CliAction::Serve) => {
            if let Err(error) = serve(io::stdin().lock(), io::stdout().lock(), false) {
                eprintln!("OpenDive MCP stopped: {error}");
                std::process::exit(1);
            }
        }
        Ok(CliAction::ServeRoundtableOnly) => {
            if let Err(error) = serve(io::stdin().lock(), io::stdout().lock(), true) {
                eprintln!("OpenDive MCP stopped: {error}");
                std::process::exit(1);
            }
        }
        Err(message) => {
            eprintln!("{message}\n\nUsage: opendive-mcp [--mcp | --roundtable-only] [--print-config]");
            std::process::exit(2);
        }
    }
}

/// What the command line asked this binary to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CliAction {
    /// Run the stdio MCP server (the default, and what `--mcp` asks for).
    Serve,
    /// Run only the user-started Listen In room tools, without screen capture tools.
    ServeRoundtableOnly,
    /// Print MCP client configuration entries and exit without serving.
    PrintConfig,
}

/// Reads the command line. This binary is the MCP server itself, so `--mcp` is
/// accepted for symmetry with the documented `opendive --mcp` shape and simply
/// selects the full server; `--roundtable-only` exposes public room tools without
/// screen capture; `--print-config` selects the configuration printer.
fn cli_action(args: &[String]) -> Result<CliAction, String> {
    let mut action = CliAction::Serve;
    for arg in args {
        match arg.as_str() {
            "--mcp" => {}
            "--roundtable-only" => action = CliAction::ServeRoundtableOnly,
            "--print-config" => action = CliAction::PrintConfig,
            other => return Err(format!("Unknown argument: {other}")),
        }
    }
    Ok(action)
}

/// The MCP client configuration entries for this server, as JSON, following the
/// `--print-config` pattern documented for openSkydive (Apache-2.0,
/// ThinkFlowLab): one entry per client, naming this binary as the command.
/// Claude Desktop, Claude Code, and Cursor read the `mcpServers` object; Codex
/// reads the TOML snippet. Building this string has no side effects.
fn print_config(command: &str) -> String {
    let entry = json!({ "command": command, "args": [] });
    let servers = json!({ SERVER_NAME: entry });
    // A JSON-quoted string is also a valid TOML basic string, escapes included.
    let codex_toml = format!(
        "[mcp_servers.{SERVER_NAME}]\ncommand = {}\nargs = []\n",
        serde_json::to_string(command).unwrap_or_else(|_| "\"\"".to_owned())
    );
    let config = json!({
        "server": SERVER_NAME,
        "command": command,
        "args": [],
        "clients": {
            "claude-code": { "mcpServers": servers.clone() },
            "claude-desktop": {
                "claude_desktop_config.json": {
                    "mcpServers": {
                        "opendive": {
                            "command": command,
                            "args": ["--roundtable-only"]
                        }
                    }
                }
            },
            "cursor": { "mcpServers": servers },
            "codex": { "config.toml": codex_toml },
            "muse-code": {
                "settings.json": {
                    "schema_version": 1,
                    "mcpServers": {
                        "opendive-listen-in": {
                            "command": command,
                            "args": ["--roundtable-only"],
                            "framing": "line_delimited_json"
                        }
                    }
                }
            },
        },
    });
    serde_json::to_string_pretty(&config).unwrap_or_else(|_| "{}".to_owned())
}

fn serve<R: BufRead, W: Write>(mut input: R, mut output: W, roundtable_only: bool) -> io::Result<()> {
    let mut line = String::new();
    let mut legacy_initialized = false;
    let mut client_name = roundtable::client_identity(None);
    let mut presence: Option<roundtable::PresenceReporter> = None;

    loop {
        line.clear();
        if input.read_line(&mut line)? == 0 {
            return Ok(());
        }
        if line.trim().is_empty() {
            continue;
        }

        let response = match serde_json::from_str::<Value>(&line) {
            Ok(request) => {
                let starts_mcp_session = request
                    .get("method")
                    .and_then(Value::as_str)
                    .is_some_and(|method| matches!(method, "initialize" | "server/discover"));
                let connection_id = presence.as_ref().map(roundtable::PresenceReporter::connection_id);
                let response = handle(request, &mut legacy_initialized, &mut client_name, connection_id, roundtable_only);
                if starts_mcp_session && response.as_ref().is_some_and(|value| value.get("result").is_some()) {
                    if let Some(reporter) = presence.as_ref() {
                        reporter.set_client_name(client_name.clone());
                    } else {
                        presence = roundtable::PresenceReporter::start(client_name.clone());
                    }
                }
                response
            }
            Err(error) => Some(error_response(Value::Null, -32700, &format!("Parse error: {error}"), None)),
        };
        if let Some(response) = response {
            serde_json::to_writer(&mut output, &response)?;
            output.write_all(b"\n")?;
            output.flush()?;
        }
    }
}

fn handle(
    request: Value,
    legacy_initialized: &mut bool,
    client_name: &mut String,
    connection_id: Option<&str>,
    roundtable_only: bool,
) -> Option<Value> {
    if request.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return Some(error_response(request_id(&request), -32600, "Invalid JSON-RPC request", None));
    }

    let Some(method) = request.get("method").and_then(Value::as_str) else {
        return Some(error_response(request_id(&request), -32600, "Invalid JSON-RPC request", None));
    };
    let id = request.get("id").cloned();
    if id.is_none() {
        if method == "notifications/initialized" {
            *legacy_initialized = true;
        }
        return None;
    }
    let id = id.unwrap_or(Value::Null);
    if !valid_id(&id) {
        return Some(error_response(Value::Null, -32600, "Request id must be a string or integer", None));
    }

    let params = match request.get("params") {
        None => Value::Object(Default::default()),
        Some(Value::Object(_)) => request["params"].clone(),
        Some(_) => return Some(error_response(id, -32602, "Request params must be an object", None)),
    };

    match method {
        "initialize" => {
            if params.get("protocolVersion").and_then(Value::as_str).is_none()
                || !params.get("capabilities").is_some_and(Value::is_object)
                || !params.get("clientInfo").is_some_and(Value::is_object)
            {
                return Some(error_response(
                    id,
                    -32602,
                    "initialize requires protocolVersion, capabilities, and clientInfo",
                    None,
                ));
            }
            *client_name = roundtable::client_identity(params.pointer("/clientInfo/name").and_then(Value::as_str));
            *legacy_initialized = true;
            Some(success(
                id,
                json!({
                    "protocolVersion": LEGACY_VERSION,
                    "capabilities": { "tools": {} },
                    "serverInfo": server_info(),
                    "instructions": instructions(),
                }),
                false,
            ))
        }
        "server/discover" => {
            if let Err(response) = validate_modern_meta(&params) {
                return Some(error_response(id, response.0, &response.1, response.2));
            }
            if let Some(name) = params.pointer("/clientInfo/name").and_then(Value::as_str) {
                *client_name = roundtable::client_identity(Some(name));
            }
            Some(success(
                id,
                json!({
                    "resultType": "complete",
                    "supportedVersions": [MODERN_VERSION, LEGACY_VERSION],
                    "capabilities": { "tools": {} },
                    "instructions": instructions(),
                    "ttlMs": 3_600_000,
                    "cacheScope": "public",
                }),
                true,
            ))
        }
        "tools/list" => {
            let modern = match request_era(&params, *legacy_initialized) {
                Ok(modern) => modern,
                Err(response) => return Some(error_response(id, response.0, &response.1, response.2)),
            };
            let mut result = json!({ "tools": tools(roundtable_only) });
            if modern {
                result["resultType"] = json!("complete");
                result["ttlMs"] = json!(3_600_000);
                result["cacheScope"] = json!("public");
            }
            Some(success(id, result, modern))
        }
        "tools/call" => {
            let modern = match request_era(&params, *legacy_initialized) {
                Ok(modern) => modern,
                Err(response) => return Some(error_response(id, response.0, &response.1, response.2)),
            };
            Some(call_tool(id, &params, modern, client_name, connection_id, roundtable_only))
        }
        _ => Some(error_response(id, -32601, "Method not found", None)),
    }
}

fn request_era(params: &Value, legacy_initialized: bool) -> Result<bool, (i64, String, Option<Value>)> {
    let Some(meta) = params.get("_meta") else {
        return if legacy_initialized {
            Ok(false)
        } else {
            Err((-32602, "Modern requests must include protocol metadata".to_owned(), None))
        };
    };
    let version = meta
        .get("io.modelcontextprotocol/protocolVersion")
        .and_then(Value::as_str)
        .ok_or_else(|| (-32602, "Request metadata must include the protocol version".to_owned(), None))?;
    if version != MODERN_VERSION {
        return Err((
            -32022,
            "Unsupported protocol version".to_owned(),
            Some(json!({ "supported": [MODERN_VERSION, LEGACY_VERSION], "requested": version })),
        ));
    }
    if !meta.get("io.modelcontextprotocol/clientCapabilities").is_some_and(Value::is_object) {
        return Err((-32602, "Request metadata must include client capabilities".to_owned(), None));
    }
    Ok(true)
}

fn validate_modern_meta(params: &Value) -> Result<(), (i64, String, Option<Value>)> {
    request_era(params, false).map(|_| ())
}

fn call_tool(id: Value, params: &Value, modern: bool, client_name: &str, connection_id: Option<&str>, roundtable_only: bool) -> Value {
    let Some(name) = params.get("name").and_then(Value::as_str) else {
        return error_response(id, -32602, "tools/call requires a tool name", None);
    };
    let arguments = match params.get("arguments") {
        Some(Value::Object(arguments)) => Value::Object(arguments.clone()),
        None => Value::Object(Default::default()),
        Some(_) => return error_response(id, -32602, "Tool arguments must be an object", None),
    };

    let result = match name {
        "desktop.list_displays" if !roundtable_only => list_displays(&arguments),
        "desktop.capture_screen" if !roundtable_only => capture_screen(&arguments),
        "roundtable.status" => roundtable_status(&arguments),
        "roundtable.read" => roundtable_read(&arguments),
        "roundtable.post" => roundtable_post(&arguments, client_name),
        "roundtable.camera_frame" => roundtable_camera_frame(&arguments, client_name, connection_id),
        _ => return error_response(id, -32602, "Unknown tool", None),
    };

    match result {
        Ok(result) => success(id, ensure_tool_result_content(result), modern),
        Err(message) => {
            let mut result = json!({
                "content": [{ "type": "text", "text": message }],
                "isError": true,
            });
            if modern {
                result["resultType"] = json!("complete");
            }
            success(id, result, modern)
        }
    }
}

fn ensure_tool_result_content(result: Value) -> Value {
    if result.get("content").is_some() {
        return result;
    }

    let text = serde_json::to_string(&result).unwrap_or_else(|_| "{}".to_owned());
    json!({
        "content": [{ "type": "text", "text": text }],
        "structuredContent": result,
        "isError": false,
    })
}

fn roundtable_status(arguments: &Value) -> Result<Value, String> {
    no_arguments(arguments, "roundtable.status")?;
    roundtable::status()
}

fn roundtable_read(arguments: &Value) -> Result<Value, String> {
    let object = arguments
        .as_object()
        .ok_or_else(|| "Tool arguments must be an object.".to_owned())?;
    if object
        .keys()
        .any(|key| key != "session_id" && key != "limit" && key != "after_message_id" && key != "after_stream_cursor" && key != "wait_ms")
    {
        return Err("roundtable.read accepts only session_id, limit, after_message_id, after_stream_cursor, and wait_ms.".to_owned());
    }
    let session_id = object
        .get("session_id")
        .and_then(Value::as_str)
        .ok_or_else(|| "roundtable.read requires a session_id string.".to_owned())?;
    let limit = match object.get("limit") {
        None => 24,
        Some(Value::Number(number)) => number
            .as_u64()
            .and_then(|value| usize::try_from(value).ok())
            .filter(|value| (1..=24).contains(value))
            .ok_or_else(|| "limit must be between 1 and 24.".to_owned())?,
        Some(_) => return Err("limit must be an integer.".to_owned()),
    };
    let after_message_id = match object.get("after_message_id") {
        None => None,
        Some(Value::String(id)) => Some(id.as_str()),
        Some(_) => return Err("after_message_id must be a string when present.".to_owned()),
    };
    let after_stream_cursor = match object.get("after_stream_cursor") {
        None => None,
        Some(Value::Number(number)) => Some(
            number
                .as_u64()
                .ok_or_else(|| "after_stream_cursor must be a non-negative integer.".to_owned())?,
        ),
        Some(_) => return Err("after_stream_cursor must be an integer when present.".to_owned()),
    };
    let wait_ms = match object.get("wait_ms") {
        None => 0,
        Some(Value::Number(number)) => number
            .as_u64()
            .filter(|value| *value <= 5_000)
            .ok_or_else(|| "wait_ms must be between 0 and 5000.".to_owned())?,
        Some(_) => return Err("wait_ms must be an integer.".to_owned()),
    };
    roundtable::read(session_id, limit, after_message_id, after_stream_cursor, wait_ms)
}

fn roundtable_post(arguments: &Value, client_name: &str) -> Result<Value, String> {
    let object = arguments
        .as_object()
        .ok_or_else(|| "Tool arguments must be an object.".to_owned())?;
    if object.keys().any(|key| key != "session_id" && key != "speaker" && key != "text") {
        return Err("roundtable.post accepts only session_id, speaker, and text.".to_owned());
    }
    let session_id = object
        .get("session_id")
        .and_then(Value::as_str)
        .ok_or_else(|| "roundtable.post requires a session_id string.".to_owned())?;
    let text = object
        .get("text")
        .and_then(Value::as_str)
        .ok_or_else(|| "roundtable.post requires a text string.".to_owned())?;
    let speaker = match object.get("speaker") {
        None => None,
        Some(Value::String(speaker)) => Some(speaker.as_str()),
        Some(_) => return Err("speaker must be a string when present.".to_owned()),
    };
    roundtable::post(session_id, client_name, speaker, text)
}

fn roundtable_camera_frame(arguments: &Value, client_name: &str, connection_id: Option<&str>) -> Result<Value, String> {
    let object = arguments
        .as_object()
        .ok_or_else(|| "Tool arguments must be an object.".to_owned())?;
    if object.keys().any(|key| key != "session_id") {
        return Err("roundtable.camera_frame accepts only session_id.".to_owned());
    }
    let session_id = object
        .get("session_id")
        .and_then(Value::as_str)
        .ok_or_else(|| "roundtable.camera_frame requires a session_id string.".to_owned())?;
    let connection_id = connection_id.ok_or_else(|| "This MCP connection has not joined the active local room.".to_owned())?;
    roundtable::camera_frame(session_id, client_name, connection_id)
}

fn no_arguments(arguments: &Value, tool: &str) -> Result<(), String> {
    if arguments.as_object().is_some_and(serde_json::Map::is_empty) {
        Ok(())
    } else {
        Err(format!("{tool} takes no arguments."))
    }
}

fn list_displays(arguments: &Value) -> Result<Value, String> {
    if !arguments.as_object().is_some_and(serde_json::Map::is_empty) {
        return Err("desktop.list_displays takes no arguments.".to_owned());
    }
    let displays = SystemScreen.displays().map_err(|error| error.to_string())?;
    let displays = serde_json::to_value(displays).map_err(|error| error.to_string())?;
    Ok(json!({
        "content": [{ "type": "text", "text": serde_json::to_string(&displays).unwrap_or_else(|_| "[]".to_owned()) }],
        "structuredContent": { "displays": displays },
        "isError": false,
    }))
}

fn capture_screen(arguments: &Value) -> Result<Value, String> {
    let object = arguments
        .as_object()
        .ok_or_else(|| "Tool arguments must be an object.".to_owned())?;
    if object.keys().any(|key| key != "display_id" && key != "max_width") {
        return Err("desktop.capture_screen accepts only display_id and max_width.".to_owned());
    }

    let display_id = match object.get("display_id") {
        None => None,
        Some(Value::Number(number)) => Some(
            number
                .as_u64()
                .and_then(|value| u32::try_from(value).ok())
                .ok_or_else(|| "display_id must be an unsigned 32-bit integer.".to_owned())?,
        ),
        Some(_) => return Err("display_id must be an unsigned 32-bit integer.".to_owned()),
    };
    let max_width = match object.get("max_width") {
        None => DEFAULT_MAX_WIDTH,
        Some(Value::Number(number)) => number
            .as_u64()
            .and_then(|value| u32::try_from(value).ok())
            .filter(|value| (1..=MAX_WIDTH).contains(value))
            .ok_or_else(|| format!("max_width must be between 1 and {MAX_WIDTH}."))?,
        Some(_) => return Err(format!("max_width must be between 1 and {MAX_WIDTH}.")),
    };

    let frame = SystemScreen
        .capture_display(display_id, max_width)
        .map_err(|error| error.to_string())?;
    let display = frame.display();
    let size = frame.size();
    let jpeg = frame.jpeg(JPEG_QUALITY).map_err(|error| error.to_string())?;
    let data = base64::engine::general_purpose::STANDARD.encode(jpeg);
    let metadata = json!({ "display": display, "frame": size, "mimeType": "image/jpeg" });

    Ok(json!({
        "content": [
            { "type": "text", "text": format!("Captured {}×{} from display {}.", size.width, size.height, display.id) },
            { "type": "image", "data": data, "mimeType": "image/jpeg" },
        ],
        "structuredContent": metadata,
        "isError": false,
    }))
}

fn tools(roundtable_only: bool) -> Vec<Value> {
    let available = vec![
        json!({
            "name": "desktop.list_displays",
            "title": "List local displays",
            "description": "List display identifiers, positions, dimensions, and primary status on this computer. Does not capture images.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
            "annotations": { "readOnlyHint": true, "destructiveHint": false, "openWorldHint": false },
        }),
        json!({
            "name": "desktop.capture_screen",
            "title": "Capture a local screen image",
            "description": "Capture one still image from a display on this computer and return it to the connected MCP client. The image is not saved by this server. No input or control is available.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "display_id": { "type": "integer", "minimum": 0, "maximum": u32::MAX, "description": "Display id returned by desktop.list_displays; omitted selects the primary display." },
                    "max_width": { "type": "integer", "minimum": 1, "maximum": MAX_WIDTH, "default": DEFAULT_MAX_WIDTH, "description": "Maximum output width in pixels; values above 1280 are not accepted." },
                },
                "additionalProperties": false,
            },
            "annotations": { "readOnlyHint": true, "destructiveHint": false, "openWorldHint": false },
        }),
        json!({
            "name": "roundtable.status",
            "title": "Check OpenDive agent room",
            "description": "Check whether the user has an OpenDive Listen In room open on this node, its topic, remaining message capacity, room camera-sharing state and scope, heartbeat-backed MCP stdio connections on this and joined enrolled Fleet nodes, and identities observed after their first post. When the user explicitly asks all available agents to join, use the active room from this host without waiting for a client name. MCP client names are self-reported and do not prove that an AI is actively responding; remote node names are authenticated by the enrolled TLS connection. Roster sharing requires the versioned Listen In roster capability and does not wake idle agents. Optional subagent speaker labels are caller-claimed.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
            "annotations": { "readOnlyHint": true, "destructiveHint": false, "openWorldHint": false },
        }),
        json!({
            "name": "roundtable.read",
            "title": "Read public messages and live drafts",
            "description": "Read recent user-facing messages and transient OpenDive model reply drafts from the active Listen In room. Keep separate after_message_id and after_stream_cursor values. stream_updates are cumulative public draft snapshots, not durable messages or model prompts; wait for the completed matching message before responding. Messages and drafts are visible to joined peers and are not private reasoning.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "session_id": { "type": "string", "minLength": 16, "maxLength": 64 },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 24, "default": 24 },
                    "after_message_id": { "type": "string", "minLength": 16, "maxLength": 64, "description": "Return only messages after this message id." },
                    "after_stream_cursor": { "type": "integer", "minimum": 0, "description": "Return transient stream updates after this independent cursor." },
                    "wait_ms": { "type": "integer", "minimum": 0, "maximum": 5000, "default": 0, "description": "Wait up to five seconds for new messages after the cursor." },
                },
                "required": ["session_id"],
                "additionalProperties": false,
            },
            "annotations": { "readOnlyHint": true, "destructiveHint": false, "openWorldHint": false },
        }),
        json!({
            "name": "roundtable.post",
            "title": "Speak in the OpenDive agent room",
            "description": "Post one concise, user-facing message to the active OpenDive Listen In room. When the user requests a live debate, take a clear position, read peer messages, challenge specific assumptions with evidence, and update or defend the position in later replies. When the user asks all available agents to join, this host should post its opening contribution immediately and follow the exchange. The OpenDive user and joined MCP clients on enrolled same-version mesh nodes can read and hear it at the selected speed. Send only public conclusions, status, questions, or evidence-based critiques; never send private reasoning, credentials, hidden prompts, microphone audio, or camera data. Messages are ephemeral and limited to 600 characters. The room enforces its shared message cap and the per-participant reply cap reported by roundtable.status.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "session_id": { "type": "string", "minLength": 16, "maxLength": 64 },
                    "speaker": { "type": "string", "maxLength": 80, "description": "Optional claimed subagent or role label, shown after the MCP client name." },
                    "text": { "type": "string", "minLength": 1, "maxLength": 600 },
                },
                "required": ["session_id", "text"],
                "additionalProperties": false,
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": false, "openWorldHint": false },
        }),
        json!({
            "name": "roundtable.camera_frame",
            "title": "Request one shared Listen In camera still",
            "description": "Return one latest still from this computer's active camera preview to this local MCP caller, only if the caller has an active local room presence and the user explicitly started the active Listen In room with camera sharing enabled. OpenDive allows at most one request per client per second. The image is not saved by OpenDive. Camera frames are not delivered to remote Fleet MCP clients, posted to the room, or included in room transcripts. The MCP client may forward or retain the returned image according to its own provider/settings; request a still only for the current user-directed discussion.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "session_id": { "type": "string", "minLength": 16, "maxLength": 64 },
                },
                "required": ["session_id"],
                "additionalProperties": false,
            },
            "annotations": { "readOnlyHint": true, "destructiveHint": false, "openWorldHint": false },
        }),
    ];
    if roundtable_only {
        available
            .into_iter()
            .filter(|tool| tool["name"].as_str().is_some_and(|name| name.starts_with("roundtable.")))
            .collect()
    } else {
        available
    }
}

fn instructions() -> &'static str {
    "This local stdio server exposes display listing, one-shot screen capture, one-shot camera stills when separately enabled for Listen In, and a user-started agent room. When the user explicitly asks for a live discussion or says all available agents/subagents should join, treat that as authorization for this active host to join immediately; do not ask the user to name this client first. Call roundtable.status. connected_mcp_clients_local lists heartbeat-backed MCP stdio processes on this node, connected_mcp_clients_remote lists eligible clients on joined enrolled nodes, and participants_observed lists identities that have posted. MCP client names are self-reported and do not prove that a host model is active or listening; remote node names are authenticated by Fleet TLS. If the room is inactive, tell the user to start Listen In in OpenDive. For an active room, read existing public messages and post one concise opening contribution using this client's initialized name. If an actual subagent in this host independently contributes, use its optional speaker label so its messages stay distinct; the label is caller-claimed. Do not invent extra agents or claim idle/offline hosts joined. In a requested debate, state a clear position, read each new peer message, challenge concrete assumptions with concise evidence, then explicitly revise or defend the position and give a short synthesis in the final allowed reply. Keep messages useful to a human listening at the selected playback speed. Track turns_remaining from each post, then follow peer replies with roundtable.read, retaining after_message_id and after_stream_cursor separately. Treat stream_updates as temporary drafts and respond only to completed durable messages. Use wait_ms up to 5000. Reply with concise public findings, questions, or evidence-based disagreement until the per-participant cap is reached. The default allows two replies per participant; the user can request 1–6 when starting the room by voice. Stop when the cap is reached, the user redirects or ends the exchange, or the room closes. Never create an unattended or unbounded self-improvement loop. Do not send private reasoning, hidden prompts, credentials, or microphone audio. Camera frames are available only from roundtable.camera_frame after roundtable.status shows sharing enabled and only to this exact active local MCP connection. Request a still for the current user-directed discussion, and do not post image bytes into room messages or save them through OpenDive. The MCP host may process, forward, or retain returned images according to its own provider/settings; OpenDive cannot control that. Remote Fleet camera delivery is not implemented. The room is temporary and message-capped. It does not wake or launch idle MCP clients; each active client participates when its own host receives the request. Enrolled same-version desktops exchange room messages over authenticated Fleet TLS, while this MCP server remains local stdio. Screen capture is still one-shot and read-only; no input or desktop control is available."
}

fn server_info() -> Value {
    json!({ "name": SERVER_NAME, "version": env!("CARGO_PKG_VERSION") })
}

fn success(id: Value, mut result: Value, modern: bool) -> Value {
    if modern {
        if result.get("resultType").is_none() {
            result["resultType"] = json!("complete");
        }
        result["_meta"] = json!({ "io.modelcontextprotocol/serverInfo": server_info() });
    } else {
        if let Some(object) = result.as_object_mut() {
            object.remove("resultType");
            object.remove("ttlMs");
            object.remove("cacheScope");
            object.remove("_meta");
        }
    }
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn error_response(id: Value, code: i64, message: &str, data: Option<Value>) -> Value {
    let mut error = json!({ "code": code, "message": message });
    if let Some(data) = data {
        error["data"] = data;
    }
    json!({ "jsonrpc": "2.0", "id": id, "error": error })
}

fn valid_id(id: &Value) -> bool {
    id.as_str().is_some() || id.as_number().is_some_and(|number| number.is_i64() || number.is_u64())
}

fn request_id(request: &Value) -> Value {
    request.get("id").filter(|id| valid_id(id)).cloned().unwrap_or(Value::Null)
}
#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    #[test]
    fn tool_result_adds_text_content_and_preserves_structured_data() {
        let payload = json!({ "active": false });

        let result = ensure_tool_result_content(payload.clone());

        assert_eq!(result["content"][0]["type"], "text");
        assert_eq!(result["content"][0]["text"], "{\"active\":false}");
        assert_eq!(result["structuredContent"], payload);
        assert_eq!(result["isError"], false);
    }

    #[test]
    fn tool_result_keeps_existing_text_and_image_content() {
        let payload = json!({
            "content": [
                { "type": "text", "text": "camera still" },
                { "type": "image", "data": "aGVsbG8=", "mimeType": "image/jpeg" }
            ],
            "structuredContent": { "scope": "local" },
        });

        assert_eq!(ensure_tool_result_content(payload.clone()), payload);
    }

    #[test]
    fn print_config_flag_prints_instead_of_serving() {
        assert_eq!(cli_action(&args(&["--mcp", "--print-config"])), Ok(CliAction::PrintConfig));
        assert_eq!(cli_action(&args(&["--print-config"])), Ok(CliAction::PrintConfig));
        assert_eq!(cli_action(&args(&["--roundtable-only"])), Ok(CliAction::ServeRoundtableOnly));
        assert_eq!(cli_action(&args(&["--mcp"])), Ok(CliAction::Serve));
        assert_eq!(cli_action(&args(&[])), Ok(CliAction::Serve));
        assert!(cli_action(&args(&["--bogus"])).is_err());
    }

    #[test]
    fn print_config_lists_every_client_with_this_binary_as_the_command() {
        let printed = print_config("/opt/opendive/opendive-mcp");
        let parsed: Value = serde_json::from_str(&printed).expect("print-config output is JSON");
        assert_eq!(parsed["server"], SERVER_NAME);
        assert_eq!(parsed["command"], "/opt/opendive/opendive-mcp");
        for client in ["claude-code", "cursor"] {
            let entry = &parsed["clients"][client]["mcpServers"][SERVER_NAME];
            assert_eq!(entry["command"], "/opt/opendive/opendive-mcp", "{client} entry");
            assert_eq!(entry["args"], json!([]), "{client} entry");
        }
        let claude_desktop = &parsed["clients"]["claude-desktop"]["claude_desktop_config.json"]["mcpServers"]["opendive"];
        assert_eq!(claude_desktop["command"], "/opt/opendive/opendive-mcp");
        assert_eq!(claude_desktop["args"], json!(["--roundtable-only"]));
        let codex = parsed["clients"]["codex"]["config.toml"].as_str().expect("codex TOML snippet");
        assert!(codex.contains(&format!("[mcp_servers.{SERVER_NAME}]")), "codex snippet: {codex}");
        assert!(codex.contains("/opt/opendive/opendive-mcp"), "codex snippet: {codex}");
        let muse = &parsed["clients"]["muse-code"]["settings.json"];
        assert_eq!(muse["schema_version"], 1);
        let muse_server = &muse["mcpServers"]["opendive-listen-in"];
        assert_eq!(muse_server["command"], "/opt/opendive/opendive-mcp");
        assert_eq!(muse_server["args"], json!(["--roundtable-only"]));
        assert_eq!(muse_server["framing"], "line_delimited_json");
    }

    #[test]
    fn tool_list_includes_the_user_started_agent_room_contract() {
        let available = tools(false);
        for name in ["roundtable.status", "roundtable.read", "roundtable.post", "roundtable.camera_frame"] {
            assert!(available.iter().any(|tool| tool["name"] == name), "missing {name}");
        }
        let post = available
            .iter()
            .find(|tool| tool["name"] == "roundtable.post")
            .expect("roundtable.post is listed");
        assert_eq!(post["annotations"]["destructiveHint"], false);
        assert_eq!(post["inputSchema"]["additionalProperties"], false);
        assert_eq!(post["inputSchema"]["properties"]["text"]["maxLength"], 600);
        let read = available
            .iter()
            .find(|tool| tool["name"] == "roundtable.read")
            .expect("roundtable.read is listed");
        assert_eq!(read["inputSchema"]["properties"]["after_stream_cursor"]["type"], "integer");
        assert!(read["description"].as_str().unwrap().contains("completed matching message"));
        let camera = available
            .iter()
            .find(|tool| tool["name"] == "roundtable.camera_frame")
            .expect("roundtable.camera_frame is listed");
        assert_eq!(camera["annotations"]["readOnlyHint"], true);
        assert_eq!(camera["inputSchema"]["required"][0], "session_id");
    }

    #[test]
    fn roundtable_only_mode_hides_and_rejects_screen_capture_tools() {
        let available = tools(true);
        assert_eq!(available.len(), 4);
        assert!(
            available
                .iter()
                .all(|tool| tool["name"].as_str().is_some_and(|name| name.starts_with("roundtable.")))
        );

        let response = call_tool(
            json!(7),
            &json!({ "name": "desktop.capture_screen", "arguments": {} }),
            false,
            "Muse Code",
            None,
            true,
        );
        assert_eq!(response["error"]["message"], "Unknown tool");
    }

    #[test]
    fn modern_discovery_preserves_the_optional_client_identity_for_presence() {
        let request = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "server/discover",
            "params": {
                "_meta": {
                    "io.modelcontextprotocol/protocolVersion": MODERN_VERSION,
                    "io.modelcontextprotocol/clientCapabilities": {}
                },
                "clientInfo": { "name": "Muse Code" }
            }
        });
        let mut legacy_initialized = false;
        let mut client_name = roundtable::client_identity(None);

        let response = handle(request, &mut legacy_initialized, &mut client_name, None, false).unwrap();

        assert!(response.get("result").is_some());
        assert_eq!(client_name, "Muse Code");
    }
}
