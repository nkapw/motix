//! motion — CLI untuk renderer native "agentic motion".
//!
//! Perintah:
//!   motion render   <scene.json> <out.mp4> [--encoder auto|hw|sw]  Render headless -> MP4 (+ audio AAC)
//!   motion frame    <scene.json> <t> <out.png>                     Render satu frame -> PNG terkompresi
//!   motion validate <scene.json>                                   Periksa skema & aset tanpa GPU
//!   motion preview  <scene.json>                                   Jendela realtime (winit + Vello)
//!   motion schema                                                  Cetak JSON Schema resmi ke stdout
//!   motion mcp                                                     Jalankan server MCP (stdio JSON-RPC)

mod mcp;
mod png;
mod preview;

use motion_encode::{audio, EncoderMode, Mp4Writer};
use motion_render::OffscreenRenderer;
use scene_core::{Layer, Scene, Shape};
use std::collections::BTreeSet;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(pesan) => {
            if !pesan.is_empty() {
                println!("{pesan}");
            }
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
            let enc = parse_encoder_flag(&args[3..])?;
            let scene = muat_scene(scene_path)?;
            cmd_render_scene(&scene, out_path, enc)
        }
        "frame" => {
            let [scene_path, t_str, out_path] = ambil_tiga(args, "frame")?;
            let scene = muat_scene(scene_path)?;
            let t: f64 = t_str
                .parse()
                .map_err(|_| format!("waktu '{t_str}' bukan angka (detik), contoh 0.5"))?;
            cmd_frame_scene(&scene, t, out_path)
        }
        "validate" => {
            let scene_path = args.get(1).ok_or("validate butuh path scene.json")?;
            let scene = muat_scene(scene_path)?;
            Ok(format_validasi(&scene))
        }
        "preview" => {
            let scene_path = args.get(1).ok_or("preview butuh path scene.json")?;
            let scene = muat_scene(scene_path)?;
            preview::jalankan(scene).map_err(|e| format!("preview gagal: {e}"))?;
            Ok("preview ditutup".to_string())
        }
        "schema" => Ok(scene_json::json_schema()),
        "mcp" => {
            mcp::jalankan_stdio()?;
            Ok(String::new())
        }
        "help" | "--help" | "-h" => Ok(PENGGUNAAN.to_string()),
        lain => Err(format!("perintah '{lain}' tidak dikenal.\n{PENGGUNAAN}")),
    }
}

const PENGGUNAAN: &str = "Pemakaian:
  motion render <scene.json> <out.mp4> [--encoder auto|hw|sw]  render headless -> MP4
  motion frame <scene.json> <detik> <out.png>                  render satu frame -> PNG
  motion validate <scene.json>                                 periksa scene tanpa GPU
  motion preview <scene.json>                                  jendela pratinjau realtime
  motion schema                                                cetak JSON Schema resmi
  motion mcp                                                   server MCP over stdio";

fn parse_encoder_flag(extra: &[String]) -> Result<EncoderMode, String> {
    let mut mode = EncoderMode::Software;
    let mut i = 0;
    while i < extra.len() {
        match extra[i].as_str() {
            "--encoder" => {
                let val = extra
                    .get(i + 1)
                    .ok_or("flag `--encoder` butuh nilai: auto | hw | sw")?;
                mode = match val.as_str() {
                    "sw" => EncoderMode::Software,
                    "hw" => EncoderMode::Hardware,
                    "auto" => EncoderMode::HardwareWithFallback,
                    lain => {
                        return Err(format!(
                            "nilai `--encoder {lain}` tidak dikenal; pakai auto, hw, atau sw"
                        ));
                    }
                };
                i += 2;
            }
            lain => {
                return Err(format!("argumen '{lain}' tidak dikenal pada render.\n{PENGGUNAAN}"));
            }
        }
    }
    Ok(mode)
}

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

pub(crate) fn muat_scene(path: &str) -> Result<Scene, String> {
    scene_json::parse_scene_file(path).map_err(|e| e.pesan)
}

fn kumpulkan_font<'a>(layers: &'a [Layer], set: &mut BTreeSet<&'a str>) {
    for l in layers {
        match &l.shape {
            Shape::Text { font, fallback_fonts, .. } => {
                set.insert(font.as_str());
                for fb in fallback_fonts {
                    set.insert(fb.as_str());
                }
            }
            Shape::Group { children } => kumpulkan_font(children, set),
            _ => {}
        }
    }
}

pub(crate) fn format_validasi(scene: &Scene) -> String {
    let mut font_set = BTreeSet::new();
    kumpulkan_font(&scene.layers, &mut font_set);
    let font_info = if font_set.is_empty() {
        String::new()
    } else {
        format!(
            ", font: {} terverifikasi",
            font_set.into_iter().collect::<Vec<_>>().join(", ")
        )
    };
    let audio_info = if scene.audio.is_empty() {
        String::new()
    } else {
        format!(", audio: {} track", scene.audio.len())
    };
    format!(
        "SAH: {} lapisan, {}x{} @{}fps, durasi {:.2}s ({} frame){font_info}{audio_info}",
        scene.layers.len(),
        scene.width,
        scene.height,
        scene.fps,
        scene.duration,
        scene.frame_count(),
    )
}

pub(crate) fn cmd_render_scene(
    scene: &Scene,
    out_path: &str,
    encoder_mode: EncoderMode,
) -> Result<String, String> {
    let audio_wav = if scene.audio.is_empty() {
        None
    } else {
        let mixed = audio::mix_audio_tracks(&scene.audio, scene.duration)
            .map_err(|e| e.to_string())?;
        let wav_path = std::env::temp_dir().join(format!(
            "motion-audio-{}-{}.wav",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        audio::tulis_wav_i16(&wav_path.to_string_lossy(), &mixed)
            .map_err(|e| e.to_string())?;
        Some(wav_path)
    };

    let mut renderer = OffscreenRenderer::new_blocking(scene.width, scene.height)
        .map_err(|e| e.to_string())?;
    let mut encoder = Mp4Writer::create_with_options(
        out_path,
        scene.width,
        scene.height,
        scene.fps,
        encoder_mode,
        audio_wav,
    )
    .map_err(|e| e.to_string())?;

    let codec = encoder.codec();
    let total = scene.frame_count();
    for frame in 0..total {
        let t = scene.time_of_frame(frame);
        let rgba = renderer
            .render_frame(scene, t)
            .map_err(|e| format!("frame {frame} (t={t:.3}s): {e}"))?;
        encoder
            .push_frame_owned(rgba)
            .map_err(|e| format!("frame {frame}: {e}"))?;
    }
    encoder.finish().map_err(|e| e.to_string())?;
    Ok(format!("SELESAI: {total} frame ({codec}) -> {out_path}"))
}

pub(crate) fn cmd_frame_scene(scene: &Scene, t: f64, out_path: &str) -> Result<String, String> {
    if !t.is_finite() || t < 0.0 || t > scene.duration {
        return Err(format!(
            "waktu {t:.2}s di luar rentang scene 0.00-{:.2}s",
            scene.duration
        ));
    }
    let mut renderer = OffscreenRenderer::new_blocking(scene.width, scene.height)
        .map_err(|e| e.to_string())?;
    let rgba = renderer.render_frame(scene, t).map_err(|e| e.to_string())?;
    png::tulis_png(out_path, scene.width, scene.height, &rgba)
        .map_err(|e| format!("gagal menulis PNG: {e}"))?;
    Ok(format!("FRAME: t={t:.3}s -> {out_path}"))
}
