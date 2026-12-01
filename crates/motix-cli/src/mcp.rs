//! Model Context Protocol (MCP) server over stdio (JSON-RPC 2.0) exposing
//! `schema`, `validate`, `inspect`, `frame`, `storyboard`, and `render` tools for AI agents.
//!
//! Invoked via `motix mcp`. Each line on stdin is a single JSON-RPC message;
//! responses are emitted as single-line JSON on stdout.

use crate::storyboard::{even_timestamps, render_storyboard, StoryboardOptions};
use crate::{
    cmd_frame_scene, cmd_inspect_scene, cmd_render_scene, format_validation, load_scene,
    RenderOptions,
};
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
            "name": "inspect",
            "description": "Evaluate layer bounding boxes (including wrapped Parley text and auto-layout groups), detect out-of-canvas layers, and report pairwise overlaps purely on the CPU (no GPU required).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "scene_path": { "type": "string", "description": "Path to a scene JSON file on disk." },
                    "scene_json": { "type": "string", "description": "Inline scene JSON string." },
                    "t": { "type": "number", "description": "Timestamp in seconds (default: 0.0)." }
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
            "name": "storyboard",
            "description": "Render multiple timestamps into a single labeled contact sheet PNG grid for fast multimodal LLM verification.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "scene_path": { "type": "string", "description": "Path to a scene JSON file on disk." },
                    "scene_json": { "type": "string", "description": "Inline scene JSON string." },
                    "out_path": { "type": "string", "description": "Output PNG file path." },
                    "frames": { "type": "integer", "description": "Number of evenly spaced frames to sample (default: 6; ignored when `times` is provided)." },
                    "times": {
                        "type": "array",
                        "items": { "type": "number" },
                        "description": "Explicit list of timestamps in seconds."
                    },
                    "cols": { "type": "integer", "description": "Grid column count (default: 3)." },
                    "thumb_width": { "type": "integer", "description": "Thumbnail width in pixels (default: 480)." }
                },
                "required": ["out_path"]
            }
        },
        {
            "name": "render",
            "description": "Render a scene (or time range) to MP4 (H.264), WebM with alpha (`.webm`), or ProRes 4444 with alpha (`.mov`).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "scene_path": { "type": "string", "description": "Path to a scene JSON file on disk." },
                    "scene_json": { "type": "string", "description": "Inline scene JSON string." },
                    "out_path": { "type": "string", "description": "Output video file path (.mp4, .webm, or .mov)." },
                    "encoder": {
                        "type": "string",
                        "enum": ["auto", "hw", "sw"],
                        "description": "Encoder mode for MP4: auto, hw, or sw (libx264)."
                    },
                    "start": { "type": "number", "description": "Optional partial render start time in seconds." },
                    "end": { "type": "number", "description": "Optional partial render end time in seconds." },
                    "transparent": { "type": "boolean", "description": "Render with transparent alpha background (requires .webm or .mov)." }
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
        "inspect" => (|| {
            let scene = extract_scene(&args)?;
            let t = args.get("t").and_then(Value::as_f64).unwrap_or(0.0);
            cmd_inspect_scene(&scene, t)
        })(),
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
        "storyboard" => (|| {
            let scene = extract_scene(&args)?;
            let out_path = args
                .get("out_path")
                .and_then(Value::as_str)
                .ok_or_else(|| "required argument `out_path` must be a string".to_string())?;
            let cols = args.get("cols").and_then(Value::as_u64).unwrap_or(3) as u32;
            let thumb_width =
                args.get("thumb_width").and_then(Value::as_u64).unwrap_or(480) as u32;
            let times = if let Some(arr) = args.get("times").and_then(Value::as_array) {
                let mut out = Vec::with_capacity(arr.len());
                for item in arr {
                    let t = item
                        .as_f64()
                        .ok_or_else(|| "`times` entries must be numbers".to_string())?;
                    out.push(t);
                }
                out
            } else {
                let frames = args.get("frames").and_then(Value::as_u64).unwrap_or(6) as usize;
                even_timestamps(scene.duration, frames)
            };
            render_storyboard(&scene, &StoryboardOptions { times, cols, thumb_width }, out_path)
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
            let start = args.get("start").and_then(Value::as_f64);
            let end = args.get("end").and_then(Value::as_f64);
            let transparent = args.get("transparent").and_then(Value::as_bool).unwrap_or(false);
            cmd_render_scene(
                &scene,
                out_path,
                RenderOptions { encoder: enc, start, end, transparent },
            )
        })(),
        other => Err(format!(
            "unknown tool '{other}'; available tools: schema, validate, inspect, frame, storyboard, render"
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
        assert_eq!(
            names,
            vec!["schema", "validate", "inspect", "frame", "storyboard", "render"]
        );
    }

    #[test]
    fn mcp_inspect_tool_reports_bounds_and_overlaps() {
        let req = r##"{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"inspect","arguments":{"t":0.0,"scene_json":"{\"width\":320,\"height\":180,\"fps\":30,\"duration\":1.0,\"layers\":[{\"id\":\"a\",\"position\":[100,90],\"shape\":{\"type\":\"rect\",\"width\":80,\"height\":40,\"fill\":\"#ff0000\"}},{\"id\":\"b\",\"position\":[120,90],\"shape\":{\"type\":\"rect\",\"width\":80,\"height\":40,\"fill\":\"#00ff00\"}},{\"id\":\"off\",\"position\":[500,90],\"shape\":{\"type\":\"circle\",\"radius\":10,\"fill\":\"#0000ff\"}}]}"}}}"##;
        let resp = process_message(req).unwrap();
        assert_eq!(resp["result"]["isError"], false);
        let report: Value =
            serde_json::from_str(resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(report["active_layers"].as_array().unwrap().len(), 3);
        assert_eq!(report["out_of_canvas_ids"], json!(["off"]));
        assert_eq!(report["overlaps"].as_array().unwrap().len(), 1);
        assert_eq!(report["overlaps"][0]["a"], "a");
        assert_eq!(report["overlaps"][0]["b"], "b");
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
