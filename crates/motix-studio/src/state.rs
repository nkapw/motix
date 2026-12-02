//! Studio application state: playback, real audio waveform & sync, hot-reload
//! watcher, inspect diagnostics, MCP review pin queue, storyboard export,
//! recent scenes / file picker, and background video export jobs.

use crate::audio_sync::{AudioPlaybackSync, AudioTimelineData};
use crate::theme::ThemeMode;
use motix_encode::{audio, EncoderMode, Mp4Writer, OutputFormat};
use motix_render::storyboard::{compose_contact_sheet, even_timestamps};
use motix_render::{inspect_frame, FrameInspection, OffscreenRenderer};
use motix_text::TextEngine;
use scene_core::review::{pins_queue_path, PinStatus, ReviewPin, ReviewQueue};
use scene_core::{AudioTrack, Layer, Scene, Shape};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant, SystemTime};

pub const HOT_RELOAD_INTERVAL: Duration = Duration::from_millis(200);
const MAX_RECENT_SCENES: usize = 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ViewMode {
    Preview,
    #[default]
    Inspect,
    Storyboard,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LeftTab {
    #[default]
    Layers,
    Assets,
    Audio,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum InspectorTab {
    #[default]
    Inspect,
    Json,
    Agent,
}

/// Formats a structured, agent-ready MCP revision prompt carrying exact spatial & timing context.
pub fn format_pin_agent_prompt(
    pin: &ReviewPin,
    scene_path: &str,
    inspection: Option<&FrameInspection>,
) -> String {
    let layer_ref = pin.layer_id.as_deref().unwrap_or("<canvas>");
    let mut out = format!(
        "Revise Motix scene `{scene_path}` at t={:.2}s:\n- Target layer: `{layer_ref}`\n- Canvas pin: ({:.1}, {:.1})\n- Feedback: {}",
        pin.t,
        pin.canvas_x,
        pin.canvas_y,
        pin.note.trim()
    );
    if let Some(b) = pin.bounds {
        out.push_str(&format!(
            "\n- Pinned bounds: x0={:.1}, y0={:.1}, w={:.1}, h={:.1}",
            b[0],
            b[1],
            (b[2] - b[0]).max(0.0),
            (b[3] - b[1]).max(0.0)
        ));
    } else if let Some(rep) = inspection {
        if let Some(lb) = rep
            .active_layers
            .iter()
            .find(|l| Some(l.id.as_str()) == pin.layer_id.as_deref())
        {
            out.push_str(&format!(
                "\n- Current bounds: x0={:.1}, y0={:.1}, w={:.1}, h={:.1}",
                lb.bounds[0], lb.bounds[1], lb.width, lb.height
            ));
        }
    }
    if let Some(rep) = inspection {
        if !rep.overlaps.is_empty() {
            out.push_str(&format!("\n- Active overlaps at t={:.2}s:", rep.t));
            for ov in &rep.overlaps {
                out.push_str(&format!(
                    "\n  * `{}` overlaps `{}` (area {:.0}px²)",
                    ov.a, ov.b, ov.area
                ));
            }
        }
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ExportFormatChoice {
    #[default]
    Mp4,
    WebmAlpha,
    ProResAlpha,
    PngFrame,
}

impl ExportFormatChoice {
    pub fn label(self) -> &'static str {
        match self {
            Self::Mp4 => "MP4 (H.264)",
            Self::WebmAlpha => "WebM VP9 (Alpha)",
            Self::ProResAlpha => "ProRes 4444 (.mov)",
            Self::PngFrame => "PNG Frame",
        }
    }

    pub fn subtitle(self) -> &'static str {
        match self {
            Self::Mp4 => "yuv420p · faststart · AAC 192k",
            Self::WebmAlpha => "--transparent · web overlays",
            Self::ProResAlpha => "--transparent · NLE master",
            Self::PngFrame => "single frame at current playhead",
        }
    }

    pub fn default_extension(self) -> &'static str {
        match self {
            Self::Mp4 => "mp4",
            Self::WebmAlpha => "webm",
            Self::ProResAlpha => "mov",
            Self::PngFrame => "png",
        }
    }

    pub fn is_transparent(self) -> bool {
        matches!(self, Self::WebmAlpha | Self::ProResAlpha)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EncoderChoice {
    #[default]
    Auto,
    Hardware,
    Software,
}

impl EncoderChoice {
    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Hardware => "Hardware (hw)",
            Self::Software => "Software (libx264)",
        }
    }

    pub fn cli_flag(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Hardware => "hw",
            Self::Software => "sw",
        }
    }

    pub fn to_mode(self) -> EncoderMode {
        match self {
            Self::Auto => EncoderMode::HardwareWithFallback,
            Self::Hardware => EncoderMode::Hardware,
            Self::Software => EncoderMode::Software,
        }
    }
}

