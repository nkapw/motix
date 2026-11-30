//! motion-encode — menulis frame RGBA mentah menjadi MP4 melalui pipa ffmpeg.
//!
//! Tahap 2:
//! - Validasi dimensi genap (`yuv420p`) sebelum menjalankan subprocess.
//! - Thread penulis asinkron (`sync_channel`) agar encoding `ffmpeg` berjalan
//!   paralel dengan render GPU frame berikutnya.
//! - Menangkap `stderr` `ffmpeg` agar pesan galat spesifik & ramah agen.
//! - Implementasi `Drop` menjamin child process `ffmpeg` selalu dibersihkan.

use std::io::{Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, SyncSender};
use std::thread::{self, JoinHandle};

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
///
/// Input: RGBA8 (baris atas dulu) berukuran `width × height` (keduanya genap), fps tetap.
pub struct Mp4Writer {
    child: Option<Child>,
    tx: Option<SyncSender<Vec<u8>>>,
    writer_handle: Option<JoinHandle<Result<(), String>>>,
    stderr_handle: Option<JoinHandle<String>>,
    width: u32,
    height: u32,
    frame_bytes: usize,
}

impl Mp4Writer {
    /// Buka pipa ke ffmpeg. Video codec: h264 (`libx264`), `yuv420p`, `+faststart`.
    pub fn create(path: &str, width: u32, height: u32, fps: u32) -> Result<Self, EncodeError> {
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

        let frame_bytes = (width as usize) * (height as usize) * 4;
        let mut child = Command::new("ffmpeg")
            .args([
                "-y",
                "-v",
                "error",
                "-f",
                "rawvideo",
                "-pix_fmt",
                "rgba",
                "-s",
                &format!("{width}x{height}"),
                "-r",
                &format!("{fps}"),
                "-i",
                "pipe:0",
                "-an",
                "-c:v",
                "libx264",
                "-preset",
                "fast",
                "-pix_fmt",
                "yuv420p",
                "-movflags",
                "+faststart",
                path,
            ])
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

        // Antrean terbatas 4 frame: cukup untuk overlap GPU-CPU tanpa makan RAM besar.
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

        // Baca stderr secara asinkron agar pipa stderr tidak pernah penuh/deadlock.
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
            width,
            height,
            frame_bytes,
        })
    }

    /// Dorong satu frame RGBA (salinan slice). Panjang buffer harus tepat `width*height*4`.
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
            // Thread penulis sudah berhenti (kemungkinan ffmpeg keluar lebih awal).
            return Err(self.kumpulkan_galat_ffmpeg("pipa ffmpeg tertutup lebih awal"));
        }
        Ok(())
    }

    /// Tutup pipa dan tunggu ffmpeg menulis moov atom. Wajib dipanggil agar
    /// file MP4 valid dan galat encoding dilaporkan.
    pub fn finish(mut self) -> Result<(), EncodeError> {
        // Tutup channel → thread penulis selesai & menutup stdin ffmpeg.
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
        // Pastikan proses ffmpeg tidak pernah menjadi zombie bila terjadi galat
        // sebelum `finish()` dipanggil.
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
        drop(w); // juga melatih Drop cleanup tanpa panic/zombie
        let _ = std::fs::remove_file(&path);
    }
}
