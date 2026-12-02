//! Real audio waveform envelope extraction and optional synchronized audio
//! playback for Motix Studio (`#![forbid(unsafe_code)]`, zero extra C deps).

use motix_encode::audio::{self, AudioBuffer, CHANNELS, SAMPLE_RATE};
use scene_core::AudioTrack;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

/// Number of waveform bars computed across the scene timeline.
pub const WAVEFORM_BARS: usize = 128;

static PLAY_SEQ: AtomicU64 = AtomicU64::new(1);

/// Decoded master audio buffer + normalized timeline waveform peaks for a scene.
#[derive(Debug, Default)]
pub struct AudioTimelineData {
    pub mixed: Option<AudioBuffer>,
    pub waveform_peaks: Vec<f32>,
    pub error: Option<String>,
}

impl AudioTimelineData {
    /// Decodes and mixes all audio tracks in the scene, computing normalized
    /// waveform bars across `[0.0, duration]`.
    pub fn build_from_scene(tracks: &[AudioTrack], duration: f64) -> Self {
        if tracks.is_empty() || duration <= 0.0 {
            return Self::default();
        }
        match audio::mix_audio_tracks(tracks, duration) {
            Ok(buf) => {
                let peaks = compute_waveform_peaks(&buf, WAVEFORM_BARS);
                Self {
                    mixed: Some(buf),
                    waveform_peaks: peaks,
                    error: None,
                }
            }
            Err(e) => Self {
                mixed: None,
                waveform_peaks: Vec::new(),
                error: Some(e.to_string()),
            },
        }
    }
}

/// Computes `buckets` normalized `[0.0, 1.0]` waveform bar heights from a stereo PCM buffer.
pub fn compute_waveform_peaks(buf: &AudioBuffer, buckets: usize) -> Vec<f32> {
    let n = buckets.max(1);
    let total_frames = buf.frame_count();
    if total_frames == 0 {
        return vec![0.0; n];
    }

    let mut raw = Vec::with_capacity(n);
    let mut global_max = 0.0f32;

    for b in 0..n {
        let f0 = (b * total_frames) / n;
        let f1 = (((b + 1) * total_frames) / n).max(f0 + 1).min(total_frames);
        let mut peak = 0.0f32;
        let mut sum_sq = 0.0f64;
        let count = (f1 - f0).max(1);
        for f in f0..f1 {
            let l = buf.samples[f * CHANNELS];
            let r = buf.samples[f * CHANNELS + 1];
            let mono = 0.5 * (l.abs() + r.abs());
            if mono > peak {
                peak = mono;
            }
            sum_sq += (mono as f64) * (mono as f64);
        }
        let rms = (sum_sq / count as f64).sqrt() as f32;
        let val = (0.65 * peak + 0.35 * rms).clamp(0.0, 1.0);
        if val > global_max {
            global_max = val;
        }
        raw.push(val);
    }

    if global_max > 1e-4 {
        for v in &mut raw {
            *v = (*v / global_max).clamp(0.0, 1.0);
        }
    }
    raw
}

/// Slices `buf` starting at `start_t` seconds and time-scales by `speed` via
/// deterministic linear interpolation.
pub fn slice_buffer_for_playback(buf: &AudioBuffer, start_t: f64, speed: f64) -> AudioBuffer {
    let total_frames = buf.frame_count();
    let sr = buf.sample_rate.max(1);
    let start_frame = ((start_t.max(0.0) * sr as f64).round() as usize).min(total_frames);
    let remaining = total_frames.saturating_sub(start_frame);
    if remaining == 0 {
        return AudioBuffer {
            sample_rate: sr,
            samples: Vec::new(),
        };
    }

    let sp = speed.clamp(0.25, 4.0);
    if (sp - 1.0).abs() < 1e-3 {
        return AudioBuffer {
            sample_rate: sr,
            samples: buf.samples[start_frame * CHANNELS..].to_vec(),
        };
    }

    let out_frames = ((remaining as f64 / sp).round() as usize).max(1);
    let mut out = Vec::with_capacity(out_frames * CHANNELS);
    for i in 0..out_frames {
        let src_pos = start_frame as f64 + i as f64 * sp;
        let idx = (src_pos.floor() as usize).min(total_frames - 1);
        let next = (idx + 1).min(total_frames - 1);
        let frac = (src_pos - idx as f64) as f32;
        let l = buf.samples[idx * CHANNELS] * (1.0 - frac) + buf.samples[next * CHANNELS] * frac;
        let r = buf.samples[idx * CHANNELS + 1] * (1.0 - frac)
            + buf.samples[next * CHANNELS + 1] * frac;
        out.push(l);
        out.push(r);
    }
    AudioBuffer {
        sample_rate: SAMPLE_RATE,
        samples: out,
    }
}