#[derive(Debug)]
pub struct ExportDialogState {
    pub open: bool,
    pub format: ExportFormatChoice,
    pub encoder: EncoderChoice,
    pub start_t: f64,
    pub end_t: f64,
    pub out_path: String,
    pub status_msg: Option<String>,
    pub is_error: bool,
    pub job_rx: Option<Receiver<Result<String, String>>>,
}

impl ExportDialogState {
    pub fn new(scene_path: &str, duration: f64) -> Self {
        let stem = Path::new(scene_path)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("output");
        Self {
            open: false,
            format: ExportFormatChoice::Mp4,
            encoder: EncoderChoice::Auto,
            start_t: 0.0,
            end_t: duration.max(0.1),
            out_path: format!("output/{stem}.mp4"),
            status_msg: None,
            is_error: false,
            job_rx: None,
        }
    }

    pub fn sync_extension(&mut self) {
        let ext = self.format.default_extension();
        let p = PathBuf::from(&self.out_path);
        let updated = p.with_extension(ext);
        self.out_path = updated.to_string_lossy().to_string();
    }

    pub fn build_cli_command(&self, scene_path: &str, current_t: f64, duration: f64) -> String {
        match self.format {
            ExportFormatChoice::PngFrame => {
                format!("motix frame {scene_path} {current_t:.2} {}", self.out_path)
            }
            _ => {
                let mut cmd = format!(
                    "motix render {scene_path} {} --encoder {}",
                    self.out_path,
                    self.encoder.cli_flag()
                );
                if self.start_t > 0.001 {
                    cmd.push_str(&format!(" --start {:.2}", self.start_t));
                }
                if (duration - self.end_t).abs() > 0.001 && self.end_t < duration {
                    cmd.push_str(&format!(" --end {:.2}", self.end_t));
                }
                if self.format.is_transparent() {
                    cmd.push_str(" --transparent");
                }
                cmd
            }
        }
    }

    pub fn is_running(&self) -> bool {
        self.job_rx.is_some()
    }

    pub fn poll_job(&mut self) {
        if let Some(rx) = &self.job_rx {
            if let Ok(res) = rx.try_recv() {
                match res {
                    Ok(msg) => {
                        self.status_msg = Some(msg);
                        self.is_error = false;
                    }
                    Err(err) => {
                        self.status_msg = Some(err);
                        self.is_error = true;
                    }
                }
                self.job_rx = None;
            }
        }
    }

    pub fn start_export(&mut self, scene: Scene, current_t: f64) {
        if self.is_running() {
            return;
        }
        let format = self.format;
        let encoder = self.encoder;
        let start_t = self.start_t;
        let end_t = self.end_t;
        let out_path = self.out_path.clone();

        let (tx, rx) = mpsc::channel();
        self.job_rx = Some(rx);
        self.status_msg = Some("Rendering...".to_string());
        self.is_error = false;

        std::thread::spawn(move || {
            let res =
                run_export_blocking(scene, format, encoder, start_t, end_t, current_t, &out_path);
            let _ = tx.send(res);
        });
    }
}

/// Background contact-sheet PNG export state for the Storyboard tab.
#[derive(Debug)]
pub struct StoryboardExportState {
    pub out_path: String,
    pub status_msg: Option<String>,
    pub is_error: bool,
    pub job_rx: Option<Receiver<Result<String, String>>>,
}

impl StoryboardExportState {
    pub fn new(scene_path: &str) -> Self {
        let stem = Path::new(scene_path)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("sheet");
        Self {
            out_path: format!("output/{stem}-storyboard.png"),
            status_msg: None,
            is_error: false,
            job_rx: None,
        }
    }

    pub fn is_running(&self) -> bool {
        self.job_rx.is_some()
    }

    pub fn poll_job(&mut self) -> Option<Result<String, String>> {
        let rx = self.job_rx.as_ref()?;
        let res = rx.try_recv().ok()?;
        match &res {
            Ok(msg) => {
                self.status_msg = Some(msg.clone());
                self.is_error = false;
            }
            Err(err) => {
                self.status_msg = Some(err.clone());
                self.is_error = true;
            }
        }
        self.job_rx = None;
        Some(res)
    }

