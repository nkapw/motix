//! Deterministic audio envelope (RMS/peak) and radix-2 FFT frequency-band
//! extraction from [`scene_core::AudioTrack`] clips.
//!
//! All evaluation is closed-form over decoded PCM samples with zero inter-frame
//! state, guaranteeing bit-identical results regardless of frame order.

use crate::frame::RenderError;
use scene_core::{AudioReactiveBinding, AudioReactiveMode, AudioTrack, Scene};
use std::collections::HashMap;
use std::f32::consts::TAU;
use std::process::{Command, Stdio};

/// Internal analysis sample rate (48 kHz).
pub const ANALYSIS_SAMPLE_RATE: u32 = 48_000;
/// Radix-2 FFT window size (1024 samples ≈ 21.3 ms at 48 kHz, ~46.875 Hz/bin).
const FFT_SIZE: usize = 1024;

/// Decoded mono `f32` PCM buffer at [`ANALYSIS_SAMPLE_RATE`].
#[derive(Debug, Clone)]
pub struct MonoAudioBuffer {
    pub sample_rate: u32,
    pub samples: Vec<f32>,
}

/// Cache of decoded/mixed mono audio timelines reused across frames.
#[derive(Default)]
pub struct AudioAnalysisCache {
    /// Raw decoded mono files keyed by path.
    files: HashMap<String, MonoAudioBuffer>,
    /// Mixed timeline buffers keyed by `(track_selector, cache_key)`.
    timelines: HashMap<String, MonoAudioBuffer>,
}

impl AudioAnalysisCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// Evaluates an [`AudioReactiveBinding`] at timestamp `t`, returning normalized
    /// energy in `[0.0, 1.0]`.
    pub fn sample_binding(
        &mut self,
        scene: &Scene,
        binding: &AudioReactiveBinding,
        t: f64,
    ) -> Result<f32, RenderError> {
        if scene.audio.is_empty() {
            return Ok(0.0);
        }
        let buf = self.get_or_mix_timeline(scene, binding.track)?;
        let energy = extract_feature(
            buf,
            t,
            binding.mode,
            binding.min_hz,
            binding.max_hz,
            binding.smoothing,
        );
        Ok(energy)
    }

    fn get_or_mix_timeline(
        &mut self,
        scene: &Scene,
        track_idx: Option<usize>,
    ) -> Result<&MonoAudioBuffer, RenderError> {
        let tracks: &[AudioTrack] = match track_idx {
            Some(i) => {
                let tr = scene.audio.get(i).ok_or_else(|| {
                    RenderError(format!(
                        "audio_reactive references track index {i}, but scene only has {} audio track(s)",
                        scene.audio.len()
                    ))
                })?;
                std::slice::from_ref(tr)
            }
            None => &scene.audio,
        };

        let key = timeline_cache_key(tracks, scene.duration, track_idx);
        if !self.timelines.contains_key(&key) {
            let mut decoded = Vec::with_capacity(tracks.len());
            for tr in tracks {
                if !self.files.contains_key(&tr.src) {
                    let mono = decode_audio_mono(&tr.src)?;
                    self.files.insert(tr.src.clone(), mono);
                }
                decoded.push(self.files.get(&tr.src).expect("just inserted").clone());
            }
            let pairs: Vec<(&AudioTrack, &MonoAudioBuffer)> =
                tracks.iter().zip(decoded.iter()).collect();
            let mixed = mix_mono_buffers(&pairs, scene.duration);
            self.timelines.insert(key.clone(), mixed);
        }
        Ok(self.timelines.get(&key).expect("just inserted"))
    }
}

fn timeline_cache_key(tracks: &[AudioTrack], duration: f64, idx: Option<usize>) -> String {
    let mut s = format!("{:?}|{:.4}", idx, duration);
    for t in tracks {
        s.push_str(&format!(
            "|{}:{:.4}:{:.4}:{:?}:{:.4}:{:.4}:{:.4}",
            t.src, t.start, t.trim_start, t.duration, t.volume, t.fade_in, t.fade_out
        ));
    }
    s
}

