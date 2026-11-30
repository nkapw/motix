//! audio — dekoder WAV murni Rust + fallback ffmpeg untuk format lain, serta
//! mixer multi-track frame-exact (48 kHz stereo `f32`) untuk muxing AAC ke MP4.

use crate::EncodeError;
use scene_core::AudioTrack;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::process::{Command, Stdio};

/// Sample rate standar output audio (48 kHz stereo).
pub const SAMPLE_RATE: u32 = 48_000;
/// Jumlah kanal output (stereo).
pub const CHANNELS: usize = 2;

/// Buffer PCM stereo terinterleave (`[L0, R0, L1, R1, ...]`) pada `sample_rate`.
#[derive(Debug, Clone)]
pub struct AudioBuffer {
    pub sample_rate: u32,
    pub samples: Vec<f32>,
}

impl AudioBuffer {
    /// Jumlah frame audio (pasangan L/R).
    pub fn frame_count(&self) -> usize {
        self.samples.len() / CHANNELS
    }
}

/// Decode file audio menjadi stereo `f32` pada [`SAMPLE_RATE`].
/// File `.wav` didekode langsung secara pure Rust (deterministik, tanpa subprocess);
/// format lain (`.mp3`/`.aac`/`.ogg`/`.flac`) didekode lewat `ffmpeg`.
pub fn decode_audio_file(path: &str) -> Result<AudioBuffer, EncodeError> {
    let bytes = std::fs::read(path)
        .map_err(|e| EncodeError(format!("tidak bisa membaca file audio '{path}': {e}")))?;
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WAVE" {
        let wav = decode_wav_bytes(&bytes)
            .map_err(|e| EncodeError(format!("audio WAV '{path}': {e}")))?;
        return Ok(resample_stereo(&wav, SAMPLE_RATE));
    }
    decode_via_ffmpeg(path)
}

/// Decode WAV (PCM 16-bit signed atau IEEE float 32-bit, mono/stereo) secara pure Rust.
pub fn decode_wav_bytes(data: &[u8]) -> Result<AudioBuffer, String> {
    if data.len() < 44 || &data[0..4] != b"RIFF" || &data[8..12] != b"WAVE" {
        return Err("bukan header RIFF/WAVE yang sah".into());
    }
    let mut pos = 12usize;
    let mut audio_format = 0u16;
    let mut num_channels = 0u16;
    let mut sample_rate = 0u32;
    let mut bits_per_sample = 0u16;
    let mut pcm_data: Option<&[u8]> = None;

    while pos + 8 <= data.len() {
        let chunk_id = &data[pos..pos + 4];
        let chunk_size = u32::from_le_bytes(data[pos + 4..pos + 8].try_into().unwrap()) as usize;
        pos += 8;
        if pos + chunk_size > data.len() {
            return Err("chunk WAV terpotong".into());
        }
        let body = &data[pos..pos + chunk_size];
        if chunk_id == b"fmt " {
            if body.len() < 16 {
                return Err("chunk fmt WAV terlalu pendek".into());
            }
            audio_format = u16::from_le_bytes(body[0..2].try_into().unwrap());
            num_channels = u16::from_le_bytes(body[2..4].try_into().unwrap());
            sample_rate = u32::from_le_bytes(body[4..8].try_into().unwrap());
            bits_per_sample = u16::from_le_bytes(body[14..16].try_into().unwrap());
        } else if chunk_id == b"data" {
            pcm_data = Some(body);
        }
        // Chunk WAV berukuran ganjil punya 1 byte pad.
        pos += chunk_size + (chunk_size & 1);
    }

    let raw = pcm_data.ok_or("chunk `data` tidak ditemukan pada WAV")?;
    if sample_rate == 0 || (num_channels != 1 && num_channels != 2) {
        return Err(format!(
            "format WAV tidak didukung: {num_channels} kanal @{sample_rate}Hz (dukung mono/stereo)"
        ));
    }

    let mut stereo = Vec::new();
    match (audio_format, bits_per_sample) {
        (1, 16) => {
            let bytes_per_frame = (num_channels as usize) * 2;
            let frames = raw.len() / bytes_per_frame;
            stereo.reserve(frames * 2);
            for f in 0..frames {
                let o = f * bytes_per_frame;
                let l = i16::from_le_bytes([raw[o], raw[o + 1]]) as f32 / 32768.0;
                let r = if num_channels == 2 {
                    i16::from_le_bytes([raw[o + 2], raw[o + 3]]) as f32 / 32768.0
                } else {
                    l
                };
                stereo.push(l);
                stereo.push(r);
            }
        }
        (3, 32) => {
            let bytes_per_frame = (num_channels as usize) * 4;
            let frames = raw.len() / bytes_per_frame;
            stereo.reserve(frames * 2);
            for f in 0..frames {
                let o = f * bytes_per_frame;
                let l = f32::from_le_bytes(raw[o..o + 4].try_into().unwrap());
                let r = if num_channels == 2 {
                    f32::from_le_bytes(raw[o + 4..o + 8].try_into().unwrap())
                } else {
                    l
                };
                stereo.push(l);
                stereo.push(r);
            }
        }
        _ => {
            return Err(format!(
                "encoding WAV tidak didukung (format={audio_format}, {bits_per_sample}-bit; pakai PCM 16-bit atau Float 32-bit)"
            ));
        }
    }

    Ok(AudioBuffer { sample_rate, samples: stereo })
}