    pub fn start_export(&mut self, scene: Scene, frame_count: usize, cols: u32, thumb_w: u32) {
        if self.is_running() {
            return;
        }
        let out_path = self.out_path.clone();
        let (tx, rx) = mpsc::channel();
        self.job_rx = Some(rx);
        self.status_msg = Some("Exporting contact sheet...".to_string());
        self.is_error = false;

        std::thread::spawn(move || {
            let res = run_storyboard_export_blocking(scene, frame_count, cols, thumb_w, &out_path);
            let _ = tx.send(res);
        });
    }
}

fn run_storyboard_export_blocking(
    scene: Scene,
    frame_count: usize,
    cols: u32,
    thumb_w: u32,
    out_path: &str,
) -> Result<String, String> {
    if let Some(parent) = Path::new(out_path).parent() {
        if !parent.as_os_str().is_empty() {
            let _ = std::fs::create_dir_all(parent);
        }
    }
    let times = even_timestamps(scene.duration.max(0.01), frame_count.clamp(1, 64));
    let cols = cols.clamp(1, times.len() as u32);
    let thumb_w = thumb_w.clamp(64, 1920);

    let mut renderer =
        OffscreenRenderer::new_blocking(scene.width, scene.height).map_err(|e| e.to_string())?;
    let mut frames = Vec::with_capacity(times.len());
    for &t in &times {
        let rgba = renderer
            .render_frame(&scene, t)
            .map_err(|e| format!("t={t:.2}s: {e}"))?;
        frames.push((t, rgba));
    }
    let (grid_w, grid_h, grid_rgba) =
        compose_contact_sheet(&frames, scene.width, scene.height, cols, thumb_w);
    write_png_rgba(out_path, grid_w, grid_h, &grid_rgba)?;
    let rows = (frames.len() as u32).div_ceil(cols);
    Ok(format!(
        "Saved {} frames ({cols}x{rows}, {grid_w}x{grid_h}) -> {out_path}",
        frames.len()
    ))
}

fn run_export_blocking(
    scene: Scene,
    format: ExportFormatChoice,
    encoder: EncoderChoice,
    start_t: f64,
    end_t: f64,
    current_t: f64,
    out_path: &str,
) -> Result<String, String> {
    if let Some(parent) = Path::new(out_path).parent() {
        if !parent.as_os_str().is_empty() {
            let _ = std::fs::create_dir_all(parent);
        }
    }

    if format == ExportFormatChoice::PngFrame {
        let mut renderer = OffscreenRenderer::new_blocking(scene.width, scene.height)
            .map_err(|e| e.to_string())?;
        let rgba = renderer
            .render_frame(&scene, current_t.clamp(0.0, scene.duration))
            .map_err(|e| e.to_string())?;
        write_png_rgba(out_path, scene.width, scene.height, &rgba)?;
        return Ok(format!("Saved frame t={current_t:.2}s -> {out_path}"));
    }

    let s = start_t.clamp(0.0, scene.duration);
    let e = end_t.clamp(s + 1e-3, scene.duration);
    let transparent = format.is_transparent();
    let out_fmt = OutputFormat::from_path(out_path, transparent).map_err(|err| err.to_string())?;
    let mut render_scene = scene;
    if transparent {
        render_scene.background = "#00000000".to_string();
    }

    let sliced = slice_audio(&render_scene.audio, s, e);
    let audio_wav = if sliced.is_empty() {
        None
    } else {
        let mixed = audio::mix_audio_tracks(&sliced, e - s).map_err(|err| err.to_string())?;
        let wav_path =
            std::env::temp_dir().join(format!("motix-studio-audio-{}.wav", std::process::id()));
        audio::write_wav_i16(&wav_path.to_string_lossy(), &mixed)
            .map_err(|err| err.to_string())?;
        Some(wav_path)
    };

    let mut renderer = OffscreenRenderer::new_blocking(render_scene.width, render_scene.height)
        .map_err(|err| err.to_string())?;
    let mut writer = Mp4Writer::create_with_format(
        out_path,
        render_scene.width,
        render_scene.height,
        render_scene.fps,
        encoder.to_mode(),
        out_fmt,
        audio_wav,
    )
    .map_err(|err| err.to_string())?;

    let codec = writer.codec().to_string();
    let total = render_scene.frame_count();
    let sf = ((s * render_scene.fps as f64).floor() as u32).min(total.saturating_sub(1));
    let ef = ((e * render_scene.fps as f64).floor() as u32)
        .max(sf + 1)
        .min(total);
    for frame in sf..ef {
        let t = render_scene.time_of_frame(frame);
        let rgba = renderer
            .render_frame(&render_scene, t)
            .map_err(|err| format!("frame {frame}: {err}"))?;
        writer
            .push_frame_owned(rgba)
            .map_err(|err| format!("encode frame {frame}: {err}"))?;
    }
    writer.finish().map_err(|err| err.to_string())?;
    Ok(format!("Done: {} frames ({codec}) -> {out_path}", ef - sf))
}

