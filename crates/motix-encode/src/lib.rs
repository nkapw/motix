//! Raw RGBA frame (+ optional AAC audio) MP4 encoder piped to `ffmpeg`,
//! supporting software (`libx264`) and platform hardware encoders
//! (`VideoToolbox` / `NVENC` / `VAAPI`) with automatic fallback.

pub mod audio;

use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, SyncSender};
use std::thread::{self, JoinHandle};

/// H.264 video encoder selection mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EncoderMode {
    /// Software encoder (`libx264`): most portable and always available.
    #[default]
    Software,
    /// Platform hardware encoder (`h264_videotoolbox` on macOS,
    /// `h264_nvenc`/`h264_vaapi`/`h264_qsv`/`h264_amf` elsewhere); fails if unavailable.
    Hardware,
    /// Attempts a platform hardware encoder first, falling back to `libx264`.
    HardwareWithFallback,
}

/// Output video container and pixel format (opaque MP4 or alpha-channel WebM/ProRes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OutputFormat {
    /// Standard opaque H.264 MP4 (`yuv420p` + AAC audio).
    #[default]
    Mp4,
    /// Transparent WebM (`libvpx-vp9` + `yuva420p` + Opus audio).
    WebmAlpha,
    /// Transparent Apple ProRes 4444 `.mov` (`prores_ks` + `yuva444p10le` + AAC audio).
    ProResAlpha,
}

impl OutputFormat {
    /// Infers the output format from the file extension (`.webm` -> VP9 alpha,
    /// `.mov` -> ProRes 4444 alpha, otherwise MP4).
    pub fn from_path(path: &str, transparent: bool) -> Result<Self, EncodeError> {
        let lower = path.to_ascii_lowercase();
        if lower.ends_with(".webm") {
            Ok(OutputFormat::WebmAlpha)
        } else if lower.ends_with(".mov") {
            Ok(OutputFormat::ProResAlpha)
        } else if transparent {
            Err(EncodeError(
                "transparent export requires a `.webm` (VP9 alpha) or `.mov` (ProRes 4444 alpha) output path; H.264 `.mp4` does not support an alpha channel".to_string(),
            ))
        } else {
            Ok(OutputFormat::Mp4)
        }
    }
}

/// Encoding error with an actionable diagnostic message.
#[derive(Debug)]
pub struct EncodeError(pub String);

impl std::fmt::Display for EncodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for EncodeError {}

/// Streaming MP4 writer backed by a bounded asynchronous queue into `ffmpeg`.
///
/// Call [`Self::finish`] to flush pending frames and finalize the MP4 `moov` atom.
pub struct Mp4Writer {
    child: Option<Child>,
    tx: Option<SyncSender<Vec<u8>>>,
    writer_handle: Option<JoinHandle<Result<(), String>>>,
    stderr_handle: Option<JoinHandle<String>>,
    temp_audio_wav: Option<PathBuf>,
    active_codec: &'static str,
    width: u32,
    height: u32,
    frame_bytes: usize,
}

/// Selects an `ffmpeg` H.264 video codec name based on platform and availability.
pub fn select_video_codec(mode: EncoderMode) -> Result<&'static str, EncodeError> {
    if mode == EncoderMode::Software {
        return Ok("libx264");
    }
    let candidates: &[&'static str] = if cfg!(target_os = "macos") {
        &["h264_videotoolbox"]
    } else if cfg!(target_os = "windows") {
        &["h264_nvenc", "h264_qsv", "h264_amf"]
    } else {
        &["h264_nvenc", "h264_vaapi"]
    };
    let encoders = list_ffmpeg_encoders();
    for &c in candidates {
        if encoders.contains(c) {
            return Ok(c);
        }
    }
    match mode {
        EncoderMode::Hardware => Err(EncodeError(format!(
            "hardware encoder ({}) is not available in this ffmpeg build. Use `--encoder sw` or `--encoder auto`",
            candidates.join("/")
        ))),
        EncoderMode::HardwareWithFallback | EncoderMode::Software => Ok("libx264"),
    }
}

