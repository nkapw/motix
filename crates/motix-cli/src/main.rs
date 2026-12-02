//! `motix` — CLI for the native GPU motion graphics renderer.
//!
//! Commands:
//! - `motix render <scene.json> <out.mp4> [--encoder auto|hw|sw]`
//! - `motix frame <scene.json> <seconds> <out.png>`
//! - `motix storyboard <scene.json> <out.png> [--frames N] [--cols C] [--times t1,t2,...] [--thumb-width W]`
//! - `motix inspect <scene.json> [seconds]`
//! - `motix validate <scene.json>`
//! - `motix preview <scene.json>`
//! - `motix schema`
//! - `motix mcp`

mod mcp;
mod png;
mod preview;
mod storyboard;

use motix_encode::{audio, EncoderMode, Mp4Writer, OutputFormat};
use motix_render::{inspect_frame, OffscreenRenderer};
use motix_text::TextEngine;
use scene_core::{AudioTrack, Layer, Scene, Shape};
use std::collections::BTreeSet;
use std::process::ExitCode;
use storyboard::{even_timestamps, render_storyboard, StoryboardOptions};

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
            let opts = parse_render_flags(&args[3..])?;
            let scene = load_scene(scene_path)?;
            cmd_render_scene(&scene, out_path, opts)
        }
        "frame" => {
            let [scene_path, t_str, out_path] = take_three(args, "frame")?;
            let scene = load_scene(scene_path)?;
            let t: f64 = t_str
                .parse()
                .map_err(|_| format!("invalid timestamp '{t_str}': expected seconds, e.g. 0.5"))?;
            cmd_frame_scene(&scene, t, out_path)
        }
        "storyboard" => {
            let [scene_path, out_path] = take_two(args, "storyboard")?;
            let scene = load_scene(scene_path)?;
            let opts = parse_storyboard_flags(&args[3..], scene.duration)?;
            render_storyboard(&scene, &opts, out_path)
        }
        "inspect" => {
            let scene_path = args.get(1).ok_or("inspect requires a scene.json path")?;
            let scene = load_scene(scene_path)?;
            let t = match args.get(2) {
                Some(s) => s
                    .parse::<f64>()
                    .map_err(|_| format!("invalid timestamp '{s}': expected seconds, e.g. 0.5"))?,
                None => 0.0,
            };
            cmd_inspect_scene(&scene, t)
        }
        "validate" => {
            let scene_path = args.get(1).ok_or("validate requires a scene.json path")?;
            let scene = load_scene(scene_path)?;
            Ok(format_validation(&scene))
        }
        "preview" => {
            let scene_path = args.get(1).ok_or("preview requires a scene.json path")?;
            let scene = load_scene(scene_path)?;
            preview::run(scene, scene_path.clone()).map_err(|e| format!("preview failed: {e}"))?;
            Ok("preview closed".to_string())
        }
        "studio" => {
            let scene_path = args.get(1).ok_or("studio requires a scene.json path")?;
            let scene = load_scene(scene_path)?;
            motix_studio::run(scene, scene_path.clone()).map_err(|e| format!("studio failed: {e}"))?;
            Ok("studio closed".to_string())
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
  motix render <scene.json> <out.mp4|webm|mov> [--encoder auto|hw|sw] [--start S] [--end E] [--transparent]
  motix frame <scene.json> <seconds> <out.png>                render single frame -> PNG
  motix storyboard <scene.json> <out.png> [options]           render multi-frame contact sheet PNG
  motix inspect <scene.json> [seconds]                        inspect layer bounds & overlaps (CPU JSON)
  motix validate <scene.json>                                 validate scene without GPU
  motix preview <scene.json>                                  open realtime preview window
  motix studio <scene.json>                                   open Motix Studio (inspect, timeline, pins, export)
  motix schema                                                print JSON Schema (draft 2020-12)
  motix mcp                                                   run MCP server over stdio";

pub(crate) struct RenderOptions {
    pub encoder: EncoderMode,
    pub start: Option<f64>,
    pub end: Option<f64>,
    pub transparent: bool,
}

fn parse_render_flags(extra: &[String]) -> Result<RenderOptions, String> {
    let mut encoder = EncoderMode::Software;
    let mut start: Option<f64> = None;
    let mut end: Option<f64> = None;
    let mut transparent = false;
    let mut i = 0;
    while i < extra.len() {
        match extra[i].as_str() {
            "--encoder" => {
                let val = extra
                    .get(i + 1)
                    .ok_or("flag `--encoder` requires a value: auto | hw | sw")?;
                encoder = match val.as_str() {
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
            "--start" => {
                let val = extra.get(i + 1).ok_or("flag `--start` requires seconds")?;
                let s = val
                    .parse::<f64>()
                    .map_err(|_| format!("invalid `--start {val}`: expected seconds"))?;
                start = Some(s);
                i += 2;
            }
            "--end" => {
                let val = extra.get(i + 1).ok_or("flag `--end` requires seconds")?;
                let e = val
                    .parse::<f64>()
                    .map_err(|_| format!("invalid `--end {val}`: expected seconds"))?;
                end = Some(e);
                i += 2;
            }
            "--transparent" => {
                transparent = true;
                i += 1;
            }
            other => {
                return Err(format!("unknown render argument '{other}'.\n{USAGE}"));
            }
        }
    }
    Ok(RenderOptions { encoder, start, end, transparent })
}

fn parse_storyboard_flags(extra: &[String], duration: f64) -> Result<StoryboardOptions, String> {
    let mut frames_count: usize = 6;
    let mut explicit_times: Option<Vec<f64>> = None;
    let mut cols: u32 = 3;
    let mut thumb_width: u32 = 480;
    let mut i = 0;
    while i < extra.len() {
        match extra[i].as_str() {
            "--frames" => {
                let val = extra.get(i + 1).ok_or("flag `--frames` requires an integer")?;
                frames_count = val
                    .parse::<usize>()
                    .map_err(|_| format!("invalid `--frames {val}`: expected positive integer"))?;
                i += 2;
            }
            "--cols" => {
                let val = extra.get(i + 1).ok_or("flag `--cols` requires an integer")?;
                cols = val
                    .parse::<u32>()
                    .map_err(|_| format!("invalid `--cols {val}`: expected positive integer"))?;
                i += 2;
            }
            "--thumb-width" => {
                let val = extra
                    .get(i + 1)
                    .ok_or("flag `--thumb-width` requires an integer")?;
                thumb_width = val
                    .parse::<u32>()
                    .map_err(|_| format!("invalid `--thumb-width {val}`: expected pixels"))?;
                i += 2;
            }
            "--times" => {
                let val = extra
                    .get(i + 1)
                    .ok_or("flag `--times` requires comma-separated seconds, e.g. 0,1.5,3.0")?;
                let mut ts = Vec::new();
                for part in val.split(',') {
                    let t = part.trim().parse::<f64>().map_err(|_| {
                        format!("invalid timestamp '{part}' in `--times`: expected seconds")
                    })?;
                    ts.push(t);
                }
                explicit_times = Some(ts);
                i += 2;
            }
            other => {
                return Err(format!("unknown storyboard argument '{other}'.\n{USAGE}"));
            }
        }
    }
    let times = explicit_times.unwrap_or_else(|| even_timestamps(duration, frames_count));
    Ok(StoryboardOptions { times, cols, thumb_width })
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
            Shape::Text { font, fallback_fonts, spans, .. } => {
                set.insert(font.as_str());
                for fb in fallback_fonts {
                    set.insert(fb.as_str());
                }
                for span in spans {
                    if let Some(sf) = &span.font {
                        set.insert(sf.as_str());
                    }
                }
            }
            Shape::Group { children, mask, .. } => {
                collect_fonts(children, set);
                if let Some(m) = mask {
                    collect_fonts(std::slice::from_ref(m.as_ref()), set);
                }
            }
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

fn slice_audio_tracks(tracks: &[AudioTrack], start_t: f64, end_t: f64) -> Vec<AudioTrack> {
    let range_dur = (end_t - start_t).max(0.0);
    let mut out = Vec::new();
    for clip in tracks {
        let clip_start = clip.start;
        let clip_end = clip.duration.map_or(f64::INFINITY, |d| clip_start + d);
        if clip_end <= start_t || clip_start >= end_t {
            continue;
        }
        let mut c = clip.clone();
        if clip_start < start_t {
            let cut = start_t - clip_start;
            c.start = 0.0;
            c.trim_start += cut;
            if let Some(d) = c.duration {
                c.duration = Some((d - cut).min(range_dur));
            }
        } else {
            c.start = clip_start - start_t;
        }
        out.push(c);
    }
    out
}

pub(crate) fn cmd_render_scene(
    scene: &Scene,
    out_path: &str,
    opts: RenderOptions,
) -> Result<String, String> {
    let start_t = opts.start.unwrap_or(0.0);
    let end_t = opts.end.unwrap_or(scene.duration);
    if !start_t.is_finite() || !end_t.is_finite() || start_t < 0.0 || end_t > scene.duration || end_t <= start_t {
        return Err(format!(
            "invalid time range [{start_t:.2}s, {end_t:.2}s]; must satisfy 0.00 <= start < end <= {:.2}s",
            scene.duration
        ));
    }

    let format = OutputFormat::from_path(out_path, opts.transparent).map_err(|e| e.to_string())?;
    let mut render_scene;
    let scene_ref: &Scene = if opts.transparent {
        render_scene = scene.clone();
        render_scene.background = "#00000000".to_string();
        &render_scene
    } else {
        scene
    };

    let sliced_audio = slice_audio_tracks(&scene_ref.audio, start_t, end_t);
    let audio_wav = if sliced_audio.is_empty() {
        None
    } else {
        let mixed = audio::mix_audio_tracks(&sliced_audio, end_t - start_t)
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

    let mut renderer = OffscreenRenderer::new_blocking(scene_ref.width, scene_ref.height)
        .map_err(|e| e.to_string())?;
    let mut encoder = Mp4Writer::create_with_format(
        out_path,
        scene_ref.width,
        scene_ref.height,
        scene_ref.fps,
        opts.encoder,
        format,
        audio_wav,
    )
    .map_err(|e| e.to_string())?;

    let codec = encoder.codec();
    let total_scene_frames = scene_ref.frame_count();
    let start_frame = ((start_t * scene_ref.fps as f64).floor() as u32).min(total_scene_frames.saturating_sub(1));
    let end_frame = ((end_t * scene_ref.fps as f64).floor() as u32)
        .max(start_frame + 1)
        .min(total_scene_frames);
    let rendered_count = end_frame - start_frame;

    for frame in start_frame..end_frame {
        let t = scene_ref.time_of_frame(frame);
        let rgba = renderer
            .render_frame(scene_ref, t)
            .map_err(|e| format!("frame {frame} (t={t:.3}s): {e}"))?;
        encoder
            .push_frame_owned(rgba)
            .map_err(|e| format!("frame {frame}: {e}"))?;
    }
    encoder.finish().map_err(|e| e.to_string())?;
    Ok(format!("DONE: {rendered_count} frames ({codec}) -> {out_path}"))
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

pub(crate) fn cmd_inspect_scene(scene: &Scene, t: f64) -> Result<String, String> {
    if !t.is_finite() || t < 0.0 || t > scene.duration {
        return Err(format!(
            "timestamp {t:.2}s is outside scene range 0.00-{:.2}s",
            scene.duration
        ));
    }
    let mut text_engine = TextEngine::new();
    let report = inspect_frame(scene, t, &mut text_engine).map_err(|e| e.to_string())?;
    serde_json::to_string_pretty(&report)
        .map_err(|e| format!("failed to serialize inspection report: {e}"))
}
