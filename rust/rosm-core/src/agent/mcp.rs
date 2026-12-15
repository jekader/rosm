//! MCP (Model Context Protocol) server over stdio.
//!
//! One JSON-RPC 2.0 message per line on stdin, one reply per line on stdout;
//! logs never go to stdout. The implemented protocol version is
//! [`MCP_PROTOCOL_VERSION`] (`2025-06-18`); an `initialize` from a client that
//! asks for an older supported version is answered with that version.
//!
//! Tools map one-to-one to the [`AgentSession`] command surface, and resources
//! expose the state an agent wants to read without a tool call:
//! `rosm://state`, `rosm://selection`, `rosm://layers` and `rosm://events`.
//!
//! This is a deliberately small server: no prompts, no sampling, no
//! subscriptions. It needs no extra dependency beyond `serde_json`.

use std::io::{BufRead, Write};

use serde_json::{Value, json};

use super::{AgentEvent, AgentSession, METHODS, ObjectsRequest, ScreenshotReply};

/// The newest MCP revision this server implements.
pub const MCP_PROTOCOL_VERSION: &str = "2025-06-18";

/// Every protocol revision the server can answer, newest first.
pub const SUPPORTED_PROTOCOL_VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];

/// The tool names, in documentation order (same names as the API methods).
pub const TOOL_NAMES: &[&str] = METHODS;

/// The resource URIs `resources/list` advertises.
pub const RESOURCE_URIS: &[&str] = &[
    "rosm://state",
    "rosm://selection",
    "rosm://layers",
    "rosm://events",
];

// JSON-RPC error codes.
const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;
const INTERNAL_ERROR: i64 = -32603;

/// Serves MCP on `input`/`output` until `exit`, `shutdown` plus EOF, or EOF.
///
/// Returns the number of requests answered, and never writes a log line to
/// `output`: diagnostics belong on stderr, which this loop does not touch.
pub fn serve<R: BufRead, W: Write>(
    input: R,
    mut output: W,
    session: &mut AgentSession,
) -> std::io::Result<usize> {
    let mut answered = 0usize;
    let mut shutdown = false;
    for line in input.lines() {
        let line = line?;
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let message: Value = match serde_json::from_str(line) {
            Ok(message) => message,
            Err(error) => {
                write_message(
                    &mut output,
                    &error_reply(Value::Null, PARSE_ERROR, format!("parse error: {error}")),
                )?;
                answered += 1;
                continue;
            }
        };
        let id = message.get("id").cloned();
        let method = message.get("method").and_then(Value::as_str).unwrap_or("");
        if message.get("jsonrpc").and_then(Value::as_str) != Some("2.0")
            || method.is_empty()
            || id.as_ref().is_some_and(|id| !id.is_string() && !id.is_number() && !id.is_null())
        {
            if id.is_some() {
                write_message(
                    &mut output,
                    &error_reply(
                        id.unwrap_or(Value::Null),
                        INVALID_REQUEST,
                        "expected a JSON-RPC 2.0 request with a method",
                    ),
                )?;
                answered += 1;
            }
            continue;
        }
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        // A notification has no id and never gets a reply.
        let notification = id.is_none();
        let result = handle(method, &params, session, &mut shutdown);
        if notification {
            if method == "exit" {
                break;
            }
            continue;
        }
        let reply = match result {
            Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
            Err((code, text)) => error_reply(id.unwrap_or(Value::Null), code, text),
        };
        write_message(&mut output, &reply)?;
        answered += 1;
        // After `shutdown` the loop keeps reading so a following `exit`
        // notification is consumed; EOF also ends it.
        let _ = shutdown;
    }
    Ok(answered)
}

fn write_message<W: Write>(output: &mut W, message: &Value) -> std::io::Result<()> {
    serde_json::to_writer(&mut *output, message)?;
    output.write_all(b"\n")?;
    output.flush()
}

fn error_reply(id: Value, code: i64, message: impl Into<String>) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {"code": code, "message": message.into()}
    })
}

type McpResult = Result<Value, (i64, String)>;