fn slice_audio(tracks: &[AudioTrack], start_t: f64, end_t: f64) -> Vec<AudioTrack> {
    let range_dur = (end_t - start_t).max(0.0);
    let mut out = Vec::new();
    for clip in tracks {
        let cs = clip.start;
        let ce = clip.duration.map_or(f64::INFINITY, |d| cs + d);
        if ce <= start_t || cs >= end_t {
            continue;
        }
        let mut c = clip.clone();
        if cs < start_t {
            let cut = start_t - cs;
            c.start = 0.0;
            c.trim_start += cut;
            if let Some(d) = c.duration {
                c.duration = Some((d - cut).min(range_dur));
            }
        } else {
            c.start = cs - start_t;
        }
        out.push(c);
    }
    out
}

fn write_png_rgba(path: &str, w: u32, h: u32, rgba: &[u8]) -> Result<(), String> {
    let file = std::fs::File::create(path).map_err(|e| format!("create '{path}': {e}"))?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header().map_err(|e| format!("png header: {e}"))?;
    writer
        .write_image_data(rgba)
        .map_err(|e| format!("png write: {e}"))?;
    Ok(())
}

/// Lightweight file modification watcher using `(mtime, len)`.
#[derive(Debug, Clone)]
pub struct FileWatcher {
    path: PathBuf,
    last_sig: Option<(Option<SystemTime>, u64)>,
    last_check: Instant,
}

impl FileWatcher {
    pub fn new(path: impl AsRef<Path>) -> Self {
        let p = path.as_ref().to_path_buf();
        let sig = read_file_sig(&p);
        Self {
            path: p,
            last_sig: sig,
            last_check: Instant::now(),
        }
    }

    pub fn refresh_sig(&mut self) {
        self.last_sig = read_file_sig(&self.path);
        self.last_check = Instant::now();
    }

    pub fn poll_changed(&mut self, now: Instant, interval: Duration) -> bool {
        if now.duration_since(self.last_check) < interval {
            return false;
        }
        self.last_check = now;
        let current = read_file_sig(&self.path);
        if current.is_some() && current != self.last_sig {
            self.last_sig = current;
            true
        } else {
            false
        }
    }
}

fn read_file_sig(path: &Path) -> Option<(Option<SystemTime>, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok(), meta.len()))
}

fn recent_scenes_store_path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))?;
    Some(PathBuf::from(home).join(".motix-studio-recent.json"))
}

fn load_recent_scenes() -> Vec<String> {
    let Some(p) = recent_scenes_store_path() else {
        return Vec::new();
    };
    let Ok(raw) = std::fs::read_to_string(p) else {
        return Vec::new();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

fn save_recent_scenes(list: &[String]) {
    let Some(p) = recent_scenes_store_path() else {
        return;
    };
    if let Ok(json) = serde_json::to_string_pretty(list) {
        let _ = std::fs::write(p, json);
    }
}

fn push_recent_scene(list: &mut Vec<String>, path: &str) {
    list.retain(|item| item != path);
    list.insert(0, path.to_string());
    list.truncate(MAX_RECENT_SCENES);
}

fn discover_nearby_scenes(scene_path: &str) -> Vec<String> {
    let parent = Path::new(scene_path)
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let Ok(entries) = std::fs::read_dir(parent) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_file() {
            let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
            if name.ends_with(".json") && !name.ends_with(".motix-pins.json") {
                found.push(p.to_string_lossy().into_owned());
            }
        }
    }
    found.sort();
    found
}

/// Launches the OS native file picker for `.json` scenes without any C bindings.
pub fn pick_scene_file_native() -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        let out = Command::new("osascript")
            .args([
                "-e",
                r#"POSIX path of (choose file with prompt "Open Motix Scene (.json)" of type {"public.json", "json"})"#,
            ])
            .output()
            .ok()?;
        if out.status.success() {
            let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !s.is_empty() {
                return Some(s);
            }
        }
        None
    }

    #[cfg(target_os = "linux")]
    {
        let out = Command::new("zenity")
            .args([
                "--file-selection",
                "--title=Open Motix Scene (.json)",
                "--file-filter=JSON files (*.json) | *.json",
            ])
            .output()
            .ok()?;
        if out.status.success() {
            let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !s.is_empty() {
                return Some(s);
            }
        }
        None
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        None
    }
}

