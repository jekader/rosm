//! Spawns `rosm-gui --mcp` and drives one full MCP session over its stdio:
//! initialize, tools/list, state, an edit that builds a way, undo, shutdown.
//!
//! Every stdout line must be one JSON-RPC message (logs, if any, belong on
//! stderr), and the process must exit cleanly when stdin closes.

use std::io::Write as _;
use std::process::{Command, Stdio};

use serde_json::{Value, json};

fn temp_dir() -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("rosm-mcp-stdio-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn fixture(dir: &std::path::Path) -> std::path::PathBuf {
    let path = dir.join("agent.osm");
    std::fs::write(
        &path,
        r#"<?xml version="1.0" encoding="UTF-8"?>
<osm version="0.6" generator="test">
  <node id="1" lat="52.5" lon="13.4"/>
  <node id="2" lat="52.5001" lon="13.4001"/>
  <way id="10"><nd ref="1"/><nd ref="2"/></way>
</osm>
"#,
    )
    .unwrap();
    path
}

#[test]
fn mcp_stdio_session_edits_and_undoes() {
    let dir = temp_dir();
    let file = fixture(&dir);
    let mut child = Command::new(env!("CARGO_BIN_EXE_rosm-gui"))
        .args(["--mcp", file.to_str().unwrap()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("rosm-gui starts");
    let messages = [
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
               "params": {"protocolVersion": "2025-06-18", "capabilities": {},
                          "clientInfo": {"name": "test", "version": "0"}}}),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}}),
        json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call",
               "params": {"name": "state", "arguments": {}}}),
        json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call",
               "params": {"name": "edit", "arguments": {"ops": [
                   {"op": "add_way",
                    "nodes": [{"lat": 52.51, "lon": 13.41},
                              {"lat": 52.51, "lon": 13.411},
                              {"lat": 52.511, "lon": 13.411},
                              {"lat": 52.51, "lon": 13.41}],
                    "tags": {"building": "yes"},
                    "select": true}
               ]}}}),
        json!({"jsonrpc": "2.0", "id": 5, "method": "tools/call",
               "params": {"name": "undo", "arguments": {}}}),
        json!({"jsonrpc": "2.0", "id": 6, "method": "shutdown", "params": {}}),
        json!({"jsonrpc": "2.0", "method": "exit"}),
    ];
    {
        let stdin = child.stdin.as_mut().expect("stdin is piped");
        for message in &messages {
            writeln!(stdin, "{message}").unwrap();
        }
    }
    drop(child.stdin.take());
    let output = child.wait_with_output().expect("rosm-gui exits");
    let stdout = String::from_utf8(output.stdout).expect("stdout is UTF-8");
    let replies: Vec<Value> = stdout
        .lines()
        .map(|line| {
            serde_json::from_str(line)
                .unwrap_or_else(|error| panic!("stdout line is not JSON: {line}: {error}"))
        })
        .collect();
    assert!(
        output.status.success(),
        "rosm-gui exited with {:?}: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(replies.len(), 6, "one reply per request, none per notification");
    for reply in &replies {
        assert_eq!(reply["jsonrpc"], "2.0");
        assert!(reply.get("id").is_some());
        assert!(reply.get("result").is_some() || reply.get("error").is_some());
    }
    assert_eq!(replies[0]["result"]["serverInfo"]["name"], "rosm");
    let tools = replies[1]["result"]["tools"].as_array().unwrap();
    assert!(tools.iter().any(|tool| tool["name"] == "edit"));
    let state: Value = serde_json::from_str(
        replies[2]["result"]["content"][0]["text"].as_str().unwrap(),
    )
    .unwrap();
    assert_eq!(state["layers"][0]["count"], 3);
    let edit: Value = serde_json::from_str(
        replies[3]["result"]["content"][0]["text"].as_str().unwrap(),
    )
    .unwrap();
    assert_eq!(edit["status"], "applied");
    assert_eq!(edit["ways_added"].as_array().unwrap().len(), 1);
    let undo: Value = serde_json::from_str(
        replies[4]["result"]["content"][0]["text"].as_str().unwrap(),
    )
    .unwrap();
    assert_eq!(undo["changed"], true);
    std::fs::remove_dir_all(&dir).ok();
}