fn handle(
    method: &str,
    params: &Value,
    session: &mut AgentSession,
    shutdown: &mut bool,
) -> McpResult {
    match method {
        "initialize" => {
            let requested = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or(MCP_PROTOCOL_VERSION);
            let version = SUPPORTED_PROTOCOL_VERSIONS
                .iter()
                .find(|supported| **supported == requested)
                .copied()
                .unwrap_or(MCP_PROTOCOL_VERSION);
            Ok(json!({
                "protocolVersion": version,
                "capabilities": {
                    "tools": {"listChanged": false},
                    "resources": {"subscribe": false, "listChanged": false}
                },
                "serverInfo": {
                    "name": "rosm",
                    "title": "ROSM agent API",
                    "version": env!("CARGO_PKG_VERSION")
                },
                "instructions": "ROSM is an OpenStreetMap editor. Use the tools to read state and objects, edit with ABI v2.4 ops, undo, save and open files, search, validate and screenshot. Edits are one undoable command per call."
            }))
        }
        "notifications/initialized" | "notifications/cancelled" | "initialized" => Ok(Value::Null),
        "ping" => Ok(json!({})),
        "shutdown" => {
            *shutdown = true;
            Ok(json!({}))
        }
        "exit" => {
            *shutdown = true;
            Ok(Value::Null)
        }
        "tools/list" => Ok(json!({"tools": tools()})),
        "tools/call" => call_tool(params, session),
        "resources/list" => Ok(json!({
            "resources": RESOURCE_URIS.iter().map(|uri| json!({
                "uri": uri,
                "name": resource_name(uri),
                "description": resource_description(uri),
                "mimeType": "application/json"
            })).collect::<Vec<_>>()
        })),
        "resources/read" => read_resource(params, session),
        other => Err((
            METHOD_NOT_FOUND,
            format!("method {other:?} is not supported; this server speaks MCP {MCP_PROTOCOL_VERSION}"),
        )),
    }
}

fn resource_name(uri: &str) -> &'static str {
    match uri {
        "rosm://state" => "Editor state",
        "rosm://selection" => "Selection",
        "rosm://layers" => "Layers",
        _ => "Change events",
    }
}

fn resource_description(uri: &str) -> &'static str {
    match uri {
        "rosm://state" => "Revision, layers, view and selection of the session",
        "rosm://selection" => "The selected primitive ids and their objects",
        "rosm://layers" => "The data and imagery layers",
        _ => "Revision-stamped change events, oldest first",
    }
}

fn read_resource(params: &Value, session: &mut AgentSession) -> McpResult {
    let uri = params.get("uri").and_then(Value::as_str).ok_or((
        INVALID_PARAMS,
        "resources/read needs a uri".to_owned(),
    ))?;
    let text = match uri {
        "rosm://state" => session.call("state", json!({})).result,
        "rosm://selection" => {
            let state = session.state_reply();
            let objects = session
                .objects_reply(&ObjectsRequest {
                    selection: true,
                    ..ObjectsRequest::default()
                })
                .ok();
            Some(json!({
                "selection": state.selection,
                "objects": objects,
            }))
        }
        "rosm://layers" => Some(json!({
            "layers": session.state_reply().layers,
            "active_layer": 1,
        })),
        "rosm://events" => Some(json!({
            "revision": session.revision(),
            "events": session.event_log().iter().cloned().collect::<Vec<AgentEvent>>(),
        })),
        other => {
            return Err((
                INVALID_PARAMS,
                format!("unknown resource {other:?}; known: {}", RESOURCE_URIS.join(", ")),
            ));
        }
    };
    let text = text.unwrap_or(Value::Null);
    Ok(json!({
        "contents": [{
            "uri": uri,
            "mimeType": "application/json",
            "text": serde_json::to_string(&text).unwrap_or_else(|_| "null".to_owned())
        }]
    }))
}

