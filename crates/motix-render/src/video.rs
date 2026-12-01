//! Frame-accurate video decoding for [`scene_core::Shape::Video`] via `ffmpeg`/`ffprobe`.

use crate::frame::RenderError;
use peniko::{Blob, ImageAlphaType, ImageData, ImageFormat};
use std::collections::HashMap;
use std::process::{Command, Stdio};
use std::sync::Arc;

#[derive(Debug, Clone, Copy)]
pub struct VideoMeta {
    pub width: u32,
    pub height: u32,
    pub duration: f64,
}

/// Caches video metadata and decoded RGBA frames keyed by `(path, millisecond_bucket)`.
#[derive(Default)]
pub struct VideoCache {
    meta: HashMap<String, VideoMeta>,
    frames: HashMap<(String, u64), ImageData>,
}

impl VideoCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn probe(&mut self, path: &str) -> Result<VideoMeta, RenderError> {
        if let Some(&m) = self.meta.get(path) {
            return Ok(m);
        }
        let out = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-show_entries",
                "stream=width,height:format=duration",
                "-of",
                "csv=p=0:s=,",
                path,
            ])
            .stdin(Stdio::null())
            .output()
            .map_err(|e| {
                RenderError(format!(
                    "failed to spawn ffprobe for video '{path}' ({e}). Ensure ffmpeg/ffprobe is installed"
                ))
            })?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            return Err(RenderError(format!(
                "ffprobe failed on video '{path}': {}",
                err.trim()
            )));
        }
        let stdout = String::from_utf8_lossy(&out.stdout);
        let mut lines = stdout.lines().filter(|l| !l.trim().is_empty());
        let dims = lines
            .next()
            .ok_or_else(|| RenderError(format!("ffprobe returned no video stream for '{path}'")))?;
        let mut parts = dims.split(',');
        let width: u32 = parts
            .next()
            .and_then(|s| s.trim().parse().ok())
            .ok_or_else(|| RenderError(format!("cannot parse video width for '{path}'")))?;
        let height: u32 = parts
            .next()
            .and_then(|s| s.trim().parse().ok())
            .ok_or_else(|| RenderError(format!("cannot parse video height for '{path}'")))?;
        let duration: f64 = lines
            .next()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0.0);

        let meta = VideoMeta { width, height, duration };
        self.meta.insert(path.to_string(), meta);
        Ok(meta)
    }

    pub fn decode_frame(
        &mut self,
        path: &str,
        t: f64,
        trim_start: f64,
        speed: f32,
        loop_playback: bool,
    ) -> Result<ImageData, RenderError> {
        let meta = self.probe(path)?;
        let mut video_t = (trim_start + t * speed as f64).max(0.0);
        if meta.duration > 0.0 {
            if loop_playback {
                video_t = video_t.rem_euclid(meta.duration);
            } else {
                video_t = video_t.min((meta.duration - 0.001).max(0.0));
            }
        }
        let bucket_ms = (video_t * 1000.0).round() as u64;
        let key = (path.to_string(), bucket_ms);
        if let Some(img) = self.frames.get(&key) {
            return Ok(img.clone());
        }

        let ss = format!("{video_t:.6}");
        let out = Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-ss",
                &ss,
                "-i",
                path,
                "-frames:v",
                "1",
                "-f",
                "rawvideo",
                "-pix_fmt",
                "rgba",
                "pipe:1",
            ])
            .stdin(Stdio::null())
            .output()
            .map_err(|e| {
                RenderError(format!(
                    "failed to spawn ffmpeg for video '{path}' ({e}). Ensure ffmpeg is installed"
                ))
            })?;
        let expected = (meta.width as usize) * (meta.height as usize) * 4;
        if !out.status.success() || out.stdout.len() < expected {
            let err = String::from_utf8_lossy(&out.stderr);
            return Err(RenderError(format!(
                "ffmpeg failed to decode frame at t={video_t:.3}s from '{path}': {}",
                err.trim()
            )));
        }
        let mut rgba = out.stdout;
        rgba.truncate(expected);
        let img = ImageData {
            data: Blob::new(Arc::new(rgba)),
            format: ImageFormat::Rgba8,
            alpha_type: ImageAlphaType::Alpha,
            width: meta.width,
            height: meta.height,
        };
        // Keep cache bounded to 16 frames to prevent unbounded RAM growth during long renders.
        if self.frames.len() >= 16 {
            self.frames.clear();
        }
        self.frames.insert(key, img.clone());
        Ok(img)
    }
}
