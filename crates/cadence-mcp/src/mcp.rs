//! Pure-Rust stdio Model Context Protocol (MCP) server bridging agents to Cadence via local IPC.
//!
//! Stdout is reserved strictly for JSON-RPC 2.0 protocol frames; diagnostics go to stderr only.

use std::io::{BufRead, Write};
use std::path::Path;

use anyhow::Result;
use serde_json::{json, Value};

use crate::ipc::{IpcClient, IpcMethod};
use crate::vocab;

const PROTOCOL_VERSION: &str = "2024-11-05";

/// Runs the MCP server on process stdin/stdout against `socket_path`.
pub fn run_stdio(socket_path: &Path) -> Result<()> {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    handle_stdio(stdin.lock(), stdout.lock(), socket_path)
}

/// Processes newline-delimited JSON-RPC 2.0 MCP messages from `reader` and writes replies to `writer`.
pub fn handle_stdio<R: BufRead, W: Write>(
    mut reader: R,
    mut writer: W,
    socket_path: &Path,
) -> Result<()> {
    let client = IpcClient::new(socket_path);
    let mut line = String::new();
    loop {
        line.clear();
        let n = reader.read_line(&mut line)?;
        if n == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(resp) = dispatch_line(trimmed, &client) {
            writeln!(writer, "{resp}")?;
            writer.flush()?;
        }
    }
    Ok(())
}

fn dispatch_line(line: &str, client: &IpcClient) -> Option<String> {
    let msg: Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("[cadence-mcp] parse error: {e}");
            return Some(rpc_err(Value::Null, -32700, format!("parse error: {e}")));
        }
    };

    let id = msg.get("id").cloned();
    let method = match msg.get("method").and_then(|m| m.as_str()) {
        Some(m) => m,
        None => {
            return id.map(|id| rpc_err(id, -32600, "invalid request: missing method"));
        }
    };
    let params = msg.get("params").cloned().unwrap_or(Value::Null);

    // Notifications (no `id`) must never produce a response.
    let Some(id) = id else {
        if method != "notifications/initialized" {
            eprintln!("[cadence-mcp] ignoring notification: {method}");
        }
        return None;
    };

    if msg.get("jsonrpc").and_then(|v| v.as_str()) != Some("2.0") {
        return Some(rpc_err(id, -32600, "invalid request: jsonrpc must be \"2.0\""));
    }

    match handle_request(method, params, client) {
        Ok(result) => Some(rpc_ok(id, result)),
        Err((code, message)) => Some(rpc_err(id, code, message)),
    }
}

fn handle_request(
    method: &str,
    params: Value,
    client: &IpcClient,
) -> std::result::Result<Value, (i32, String)> {
    match method {
        "initialize" => Ok(json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": {
                "tools": {},
                "resources": {},
            },
            "serverInfo": {
                "name": "cadence",
                "version": env!("CARGO_PKG_VERSION"),
            }
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tool_definitions() })),
        "tools/call" => handle_tool_call(params, client),
        "resources/list" => Ok(json!({ "resources": resource_definitions() })),
        "resources/read" => handle_resource_read(params, client),
        _ => Err((-32601, format!("method not found: {method}"))),
    }
}