/// Decodes a `.wav` (pure Rust) or any other format (`ffmpeg` fallback) into mono
/// `f32` samples at [`ANALYSIS_SAMPLE_RATE`].
pub fn decode_audio_mono(path: &str) -> Result<MonoAudioBuffer, RenderError> {
    let bytes = std::fs::read(path)
        .map_err(|e| RenderError(format!("cannot read audio file '{path}': {e}")))?;
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WAVE" {
        let wav = decode_wav_mono(&bytes)
            .map_err(|e| RenderError(format!("WAV audio '{path}': {e}")))?;
        return Ok(resample_mono(&wav, ANALYSIS_SAMPLE_RATE));
    }
    decode_mono_via_ffmpeg(path)
}

/// Decodes a RIFF/WAVE buffer (16-bit PCM or 32-bit float, mono or stereo) into mono `f32`.
pub fn decode_wav_mono(data: &[u8]) -> Result<MonoAudioBuffer, String> {
    if data.len() < 44 || &data[0..4] != b"RIFF" || &data[8..12] != b"WAVE" {
        return Err("invalid RIFF/WAVE header".into());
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
            return Err("truncated WAV chunk".into());
        }
        let body = &data[pos..pos + chunk_size];
        if chunk_id == b"fmt " {
            if body.len() < 16 {
                return Err("WAV fmt chunk is too short".into());
            }
            audio_format = u16::from_le_bytes(body[0..2].try_into().unwrap());
            num_channels = u16::from_le_bytes(body[2..4].try_into().unwrap());
            sample_rate = u32::from_le_bytes(body[4..8].try_into().unwrap());
            bits_per_sample = u16::from_le_bytes(body[14..16].try_into().unwrap());
        } else if chunk_id == b"data" {
            pcm_data = Some(body);
        }
        pos += chunk_size + (chunk_size & 1);
    }

    let raw = pcm_data.ok_or("WAV `data` chunk not found")?;
    if sample_rate == 0 || (num_channels != 1 && num_channels != 2) {
        return Err(format!(
            "unsupported WAV format: {num_channels} channels @{sample_rate}Hz"
        ));
    }

    let mut mono = Vec::new();
    match (audio_format, bits_per_sample) {
        (1, 16) => {
            let bpf = (num_channels as usize) * 2;
            let frames = raw.len() / bpf;
            mono.reserve(frames);
            for f in 0..frames {
                let o = f * bpf;
                let l = i16::from_le_bytes([raw[o], raw[o + 1]]) as f32 / 32768.0;
                let v = if num_channels == 2 {
                    let r = i16::from_le_bytes([raw[o + 2], raw[o + 3]]) as f32 / 32768.0;
                    0.5 * (l + r)
                } else {
                    l
                };
                mono.push(v);
            }
        }
        (3, 32) => {
            let bpf = (num_channels as usize) * 4;
            let frames = raw.len() / bpf;
            mono.reserve(frames);
            for f in 0..frames {
                let o = f * bpf;
                let l = f32::from_le_bytes(raw[o..o + 4].try_into().unwrap());
                let v = if num_channels == 2 {
                    let r = f32::from_le_bytes(raw[o + 4..o + 8].try_into().unwrap());
                    0.5 * (l + r)
                } else {
                    l
                };
                mono.push(v);
            }
        }
        _ => {
            return Err(format!(
                "unsupported WAV encoding (format={audio_format}, {bits_per_sample}-bit)"
            ));
        }
    }
    Ok(MonoAudioBuffer { sample_rate, samples: mono })
}

fn decode_mono_via_ffmpeg(path: &str) -> Result<MonoAudioBuffer, RenderError> {
    let out = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-i",
            path,
            "-f",
            "f32le",
            "-ac",
            "1",
            "-ar",
            &ANALYSIS_SAMPLE_RATE.to_string(),
            "pipe:1",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| RenderError(format!("failed to spawn ffmpeg for audio '{path}': {e}")))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(RenderError(format!(
            "ffmpeg failed to decode audio '{path}': {}",
            err.trim()
        )));
    }
    let count = out.stdout.len() / 4;
    let mut samples = Vec::with_capacity(count);
    for &chunk in out.stdout.as_chunks::<4>().0 {
        samples.push(f32::from_le_bytes(chunk));
    }
    Ok(MonoAudioBuffer {
        sample_rate: ANALYSIS_SAMPLE_RATE,
        samples,
    })
}

