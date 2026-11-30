//! Model Context Protocol (MCP) server over stdio (JSON-RPC 2.0) exposing
//! `schema`, `validate`, `frame`, and `render` tools for AI agents.
//!
//! Invoked via `motix mcp`. Each line on stdin is a single JSON-RPC message;
//! responses are emitted as single-line JSON on stdout.

use crate::{cmd_frame_scene, cmd_render_scene, format_validation, load_scene};
use motix_encode::EncoderMode;
use scene_core::Scene;
use serde_json::{json, Value};
use std::io::{BufRead, Write};

const PROTOCOL_VERSION: &str = "2024-11-05";

/// Runs the MCP server loop over standard input/output until EOF.
pub fn run_stdio() -> Result<(), String> {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut out = std::io::BufWriter::new(stdout.lock());
    run_io(stdin.lock(), &mut out)
}

/// Generic JSON-RPC loop over arbitrary `BufRead` and `Write` streams.
pub fn run_io<R: BufRead, W: Write>(reader: R, writer: &mut W) -> Result<(), String> {
    for line in reader.lines() {
        let line = line.map_err(|e| format!("failed to read MCP stdin: {e}"))?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(resp) = process_message(trimmed) {
            let s = serde_json::to_string(&resp)
                .map_err(|e| format!("failed to serialize MCP response: {e}"))?;
            writeln!(writer, "{s}").map_err(|e| format!("failed to write MCP stdout: {e}"))?;
            writer
                .flush()
                .map_err(|e| format!("failed to flush MCP stdout: {e}"))?;
        }
    }
    Ok(())
}

/// Processes a single JSON-RPC 2.0 message line. Returns `None` for notifications (no `id`).
pub fn process_message(raw: &str) -> Option<Value> {
    let req: Value = match serde_json::from_str(raw) {
        Ok(v) => v,
        Err(e) => {
            return Some(json!({
                "jsonrpc": "2.0",
                "id": Value::Null,
                "error": { "code": -32700, "message": format!("Parse error: {e}") }
            }));
        }
    };

    let id = req.get("id").cloned();
    let method = req.get("method").and_then(Value::as_str).unwrap_or("");
    let params = req.get("params").cloned().unwrap_or(Value::Null);

    // JSON-RPC 2.0 notifications omit `id` and must not receive a response.
    let id = id?;

    let result = match method {
        "initialize" => Ok(json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": { "tools": {} },
            "serverInfo": {
                "name": "motix",
                "version": env!("CARGO_PKG_VERSION")
            }
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": list_tools() })),
        "tools/call" => Ok(call_tool(&params)),
        other => Err((-32601, format!("Method not found: {other}"))),
    };

    match result {
        Ok(res) => Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": res
        })),
        Err((code, message)) => Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": code, "message": message }
        })),
    }
}

fn list_tools() -> Value {
    json!([
        {
            "name": "schema",
            "description": "Return the official JSON Schema (draft 2020-12) for Motix scene documents.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        },
        {
            "name": "validate",
            "description": "Validate a Motix scene without GPU (schema, colors, tracks, fonts, resource limits). Provide either `scene_path` or `scene_json`.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "scene_path": { "type": "string", "description": "Path to a scene JSON file on disk." },
                    "scene_json": { "type": "string", "description": "Inline scene JSON string." }
                }
            }
        },
        {
            "name": "frame",
            "description": "Render a single frame at timestamp `t` (seconds) to a compressed PNG for visual inspection.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "scene_path": { "type": "string", "description": "Path to a scene JSON file on disk." },
                    "scene_json": { "type": "string", "description": "Inline scene JSON string." },
                    "t": { "type": "number", "description": "Timestamp in seconds (0 <= t <= duration)." },
                    "out_path": { "type": "string", "description": "Output PNG file path." }
                },
                "required": ["t", "out_path"]
            }
        },
        {
            "name": "render",
            "description": "Render an entire scene to an MP4 video (H.264 + AAC audio if present).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "scene_path": { "type": "string", "description": "Path to a scene JSON file on disk." },
                    "scene_json": { "type": "string", "description": "Inline scene JSON string." },
                    "out_path": { "type": "string", "description": "Output MP4 file path." },
                    "encoder": {
                        "type": "string",
                        "enum": ["auto", "hw", "sw"],
                        "description": "Encoder mode: auto (default), hw (VideoToolbox/NVENC/VAAPI with sw fallback), or sw (libx264)."
                    }
                },
                "required": ["out_path"]
            }
        }
    ])
}

