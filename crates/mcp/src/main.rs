use std::io::{self, BufRead, Write};

use base64::Engine;
use opendive_core::Screen;
use opendive_platform::SystemScreen;
use serde_json::{Value, json};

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
            if let Err(error) = serve(io::stdin().lock(), io::stdout().lock()) {
                eprintln!("OpenDive MCP stopped: {error}");
                std::process::exit(1);
            }
        }
        Err(message) => {
            eprintln!("{message}\n\nUsage: opendive-mcp [--mcp] [--print-config]");
            std::process::exit(2);
        }
    }
}

/// What the command line asked this binary to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CliAction {
    /// Run the stdio MCP server (the default, and what `--mcp` asks for).
    Serve,
    /// Print MCP client configuration entries and exit without serving.
    PrintConfig,
}

/// Reads the command line. This binary is the MCP server itself, so `--mcp` is
/// accepted for symmetry with the documented `opendive --mcp` shape and simply
/// selects the server; `--print-config` selects the configuration printer.
fn cli_action(args: &[String]) -> Result<CliAction, String> {
    let mut action = CliAction::Serve;
    for arg in args {
        match arg.as_str() {
            "--mcp" => {}
            "--print-config" => action = CliAction::PrintConfig,
            other => return Err(format!("Unknown argument: {other}")),
        }
    }
    Ok(action)
}

/// The MCP client configuration entries for this server, as JSON, following the
/// `--print-config` pattern documented for openSkydive (Apache-2.0,
/// ThinkFlowLab): one entry per client, naming this binary as the command.
/// Claude Code and Cursor read the `mcpServers` object; Codex reads the TOML
/// snippet. Building this string has no side effects.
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
            "cursor": { "mcpServers": servers },
            "codex": { "config.toml": codex_toml },
        },
    });
    serde_json::to_string_pretty(&config).unwrap_or_else(|_| "{}".to_owned())
}

fn serve<R: BufRead, W: Write>(mut input: R, mut output: W) -> io::Result<()> {
    let mut line = String::new();
    let mut legacy_initialized = false;

    loop {
        line.clear();
        if input.read_line(&mut line)? == 0 {
            return Ok(());
        }
        if line.trim().is_empty() {
            continue;
        }

        let response = match serde_json::from_str::<Value>(&line) {
            Ok(request) => handle(request, &mut legacy_initialized),
            Err(error) => Some(error_response(Value::Null, -32700, &format!("Parse error: {error}"), None)),
        };
        if let Some(response) = response {
            serde_json::to_writer(&mut output, &response)?;
            output.write_all(b"\n")?;
            output.flush()?;
        }
    }
}

fn handle(request: Value, legacy_initialized: &mut bool) -> Option<Value> {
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
            let mut result = json!({ "tools": tools() });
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
            Some(call_tool(id, &params, modern))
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

fn call_tool(id: Value, params: &Value, modern: bool) -> Value {
    let Some(name) = params.get("name").and_then(Value::as_str) else {
        return error_response(id, -32602, "tools/call requires a tool name", None);
    };
    let arguments = match params.get("arguments") {
        Some(Value::Object(arguments)) => Value::Object(arguments.clone()),
        None => Value::Object(Default::default()),
        Some(_) => return error_response(id, -32602, "Tool arguments must be an object", None),
    };

    let result = match name {
        "desktop.list_displays" => list_displays(&arguments),
        "desktop.capture_screen" => capture_screen(&arguments),
        _ => return error_response(id, -32602, "Unknown tool", None),
    };

    match result {
        Ok(result) => success(id, result, modern),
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

fn tools() -> Vec<Value> {
    vec![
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
    ]
}

fn instructions() -> &'static str {
    "This local stdio server exposes only display listing and one-shot screen capture. Captured images are returned to the configured MCP client; no input, desktop control, camera, microphone, or network listener is available."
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
    fn print_config_flag_prints_instead_of_serving() {
        assert_eq!(cli_action(&args(&["--mcp", "--print-config"])), Ok(CliAction::PrintConfig));
        assert_eq!(cli_action(&args(&["--print-config"])), Ok(CliAction::PrintConfig));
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
        let codex = parsed["clients"]["codex"]["config.toml"].as_str().expect("codex TOML snippet");
        assert!(codex.contains(&format!("[mcp_servers.{SERVER_NAME}]")), "codex snippet: {codex}");
        assert!(codex.contains("/opt/opendive/opendive-mcp"), "codex snippet: {codex}");
    }
}