fn handle_tool_call(
    params: Value,
    client: &IpcClient,
) -> std::result::Result<Value, (i32, String)> {
    let name = params
        .get("name")
        .and_then(|v| v.as_str())
        .ok_or_else(|| (-32602, "missing tool `name`".to_string()))?;
    let args = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));

    let outcome = match name {
        "cadence_status" => call_ipc(client, &IpcMethod::Status),
        "cadence_dictate" => {
            let mut params = args.as_object().cloned()
                .ok_or_else(|| (-32602, "dictation arguments must be an object".to_string()))?;
            params.insert("source".into(), "mcp".into());
            let method = IpcMethod::from_wire("dictate", Value::Object(params))?;
            call_ipc(client, &method)
        }
        "cadence_get_last" => call_ipc(client, &IpcMethod::Last),
        "cadence_list_notes" => {
            let query = args.get("query").and_then(|v| v.as_str()).map(str::to_string);
            let limit = args
                .get("limit")
                .and_then(|v| v.as_u64())
                .unwrap_or(20)
                .min(200) as usize;
            call_ipc(client, &IpcMethod::NotesList { query, limit })
        }
        "cadence_get_note" => {
            let id = args
                .get("id")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .unwrap_or("")
                .to_string();
            if id.is_empty() {
                Err("`id` is required".into())
            } else {
                call_ipc(client, &IpcMethod::NoteGet { id })
            }
        }
        "cadence_search_history" => {
            let query = args
                .get("query")
                .and_then(|v| v.as_str())
                .map(str::to_string);
            let limit = args
                .get("limit")
                .and_then(|v| v.as_u64())
                .unwrap_or(20)
                .min(200) as usize;
            call_ipc(client, &IpcMethod::History { query, limit })
        }
        "cadence_add_dictionary_term" => {
            let from = parse_string_or_vec(args.get("from"));
            let to = args
                .get("to")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .unwrap_or("")
                .to_string();
            let case_sensitive = args
                .get("case_sensitive")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if from.is_empty() || to.is_empty() {
                Err("`from` (non-empty string or string array) and `to` (non-empty string) are required".into())
            } else {
                call_ipc(
                    client,
                    &IpcMethod::AddDictionaryTerm {
                        from,
                        to,
                        case_sensitive,
                    },
                )
            }
        }
        "cadence_sync_workspace_vocab" => {
            let workspace = args
                .get("workspace")
                .or_else(|| args.get("path"))
                .or_else(|| args.get("root"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .unwrap_or("")
                .to_string();
            if workspace.is_empty() {
                Err("`workspace` directory path is required".into())
            } else {
                match vocab::scan_workspace(Path::new(&workspace)) {
                    Ok(rules) => {
                        let count = rules.len();
                        call_ipc(
                            client,
                            &IpcMethod::SetWorkspaceVocab {
                                workspace: workspace.clone(),
                                rules,
                            },
                        )
                        .map(|val| {
                            json!({
                                "workspace": workspace,
                                "rules_synced": count,
                                "ipc": val,
                            })
                        })
                    }
                    Err(e) => Err(format!("workspace scan failed: {e}")),
                }
            }
        }
        "cadence_list_snippets" => call_ipc(client, &IpcMethod::ListSnippets),
        "cadence_add_snippet" => {
            let trigger = args
                .get("trigger")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .unwrap_or("")
                .to_string();
            let body = args
                .get("body")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let prefix_required = args
                .get("prefix_required")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if trigger.is_empty() || body.is_empty() {
                Err("`trigger` and `body` must be non-empty strings".into())
            } else {
                call_ipc(
                    client,
                    &IpcMethod::AddSnippet {
                        trigger,
                        body,
                        prefix_required,
                    },
                )
            }
        }
        "cadence_control" => {
            if args.as_object().is_none_or(|p| p.keys().any(|k| k != "action" && k != "value")) {
                return Err((-32602, "invalid control arguments".into()));
            }
            let action = args
                .get("action")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let value = args
                .get("value")
                .and_then(|v| v.as_str())
                .map(str::to_string);
            match parse_control_action(action, value) {
                Ok(method) => call_ipc(client, &method),
                Err(e) => Err(e),
            }
        }
        unknown => return Err((-32602, format!("unknown tool: {unknown}"))),
    };

    Ok(match outcome {
        Ok(val) => {
            let text = serde_json::to_string_pretty(&val).unwrap_or_else(|_| val.to_string());
            json!({
                "content": [{ "type": "text", "text": text }],
                "isError": false,
            })
        }
        Err(err_msg) => json!({
            "content": [{ "type": "text", "text": err_msg }],
            "isError": true,
        }),
    })
}

fn handle_resource_read(
    params: Value,
    client: &IpcClient,
) -> std::result::Result<Value, (i32, String)> {
    let uri = params
        .get("uri")
        .and_then(|v| v.as_str())
        .ok_or_else(|| (-32602, "missing resource `uri`".to_string()))?;

    let method = match uri {
        "cadence://status" => IpcMethod::Status,
        "cadence://history/recent" => IpcMethod::History {
            query: None,
            limit: 20,
        },
        "cadence://dictionary" => IpcMethod::GetDictionary,
        _ => return Err((-32602, format!("unknown resource uri: {uri}"))),
    };

    let val = call_ipc(client, &method).map_err(|msg| (-32001, msg))?;
    let text = serde_json::to_string_pretty(&val).unwrap_or_else(|_| val.to_string());
    Ok(json!({
        "contents": [{
            "uri": uri,
            "mimeType": "application/json",
            "text": text,
        }]
    }))
}

fn call_ipc(client: &IpcClient, method: &IpcMethod) -> std::result::Result<Value, String> {
    client.call(method).map_err(|e| {
        let msg = format!("{e:#}");
        if msg.contains("not running") {
            msg
        } else {
            format!("Cadence IPC call failed: {msg}")
        }
    })
}

fn parse_string_or_vec(val: Option<&Value>) -> Vec<String> {
    match val {
        Some(Value::String(s)) => {
            let t = s.trim();
            if t.is_empty() { Vec::new() } else { vec![t.to_string()] }
        }
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect(),
        _ => Vec::new(),
    }
}

fn parse_control_action(action: &str, value: Option<String>) -> std::result::Result<IpcMethod, String> {
    match action {
        "focus" => Ok(IpcMethod::Focus),
        "toggle" => Ok(IpcMethod::Toggle),
        "start" => Ok(IpcMethod::Start),
        "stop" => Ok(IpcMethod::Stop),
        "cancel" => Ok(IpcMethod::Cancel),
        "reload_dictionary" => Ok(IpcMethod::ReloadDictionary),
        "set_language" => Ok(IpcMethod::SetLanguage(value.filter(|s| !s.is_empty() && s != "auto"))),
        "set_engine" => match value.filter(|s| !s.trim().is_empty()) {
            Some(engine) => Ok(IpcMethod::SetEngine(engine)),
            None => Err("`value` (engine id) is required for set_engine".into()),
        },
        _ => Err(format!(
            "invalid control action `{action}`; expected one of: focus, toggle, start, stop, cancel, reload_dictionary, set_language, set_engine"
        )),
    }
}

fn tool_definitions() -> Value {
    json!([
        {
            "name": "cadence_status",
            "description": "Get Cadence desktop app status (recording state, active engine, language, hotkey, and stats).",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
        },
        {
            "name": "cadence_dictate",
            "description": "Record with external microphone access and return text only by default. Automatic insertion requires a separate permission.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "no_paste": { "type": "boolean", "default": true, "description": "If true (default), return transcript without pasting into the active app." },
                    "language": { "type": "string", "description": "Optional ISO language code override (e.g. en, de)." },
                    "timeout_s": { "type": "integer", "minimum": 1, "maximum": 300, "default": 30 }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "cadence_get_last",
            "description": "Read the last saved transcript with external history access.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
        },
        {
            "name": "cadence_list_notes",
            "description": "List local Notetaker sessions with their titles, durations, and screenshot counts (requires notes access permission).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Substring query across note titles, transcripts, and thoughts." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 200, "default": 20 }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "cadence_get_note",
            "description": "Read a Notetaker session's full timestamped transcript, thoughts, summary, and local screenshot PNG paths.",
            "inputSchema": {
                "type": "object",
                "required": ["id"],
                "properties": {
                    "id": { "type": "string", "description": "Note session ID returned by cadence_list_notes." }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "cadence_search_history",
            "description": "Search local dictation history transcripts.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Substring query (omit for most recent entries)." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 200, "default": 20 }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "cadence_add_dictionary_term",
            "description": "Add a custom spoken-to-written replacement rule to Cadence's dictionary.",
            "inputSchema": {
                "type": "object",
                "required": ["from", "to"],
                "properties": {
                    "from": {
                        "oneOf": [
                            { "type": "string" },
                            { "type": "array", "items": { "type": "string" } }
                        ],
                        "description": "Spoken phrase(s) to replace."
                    },
                    "to": { "type": "string", "description": "Exact target replacement text." },
                    "case_sensitive": { "type": "boolean", "default": false }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "cadence_sync_workspace_vocab",
            "description": "Scan a local project directory for file names, symbols, and crate names and sync spoken aliases into Cadence's active workspace overlay.",
            "inputSchema": {
                "type": "object",
                "required": ["workspace"],
                "properties": {
                    "workspace": { "type": "string", "description": "Absolute path to workspace root directory." }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "cadence_list_snippets",
            "description": "List configured voice expansion snippets.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
        },
        {
            "name": "cadence_add_snippet",
            "description": "Add a voice expansion snippet to Cadence's dictionary.",
            "inputSchema": {
                "type": "object",
                "required": ["trigger", "body"],
                "properties": {
                    "trigger": { "type": "string" },
                    "body": { "type": "string" },
                    "prefix_required": { "type": "boolean", "default": false }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "cadence_control",
            "description": "Control external sessions or settings with Cadence permissions. Start and toggle require external microphone and insertion access.",
            "inputSchema": {
                "type": "object",
                "required": ["action"],
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["focus", "toggle", "start", "stop", "cancel", "reload_dictionary", "set_language", "set_engine"]
                    },
                    "value": { "type": "string", "description": "Optional value for set_language or set_engine." }
                },
                "additionalProperties": false
            }
        }
    ])
}

fn resource_definitions() -> Value {
    json!([
        {
            "uri": "cadence://status",
            "name": "Cadence Status",
            "description": "Current Cadence desktop engine, language, and recording state.",
            "mimeType": "application/json"
        },
        {
            "uri": "cadence://history/recent",
            "name": "Recent Dictation History",
            "description": "Recent local dictation transcripts from Cadence.",
            "mimeType": "application/json"
        },
        {
            "uri": "cadence://dictionary",
            "name": "Cadence Dictionary",
            "description": "Active replacement rules, snippets, and workspace vocabulary overlay.",
            "mimeType": "application/json"
        }
    ])
}

fn rpc_ok(id: Value, result: Value) -> String {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    })
    .to_string()
}

fn rpc_err(id: Value, code: i32, message: impl Into<String>) -> String {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message.into(),
        }
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipc::IpcServer;
    use std::io::Cursor;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    fn run_mcp_lines(lines: &[Value], socket_path: &Path) -> Vec<Value> {
        let mut input = String::new();
        for l in lines {
            input.push_str(&l.to_string());
            input.push('\n');
        }
        let mut output = Vec::new();
        handle_stdio(Cursor::new(input.as_bytes()), &mut output, socket_path).unwrap();
        let out_str = String::from_utf8(output).unwrap();
        out_str
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| serde_json::from_str::<Value>(l).unwrap())
            .collect()
    }

    #[test]
    fn mcp_handshake_tools_resources_and_live_ipc_calls() {
        let dir = std::env::temp_dir().join(format!("cad-mcp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/insert.rs"), "").unwrap();

        #[cfg(unix)]
        let sock = dir.join("ctl.sock");
        #[cfg(windows)]
        let sock = PathBuf::from(format!(r"\\.\pipe\cadence-mcp-{}", std::process::id()));
        let recorded: Arc<Mutex<Vec<IpcMethod>>> = Arc::new(Mutex::new(Vec::new()));
        let rec_clone = Arc::clone(&recorded);

        let server = IpcServer::start(&sock, move |method, reply| {
            rec_clone.lock().unwrap().push(method.clone());
            let resp = match method {
                IpcMethod::Status => Ok(json!({ "state": "idle", "engine": "nano-q4" })),
                IpcMethod::Dictate { no_paste, source, .. } => {
                    Ok(json!({ "text": "test dictation", "no_paste": no_paste, "source": source }))
                }
                IpcMethod::SetWorkspaceVocab { workspace, rules } => {
                    Ok(json!({ "workspace": workspace, "count": rules.len() }))
                }
                IpcMethod::GetDictionary => Ok(json!({ "replacements": [], "snippets": [] })),
                _ => Ok(json!({ "ok": true })),
            };
            let _ = reply.send(resp);
        })
        .unwrap();

        let requests = vec![
            json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }),
            json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
            json!({ "jsonrpc": "2.0", "id": 2, "method": "ping" }),
            json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/list" }),
            json!({ "jsonrpc": "2.0", "id": 4, "method": "resources/list" }),
            json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "tools/call",
                "params": { "name": "cadence_dictate", "arguments": {} }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 6,
                "method": "tools/call",
                "params": {
                    "name": "cadence_sync_workspace_vocab",
                    "arguments": { "workspace": dir.to_string_lossy() }
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 7,
                "method": "resources/read",
                "params": { "uri": "cadence://dictionary" }
            }),
        ];

        let responses = run_mcp_lines(&requests, &sock);
        // notifications/initialized produces no response, so 7 responses for 8 lines.
        assert_eq!(responses.len(), 7);

        assert_eq!(responses[0]["id"], 1);
        assert_eq!(responses[0]["result"]["protocolVersion"], "2024-11-05");
        assert_eq!(responses[1]["id"], 2);
        assert_eq!(responses[1]["result"], json!({}));

        let tools = responses[2]["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 11);
        assert!(tools.iter().any(|t| t["name"] == "cadence_list_notes"));
        assert!(tools.iter().any(|t| t["name"] == "cadence_get_note"));
        assert_eq!(responses[3]["result"]["resources"].as_array().unwrap().len(), 3);

        // cadence_dictate defaults no_paste to true and source to "mcp".
        assert_eq!(responses[4]["result"]["isError"], false);
        let dictate_text = responses[4]["result"]["content"][0]["text"].as_str().unwrap();
        let dictate_json: Value = serde_json::from_str(dictate_text).unwrap();
        assert_eq!(dictate_json["no_paste"], true);
        assert_eq!(dictate_json["source"], "mcp");

        // cadence_sync_workspace_vocab scanned src/insert.rs and sent SetWorkspaceVocab.
        assert_eq!(responses[5]["result"]["isError"], false);
        let sync_text = responses[5]["result"]["content"][0]["text"].as_str().unwrap();
        let sync_json: Value = serde_json::from_str(sync_text).unwrap();
        assert!(sync_json["rules_synced"].as_u64().unwrap() >= 1);

        // resources/read returns contents array.
        assert_eq!(
            responses[6]["result"]["contents"][0]["uri"],
            "cadence://dictionary"
        );

        drop(server);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn malformed_microphone_requests_are_rejected_before_ipc() {
        for (name, args) in [
            ("cadence_dictate", json!({"timeout_s":0})),
            ("cadence_dictate", json!({"no_paste":"true"})),
            ("cadence_dictate", json!({"language":""})),
            ("cadence_dictate", json!({"no_past":true})),
            ("cadence_control", json!({"action":"start", "no_paste":true})),
        ] {
            let responses = run_mcp_lines(&[json!({
                "jsonrpc":"2.0", "id":1, "method":"tools/call",
                "params":{"name": name, "arguments": args}
            })], Path::new("not-running"));
            assert_eq!(responses[0]["error"]["code"], -32602);
        }
    }

    #[test]
    fn mcp_returns_clear_is_error_when_cadence_not_running() {
        let missing_sock = PathBuf::from(format!(
            "{}/cad-mcp-missing-{}.sock",
            std::env::temp_dir().display(),
            std::process::id()
        ));
        let responses = run_mcp_lines(
            &[json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": { "name": "cadence_status", "arguments": {} }
            })],
            &missing_sock,
        );
        assert_eq!(responses.len(), 1);
        assert_eq!(responses[0]["result"]["isError"], true);
        let msg = responses[0]["result"]["content"][0]["text"]
            .as_str()
            .unwrap();
        assert!(msg.contains("not running"));
    }
}
