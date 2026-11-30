//! Server MCP (Model Context Protocol) berbasis stdio (JSON-RPC 2.0) untuk
//! konsumsi langsung oleh agen AI: mengekspos tool `validate`, `schema`,
//! `frame`, dan `render`.
//!
//! Jalankan via `motion mcp`. Setiap baris stdin adalah satu pesan JSON-RPC;
//! respons ditulis sebagai satu baris JSON ke stdout.

use crate::{cmd_frame_scene, cmd_render_scene, format_validasi, muat_scene};
use motion_encode::EncoderMode;
use scene_core::Scene;
use serde_json::{json, Value};
use std::io::{BufRead, Write};

const PROTOCOL_VERSION: &str = "2024-11-05";

/// Jalankan loop server MCP di atas stdin/stdout sampai EOF.
pub fn jalankan_stdio() -> Result<(), String> {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut out = std::io::BufWriter::new(stdout.lock());
    jalankan_io(stdin.lock(), &mut out)
}

/// Loop utama generik atas `BufRead` + `Write` agar mudah diuji dalam unit test.
pub fn jalankan_io<R: BufRead, W: Write>(reader: R, writer: &mut W) -> Result<(), String> {
    for line in reader.lines() {
        let line = line.map_err(|e| format!("gagal membaca stdin MCP: {e}"))?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(resp) = proses_pesan(trimmed) {
            let s = serde_json::to_string(&resp)
                .map_err(|e| format!("gagal serialisasi respons MCP: {e}"))?;
            writeln!(writer, "{s}").map_err(|e| format!("gagal menulis stdout MCP: {e}"))?;
            writer
                .flush()
                .map_err(|e| format!("gagal flush stdout MCP: {e}"))?;
        }
    }
    Ok(())
}

/// Proses satu baris JSON-RPC 2.0. Mengembalikan `None` untuk notifikasi (tanpa `id`).
pub fn proses_pesan(raw: &str) -> Option<Value> {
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

    // Notifikasi (tanpa `id`) tidak menghasilkan respons menurut JSON-RPC 2.0.
    let Some(id) = id else {
        return None;
    };

    let hasil = match method {
        "initialize" => Ok(json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": { "tools": {} },
            "serverInfo": {
                "name": "motion",
                "version": env!("CARGO_PKG_VERSION")
            }
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": daftar_tools() })),
        "tools/call" => Ok(panggil_tool(&params)),
        lain => Err((-32601, format!("Method not found: {lain}"))),
    };

    match hasil {
        Ok(result) => Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": result
        })),
        Err((code, message)) => Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": code, "message": message }
        })),
    }
}

fn daftar_tools() -> Value {
    json!([
        {
            "name": "schema",
            "description": "Kembalikan JSON Schema resmi (draft 2020-12) untuk dokumen scene motion.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        },
        {
            "name": "validate",
            "description": "Validasi scene motion tanpa GPU (skema, warna, track, font, batas sumber daya). Berikan salah satu: `scene_path` atau `scene_json`.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "scene_path": { "type": "string", "description": "Path file scene JSON di disk." },
                    "scene_json": { "type": "string", "description": "Isi string JSON scene secara langsung." }
                }
            }
        },
        {
            "name": "frame",
            "description": "Render satu frame pada detik `t` menjadi PNG terkompresi untuk pemeriksaan visual agen.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "scene_path": { "type": "string", "description": "Path file scene JSON di disk." },
                    "scene_json": { "type": "string", "description": "Isi string JSON scene secara langsung." },
                    "t": { "type": "number", "description": "Waktu dalam detik (0 <= t <= duration)." },
                    "out_path": { "type": "string", "description": "Path file output PNG." }
                },
                "required": ["t", "out_path"]
            }
        },
        {
            "name": "render",
            "description": "Render seluruh scene menjadi video MP4 (H.264 + audio AAC bila ada).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "scene_path": { "type": "string", "description": "Path file scene JSON di disk." },
                    "scene_json": { "type": "string", "description": "Isi string JSON scene secara langsung." },
                    "out_path": { "type": "string", "description": "Path file output MP4." },
                    "encoder": {
                        "type": "string",
                        "enum": ["auto", "hw", "sw"],
                        "description": "Pilihan encoder: auto (default), hw (VideoToolbox/NVENC/VAAPI dengan fallback sw), atau sw (libx264)."
                    }
                },
                "required": ["out_path"]
            }
        }
    ])
}