/// A single cached frame card for the Storyboard view.
pub struct StoryboardEntry {
    pub t: f64,
    pub frame_idx: u32,
    pub texture: egui::TextureHandle,
    pub active_count: usize,
    pub overlap_count: usize,
}

/// Central mutable state for Motix Studio.
pub struct StudioState {
    pub scene: Scene,
    pub scene_path: String,
    pub watcher: FileWatcher,
    pub reload_error: Option<String>,
    pub scene_revision: u64,

    pub theme: ThemeMode,
    pub view_mode: ViewMode,
    pub left_tab: LeftTab,
    pub inspector_tab: InspectorTab,

    pub time: f64,
    pub paused: bool,
    pub looping: bool,
    pub speed: f64,
    pub last_tick: Option<Instant>,
    pub last_render_ms: f32,

    pub audio_data: AudioTimelineData,
    pub audio_sync: AudioPlaybackSync,

    pub show_bounds: bool,
    pub show_safe_area: bool,
    pub pin_mode: bool,
    pub layer_filter: String,
    pub selected_layer_id: Option<String>,
    pub cursor_canvas_xy: Option<[f32; 2]>,

    pub inspection: Option<FrameInspection>,
    pub inspection_t: f64,
    pub text_engine: TextEngine,

    pub pins: Vec<ReviewPin>,
    pub pins_watcher: FileWatcher,
    pub active_pin_id: Option<usize>,
    pub quick_prompt: String,
    pub toast: Option<(String, Instant)>,

    pub export: ExportDialogState,
    pub storyboard: Vec<StoryboardEntry>,
    pub storyboard_dirty: bool,
    pub storyboard_frames: usize,
    pub storyboard_cols: u32,
    pub storyboard_thumb_w: u32,
    pub storyboard_export: StoryboardExportState,

    pub scene_picker_open: bool,
    pub scene_picker_path: String,
    pub scene_picker_error: Option<String>,
    pub recent_scenes: Vec<String>,
    pub nearby_scenes: Vec<String>,
    pub pending_scene_switch: Option<String>,
}

impl StudioState {
    pub fn new(scene: Scene, scene_path: String) -> Self {
        let first_layer = scene.layers.first().map(|l| l.id.clone());
        let duration = scene.duration;
        let watcher = FileWatcher::new(&scene_path);
        let export = ExportDialogState::new(&scene_path, duration);
        let storyboard_export = StoryboardExportState::new(&scene_path);
        let audio_data = AudioTimelineData::build_from_scene(&scene.audio, duration);

        let pins_path = pins_queue_path(&scene_path);
        let pins = scene_json::load_review_queue(&scene_path)
            .map(|q| q.pins)
            .unwrap_or_default();
        let pins_watcher = FileWatcher::new(&pins_path);

        let mut recent_scenes = load_recent_scenes();
        push_recent_scene(&mut recent_scenes, &scene_path);
        save_recent_scenes(&recent_scenes);
        let nearby_scenes = discover_nearby_scenes(&scene_path);

        let mut s = Self {
            scene,
            scene_picker_path: scene_path.clone(),
            scene_path,
            watcher,
            reload_error: None,
            scene_revision: 1,
            theme: ThemeMode::Dark,
            view_mode: ViewMode::Inspect,
            left_tab: LeftTab::Layers,
            inspector_tab: InspectorTab::Inspect,
            time: 0.0,
            paused: true,
            looping: true,
            speed: 1.0,
            last_tick: None,
            last_render_ms: 0.0,
            audio_data,
            audio_sync: AudioPlaybackSync::default(),
            show_bounds: true,
            show_safe_area: false,
            pin_mode: false,
            layer_filter: String::new(),
            selected_layer_id: first_layer,
            cursor_canvas_xy: None,
            inspection: None,
            inspection_t: -1.0,
            text_engine: TextEngine::new(),
            pins,
            pins_watcher,
            active_pin_id: None,
            quick_prompt: String::new(),
            toast: None,
            export,
            storyboard: Vec::new(),
            storyboard_dirty: true,
            storyboard_frames: 6,
            storyboard_cols: 3,
            storyboard_thumb_w: 480,
            storyboard_export,
            scene_picker_open: false,
            scene_picker_error: None,
            recent_scenes,
            nearby_scenes,
            pending_scene_switch: None,
        };
        s.refresh_inspection();
        s
    }