/// Synchronized audio playback controller backed by the OS audio player
/// (`afplay` on macOS, `ffplay` / `aplay` fallback) with automatic cleanup on drop.
#[derive(Debug, Default)]
pub struct AudioPlaybackSync {
    pub muted: bool,
    child: Option<Child>,
    temp_wav: Option<PathBuf>,
}

impl AudioPlaybackSync {
    pub fn is_playing(&mut self) -> bool {
        if let Some(child) = &mut self.child {
            match child.try_wait() {
                Ok(None) => return true,
                _ => {
                    self.cleanup_files();
                    self.child = None;
                }
            }
        }
        false
    }

    /// Stops any active playback and starts playing `buf` from `start_t` at `speed`.
    pub fn start_from(&mut self, buf: &AudioBuffer, start_t: f64, speed: f64) {
        self.stop();
        if self.muted || buf.samples.is_empty() {
            return;
        }
        let sliced = slice_buffer_for_playback(buf, start_t, speed);
        if sliced.samples.is_empty() {
            return;
        }

        let seq = PLAY_SEQ.fetch_add(1, Ordering::Relaxed);
        let wav_path = std::env::temp_dir().join(format!(
            "motix-studio-play-{}-{seq}.wav",
            std::process::id()
        ));
        if audio::write_wav_i16(&wav_path.to_string_lossy(), &sliced).is_err() {
            return;
        }

        if let Some(child) = spawn_audio_player(&wav_path) {
            self.child = Some(child);
            self.temp_wav = Some(wav_path);
        } else {
            let _ = std::fs::remove_file(&wav_path);
        }
    }

    /// Immediately stops playback and deletes the temporary WAV file.
    pub fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.cleanup_files();
    }

    fn cleanup_files(&mut self) {
        if let Some(p) = self.temp_wav.take() {
            let _ = std::fs::remove_file(p);
        }
    }
}

impl Drop for AudioPlaybackSync {
    fn drop(&mut self) {
        self.stop();
    }
}

fn spawn_audio_player(wav_path: &Path) -> Option<Child> {
    let path_str = wav_path.to_string_lossy();
    #[cfg(target_os = "macos")]
    {
        if let Ok(c) = Command::new("afplay")
            .arg(path_str.as_ref())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            return Some(c);
        }
    }

    if let Ok(c) = Command::new("ffplay")
        .args(["-nodisp", "-autoexit", "-loglevel", "quiet", path_str.as_ref()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        return Some(c);
    }

    #[cfg(target_os = "linux")]
    {
        if let Ok(c) = Command::new("aplay")
            .args(["-q", path_str.as_ref()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            return Some(c);
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waveform_peaks_capture_silent_and_loud_halves() {
        let mut samples = Vec::with_capacity(200 * CHANNELS);
        // First 100 frames silent, next 100 frames amplitude 0.8
        for _ in 0..100 {
            samples.push(0.0);
            samples.push(0.0);
        }
        for _ in 0..100 {
            samples.push(0.8);
            samples.push(-0.8);
        }
        let buf = AudioBuffer {
            sample_rate: SAMPLE_RATE,
            samples,
        };
        let peaks = compute_waveform_peaks(&buf, 4);
        assert_eq!(peaks.len(), 4);
        assert!(peaks[0] < 1e-4 && peaks[1] < 1e-4);
        assert!((peaks[2] - 1.0).abs() < 1e-4 && (peaks[3] - 1.0).abs() < 1e-4);
    }

    #[test]
    fn slice_buffer_respects_start_time_and_speed() {
        let frames = SAMPLE_RATE as usize; // 1.0s
        let buf = AudioBuffer {
            sample_rate: SAMPLE_RATE,
            samples: vec![0.5; frames * CHANNELS],
        };
        let half = slice_buffer_for_playback(&buf, 0.5, 1.0);
        assert_eq!(half.frame_count(), frames / 2);

        let fast = slice_buffer_for_playback(&buf, 0.0, 2.0);
        assert_eq!(fast.frame_count(), frames / 2);
    }
}
