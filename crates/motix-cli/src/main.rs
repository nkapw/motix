//! `motix` — CLI for the native GPU motion graphics renderer.
//!
//! Commands:
//! - `motix render <scene.json> <out.mp4> [--encoder auto|hw|sw]`
//! - `motix frame <scene.json> <seconds> <out.png>`
//! - `motix validate <scene.json>`
//! - `motix preview <scene.json>`
//! - `motix schema`
//! - `motix mcp`

mod mcp;
mod png;
mod preview;

use motix_encode::{audio, EncoderMode, Mp4Writer};
use motix_render::OffscreenRenderer;
use scene_core::{Layer, Scene, Shape};
use std::collections::BTreeSet;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(msg) => {
            if !msg.is_empty() {
                println!("{msg}");
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("ERROR: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[String]) -> Result<String, String> {
    let cmd = args.first().ok_or_else(|| USAGE.to_string())?;
    match cmd.as_str() {
        "render" => {
            let [scene_path, out_path] = take_two(args, "render")?;
            let enc = parse_encoder_flag(&args[3..])?;
            let scene = load_scene(scene_path)?;
            cmd_render_scene(&scene, out_path, enc)
        }
        "frame" => {
            let [scene_path, t_str, out_path] = take_three(args, "frame")?;
            let scene = load_scene(scene_path)?;
            let t: f64 = t_str
                .parse()
                .map_err(|_| format!("invalid timestamp '{t_str}': expected seconds, e.g. 0.5"))?;
            cmd_frame_scene(&scene, t, out_path)
        }
        "validate" => {
            let scene_path = args.get(1).ok_or("validate requires a scene.json path")?;
            let scene = load_scene(scene_path)?;
            Ok(format_validation(&scene))
        }
        "preview" => {
            let scene_path = args.get(1).ok_or("preview requires a scene.json path")?;
            let scene = load_scene(scene_path)?;
            preview::run(scene).map_err(|e| format!("preview failed: {e}"))?;
            Ok("preview closed".to_string())
        }
        "schema" => Ok(scene_json::json_schema()),
        "mcp" => {
            mcp::run_stdio()?;
            Ok(String::new())
        }
        "help" | "--help" | "-h" => Ok(USAGE.to_string()),
        other => Err(format!("unknown command '{other}'.\n{USAGE}")),
    }
}

const USAGE: &str = "Usage:
  motix render <scene.json> <out.mp4> [--encoder auto|hw|sw]  headless render -> MP4
  motix frame <scene.json> <seconds> <out.png>                render single frame -> PNG
  motix validate <scene.json>                                 validate scene without GPU
  motix preview <scene.json>                                  open realtime preview window
  motix schema                                                print JSON Schema (draft 2020-12)
  motix mcp                                                   run MCP server over stdio";

fn parse_encoder_flag(extra: &[String]) -> Result<EncoderMode, String> {
    let mut mode = EncoderMode::Software;
    let mut i = 0;
    while i < extra.len() {
        match extra[i].as_str() {
            "--encoder" => {
                let val = extra
                    .get(i + 1)
                    .ok_or("flag `--encoder` requires a value: auto | hw | sw")?;
                mode = match val.as_str() {
                    "sw" => EncoderMode::Software,
                    "hw" => EncoderMode::Hardware,
                    "auto" => EncoderMode::HardwareWithFallback,
                    other => {
                        return Err(format!(
                            "unknown `--encoder {other}` value; expected auto, hw, or sw"
                        ));
                    }
                };
                i += 2;
            }
            other => {
                return Err(format!("unknown render argument '{other}'.\n{USAGE}"));
            }
        }
    }
    Ok(mode)
}

fn take_two<'a>(args: &'a [String], cmd: &str) -> Result<[&'a str; 2], String> {
    if args.len() < 3 {
        return Err(format!("{cmd} requires 2 arguments.\n{USAGE}"));
    }
    Ok([&args[1], &args[2]])
}

fn take_three<'a>(args: &'a [String], cmd: &str) -> Result<[&'a str; 3], String> {
    if args.len() < 4 {
        return Err(format!("{cmd} requires 3 arguments.\n{USAGE}"));
    }
    Ok([&args[1], &args[2], &args[3]])
}

pub(crate) fn load_scene(path: &str) -> Result<Scene, String> {
    scene_json::parse_scene_file(path).map_err(|e| e.message)
}

fn collect_fonts<'a>(layers: &'a [Layer], set: &mut BTreeSet<&'a str>) {
    for l in layers {
        match &l.shape {
            Shape::Text { font, fallback_fonts, .. } => {
                set.insert(font.as_str());
                for fb in fallback_fonts {
                    set.insert(fb.as_str());
                }
            }
            Shape::Group { children } => collect_fonts(children, set),
            _ => {}
        }
    }
}

pub(crate) fn format_validation(scene: &Scene) -> String {
    let mut font_set = BTreeSet::new();
    collect_fonts(&scene.layers, &mut font_set);
    let font_info = if font_set.is_empty() {
        String::new()
    } else {
        format!(
            ", fonts: {} verified",
            font_set.into_iter().collect::<Vec<_>>().join(", ")
        )
    };
    let audio_info = if scene.audio.is_empty() {
        String::new()
    } else {
        format!(", audio: {} track(s)", scene.audio.len())
    };
    format!(
        "OK: {} layer(s), {}x{} @{}fps, duration {:.2}s ({} frames){font_info}{audio_info}",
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
            "motix-audio-{}-{}.wav",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        audio::write_wav_i16(&wav_path.to_string_lossy(), &mixed)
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
    Ok(format!("DONE: {total} frames ({codec}) -> {out_path}"))
}

pub(crate) fn cmd_frame_scene(scene: &Scene, t: f64, out_path: &str) -> Result<String, String> {
    if !t.is_finite() || t < 0.0 || t > scene.duration {
        return Err(format!(
            "timestamp {t:.2}s is outside scene range 0.00-{:.2}s",
            scene.duration
        ));
    }
    let mut renderer = OffscreenRenderer::new_blocking(scene.width, scene.height)
        .map_err(|e| e.to_string())?;
    let rgba = renderer.render_frame(scene, t).map_err(|e| e.to_string())?;
    png::write_png(out_path, scene.width, scene.height, &rgba)
        .map_err(|e| format!("failed to write PNG: {e}"))?;
    Ok(format!("FRAME: t={t:.3}s -> {out_path}"))
}