    pub fn set_toast(&mut self, msg: impl Into<String>) {
        self.toast = Some((msg.into(), Instant::now()));
    }

    pub fn active_toast(&self) -> Option<&str> {
        let (msg, at) = self.toast.as_ref()?;
        if at.elapsed() < Duration::from_secs(3) {
            Some(msg.as_str())
        } else {
            None
        }
    }

    pub fn has_audio(&self) -> bool {
        self.audio_data.mixed.is_some()
    }

    pub fn open_pin_count(&self) -> usize {
        self.pins
            .iter()
            .filter(|p| p.status == PinStatus::Open)
            .count()
    }

    pub fn toggle_playback(&mut self) {
        self.paused = !self.paused;
        self.last_tick = None;
        if self.paused {
            self.audio_sync.stop();
        } else if let Some(buf) = &self.audio_data.mixed {
            self.audio_sync.start_from(buf, self.time, self.speed);
        }
    }

    pub fn pause(&mut self) {
        self.paused = true;
        self.last_tick = None;
        self.audio_sync.stop();
    }

    pub fn set_speed(&mut self, speed: f64) {
        self.speed = speed;
        if !self.paused {
            if let Some(buf) = &self.audio_data.mixed {
                self.audio_sync.start_from(buf, self.time, self.speed);
            }
        }
    }

    pub fn toggle_mute(&mut self) {
        self.audio_sync.muted = !self.audio_sync.muted;
        if self.audio_sync.muted {
            self.audio_sync.stop();
        } else if !self.paused {
            if let Some(buf) = &self.audio_data.mixed {
                self.audio_sync.start_from(buf, self.time, self.speed);
            }
        }
    }

    pub fn step_frames(&mut self, delta: i32) {
        self.pause();
        let fps_f = self.scene.fps.max(1) as f64;
        let total = ((self.scene.duration * fps_f).floor() as i64).max(1);
        let cur = (self.time * fps_f).round() as i64;
        let next = (cur + delta as i64).clamp(0, total - 1);
        self.time = (next as f64 / fps_f).min((self.scene.duration - 1e-6).max(0.0));
        self.refresh_inspection();
    }

    pub fn seek(&mut self, t: f64) {
        self.time = t.clamp(0.0, (self.scene.duration - 1e-6).max(0.0));
        if self.paused {
            self.audio_sync.stop();
        } else if let Some(buf) = &self.audio_data.mixed {
            self.audio_sync.start_from(buf, self.time, self.speed);
        }
        self.refresh_inspection();
    }

    pub fn advance_playback(&mut self) {
        if self.paused {
            self.last_tick = None;
            return;
        }
        let now = Instant::now();
        let dt = self
            .last_tick
            .map(|prev| now.duration_since(prev).as_secs_f64())
            .unwrap_or(0.0);
        self.last_tick = Some(now);
        let next = self.time + dt * self.speed;
        if next >= self.scene.duration {
            if self.looping {
                self.time = next % self.scene.duration.max(1e-3);
                if let Some(buf) = &self.audio_data.mixed {
                    self.audio_sync.start_from(buf, self.time, self.speed);
                }
            } else {
                self.time = (self.scene.duration - 1e-6).max(0.0);
                self.pause();
            }
        } else {
            self.time = next;
        }
        self.refresh_inspection();
    }

    pub fn refresh_inspection(&mut self) {
        if (self.inspection_t - self.time).abs() < 1e-5 && self.inspection.is_some() {
            return;
        }
        self.inspection = inspect_frame(&self.scene, self.time, &mut self.text_engine).ok();
        self.inspection_t = self.time;
    }

