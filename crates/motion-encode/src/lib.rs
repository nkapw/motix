//! motion-encode — menulis frame RGBA mentah (+ opsional audio AAC) menjadi
//! MP4 melalui pipa ffmpeg, dengan pilihan encoder perangkat lunak (`libx264`)
//! maupun akselerasi hardware (`VideoToolbox` / `NVENC` / `VAAPI`) + fallback.

pub mod audio;

use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, SyncSender};
use std::thread::{self, JoinHandle};

/// Pilihan mode encoder video H.264.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EncoderMode {
    /// Encoder software `libx264` (paling portabel, selalu tersedia).
    #[default]
    Software,
    /// Encoder hardware platform (`h264_videotoolbox` di macOS, `h264_nvenc`/`h264_vaapi`
    /// di Linux/Windows), gagal bila tidak tersedia.
    Hardware,
    /// Coba encoder hardware platform lebih dulu, fallback otomatis ke `libx264`.
    HardwareWithFallback,
}

/// Galat encoding dengan pesan ramah agen.
#[derive(Debug)]
pub struct EncodeError(pub String);

impl std::fmt::Display for EncodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for EncodeError {}

/// Penulis video: buka pipa ffmpeg sekali, dorong frame lewat antrean asinkron,
/// tutup rapi lewat [`finish`].
pub struct Mp4Writer {
    child: Option<Child>,
    tx: Option<SyncSender<Vec<u8>>>,
    writer_handle: Option<JoinHandle<Result<(), String>>>,
    stderr_handle: Option<JoinHandle<String>>,
    temp_audio_wav: Option<PathBuf>,
    codec_terpakai: &'static str,
    width: u32,
    height: u32,
    frame_bytes: usize,
}

/// Pilih nama encoder video ffmpeg berdasarkan platform & ketersediaan.
pub fn pilih_codec_video(mode: EncoderMode) -> Result<&'static str, EncodeError> {
    if mode == EncoderMode::Software {
        return Ok("libx264");
    }
    let kandidat: &[&'static str] = if cfg!(target_os = "macos") {
        &["h264_videotoolbox"]
    } else if cfg!(target_os = "windows") {
        &["h264_nvenc", "h264_qsv", "h264_amf"]
    } else {
        &["h264_nvenc", "h264_vaapi"]
    };
    let daftar = daftar_encoder_ffmpeg();
    for &c in kandidat {
        if daftar.contains(c) {
            return Ok(c);
        }
    }
    match mode {
        EncoderMode::Hardware => Err(EncodeError(format!(
            "encoder hardware ({}) tidak tersedia pada ffmpeg di mesin ini. Gunakan `--encoder sw` atau `--encoder auto`",
            kandidat.join("/")
        ))),
        EncoderMode::HardwareWithFallback | EncoderMode::Software => Ok("libx264"),
    }
}