fn list_ffmpeg_encoders() -> String {
    Command::new("ffmpeg")
        .args(["-hide_banner", "-encoders"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
}

impl Mp4Writer {
    /// Opens an `ffmpeg` pipe using the default software encoder (`libx264`) without audio.
    pub fn create(path: &str, width: u32, height: u32, fps: u32) -> Result<Self, EncodeError> {
        Self::create_with_options(path, width, height, fps, EncoderMode::Software, None)
    }

    /// Opens an `ffmpeg` pipe with the chosen [`EncoderMode`] and an optional temporary
    /// WAV file to be muxed as 192 kbps AAC (and deleted on [`Self::finish`] or `Drop`).
    pub fn create_with_options(
        path: &str,
        width: u32,
        height: u32,
        fps: u32,
        mode: EncoderMode,
        audio_wav: Option<PathBuf>,
    ) -> Result<Self, EncodeError> {
        Self::create_with_format(path, width, height, fps, mode, OutputFormat::Mp4, audio_wav)
    }

    /// Opens an `ffmpeg` pipe with the chosen [`EncoderMode`], [`OutputFormat`]
    /// (opaque MP4 or alpha-channel WebM/ProRes), and optional temporary WAV audio.
    pub fn create_with_format(
        path: &str,
        width: u32,
        height: u32,
        fps: u32,
        mode: EncoderMode,
        format: OutputFormat,
        audio_wav: Option<PathBuf>,
    ) -> Result<Self, EncodeError> {
        if width == 0 || height == 0 || fps == 0 {
            return Err(EncodeError(format!(
                "invalid video parameters: {width}x{height} @{fps}fps (must be > 0)"
            )));
        }
        if format != OutputFormat::ProResAlpha && (!width.is_multiple_of(2) || !height.is_multiple_of(2)) {
            return Err(EncodeError(format!(
                "video dimensions {width}x{height} must be even for yuv420p/yuva420p. \
                 Round width and height to even numbers (e.g. {}x{})",
                width + (width % 2),
                height + (height % 2)
            )));
        }

        let codec: &'static str = match format {
            OutputFormat::Mp4 => select_video_codec(mode)?,
            OutputFormat::WebmAlpha => "libvpx-vp9",
            OutputFormat::ProResAlpha => "prores_ks",
        };
        let frame_bytes = (width as usize) * (height as usize) * 4;
        let size_arg = format!("{width}x{height}");
        let fps_arg = format!("{fps}");

        let mut args: Vec<String> = vec![
            "-y".into(),
            "-v".into(),
            "error".into(),
            "-f".into(),
            "rawvideo".into(),
            "-pix_fmt".into(),
            "rgba".into(),
            "-s".into(),
            size_arg,
            "-r".into(),
            fps_arg,
            "-i".into(),
            "pipe:0".into(),
        ];

        if let Some(ref wav) = audio_wav {
            args.push("-i".into());
            args.push(wav.to_string_lossy().into_owned());
        }

        match format {
            OutputFormat::Mp4 => {
                args.extend(["-c:v".into(), codec.into()]);
                if codec == "libx264" {
                    args.extend(["-preset".into(), "fast".into()]);
                } else if codec == "h264_videotoolbox" {
                    args.extend(["-b:v".into(), "8M".into()]);
                }
                args.extend(["-pix_fmt".into(), "yuv420p".into()]);
                if audio_wav.is_some() {
                    args.extend([
                        "-c:a".into(),
                        "aac".into(),
                        "-b:a".into(),
                        "192k".into(),
                        "-shortest".into(),
                    ]);
                } else {
                    args.push("-an".into());
                }
                args.extend(["-movflags".into(), "+faststart".into(), path.into()]);
            }
            OutputFormat::WebmAlpha => {
                args.extend([
                    "-c:v".into(),
                    "libvpx-vp9".into(),
                    "-pix_fmt".into(),
                    "yuva420p".into(),
                    "-b:v".into(),
                    "0".into(),
                    "-crf".into(),
                    "30".into(),
                    "-auto-alt-ref".into(),
                    "0".into(),
                ]);
                if audio_wav.is_some() {
                    args.extend([
                        "-c:a".into(),
                        "libopus".into(),
                        "-b:a".into(),
                        "192k".into(),
                        "-shortest".into(),
                    ]);
                } else {
                    args.push("-an".into());
                }
                args.push(path.into());
            }
            OutputFormat::ProResAlpha => {
                args.extend([
                    "-c:v".into(),
                    "prores_ks".into(),
                    "-profile:v".into(),
                    "4444".into(),
                    "-pix_fmt".into(),
                    "yuva444p10le".into(),
                    "-alpha_bits".into(),
                    "16".into(),
                ]);
                if audio_wav.is_some() {
                    args.extend([
                        "-c:a".into(),
                        "aac".into(),
                        "-b:a".into(),
                        "192k".into(),
                        "-shortest".into(),
                    ]);
                } else {
                    args.push("-an".into());
                }
                args.push(path.into());
            }
        }

        let mut child = Command::new("ffmpeg")
            .args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| {
                EncodeError(format!(
                    "failed to spawn ffmpeg ({e}). Ensure ffmpeg is installed: \
                     Debian/Ubuntu `apt install ffmpeg`, macOS `brew install ffmpeg`"
                ))
            })?;

        let mut stdin = child
            .stdin
            .take()
            .expect("ffmpeg stdin was configured as piped");
        let mut stderr = child
            .stderr
            .take()
            .expect("ffmpeg stderr was configured as piped");

        let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(4);
        let writer_handle = thread::spawn(move || -> Result<(), String> {
            while let Ok(frame) = rx.recv() {
                stdin
                    .write_all(&frame)
                    .map_err(|e| format!("failed to write frame to ffmpeg pipe: {e}"))?;
            }
            let _ = stdin.flush();
            Ok(())
        });

        let stderr_handle = thread::spawn(move || -> String {
            let mut buf = Vec::new();
            let _ = stderr.by_ref().take(8192).read_to_end(&mut buf);
            String::from_utf8_lossy(&buf).trim().to_string()
        });

        Ok(Self {
            child: Some(child),
            tx: Some(tx),
            writer_handle: Some(writer_handle),
            stderr_handle: Some(stderr_handle),
            temp_audio_wav: audio_wav,
            active_codec: codec,
            width,
            height,
            frame_bytes,
        })
    }

    /// Returns the active video codec name (e.g. `libx264`, `h264_videotoolbox`).
    pub fn codec(&self) -> &'static str {
        self.active_codec
    }

    /// Enqueues a single RGBA frame by copying the slice.
    pub fn push_frame(&mut self, rgba: &[u8]) -> Result<(), EncodeError> {
        self.validate_frame_size(rgba.len())?;
        self.push_frame_owned(rgba.to_vec())
    }

    /// Enqueues an owned RGBA frame buffer without an extra copy.
    pub fn push_frame_owned(&mut self, rgba: Vec<u8>) -> Result<(), EncodeError> {
        self.validate_frame_size(rgba.len())?;
        let tx = self
            .tx
            .as_ref()
            .ok_or_else(|| EncodeError("ffmpeg pipe is already closed".to_string()))?;
        if tx.send(rgba).is_err() {
            return Err(self.collect_ffmpeg_error("ffmpeg pipe closed unexpectedly"));
        }
        Ok(())
    }

    /// Closes the pipe, waits for `ffmpeg` to finalize the MP4, and cleans up temp audio.
    pub fn finish(mut self) -> Result<(), EncodeError> {
        drop(self.tx.take());

        let write_err = match self.writer_handle.take() {
            Some(h) => match h.join() {
                Ok(Ok(())) => None,
                Ok(Err(e)) => Some(e),
                Err(_) => Some("ffmpeg writer thread panicked".to_string()),
            },
            None => None,
        };

        let status = match self.child.take() {
            Some(mut c) => c
                .wait()
                .map_err(|e| EncodeError(format!("failed waiting for ffmpeg exit: {e}")))?,
            None => return Ok(()),
        };

        let stderr_msg = self
            .stderr_handle
            .take()
            .and_then(|h| h.join().ok())
            .unwrap_or_default();

        if let Some(wav) = self.temp_audio_wav.take() {
            let _ = std::fs::remove_file(wav);
        }

        if !status.success() {
            return Err(EncodeError(format_ffmpeg_error(
                &format!("ffmpeg exited with failure status ({status})"),
                &stderr_msg,
            )));
        }
        if let Some(e) = write_err {
            return Err(EncodeError(format_ffmpeg_error(&e, &stderr_msg)));
        }
        Ok(())
    }

    fn validate_frame_size(&self, len: usize) -> Result<(), EncodeError> {
        if len != self.frame_bytes {
            return Err(EncodeError(format!(
                "frame size mismatch: got {len} bytes, expected {} bytes ({}x{} RGBA)",
                self.frame_bytes, self.width, self.height
            )));
        }
        Ok(())
    }

    fn collect_ffmpeg_error(&mut self, context: &str) -> EncodeError {
        drop(self.tx.take());
        let write_err = self
            .writer_handle
            .take()
            .and_then(|h| h.join().ok())
            .and_then(Result::err);
        if let Some(mut c) = self.child.take() {
            let _ = c.wait();
        }
        let stderr_msg = self
            .stderr_handle
            .take()
            .and_then(|h| h.join().ok())
            .unwrap_or_default();
        let base = write_err.as_deref().unwrap_or(context);
        EncodeError(format_ffmpeg_error(base, &stderr_msg))
    }
}