    pub fn add_pin(&mut self, canvas_x: f32, canvas_y: f32, layer_id: Option<String>) {
        let next_id = self.pins.iter().map(|p| p.id).max().unwrap_or(0) + 1;
        let bounds = self.inspection.as_ref().and_then(|rep| {
            rep.active_layers
                .iter()
                .find(|l| Some(l.id.as_str()) == layer_id.as_deref())
                .map(|l| l.bounds)
        });
        self.pins.push(ReviewPin {
            id: next_id,
            t: self.time,
            canvas_x,
            canvas_y,
            layer_id,
            bounds,
            note: String::new(),
            status: PinStatus::Open,
            resolution: None,
        });
        self.active_pin_id = Some(next_id);
        self.pin_mode = false;
        self.save_pins_queue();
    }

    pub fn queue_quick_pin(&mut self, layer_id: Option<String>, note: String) {
        let bounds = self.inspection.as_ref().and_then(|rep| {
            rep.active_layers
                .iter()
                .find(|l| Some(l.id.as_str()) == layer_id.as_deref())
                .map(|l| l.bounds)
        });
        let (cx, cy) = bounds
            .map(|b| (0.5 * (b[0] + b[2]), 0.5 * (b[1] + b[3])))
            .unwrap_or((
                self.scene.width as f32 * 0.5,
                self.scene.height as f32 * 0.5,
            ));
        let next_id = self.pins.iter().map(|p| p.id).max().unwrap_or(0) + 1;
        self.pins.push(ReviewPin {
            id: next_id,
            t: self.time,
            canvas_x: cx,
            canvas_y: cy,
            layer_id,
            bounds,
            note,
            status: PinStatus::Open,
            resolution: None,
        });
        self.active_pin_id = Some(next_id);
        self.save_pins_queue();
    }

    /// Persists the current pins list to `<stem>.motix-pins.json` for direct MCP polling.
    pub fn save_pins_queue(&mut self) {
        let queue = ReviewQueue {
            scene_path: self.scene_path.clone(),
            pins: self.pins.clone(),
        };
        if scene_json::save_review_queue(&self.scene_path, &queue).is_ok() {
            self.pins_watcher.refresh_sig();
        }
    }

    /// Polls `<stem>.motix-pins.json` so MCP `pins_resolve` updates appear live in Studio.
    pub fn check_pins_reload(&mut self) -> bool {
        if !self
            .pins_watcher
            .poll_changed(Instant::now(), HOT_RELOAD_INTERVAL)
        {
            return false;
        }
        if let Ok(queue) = scene_json::load_review_queue(&self.scene_path) {
            self.pins = queue.pins;
            self.set_toast("Synced review pins from MCP queue");
            return true;
        }
        false
    }

    pub fn find_layer<'a>(&'a self, id: &str) -> Option<&'a Layer> {
        find_layer_recursive(&self.scene.layers, id)
    }

    pub fn switch_scene(&mut self, new_path: String) -> Result<(), String> {
        let new_scene = scene_json::parse_scene_file(&new_path).map_err(|e| e.message)?;
        self.pause();
        let dur = new_scene.duration;
        self.audio_data = AudioTimelineData::build_from_scene(&new_scene.audio, dur);
        self.selected_layer_id = new_scene.layers.first().map(|l| l.id.clone());
        self.scene = new_scene;
        self.scene_path = new_path.clone();
        self.scene_picker_path = new_path.clone();
        self.scene_picker_error = None;
        self.scene_picker_open = false;
        self.watcher = FileWatcher::new(&new_path);
        self.reload_error = None;
        self.time = 0.0;
        self.scene_revision += 1;
        self.inspection_t = -1.0;
        self.storyboard.clear();
        self.storyboard_dirty = true;
        self.export = ExportDialogState::new(&new_path, dur);
        self.storyboard_export = StoryboardExportState::new(&new_path);

        let pins_path = pins_queue_path(&new_path);
        self.pins = scene_json::load_review_queue(&new_path)
            .map(|q| q.pins)
            .unwrap_or_default();
        self.pins_watcher = FileWatcher::new(&pins_path);
        self.active_pin_id = None;

        push_recent_scene(&mut self.recent_scenes, &new_path);
        save_recent_scenes(&self.recent_scenes);
        self.nearby_scenes = discover_nearby_scenes(&new_path);

        self.refresh_inspection();
        self.set_toast(format!("Opened {new_path}"));
        Ok(())
    }

    pub fn check_hot_reload(&mut self) -> bool {
        if !self.watcher.poll_changed(Instant::now(), HOT_RELOAD_INTERVAL) {
            return false;
        }
        match scene_json::parse_scene_file(&self.scene_path) {
            Ok(new_scene) => {
                let was_playing = !self.paused;
                self.audio_sync.stop();
                let dur = new_scene.duration;
                self.audio_data = AudioTimelineData::build_from_scene(&new_scene.audio, dur);
                self.scene = new_scene;
                if self.time >= self.scene.duration {
                    self.time = 0.0;
                }
                if was_playing {
                    if let Some(buf) = &self.audio_data.mixed {
                        self.audio_sync.start_from(buf, self.time, self.speed);
                    }
                }
                self.export.end_t = self.export.end_t.min(self.scene.duration).max(0.1);
                self.reload_error = None;
                self.scene_revision += 1;
                self.inspection_t = -1.0;
                self.storyboard_dirty = true;
                self.refresh_inspection();
                self.set_toast("Hot-reloaded scene JSON");
                true
            }
            Err(e) => {
                self.reload_error = Some(e.message);
                false
            }
        }
    }
}