fn daftar_encoder_ffmpeg() -> String {
    Command::new("ffmpeg")
        .args(["-hide_banner", "-encoders"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
}

impl Mp4Writer {
    /// Buka pipa ke ffmpeg dengan encoder default (`libx264`) tanpa audio.
    pub fn create(path: &str, width: u32, height: u32, fps: u32) -> Result<Self, EncodeError> {
        Self::create_with_options(path, width, height, fps, EncoderMode::Software, None)
    }

    /// Buka pipa ke ffmpeg dengan pilihan `EncoderMode` dan file WAV audio opsional
    /// untuk di-mux menjadi AAC 192 kbps.
    pub fn create_with_options(
        path: &str,
        width: u32,
        height: u32,
        fps: u32,
        mode: EncoderMode,
        audio_wav: Option<PathBuf>,
    ) -> Result<Self, EncodeError> {
        if width == 0 || height == 0 || fps == 0 {
            return Err(EncodeError(format!(
                "parameter video tidak sah: {width}x{height} @{fps}fps (harus > 0)"
            )));
        }
        if width % 2 != 0 || height % 2 != 0 {
            return Err(EncodeError(format!(
                "ukuran video {width}x{height} harus genap untuk codec h264 yuv420p. \
                 Bulatkan width dan height ke bilangan genap (mis. {}x{})",
                width + (width % 2),
                height + (height % 2)
            )));
        }

        let codec = pilih_codec_video(mode)?;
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

        let mut child = Command::new("ffmpeg")
            .args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| {
                EncodeError(format!(
                    "gagal menjalankan ffmpeg ({e}). Pastikan ffmpeg terpasang: \
                     Debian/Ubuntu `apt install ffmpeg`, macOS `brew install ffmpeg`"
                ))
            })?;

        let mut stdin = child
            .stdin
            .take()
            .expect("stdin ffmpeg dipiped saat create()");
        let mut stderr = child
            .stderr
            .take()
            .expect("stderr ffmpeg dipiped saat create()");

        let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(4);
        let writer_handle = thread::spawn(move || -> Result<(), String> {
            while let Ok(frame) = rx.recv() {
                stdin
                    .write_all(&frame)
                    .map_err(|e| format!("gagal menulis ke pipa ffmpeg: {e}"))?;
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
            codec_terpakai: codec,
            width,
            height,
            frame_bytes,
        })
    }

    /// Nama codec video yang aktif (`libx264`, `h264_videotoolbox`, dll.).
    pub fn codec(&self) -> &'static str {
        self.codec_terpakai
    }

    /// Dorong satu frame RGBA (salinan slice).
    pub fn push_frame(&mut self, rgba: &[u8]) -> Result<(), EncodeError> {
        self.cek_ukuran(rgba.len())?;
        self.push_frame_owned(rgba.to_vec())
    }

    /// Dorong satu frame RGBA milik sendiri tanpa salinan ekstra.
    pub fn push_frame_owned(&mut self, rgba: Vec<u8>) -> Result<(), EncodeError> {
        self.cek_ukuran(rgba.len())?;
        let tx = self
            .tx
            .as_ref()
            .ok_or_else(|| EncodeError("pipa ffmpeg sudah ditutup".to_string()))?;
        if tx.send(rgba).is_err() {
            return Err(self.kumpulkan_galat_ffmpeg("pipa ffmpeg tertutup lebih awal"));
        }
        Ok(())
    }

    /// Tutup pipa dan tunggu ffmpeg menulis moov atom.
    pub fn finish(mut self) -> Result<(), EncodeError> {
        drop(self.tx.take());

        let tulis_err = match self.writer_handle.take() {
            Some(h) => match h.join() {
                Ok(Ok(())) => None,
                Ok(Err(e)) => Some(e),
                Err(_) => Some("thread penulis ffmpeg panic".to_string()),
            },
            None => None,
        };

        let status = match self.child.take() {
            Some(mut c) => c
                .wait()
                .map_err(|e| EncodeError(format!("gagal menunggu ffmpeg selesai: {e}")))?,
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
            return Err(EncodeError(format_galat_ffmpeg(
                &format!("ffmpeg keluar dengan status gagal ({status})"),
                &stderr_msg,
            )));
        }
        if let Some(e) = tulis_err {
            return Err(EncodeError(format_galat_ffmpeg(&e, &stderr_msg)));
        }
        Ok(())
    }

    fn cek_ukuran(&self, len: usize) -> Result<(), EncodeError> {
        if len != self.frame_bytes {
            return Err(EncodeError(format!(
                "ukuran frame tidak cocok: dapat {len} byte, harus {} byte ({}x{} piksel RGBA)",
                self.frame_bytes, self.width, self.height
            )));
        }
        Ok(())
    }

    fn kumpulkan_galat_ffmpeg(&mut self, konteks: &str) -> EncodeError {
        drop(self.tx.take());
        let tulis_err = self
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
        let dasar = tulis_err.as_deref().unwrap_or(konteks);
        EncodeError(format_galat_ffmpeg(dasar, &stderr_msg))
    }
}

fn format_galat_ffmpeg(dasar: &str, stderr: &str) -> String {
    let ringkas = stderr
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .map(str::trim)
        .unwrap_or("");
    if ringkas.is_empty() {
        dasar.to_string()
    } else {
        format!("{dasar}: {ringkas}")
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
    fn dimensi_ganjil_ditolak_sebelum_spawn_ffmpeg() {
        let err = Mp4Writer::create("/tmp/tidak-dipakai.mp4", 321, 180, 30)
            .err()
            .expect("dimensi ganjil wajib ditolak");
        assert!(err.0.contains("genap"), "pesan: {}", err.0);
    }

    #[test]
    fn pilihan_encoder_software_dan_fallback_selalu_sah() {
        assert_eq!(pilih_codec_video(EncoderMode::Software).unwrap(), "libx264");
        let fb = pilih_codec_video(EncoderMode::HardwareWithFallback).unwrap();
        assert!(!fb.is_empty());
    }

    #[test]
    fn ukuran_frame_tidak_cocok_ditolak_sebelum_menulis() {
        if Command::new("ffmpeg").arg("-version").output().is_err() {
            return;
        }
        let path = std::env::temp_dir()
            .join(format!("motion-encode-test-{}.mp4", std::process::id()));
        let path_str = path.to_string_lossy().into_owned();
        let mut w = Mp4Writer::create(&path_str, 8, 8, 30).unwrap();
        let hasil = w.push_frame(&[0u8; 10]);
        assert!(hasil.is_err());
        drop(w);
        let _ = std::fs::remove_file(&path);
    }
}