fn decode_via_ffmpeg(path: &str) -> Result<AudioBuffer, EncodeError> {
    let out = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-i",
            path,
            "-f",
            "f32le",
            "-ac",
            "2",
            "-ar",
            &SAMPLE_RATE.to_string(),
            "pipe:1",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| {
            EncodeError(format!(
                "gagal menjalankan ffmpeg untuk mendekode audio '{path}': {e}"
            ))
        })?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(EncodeError(format!(
            "ffmpeg gagal mendekode audio '{path}': {}",
            err.trim()
        )));
    }
    let count = out.stdout.len() / 4;
    let mut samples = Vec::with_capacity(count);
    for chunk in out.stdout.chunks_exact(4) {
        samples.push(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
    }
    Ok(AudioBuffer { sample_rate: SAMPLE_RATE, samples })
}

/// Resampling linear deterministik ke `target_rate` stereo.
pub fn resample_stereo(src: &AudioBuffer, target_rate: u32) -> AudioBuffer {
    if src.sample_rate == target_rate || src.samples.is_empty() {
        return AudioBuffer {
            sample_rate: target_rate,
            samples: src.samples.clone(),
        };
    }
    let src_frames = src.frame_count();
    let dst_frames =
        ((src_frames as f64 * target_rate as f64) / src.sample_rate as f64).round() as usize;
    let mut out = Vec::with_capacity(dst_frames * CHANNELS);
    let ratio = src.sample_rate as f64 / target_rate as f64;
    for i in 0..dst_frames {
        let pos = i as f64 * ratio;
        let idx = (pos.floor() as usize).min(src_frames - 1);
        let next = (idx + 1).min(src_frames - 1);
        let frac = (pos - idx as f64) as f32;
        let l = src.samples[idx * 2] * (1.0 - frac) + src.samples[next * 2] * frac;
        let r = src.samples[idx * 2 + 1] * (1.0 - frac) + src.samples[next * 2 + 1] * frac;
        out.push(l);
        out.push(r);
    }
    AudioBuffer { sample_rate: target_rate, samples: out }
}

/// Campur beberapa klip audio ke satu buffer stereo `SAMPLE_RATE` sepanjang
/// `total_duration` detik (frame-exact: offset `start`, `trim_start`, `duration`,
/// `volume`, `fade_in`, `fade_out`, dan clamping aman `[-1.0, 1.0]`).
pub fn mix_buffers(clips: &[(&AudioTrack, &AudioBuffer)], total_duration: f64) -> AudioBuffer {
    let total_frames = ((total_duration.max(0.0) * SAMPLE_RATE as f64).round() as usize).max(1);
    let mut mix = vec![0.0f32; total_frames * CHANNELS];

    for (track, buf) in clips {
        let resampled = if buf.sample_rate == SAMPLE_RATE {
            None
        } else {
            Some(resample_stereo(buf, SAMPLE_RATE))
        };
        let src = resampled.as_ref().unwrap_or(buf);
        let src_frames = src.frame_count();
        let trim_frames = (track.trim_start.max(0.0) * SAMPLE_RATE as f64).round() as usize;
        if trim_frames >= src_frames {
            continue;
        }
        let avail_frames = src_frames - trim_frames;
        let clip_frames = match track.duration {
            Some(d) => ((d.max(0.0) * SAMPLE_RATE as f64).round() as usize).min(avail_frames),
            None => avail_frames,
        };
        let dst_start = (track.start.max(0.0) * SAMPLE_RATE as f64).round() as usize;
        if dst_start >= total_frames || clip_frames == 0 {
            continue;
        }
        let write_frames = clip_frames.min(total_frames - dst_start);
        let fade_in_frames = (track.fade_in.max(0.0) * SAMPLE_RATE as f64).round() as usize;
        let fade_out_frames = (track.fade_out.max(0.0) * SAMPLE_RATE as f64).round() as usize;

        for i in 0..write_frames {
            let mut gain = track.volume;
            if fade_in_frames > 0 && i < fade_in_frames {
                gain *= i as f32 / fade_in_frames as f32;
            }
            if fade_out_frames > 0 && i + fade_out_frames >= clip_frames {
                let sisa = clip_frames.saturating_sub(i);
                gain *= sisa as f32 / fade_out_frames as f32;
            }
            let s_idx = (trim_frames + i) * 2;
            let d_idx = (dst_start + i) * 2;
            mix[d_idx] += src.samples[s_idx] * gain;
            mix[d_idx + 1] += src.samples[s_idx + 1] * gain;
        }
    }

    for s in &mut mix {
        *s = s.clamp(-1.0, 1.0);
    }
    AudioBuffer { sample_rate: SAMPLE_RATE, samples: mix }
}