fn resample_mono(src: &MonoAudioBuffer, target_rate: u32) -> MonoAudioBuffer {
    if src.sample_rate == target_rate || src.samples.is_empty() {
        return MonoAudioBuffer {
            sample_rate: target_rate,
            samples: src.samples.clone(),
        };
    }
    let src_len = src.samples.len();
    let dst_len = ((src_len as f64 * target_rate as f64) / src.sample_rate as f64).round() as usize;
    let mut out = Vec::with_capacity(dst_len);
    let ratio = src.sample_rate as f64 / target_rate as f64;
    for i in 0..dst_len {
        let pos = i as f64 * ratio;
        let idx = (pos.floor() as usize).min(src_len - 1);
        let next = (idx + 1).min(src_len - 1);
        let frac = (pos - idx as f64) as f32;
        out.push(src.samples[idx] * (1.0 - frac) + src.samples[next] * frac);
    }
    MonoAudioBuffer { sample_rate: target_rate, samples: out }
}

/// Mixes mono audio clips onto a single timeline buffer at [`ANALYSIS_SAMPLE_RATE`].
pub fn mix_mono_buffers(
    clips: &[(&AudioTrack, &MonoAudioBuffer)],
    total_duration: f64,
) -> MonoAudioBuffer {
    let total_frames =
        ((total_duration.max(0.0) * ANALYSIS_SAMPLE_RATE as f64).round() as usize).max(1);
    let mut mix = vec![0.0f32; total_frames];

    for (track, buf) in clips {
        let resampled = if buf.sample_rate == ANALYSIS_SAMPLE_RATE {
            None
        } else {
            Some(resample_mono(buf, ANALYSIS_SAMPLE_RATE))
        };
        let src = resampled.as_ref().unwrap_or(buf);
        let src_frames = src.samples.len();
        let trim_frames = (track.trim_start.max(0.0) * ANALYSIS_SAMPLE_RATE as f64).round() as usize;
        if trim_frames >= src_frames {
            continue;
        }
        let avail_frames = src_frames - trim_frames;
        let clip_frames = match track.duration {
            Some(d) => ((d.max(0.0) * ANALYSIS_SAMPLE_RATE as f64).round() as usize).min(avail_frames),
            None => avail_frames,
        };
        let dst_start = (track.start.max(0.0) * ANALYSIS_SAMPLE_RATE as f64).round() as usize;
        if dst_start >= total_frames || clip_frames == 0 {
            continue;
        }
        let write_frames = clip_frames.min(total_frames - dst_start);
        let fade_in_frames = (track.fade_in.max(0.0) * ANALYSIS_SAMPLE_RATE as f64).round() as usize;
        let fade_out_frames = (track.fade_out.max(0.0) * ANALYSIS_SAMPLE_RATE as f64).round() as usize;

        for i in 0..write_frames {
            let mut gain = track.volume;
            if fade_in_frames > 0 && i < fade_in_frames {
                gain *= i as f32 / fade_in_frames as f32;
            }
            if fade_out_frames > 0 && i + fade_out_frames >= clip_frames {
                let remaining = clip_frames.saturating_sub(i);
                gain *= remaining as f32 / fade_out_frames as f32;
            }
            mix[dst_start + i] += src.samples[trim_frames + i] * gain;
        }
    }
    for s in &mut mix {
        *s = s.clamp(-1.0, 1.0);
    }
    MonoAudioBuffer {
        sample_rate: ANALYSIS_SAMPLE_RATE,
        samples: mix,
    }
}