fn format_ffmpeg_error(base: &str, stderr: &str) -> String {
    let summary = stderr
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .map(str::trim)
        .unwrap_or("");
    if summary.is_empty() {
        base.to_string()
    } else {
        format!("{base}: {summary}")
    }
}

impl Drop for Mp4Writer {
    fn drop(&mut self) {
        drop(self.tx.take());
        if let Some(h) = self.writer_handle.take() {
            let _ = h.join();
        }
        if let Some(mut c) = self.child.take() {
            let _ = c.wait();
        }
        if let Some(h) = self.stderr_handle.take() {
            let _ = h.join();
        }
        if let Some(wav) = self.temp_audio_wav.take() {
            let _ = std::fs::remove_file(wav);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_odd_dimensions_before_spawning_ffmpeg() {
        let err = Mp4Writer::create("/tmp/unused.mp4", 321, 180, 30)
            .err()
            .expect("odd dimensions must be rejected");
        assert!(err.0.contains("even"), "error: {}", err.0);
    }

    #[test]
    fn software_and_fallback_codec_selection_succeeds() {
        assert_eq!(select_video_codec(EncoderMode::Software).unwrap(), "libx264");
        let fb = select_video_codec(EncoderMode::HardwareWithFallback).unwrap();
        assert!(!fb.is_empty());
    }

    #[test]
    fn output_format_infers_extension_and_rejects_transparent_mp4() {
        assert_eq!(OutputFormat::from_path("out.mp4", false).unwrap(), OutputFormat::Mp4);
        assert_eq!(OutputFormat::from_path("out.webm", true).unwrap(), OutputFormat::WebmAlpha);
        assert_eq!(OutputFormat::from_path("out.mov", true).unwrap(), OutputFormat::ProResAlpha);
        assert!(OutputFormat::from_path("out.mp4", true).is_err());
    }

    #[test]
    fn rejects_mismatched_frame_size_before_writing() {
        if Command::new("ffmpeg").arg("-version").output().is_err() {
            return;
        }
        let path = std::env::temp_dir()
            .join(format!("motix-encode-test-{}.mp4", std::process::id()));
        let path_str = path.to_string_lossy().into_owned();
        let mut w = Mp4Writer::create(&path_str, 8, 8, 30).unwrap();
        let res = w.push_frame(&[0u8; 10]);
        assert!(res.is_err());
        drop(w);
        let _ = std::fs::remove_file(&path);
    }
}