/// Muat dan campur seluruh `AudioTrack` dari disk.
pub fn mix_audio_tracks(
    tracks: &[AudioTrack],
    total_duration: f64,
) -> Result<AudioBuffer, EncodeError> {
    let mut decoded = Vec::with_capacity(tracks.len());
    for t in tracks {
        decoded.push(decode_audio_file(&t.src)?);
    }
    let pairs: Vec<(&AudioTrack, &AudioBuffer)> = tracks.iter().zip(decoded.iter()).collect();
    Ok(mix_buffers(&pairs, total_duration))
}

/// Tulis `AudioBuffer` stereo ke file WAV PCM 16-bit untuk di-mux oleh `ffmpeg`.
pub fn tulis_wav_i16(path: &str, buf: &AudioBuffer) -> Result<(), EncodeError> {
    let file = File::create(path)
        .map_err(|e| EncodeError(format!("gagal membuat WAV sementara '{path}': {e}")))?;
    let mut w = BufWriter::new(file);
    let data_bytes = (buf.samples.len() * 2) as u32;
    let riff_size = 36 + data_bytes;
    let byte_rate = buf.sample_rate * (CHANNELS as u32) * 2;
    let block_align = (CHANNELS as u16) * 2;

    let mut hdr = Vec::with_capacity(44);
    hdr.extend_from_slice(b"RIFF");
    hdr.extend_from_slice(&riff_size.to_le_bytes());
    hdr.extend_from_slice(b"WAVE");
    hdr.extend_from_slice(b"fmt ");
    hdr.extend_from_slice(&16u32.to_le_bytes());
    hdr.extend_from_slice(&1u16.to_le_bytes()); // PCM
    hdr.extend_from_slice(&(CHANNELS as u16).to_le_bytes());
    hdr.extend_from_slice(&buf.sample_rate.to_le_bytes());
    hdr.extend_from_slice(&byte_rate.to_le_bytes());
    hdr.extend_from_slice(&block_align.to_le_bytes());
    hdr.extend_from_slice(&16u16.to_le_bytes());
    hdr.extend_from_slice(b"data");
    hdr.extend_from_slice(&data_bytes.to_le_bytes());
    w.write_all(&hdr)
        .map_err(|e| EncodeError(format!("gagal menulis header WAV: {e}")))?;

    for &s in &buf.samples {
        let q = (s.clamp(-1.0, 1.0) * 32767.0).round() as i16;
        w.write_all(&q.to_le_bytes())
            .map_err(|e| EncodeError(format!("gagal menulis sampel WAV: {e}")))?;
    }
    w.flush()
        .map_err(|e| EncodeError(format!("gagal flush WAV: {e}")))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_roundtrip_tulis_dan_decode_ulang() {
        let path = std::env::temp_dir()
            .join(format!("motion-audio-test-{}.wav", std::process::id()));
        let path_str = path.to_string_lossy().into_owned();
        let src = AudioBuffer {
            sample_rate: SAMPLE_RATE,
            samples: vec![0.5, -0.5, 0.25, -0.25, 0.0, 1.0],
        };
        tulis_wav_i16(&path_str, &src).unwrap();
        let dec = decode_audio_file(&path_str).unwrap();
        assert_eq!(dec.sample_rate, SAMPLE_RATE);
        assert_eq!(dec.samples.len(), src.samples.len());
        for (a, b) in src.samples.iter().zip(dec.samples.iter()) {
            assert!((a - b).abs() < 1e-3, "selisih sampel terlalu besar: {a} vs {b}");
        }
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn mix_offset_volume_dan_fade_tepat_sampel() {
        // Klip 1 detik bernilai konstan 0.5 pada stereo 48 kHz.
        let klip_buf = AudioBuffer {
            sample_rate: SAMPLE_RATE,
            samples: vec![0.5; SAMPLE_RATE as usize * 2],
        };
        let track = AudioTrack {
            src: "mem.wav".into(),
            start: 0.5,
            trim_start: 0.0,
            duration: Some(0.5),
            volume: 0.8,
            fade_in: 0.1,
            fade_out: 0.0,
        };
        let mixed = mix_buffers(&[(&track, &klip_buf)], 1.5);
        assert_eq!(mixed.frame_count(), (1.5 * SAMPLE_RATE as f64) as usize);
        // Sebelum start (t=0.25s) harus sunyi 0.0.
        assert_eq!(mixed.samples[(0.25 * SAMPLE_RATE as f64) as usize * 2], 0.0);
        // Di tengah klip (t=0.75s, setelah fade_in selesai): 0.5 * 0.8 = 0.4.
        let mid = mixed.samples[(0.75 * SAMPLE_RATE as f64) as usize * 2];
        assert!((mid - 0.4).abs() < 1e-5, "mid: {mid}");
        // Setelah klip berakhir (t=1.25s) kembali sunyi 0.0.
        assert_eq!(mixed.samples[(1.25 * SAMPLE_RATE as f64) as usize * 2], 0.0);
    }
}