fn panggil_tool(params: &Value) -> Value {
    let nama = params.get("name").and_then(Value::as_str).unwrap_or("");
    let args = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));

    let res: Result<String, String> = match nama {
        "schema" => Ok(scene_json::json_schema()),
        "validate" => ambil_scene(&args).map(|s| format_validasi(&s)),
        "frame" => (|| {
            let scene = ambil_scene(&args)?;
            let t = args
                .get("t")
                .and_then(Value::as_f64)
                .ok_or_else(|| "argumen wajib `t` (detik) harus berupa angka".to_string())?;
            let out_path = args
                .get("out_path")
                .and_then(Value::as_str)
                .ok_or_else(|| "argumen wajib `out_path` harus berupa string".to_string())?;
            cmd_frame_scene(&scene, t, out_path)
        })(),
        "render" => (|| {
            let scene = ambil_scene(&args)?;
            let out_path = args
                .get("out_path")
                .and_then(Value::as_str)
                .ok_or_else(|| "argumen wajib `out_path` harus berupa string".to_string())?;
            let enc = match args.get("encoder").and_then(Value::as_str) {
                None | Some("auto") | Some("sw") => EncoderMode::Software,
                Some("hw") => EncoderMode::HardwareWithFallback,
                Some(lain) => {
                    return Err(format!(
                        "encoder '{lain}' tidak dikenal; gunakan 'auto', 'hw', atau 'sw'"
                    ));
                }
            };
            cmd_render_scene(&scene, out_path, enc)
        })(),
        lain => Err(format!(
            "tool '{lain}' tidak dikenal; tersedia: schema, validate, frame, render"
        )),
    };

    match res {
        Ok(teks) => json!({
            "content": [{ "type": "text", "text": teks }],
            "isError": false
        }),
        Err(galat) => json!({
            "content": [{ "type": "text", "text": format!("GALAT: {galat}") }],
            "isError": true
        }),
    }
}

fn ambil_scene(args: &Value) -> Result<Scene, String> {
    if let Some(path) = args.get("scene_path").and_then(Value::as_str) {
        return muat_scene(path);
    }
    if let Some(raw) = args.get("scene_json").and_then(Value::as_str) {
        return scene_json::parse_scene(raw).map_err(|e| e.pesan);
    }
    Err("berikan salah satu argumen: `scene_path` atau `scene_json`".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp_initialize_dan_tools_list() {
        let init = proses_pesan(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#)
            .expect("initialize wajib mengembalikan respons");
        assert_eq!(init["id"], 1);
        assert_eq!(init["result"]["serverInfo"]["name"], "motion");

        // Notifikasi tanpa id tidak boleh menghasilkan respons.
        assert!(proses_pesan(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#).is_none());

        let list = proses_pesan(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#).unwrap();
        let tools = list["result"]["tools"].as_array().unwrap();
        let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(names, vec!["schema", "validate", "frame", "render"]);
    }

    #[test]
    fn mcp_tool_schema_dan_validate_sah_serta_rusak() {
        let s = proses_pesan(
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"schema","arguments":{}}}"#,
        )
        .unwrap();
        assert_eq!(s["result"]["isError"], false);
        let teks_schema = s["result"]["content"][0]["text"].as_str().unwrap();
        assert!(teks_schema.contains("\"Scene\""));

        let ok = proses_pesan(
            r##"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"validate","arguments":{"scene_json":"{\"width\":320,\"height\":180,\"fps\":30,\"duration\":1.0,\"layers\":[]}"}}}"##,
        )
        .unwrap();
        assert_eq!(ok["result"]["isError"], false);
        assert!(ok["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .starts_with("SAH:"));

        let err = proses_pesan(
            r##"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"validate","arguments":{"scene_json":"{\"width\":0,\"height\":180,\"fps\":30,\"duration\":1.0,\"layers\":[]}"}}}"##,
        )
        .unwrap();
        assert_eq!(err["result"]["isError"], true);
        assert!(err["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("GALAT:"));
    }

    #[test]
    fn mcp_metode_asing_dan_json_rusak() {
        let bad = proses_pesan("{bukan json").unwrap();
        assert_eq!(bad["error"]["code"], -32700);

        let unk = proses_pesan(r#"{"jsonrpc":"2.0","id":9,"method":"unknown/op"}"#).unwrap();
        assert_eq!(unk["error"]["code"], -32601);
    }
}