/// Deterministically extracts amplitude envelope or FFT frequency-band energy in `[0.0, 1.0]`.
pub fn extract_feature(
    buf: &MonoAudioBuffer,
    t: f64,
    mode: AudioReactiveMode,
    min_hz: f32,
    max_hz: f32,
    smoothing: f64,
) -> f32 {
    if buf.samples.is_empty() || buf.sample_rate == 0 {
        return 0.0;
    }
    let sr = buf.sample_rate as f64;
    let win_sec = smoothing.clamp(0.005, 0.5);

    match mode {
        AudioReactiveMode::Rms => {
            let end_idx = ((t.max(0.0) * sr).round() as usize).min(buf.samples.len());
            let win_samples = ((win_sec * sr).round() as usize).max(1);
            let start_idx = end_idx.saturating_sub(win_samples);
            if end_idx <= start_idx {
                return 0.0;
            }
            let slice = &buf.samples[start_idx..end_idx];
            let sum_sq: f64 = slice.iter().map(|&s| (s as f64) * (s as f64)).sum();
            ((sum_sq / slice.len() as f64).sqrt() as f32).clamp(0.0, 1.0)
        }
        AudioReactiveMode::Peak => {
            let end_idx = ((t.max(0.0) * sr).round() as usize).min(buf.samples.len());
            let win_samples = ((win_sec * sr).round() as usize).max(1);
            let start_idx = end_idx.saturating_sub(win_samples);
            if end_idx <= start_idx {
                return 0.0;
            }
            buf.samples[start_idx..end_idx]
                .iter()
                .map(|s| s.abs())
                .fold(0.0f32, f32::max)
                .clamp(0.0, 1.0)
        }
        AudioReactiveMode::Bass
        | AudioReactiveMode::Mid
        | AudioReactiveMode::Treble
        | AudioReactiveMode::Band => {
            let (lo, hi) = match mode {
                AudioReactiveMode::Bass => (20.0, 250.0),
                AudioReactiveMode::Mid => (250.0, 2000.0),
                AudioReactiveMode::Treble => (2000.0, 12000.0),
                AudioReactiveMode::Band => (min_hz.max(1.0), max_hz.max(min_hz + 1.0)),
                _ => unreachable!(),
            };
            if win_sec > 0.03 {
                // Smooth deterministically across 3 evenly spaced windows in [t - win_sec, t].
                let e0 = fft_band_energy(buf, (t - win_sec * 0.66).max(0.0), lo, hi);
                let e1 = fft_band_energy(buf, (t - win_sec * 0.33).max(0.0), lo, hi);
                let e2 = fft_band_energy(buf, t.max(0.0), lo, hi);
                ((e0 + e1 + e2) / 3.0).clamp(0.0, 1.0)
            } else {
                fft_band_energy(buf, t.max(0.0), lo, hi)
            }
        }
    }
}

/// Evaluates Hann-windowed radix-2 FFT band energy at timestamp `t`.
fn fft_band_energy(buf: &MonoAudioBuffer, t: f64, lo_hz: f32, hi_hz: f32) -> f32 {
    let sr = buf.sample_rate as f32;
    let center = (t.max(0.0) * buf.sample_rate as f64).round() as isize;
    let start = center - (FFT_SIZE as isize / 2);

    let mut re = [0.0f32; FFT_SIZE];
    let mut im = [0.0f32; FFT_SIZE];
    let n_minus_1 = (FFT_SIZE - 1) as f32;
    for (i, slot) in re.iter_mut().enumerate() {
        let idx = start + i as isize;
        let s = if idx >= 0 && (idx as usize) < buf.samples.len() {
            buf.samples[idx as usize]
        } else {
            0.0
        };
        let hann = 0.5 * (1.0 - (TAU * i as f32 / n_minus_1).cos());
        *slot = s * hann;
    }

    fft_radix2(&mut re, &mut im);

    let hz_per_bin = sr / FFT_SIZE as f32;
    let half = FFT_SIZE / 2;
    let bin_lo = ((lo_hz / hz_per_bin).floor() as usize).clamp(1, half - 1);
    let bin_hi = ((hi_hz / hz_per_bin).ceil() as usize).clamp(bin_lo, half - 1);

    // Hann window coherent gain is 0.5; single-sided amplitude scale is 2 / (N * 0.5) = 4 / N.
    let scale = 4.0 / FFT_SIZE as f32;
    let mut peak_mag = 0.0f32;
    let mut sum_sq = 0.0f32;
    let count = (bin_hi - bin_lo + 1) as f32;
    for k in bin_lo..=bin_hi {
        let mag = (re[k] * re[k] + im[k] * im[k]).sqrt() * scale;
        peak_mag = peak_mag.max(mag);
        sum_sq += mag * mag;
    }
    let rms_mag = (sum_sq / count).sqrt();
    // Blend RMS and peak so both narrowband tones and broadband hits respond cleanly in [0, 1].
    (0.5 * peak_mag + 0.5 * rms_mag).clamp(0.0, 1.0)
}