pub fn find_layer_recursive<'a>(layers: &'a [Layer], id: &str) -> Option<&'a Layer> {
    for l in layers {
        if l.id == id {
            return Some(l);
        }
        if let Shape::Group { children, .. } = &l.shape {
            if let Some(found) = find_layer_recursive(children, id) {
                return Some(found);
            }
        }
    }
    None
}

pub fn shape_badge(shape: &Shape) -> &'static str {
    match shape {
        Shape::Rect { .. } => "R",
        Shape::Circle { .. } => "C",
        Shape::Path { .. } => "P",
        Shape::Text { .. } => "T",
        Shape::Particle { .. } => "*",
        Shape::Image { .. } => "I",
        Shape::Svg { .. } => "S",
        Shape::Lottie { .. } => "L",
        Shape::Video { .. } => "V",
        Shape::Group { .. } => "G",
    }
}

pub fn shape_type_name(shape: &Shape) -> &'static str {
    match shape {
        Shape::Rect { .. } => "rect",
        Shape::Circle { .. } => "circle",
        Shape::Path { .. } => "path",
        Shape::Text { .. } => "text",
        Shape::Particle { .. } => "particle",
        Shape::Image { .. } => "image",
        Shape::Svg { .. } => "svg",
        Shape::Lottie { .. } => "lottie",
        Shape::Video { .. } => "video",
        Shape::Group { .. } => "group",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_pin_prompt_includes_spatial_and_layer_context() {
        let pin = ReviewPin {
            id: 1,
            t: 1.5,
            canvas_x: 640.0,
            canvas_y: 360.0,
            layer_id: Some("hero_card".to_string()),
            bounds: Some([500.0, 300.0, 780.0, 420.0]),
            note: "Move down 24px".to_string(),
            status: PinStatus::Open,
            resolution: None,
        };
        let prompt = format_pin_agent_prompt(&pin, "examples/phase-4e.json", None);
        assert!(prompt.contains("examples/phase-4e.json"));
        assert!(prompt.contains("t=1.50s"));
        assert!(prompt.contains("hero_card"));
        assert!(prompt.contains("640.0, 360.0"));
        assert!(prompt.contains("w=280.0, h=120.0"));
        assert!(prompt.contains("Move down 24px"));
    }

    #[test]
    fn export_cli_command_reflects_format_and_partial_range() {
        let mut exp = ExportDialogState::new("examples/phase-4e.json", 4.0);
        exp.start_t = 0.5;
        exp.end_t = 3.5;
        let cli = exp.build_cli_command("examples/phase-4e.json", 1.5, 4.0);
        assert!(cli.contains("--encoder auto"));
        assert!(cli.contains("--start 0.50"));
        assert!(cli.contains("--end 3.50"));

        exp.format = ExportFormatChoice::WebmAlpha;
        exp.sync_extension();
        let cli_alpha = exp.build_cli_command("examples/phase-4e.json", 1.5, 4.0);
        assert!(cli_alpha.contains(".webm"));
        assert!(cli_alpha.contains("--transparent"));
    }

    #[test]
    fn recent_scenes_deduplicates_and_caps_list() {
        let mut recent = vec!["a.json".into(), "b.json".into()];
        push_recent_scene(&mut recent, "b.json");
        assert_eq!(recent, vec!["b.json".to_string(), "a.json".to_string()]);
        for i in 0..20 {
            push_recent_scene(&mut recent, &format!("s{i}.json"));
        }
        assert_eq!(recent.len(), MAX_RECENT_SCENES);
        assert_eq!(recent[0], "s19.json");
    }
}