fn call_tool(params: &Value, session: &mut AgentSession) -> McpResult {
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .ok_or((INVALID_PARAMS, "tools/call needs a name".to_owned()))?;
    if !METHODS.contains(&name) {
        return Err((
            INVALID_PARAMS,
            format!("unknown tool {name:?}; known: {}", METHODS.join(", ")),
        ));
    }
    let arguments = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    if !arguments.is_object() && !arguments.is_null() {
        return Err((
            INVALID_PARAMS,
            "tools/call arguments must be an object".to_owned(),
        ));
    }
    let response = session.call(name, arguments);
    let mut content = Vec::new();
    let is_error = response.error.is_some();
    match (&response.error, &response.result) {
        (Some(error), _) => content.push(json!({
            "type": "text",
            "text": serde_json::to_string(error).unwrap_or_else(|_| "{}".to_owned())
        })),
        (None, Some(result)) if name == "screenshot" => {
            let reply: ScreenshotReply = serde_json::from_value(result.clone())
                .map_err(|error| (INTERNAL_ERROR, error.to_string()))?;
            content.push(json!({
                "type": "image",
                "data": reply.png_base64,
                "mimeType": "image/png"
            }));
            content.push(json!({
                "type": "text",
                "text": serde_json::to_string(&json!({
                    "width": reply.width,
                    "height": reply.height,
                    "bytes": reply.bytes,
                }))
                .unwrap_or_default()
            }));
        }
        (None, Some(result)) => content.push(json!({
            "type": "text",
            "text": serde_json::to_string(result).unwrap_or_else(|_| "null".to_owned())
        })),
        (None, None) => content.push(json!({"type": "text", "text": "null"})),
    }
    Ok(json!({"content": content, "isError": is_error}))
}

/// The MCP tool table: name, description and JSON schema.
pub fn tools() -> Vec<Value> {
    vec![
        tool(
            "state",
            "Revision, active layer, layers, view and selection ids.",
            json!({"type": "object", "properties": {}, "additionalProperties": false}),
        ),
        tool(
            "objects",
            "Read nodes, ways and relations by bbox, selection or ids, with paging.",
            json!({
                "type": "object",
                "properties": {
                    "bbox": bounds_schema("Only primitives intersecting this box"),
                    "ids": {"type": "array", "items": {"type": "string"}, "description": "node/1, way/2, relation/3"},
                    "selection": {"type": "boolean", "description": "Restrict to the current selection"},
                    "limit": {"type": "integer", "minimum": 1, "maximum": super::MAX_OBJECT_LIMIT},
                    "offset": {"type": "integer", "minimum": 0},
                    "include_deleted": {"type": "boolean"}
                },
                "additionalProperties": false
            }),
        ),
        tool(
            "edit",
            "Apply one ABI v2.4 op batch as ONE undoable command; any refused op rolls the whole batch back.",
            json!({
                "type": "object",
                "properties": {
                    "ops": {
                        "type": "array",
                        "maxItems": crate::plugin::MAX_MAP_MODE_OPS,
                        "description": "ABI v2.4 ops: add_node, add_way (with refs), insert_node, set_tags, select, clear_selection, message, add_member, remove_member, delete",
                        "items": {"type": "object"}
                    }
                },
                "required": ["ops"],
                "additionalProperties": false
            }),
        ),
        tool("undo", "Undo the last command.", empty_schema()),
        tool("redo", "Redo the last undone command.", empty_schema()),
        tool(
            "save",
            "Write the document; only an opened path or a path under the allowed write directory.",
            json!({
                "type": "object",
                "properties": {"path": {"type": "string", "description": "Defaults to the opened file"}},
                "additionalProperties": false
            }),
        ),
        tool(
            "open",
            "Replace the session document with an OSM XML/PBF file.",
            json!({
                "type": "object",
                "properties": {"path": {"type": "string"}},
                "required": ["path"],
                "additionalProperties": false
            }),
        ),
        tool(
            "view",
            "Set the center/zoom, or fit a bbox or the selection.",
            json!({
                "type": "object",
                "properties": {
                    "center": {"type": "object", "properties": {"lat": {"type": "number"}, "lon": {"type": "number"}}, "required": ["lat", "lon"]},
                    "zoom": {"type": "number", "minimum": 0, "maximum": 24},
                    "bbox": bounds_schema("Frame this box"),
                    "selection": {"type": "boolean", "description": "Frame the selection"}
                },
                "additionalProperties": false
            }),
        ),
        tool(
            "search",
            "Run the JOSM search grammar and return ids, optionally selecting them.",
            json!({
                "type": "object",
                "properties": {
                    "query": {"type": "string"},
                    "select": {"type": "boolean"},
                    "limit": {"type": "integer", "minimum": 1, "maximum": super::MAX_OBJECT_LIMIT}
                },
                "required": ["query"],
                "additionalProperties": false
            }),
        ),
        tool(
            "validate",
            "Run the validator and list findings with their primitive ids.",
            empty_schema(),
        ),
        tool(
            "screenshot",
            "Render the map to a PNG image (needs a renderer).",
            json!({
                "type": "object",
                "properties": {
                    "width": {"type": "integer", "minimum": 1, "maximum": super::MAX_SCREENSHOT_SIDE},
                    "height": {"type": "integer", "minimum": 1, "maximum": super::MAX_SCREENSHOT_SIDE}
                },
                "additionalProperties": false
            }),
        ),
        tool(
            "imagery",
            "Add, list, change, activate or remove an imagery layer (never fetched).",
            json!({
                "type": "object",
                "properties": {
                    "action": {"type": "string", "enum": ["add", "list", "set", "activate", "remove"]},
                    "url": {"type": "string"},
                    "name": {"type": "string"},
                    "id": {"type": "integer"},
                    "opacity": {"type": "number", "minimum": 0, "maximum": 1},
                    "offset": {"type": "array", "items": {"type": "number"}, "minItems": 2, "maxItems": 2},
                    "visible": {"type": "boolean"}
                },
                "required": ["action"],
                "additionalProperties": false
            }),
        ),
        tool(
            "events",
            "Revision-stamped change events, optionally after a revision.",
            json!({
                "type": "object",
                "properties": {
                    "since": {"type": "integer", "minimum": 0},
                    "wait": {"type": "integer", "minimum": 0, "maximum": super::MAX_EVENT_WAIT_SECONDS},
                    "limit": {"type": "integer", "minimum": 1, "maximum": super::MAX_EVENT_LOG}
                },
                "additionalProperties": false
            }),
        ),
    ]
}