/// Pure-Rust in-place iterative radix-2 Cooley-Tukey FFT (`re.len() == im.len() == 2^k`).
fn fft_radix2(re: &mut [f32], im: &mut [f32]) {
    let n = re.len();
    debug_assert!(n.is_power_of_two() && im.len() == n);

    // Bit-reversal permutation.
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while (j & bit) != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }

    // Butterfly stages.
    let mut len = 2usize;
    while len <= n {
        let half = len / 2;
        let ang = -TAU / len as f32;
        let wlen_re = ang.cos();
        let wlen_im = ang.sin();
        let mut i = 0;
        while i < n {
            let mut w_re = 1.0f32;
            let mut w_im = 0.0f32;
            for k in 0..half {
                let u_re = re[i + k];
                let u_im = im[i + k];
                let v_re = re[i + k + half] * w_re - im[i + k + half] * w_im;
                let v_im = re[i + k + half] * w_im + im[i + k + half] * w_re;
                re[i + k] = u_re + v_re;
                im[i + k] = u_im + v_im;
                re[i + k + half] = u_re - v_re;
                im[i + k + half] = u_im - v_im;
                let next_re = w_re * wlen_re - w_im * wlen_im;
                w_im = w_re * wlen_im + w_im * wlen_re;
                w_re = next_re;
            }
            i += len;
        }
        len <<= 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine_buffer(freq_hz: f32, duration_sec: f32) -> MonoAudioBuffer {
        let n = (ANALYSIS_SAMPLE_RATE as f32 * duration_sec) as usize;
        let samples = (0..n)
            .map(|i| (TAU * freq_hz * i as f32 / ANALYSIS_SAMPLE_RATE as f32).sin())
            .collect();
        MonoAudioBuffer {
            sample_rate: ANALYSIS_SAMPLE_RATE,
            samples,
        }
    }

    #[test]
    fn rms_and_peak_match_unit_sine() {
        let buf = sine_buffer(440.0, 0.5);
        let rms = extract_feature(&buf, 0.25, AudioReactiveMode::Rms, 20.0, 250.0, 0.05);
        let peak = extract_feature(&buf, 0.25, AudioReactiveMode::Peak, 20.0, 250.0, 0.05);
        assert!((rms - std::f32::consts::FRAC_1_SQRT_2).abs() < 0.02, "rms={rms}");
        assert!((peak - 1.0).abs() < 0.01, "peak={peak}");
    }

    #[test]
    fn fft_separates_bass_and_treble_deterministically() {
        let bass_buf = sine_buffer(100.0, 0.5);
        let bass_in_bass = extract_feature(&bass_buf, 0.25, AudioReactiveMode::Bass, 20.0, 250.0, 0.02);
        let bass_in_treble = extract_feature(&bass_buf, 0.25, AudioReactiveMode::Treble, 20.0, 250.0, 0.02);
        assert!(bass_in_bass > 0.4, "expected strong bass: {bass_in_bass}");
        assert!(bass_in_treble < 0.05, "expected near-zero treble: {bass_in_treble}");

        let treble_buf = sine_buffer(5000.0, 0.5);
        let treble_in_treble = extract_feature(&treble_buf, 0.25, AudioReactiveMode::Treble, 20.0, 250.0, 0.02);
        let treble_in_bass = extract_feature(&treble_buf, 0.25, AudioReactiveMode::Bass, 20.0, 250.0, 0.02);
        assert!(treble_in_treble > 0.4, "expected strong treble: {treble_in_treble}");
        assert!(treble_in_bass < 0.05, "expected near-zero bass: {treble_in_bass}");

        // Determinism check: identical bits on repeated queries.
        let again = extract_feature(&bass_buf, 0.25, AudioReactiveMode::Bass, 20.0, 250.0, 0.02);
        assert_eq!(bass_in_bass.to_bits(), again.to_bits());
    }
}
