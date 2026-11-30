//! motion — CLI untuk renderer native "agentic motion".
//!
//! Perintah:
//!   motion render   <scene.json> <out.mp4>     Render headless seluruh scene -> MP4
//!   motion frame    <scene.json> <t> <out.png> Render satu frame -> PNG terkompresi
//!   motion validate <scene.json>               Periksa skema & semantik tanpa GPU
//!   motion preview  <scene.json>               Jendela realtime (winit + SceneRenderer)
//!   motion schema                              Cetak JSON Schema resmi ke stdout
//!
//! Output dirancang untuk agen: satu baris hasil di stdout, galat berlokasi.

mod png;
mod preview;

use motion_encode::Mp4Writer;
use motion_render::OffscreenRenderer;
use scene_core::Scene;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(pesan) => {
            println!("{pesan}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("GALAT: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[String]) -> Result<String, String> {
    let perintah = args.first().ok_or_else(|| PENGGUNAAN.to_string())?;
    match perintah.as_str() {
        "render" => {
            let [scene_path, out_path] = ambil_dua(args, "render")?;
            cmd_render(scene_path, out_path)
        }
        "frame" => {
            let [scene_path, t, out_path] = ambil_tiga(args, "frame")?;
            cmd_frame(scene_path, t, out_path)
        }
        "validate" => {
            let scene_path = args.get(1).ok_or("validate butuh path scene.json")?;
            cmd_validate(scene_path)
        }
        "preview" => {
            let scene_path = args.get(1).ok_or("preview butuh path scene.json")?;
            let scene = muat_scene(scene_path)?;
            preview::jalankan(scene).map_err(|e| format!("preview gagal: {e}"))?;
            Ok("preview ditutup".to_string())
        }
        "schema" => Ok(scene_json::json_schema()),
        "help" | "--help" | "-h" => Ok(PENGGUNAAN.to_string()),
        lain => Err(format!("perintah '{lain}' tidak dikenal.\n{PENGGUNAAN}")),
    }
}

const PENGGUNAAN: &str = "Pemakaian:
  motion render <scene.json> <out.mp4>         render headless -> MP4
  motion frame <scene.json> <detik> <out.png>  render satu frame -> PNG
  motion validate <scene.json>                 periksa scene tanpa GPU
  motion preview <scene.json>                  jendela pratinjau realtime
  motion schema                                cetak JSON Schema resmi";

fn ambil_dua<'a>(args: &'a [String], cmd: &str) -> Result<[&'a str; 2], String> {
    if args.len() < 3 {
        return Err(format!("{cmd} butuh 2 argumen.\n{PENGGUNAAN}"));
    }
    Ok([&args[1], &args[2]])
}

fn ambil_tiga<'a>(args: &'a [String], cmd: &str) -> Result<[&'a str; 3], String> {
    if args.len() < 4 {
        return Err(format!("{cmd} butuh 3 argumen.\n{PENGGUNAAN}"));
    }
    Ok([&args[1], &args[2], &args[3]])
}

fn muat_scene(path: &str) -> Result<Scene, String> {
    scene_json::parse_scene_file(path).map_err(|e| e.pesan)
}

fn cmd_validate(path: &str) -> Result<String, String> {
    let scene = muat_scene(path)?;
    let font_set: std::collections::BTreeSet<&str> = scene
        .layers
        .iter()
        .filter_map(|l| match &l.shape {
            scene_core::Shape::Text { font, .. } => Some(font.as_str()),
            _ => None,
        })
        .collect();
    let font_info = if font_set.is_empty() {
        String::new()
    } else {
        format!(
            ", font: {} terverifikasi",
            font_set.into_iter().collect::<Vec<_>>().join(", ")
        )
    };
    Ok(format!(
        "SAH: {} lapisan, {}x{} @{}fps, durasi {:.2}s ({} frame){}",
        scene.layers.len(),
        scene.width,
        scene.height,
        scene.fps,
        scene.duration,
        scene.frame_count(),
        font_info
    ))
}

fn cmd_render(scene_path: &str, out_path: &str) -> Result<String, String> {
    let scene = muat_scene(scene_path)?;
    let mut renderer = OffscreenRenderer::new_blocking(scene.width, scene.height)
        .map_err(|e| e.to_string())?;
    let mut encoder =
        Mp4Writer::create(out_path, scene.width, scene.height, scene.fps)
            .map_err(|e| e.to_string())?;

    let total = scene.frame_count();
    for frame in 0..total {
        let t = scene.time_of_frame(frame);
        let rgba = renderer
            .render_frame(&scene, t)
            .map_err(|e| format!("frame {frame} (t={t:.3}s): {e}"))?;
        encoder
            .push_frame_owned(rgba)
            .map_err(|e| format!("frame {frame}: {e}"))?;
    }
    encoder.finish().map_err(|e| e.to_string())?;
    Ok(format!("SELESAI: {total} frame -> {out_path}"))
}

fn cmd_frame(scene_path: &str, t_str: &str, out_path: &str) -> Result<String, String> {
    let scene = muat_scene(scene_path)?;
    let t: f64 = t_str
        .parse()
        .map_err(|_| format!("waktu '{t_str}' bukan angka (detik), contoh 0.5"))?;
    if t < 0.0 || t > scene.duration {
        return Err(format!(
            "waktu {t:.2}s di luar rentang scene 0.00-{:.2}s",
            scene.duration
        ));
    }
    let mut renderer = OffscreenRenderer::new_blocking(scene.width, scene.height)
        .map_err(|e| e.to_string())?;
    let rgba = renderer.render_frame(&scene, t).map_err(|e| e.to_string())?;
    png::tulis_png(out_path, scene.width, scene.height, &rgba)
        .map_err(|e| format!("gagal menulis PNG: {e}"))?;
    Ok(format!("FRAME: t={t:.3}s -> {out_path}"))
}