fn tool(name: &str, description: &str, input_schema: Value) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": input_schema
    })
}

fn empty_schema() -> Value {
    json!({"type": "object", "properties": {}, "additionalProperties": false})
}

fn bounds_schema(description: &str) -> Value {
    json!({
        "type": "object",
        "description": description,
        "properties": {
            "min_lat": {"type": "number"},
            "min_lon": {"type": "number"},
            "max_lat": {"type": "number"},
            "max_lon": {"type": "number"}
        },
        "required": ["min_lat", "min_lon", "max_lat", "max_lon"]
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{AgentRenderer, AgentSession, AgentView};
    use crate::editor::Primitive;
    use crate::model::{DataSet, Node};
    use std::io::Cursor;

    fn session() -> AgentSession {
        let mut data = DataSet::default();
        data.insert_node(Node::new(1, 52.5, 13.4));
        data.insert_node(Node::new(2, 52.5001, 13.4001));
        AgentSession::from_data(data)
    }

    /// Runs the lines through the server and returns the parsed replies.
    fn run(session: &mut AgentSession, messages: &[Value]) -> Vec<Value> {
        let input: String = messages
            .iter()
            .map(|message| format!("{message}\n"))
            .collect();
        let mut output = Vec::new();
        serve(Cursor::new(input.into_bytes()), &mut output, session).unwrap();
        let text = String::from_utf8(output).unwrap();
        text.lines()
            .map(|line| {
                serde_json::from_str(line)
                    .unwrap_or_else(|error| panic!("stdout line is not JSON: {line}: {error}"))
            })
            .collect()
    }

    fn request(id: u64, method: &str, params: Value) -> Value {
        json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
    }

    fn notification(method: &str) -> Value {
        json!({"jsonrpc": "2.0", "method": method})
    }

    fn tool_result(replies: &[Value], id: u64) -> &Value {
        &replies
            .iter()
            .find(|reply| reply["id"] == id)
            .unwrap_or_else(|| panic!("no reply with id {id}"))["result"]
    }

    #[test]
    fn initialize_advertises_tools_and_resources() {
        let mut session = session();
        let replies = run(
            &mut session,
            &[
                request(
                    1,
                    "initialize",
                    json!({"protocolVersion": MCP_PROTOCOL_VERSION, "capabilities": {}, "clientInfo": {"name": "test", "version": "0"}}),
                ),
                notification("notifications/initialized"),
            ],
        );
        assert_eq!(replies.len(), 1, "the notification gets no reply");
        let result = &replies[0]["result"];
        assert_eq!(result["protocolVersion"], MCP_PROTOCOL_VERSION);
        assert_eq!(result["serverInfo"]["name"], "rosm");
        assert!(result["capabilities"]["tools"].is_object());
        assert!(result["capabilities"]["resources"].is_object());
    }

    #[test]
    fn an_older_protocol_version_is_answered_with_its_own_version() {
        let mut session = session();
        let replies = run(
            &mut session,
            &[request(
                1,
                "initialize",
                json!({"protocolVersion": "2024-11-05"}),
            )],
        );
        assert_eq!(replies[0]["result"]["protocolVersion"], "2024-11-05");
    }

    #[test]
    fn tools_list_has_one_schema_per_method() {
        let mut session = session();
        let replies = run(&mut session, &[request(1, "tools/list", json!({}))]);
        let tools = replies[0]["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), METHODS.len());
        for method in METHODS {
            let tool = tools
                .iter()
                .find(|tool| tool["name"] == *method)
                .unwrap_or_else(|| panic!("no tool for {method}"));
            assert!(tool["description"].is_string());
            assert_eq!(tool["inputSchema"]["type"], "object");
        }
    }

    #[test]
    fn full_session_initialize_list_state_edit_undo_shutdown() {
        let mut session = session();
        let replies = run(
            &mut session,
            &[
                request(1, "initialize", json!({"protocolVersion": MCP_PROTOCOL_VERSION})),
                notification("notifications/initialized"),
                request(2, "tools/list", json!({})),
                request(3, "tools/call", json!({"name": "state", "arguments": {}})),
                request(
                    4,
                    "tools/call",
                    json!({"name": "edit", "arguments": {"ops": [
                        {"op": "add_way",
                         "nodes": [{"lat": 1.0, "lon": 2.0}, {"lat": 1.0, "lon": 2.1}, {"lat": 1.1, "lon": 2.1}],
                         "tags": {"building": "yes"},
                         "select": true}
                    ]}}),
                ),
                request(5, "tools/call", json!({"name": "undo", "arguments": {}})),
                request(6, "resources/read", json!({"uri": "rosm://state"})),
                request(7, "shutdown", json!({})),
                notification("exit"),
            ],
        );
        assert_eq!(replies.len(), 7);
        assert_eq!(replies[0]["id"], 1);
        assert_eq!(replies[1]["id"], 2);
        let state: Value = serde_json::from_str(
            tool_result(&replies, 3)["content"][0]["text"].as_str().unwrap(),
        )
        .unwrap();
        assert_eq!(state["layers"].as_array().unwrap().len(), 1);
        let edit: Value = serde_json::from_str(
            tool_result(&replies, 4)["content"][0]["text"].as_str().unwrap(),
        )
        .unwrap();
        assert_eq!(edit["status"], "applied");
        assert_eq!(edit["ways_added"].as_array().unwrap().len(), 1);
        assert_eq!(edit["nodes_added"].as_array().unwrap().len(), 3);
        let undo: Value = serde_json::from_str(
            tool_result(&replies, 5)["content"][0]["text"].as_str().unwrap(),
        )
        .unwrap();
        assert_eq!(undo["changed"], true);
        assert!(session.data().ways.is_empty());
        let resource_reply = replies.iter().find(|reply| reply["id"] == 6).unwrap();
        let resource: Value = serde_json::from_value(resource_reply["result"].clone()).unwrap();
        assert_eq!(resource["contents"][0]["uri"], "rosm://state");
        assert!(resource["contents"][0]["text"].as_str().unwrap().contains("revision"));
    }

    #[test]
    fn resources_list_and_read_every_uri() {
        let mut session = session();
        let replies = run(
            &mut session,
            &[
                request(1, "resources/list", json!({})),
                request(2, "resources/read", json!({"uri": "rosm://selection"})),
                request(3, "resources/read", json!({"uri": "rosm://layers"})),
                request(4, "resources/read", json!({"uri": "rosm://events"})),
                request(5, "resources/read", json!({"uri": "rosm://nope"})),
            ],
        );
        let listed = replies[0]["result"]["resources"].as_array().unwrap();
        assert_eq!(listed.len(), RESOURCE_URIS.len());
        for (index, uri) in ["rosm://selection", "rosm://layers", "rosm://events"]
            .into_iter()
            .enumerate()
        {
            assert_eq!(replies[index + 1]["result"]["contents"][0]["uri"], uri);
        }
        assert_eq!(replies[4]["error"]["code"], INVALID_PARAMS);
    }

    #[test]
    fn protocol_errors_use_the_json_rpc_codes() {
        let mut session = session();
        let input = "not json\n{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"nope\"}\n{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{}}\n{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\"params\":{\"name\":\"teleport\"}}\n{\"id\":4,\"method\":\"ping\"}\n";
        let mut output = Vec::new();
        serve(Cursor::new(input.as_bytes()), &mut output, &mut session).unwrap();
        let replies: Vec<Value> = String::from_utf8(output)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(replies.len(), 5, "the last line is invalid without a jsonrpc field");
        assert_eq!(replies[0]["error"]["code"], PARSE_ERROR);
        assert_eq!(replies[1]["error"]["code"], METHOD_NOT_FOUND);
        assert_eq!(replies[2]["error"]["code"], INVALID_PARAMS);
        assert_eq!(replies[3]["error"]["code"], INVALID_PARAMS);
        assert_eq!(replies[4]["error"]["code"], INVALID_REQUEST);
    }

    #[test]
    fn a_notification_never_gets_a_reply() {
        let mut session = session();
        let input = format!("{}\n", notification("notifications/initialized"));
        let mut output = Vec::new();
        serve(Cursor::new(input.into_bytes()), &mut output, &mut session).unwrap();
        assert!(output.is_empty());
    }

    struct FakeRenderer;

    impl AgentRenderer for FakeRenderer {
        fn render_png(
            &mut self,
            _data: &DataSet,
            _view: &AgentView,
            _selection: &[Primitive],
            _width: u32,
            _height: u32,
        ) -> Result<Vec<u8>, String> {
            Ok(vec![0x89, b'P', b'N', b'G'])
        }
    }

    #[test]
    fn a_screenshot_returns_an_image_content_block() {
        let mut session = session().with_renderer(Box::new(FakeRenderer));
        let replies = run(
            &mut session,
            &[request(
                1,
                "tools/call",
                json!({"name": "screenshot", "arguments": {"width": 16, "height": 8}}),
            )],
        );
        let content = replies[0]["result"]["content"].as_array().unwrap();
        assert_eq!(content[0]["type"], "image");
        assert_eq!(content[0]["mimeType"], "image/png");
        assert_eq!(content[0]["data"], "iVBORw==");
        assert_eq!(replies[0]["result"]["isError"], false);
    }

    #[test]
    fn a_tool_refusal_is_a_result_with_is_error() {
        let mut session = session();
        let replies = run(
            &mut session,
            &[request(
                1,
                "tools/call",
                json!({"name": "edit", "arguments": {"ops": [{"op": "add_node", "lat": 100.0, "lon": 0.0}]}}),
            )],
        );
        assert_eq!(replies[0]["result"]["isError"], true);
        let text = replies[0]["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("refused"));
        assert!(text.contains("invalid node coordinate"));
    }
}