fn call_tool(params: &Value) -> Value {
    let name = params.get("name").and_then(Value::as_str).unwrap_or("");
    let args = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));

    let res: Result<String, String> = match name {
        "schema" => Ok(scene_json::json_schema()),
        "validate" => extract_scene(&args).map(|s| format_validation(&s)),
        "frame" => (|| {
            let scene = extract_scene(&args)?;
            let t = args
                .get("t")
                .and_then(Value::as_f64)
                .ok_or_else(|| "required argument `t` (seconds) must be a number".to_string())?;
            let out_path = args
                .get("out_path")
                .and_then(Value::as_str)
                .ok_or_else(|| "required argument `out_path` must be a string".to_string())?;
            cmd_frame_scene(&scene, t, out_path)
        })(),
        "render" => (|| {
            let scene = extract_scene(&args)?;
            let out_path = args
                .get("out_path")
                .and_then(Value::as_str)
                .ok_or_else(|| "required argument `out_path` must be a string".to_string())?;
            let enc = match args.get("encoder").and_then(Value::as_str) {
                None | Some("auto") | Some("sw") => EncoderMode::Software,
                Some("hw") => EncoderMode::HardwareWithFallback,
                Some(other) => {
                    return Err(format!(
                        "unknown encoder '{other}'; expected 'auto', 'hw', or 'sw'"
                    ));
                }
            };
            cmd_render_scene(&scene, out_path, enc)
        })(),
        other => Err(format!(
            "unknown tool '{other}'; available tools: schema, validate, frame, render"
        )),
    };

    match res {
        Ok(text) => json!({
            "content": [{ "type": "text", "text": text }],
            "isError": false
        }),
        Err(err) => json!({
            "content": [{ "type": "text", "text": format!("ERROR: {err}") }],
            "isError": true
        }),
    }
}

fn extract_scene(args: &Value) -> Result<Scene, String> {
    if let Some(path) = args.get("scene_path").and_then(Value::as_str) {
        return load_scene(path);
    }
    if let Some(raw) = args.get("scene_json").and_then(Value::as_str) {
        return scene_json::parse_scene(raw).map_err(|e| e.message);
    }
    Err("provide either `scene_path` or `scene_json`".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp_initialize_and_tools_list() {
        let init = process_message(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#)
            .expect("initialize must return a response");
        assert_eq!(init["id"], 1);
        assert_eq!(init["result"]["serverInfo"]["name"], "motix");

        // Notifications without `id` must not emit a response.
        assert!(
            process_message(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#).is_none()
        );

        let list = process_message(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#).unwrap();
        let tools = list["result"]["tools"].as_array().unwrap();
        let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(names, vec!["schema", "validate", "frame", "render"]);
    }

    #[test]
    fn mcp_schema_and_validate_tools() {
        let s = process_message(
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"schema","arguments":{}}}"#,
        )
        .unwrap();
        assert_eq!(s["result"]["isError"], false);
        let schema_text = s["result"]["content"][0]["text"].as_str().unwrap();
        assert!(schema_text.contains("\"Scene\""));

        let ok = process_message(
            r##"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"validate","arguments":{"scene_json":"{\"width\":320,\"height\":180,\"fps\":30,\"duration\":1.0,\"layers\":[]}"}}}"##,
        )
        .unwrap();
        assert_eq!(ok["result"]["isError"], false);
        assert!(ok["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .starts_with("OK:"));

        let err = process_message(
            r##"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"validate","arguments":{"scene_json":"{\"width\":0,\"height\":180,\"fps\":30,\"duration\":1.0,\"layers\":[]}"}}}"##,
        )
        .unwrap();
        assert_eq!(err["result"]["isError"], true);
        assert!(err["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("ERROR:"));
    }

    #[test]
    fn mcp_unknown_method_and_invalid_json() {
        let bad = process_message("{not json").unwrap();
        assert_eq!(bad["error"]["code"], -32700);

        let unk = process_message(r#"{"jsonrpc":"2.0","id":9,"method":"unknown/op"}"#).unwrap();
        assert_eq!(unk["error"]["code"], -32601);
    }
}
