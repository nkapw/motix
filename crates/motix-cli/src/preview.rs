//! Realtime preview window powered by `winit`, `wgpu`, and the shared
//! [`SceneRenderer`] from `motix-render`.
//!
//! Features:
//! - Hot-reload on `scene.json` edits (polls file metadata without crashing on syntax errors)
//! - Frame-stepping (`←`/`→` ±1 frame, `Shift+←`/`Shift+→` ±10 frames, `Home`/`End`)
//! - Live timestamp/frame HUD overlay (`H` to toggle)
//! - HiDPI/Retina scaling, aspect-ratio-preserving letterboxing, 100% safe Rust via `Arc<Window>`

use motix_render::SceneRenderer;
use scene_core::Scene;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};
use winit::application::ApplicationHandler;
use winit::event::{ElementState, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{KeyCode, ModifiersState, PhysicalKey};
use winit::window::{Window, WindowId};

/// Polling interval for scene file hot-reload.
const HOT_RELOAD_INTERVAL: Duration = Duration::from_millis(200);

/// Preview window error.
#[derive(Debug)]
pub struct PreviewError(pub String);

impl std::fmt::Display for PreviewError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Lightweight pure-Rust file modification watcher using `(mtime, len)`.
#[derive(Debug, Clone)]
pub(crate) struct FileWatcher {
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

    /// Returns `true` if the watched file changed since the last check (throttled by `interval`).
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

/// Steps `time` by `delta_frames` frames at `fps`, clamped to `[0.0, max_t]`.
pub(crate) fn step_time(time: f64, delta_frames: i32, fps: u32, duration: f64) -> f64 {
    let fps_f = fps.max(1) as f64;
    let total_frames = ((duration * fps_f).floor() as i64).max(1);
    let current_frame = (time * fps_f).round() as i64;
    let next_frame = (current_frame + delta_frames as i64).clamp(0, total_frames - 1);
    (next_frame as f64 / fps_f).min((duration - 1e-6).max(0.0))
}

/// Formats the compact timestamp/frame HUD overlay string.
pub(crate) fn format_hud_label(
    time: f64,
    duration: f64,
    fps: u32,
    paused: bool,
    has_reload_err: bool,
) -> String {
    let total_frames = ((duration * fps.max(1) as f64).floor() as u32).max(1);
    let cur_frame = ((time * fps.max(1) as f64).floor() as u32).min(total_frames - 1);
    let state = if has_reload_err {
        "ERR"
    } else if paused {
        "PAUSED"
    } else {
        "PLAY"
    };
    format!(
        "{time:.2}S / {duration:.2}S | F{cur_frame}/{total_frames} | [{state}]"
    )
}

/// Opens a preview window and loops `scene` from `t = 0`, watching `scene_path` for hot-reload.
///
/// Controls:
/// - `Space`: pause/resume
/// - `←` / `→`: step ±1 frame (`Shift` for ±10 frames)
/// - `Home` / `End`: jump to first / last frame
/// - `R`: restart from `t = 0`
/// - `H`: toggle timestamp HUD overlay
/// - `Esc`: quit
pub fn run(scene: Scene, scene_path: String) -> Result<(), PreviewError> {
    let event_loop = EventLoop::new().map_err(|e| PreviewError(format!("{e}")))?;
    let watcher = FileWatcher::new(&scene_path);
    let mut app = PreviewApp {
        ctx: None,
        window: None,
        scene,
        scene_path,
        watcher,
        reload_error: None,
        show_hud: true,
        modifiers: ModifiersState::empty(),
        time: 0.0,
        paused: false,
        last_frame: None,
        fatal_error: None,
    };
    event_loop
        .run_app(&mut app)
        .map_err(|e| PreviewError(format!("{e}")))?;
    if let Some(e) = app.fatal_error {
        return Err(PreviewError(e));
    }
    Ok(())
}

struct PreviewApp {
    ctx: Option<PreviewCtx>,
    window: Option<Arc<Window>>,
    scene: Scene,
    scene_path: String,
    watcher: FileWatcher,
    reload_error: Option<String>,
    show_hud: bool,
    modifiers: ModifiersState,
    time: f64,
    paused: bool,
    last_frame: Option<Instant>,
    fatal_error: Option<String>,
}

struct PreviewCtx {
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    renderer: SceneRenderer,
}

impl PreviewApp {
    fn update_window_title(&self) {
        let Some(w) = &self.window else {
            return;
        };
        let status = format_hud_label(
            self.time,
            self.scene.duration,
            self.scene.fps,
            self.paused,
            self.reload_error.is_some(),
        );
        let title = format!(
            "motix preview — {status} — Space: play/pause | ←/→: step | H: HUD | R: restart"
        );
        w.set_title(&title);
    }

    fn check_hot_reload(&mut self) {
        if !self.watcher.poll_changed(Instant::now(), HOT_RELOAD_INTERVAL) {
            return;
        }
        match scene_json::parse_scene_file(&self.scene_path) {
            Ok(new_scene) => {
                if let Some(ctx) = &mut self.ctx {
                    if let Err(e) = ctx.renderer.resize_canvas(new_scene.width, new_scene.height) {
                        eprintln!("[hot-reload] resize failed: {e}");
                        self.reload_error = Some(e.to_string());
                        return;
                    }
                    ctx.renderer.clear_asset_cache();
                }
                self.scene = new_scene;
                if self.time >= self.scene.duration {
                    self.time = 0.0;
                }
                self.reload_error = None;
                eprintln!("[hot-reload] reloaded '{}'", self.scene_path);
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
            Err(e) => {
                eprintln!("[hot-reload] keeping previous scene (error: {})", e.message);
                self.reload_error = Some(e.message);
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
        }
    }
}

impl ApplicationHandler for PreviewApp {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attrs = Window::default_attributes()
            .with_title("motix preview — Space: play/pause | ←/→: step | H: HUD | R: restart")
            .with_inner_size(winit::dpi::LogicalSize::new(
                self.scene.width.min(1280),
                self.scene.height.min(720),
            ));
        let window = match el.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                self.fatal_error = Some(format!("failed to create window: {e}"));
                el.exit();
                return;
            }
        };
        let ctx = match pollster::block_on(create_context(window.clone(), &self.scene)) {
            Ok(c) => c,
            Err(e) => {
                self.fatal_error = Some(e.0);
                el.exit();
                return;
            }
        };
        window.request_redraw();
        self.window = Some(window);
        self.ctx = Some(ctx);
        self.update_window_title();
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        self.check_hot_reload();
        if self.paused {
            el.set_control_flow(ControlFlow::WaitUntil(Instant::now() + HOT_RELOAD_INTERVAL));
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => el.exit(),
            WindowEvent::ModifiersChanged(mods) => {
                self.modifiers = mods.state();
            }
            WindowEvent::Resized(size) => {
                if let Some(ctx) = &mut self.ctx {
                    if size.width > 0 && size.height > 0 {
                        ctx.config.width = size.width;
                        ctx.config.height = size.height;
                        ctx.surface.configure(ctx.renderer.device(), &ctx.config);
                    }
                }
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                let step = if self.modifiers.shift_key() { 10 } else { 1 };
                match event.physical_key {
                    PhysicalKey::Code(KeyCode::Escape) => el.exit(),
                    PhysicalKey::Code(KeyCode::Space) => {
                        self.paused = !self.paused;
                        self.last_frame = None;
                        if let Some(w) = &self.window {
                            w.request_redraw();
                        }
                    }
                    PhysicalKey::Code(KeyCode::ArrowLeft) => {
                        self.paused = true;
                        self.last_frame = None;
                        self.time = step_time(self.time, -step, self.scene.fps, self.scene.duration);
                        if let Some(w) = &self.window {
                            w.request_redraw();
                        }
                    }
                    PhysicalKey::Code(KeyCode::ArrowRight) => {
                        self.paused = true;
                        self.last_frame = None;
                        self.time = step_time(self.time, step, self.scene.fps, self.scene.duration);
                        if let Some(w) = &self.window {
                            w.request_redraw();
                        }
                    }
                    PhysicalKey::Code(KeyCode::Home) => {
                        self.paused = true;
                        self.last_frame = None;
                        self.time = 0.0;
                        if let Some(w) = &self.window {
                            w.request_redraw();
                        }
                    }
                    PhysicalKey::Code(KeyCode::End) => {
                        self.paused = true;
                        self.last_frame = None;
                        self.time = step_time(
                            self.scene.duration,
                            0,
                            self.scene.fps,
                            self.scene.duration,
                        );
                        if let Some(w) = &self.window {
                            w.request_redraw();
                        }
                    }
                    PhysicalKey::Code(KeyCode::KeyR) => {
                        self.time = 0.0;
                        self.last_frame = None;
                        if let Some(w) = &self.window {
                            w.request_redraw();
                        }
                    }
                    PhysicalKey::Code(KeyCode::KeyH) => {
                        self.show_hud = !self.show_hud;
                        if let Some(w) = &self.window {
                            w.request_redraw();
                        }
                    }
                    _ => {}
                }
            }
            WindowEvent::RedrawRequested => {
                self.check_hot_reload();
                if !self.paused {
                    let now = Instant::now();
                    let dt = self
                        .last_frame
                        .map(|t| now.duration_since(t).as_secs_f64())
                        .unwrap_or(0.0);
                    self.last_frame = Some(now);
                    self.time = (self.time + dt) % self.scene.duration;
                }
                let hud = if self.show_hud {
                    Some(format_hud_label(
                        self.time,
                        self.scene.duration,
                        self.scene.fps,
                        self.paused,
                        self.reload_error.is_some(),
                    ))
                } else {
                    None
                };
                self.update_window_title();
                if let Some(ctx) = &mut self.ctx {
                    if let Err(e) = draw_frame(ctx, &self.scene, self.time, hud.as_deref()) {
                        self.fatal_error = Some(format!("preview render failed: {e}"));
                        el.exit();
                        return;
                    }
                }
                if self.paused {
                    el.set_control_flow(ControlFlow::WaitUntil(
                        Instant::now() + HOT_RELOAD_INTERVAL,
                    ));
                } else {
                    el.set_control_flow(ControlFlow::Poll);
                    if let Some(window) = &self.window {
                        window.request_redraw();
                    }
                }
            }
            _ => {}
        }
    }
}

async fn create_context(window: Arc<Window>, scene: &Scene) -> Result<PreviewCtx, PreviewError> {
    let instance = wgpu::Instance::default();
    let surface = instance
        .create_surface(window.clone())
        .map_err(|e| PreviewError(format!("failed to create surface: {e}")))?;

    let adapter = wgpu::util::initialize_adapter_from_env_or_default(&instance, Some(&surface))
        .await
        .map_err(|e| PreviewError(format!("no GPU adapter available for preview: {e}")))?;

    let (device, queue) = adapter
        .request_device(&wgpu::DeviceDescriptor {
            label: Some("motix-preview.device"),
            required_features: wgpu::Features::empty(),
            required_limits: adapter.limits(),
            ..Default::default()
        })
        .await
        .map_err(|e| PreviewError(format!("failed to create GPU device: {e}")))?;

    let caps = surface.get_capabilities(&adapter);
    // Prefer a non-sRGB format so gamma matches the offscreen Rgba8Unorm path.
    let format = caps
        .formats
        .iter()
        .copied()
        .find(|f| *f == wgpu::TextureFormat::Rgba8Unorm)
        .or_else(|| {
            caps.formats
                .iter()
                .copied()
                .find(|f| *f == wgpu::TextureFormat::Bgra8Unorm)
        })
        .or_else(|| caps.formats.iter().copied().find(|f| !f.is_srgb()))
        .unwrap_or(caps.formats[0]);

    let size = window.inner_size();
    let config = wgpu::SurfaceConfiguration {
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        format,
        color_space: wgpu::SurfaceColorSpace::Auto,
        width: size.width.max(1),
        height: size.height.max(1),
        present_mode: wgpu::PresentMode::Fifo,
        alpha_mode: caps.alpha_modes[0],
        view_formats: vec![],
        desired_maximum_frame_latency: 2,
    };
    surface.configure(&device, &config);

    let renderer = SceneRenderer::new(device, queue, Some(format), scene.width, scene.height)
        .map_err(|e| PreviewError(e.to_string()))?;

    Ok(PreviewCtx { surface, config, renderer })
}

/// Computes a letterboxed viewport `[x, y, width, height]` that preserves the
/// scene's aspect ratio inside the physical surface dimensions.
fn compute_viewport(surface_w: u32, surface_h: u32, scene_w: u32, scene_h: u32) -> [f32; 4] {
    let sw = surface_w.max(1) as f32;
    let sh = surface_h.max(1) as f32;
    let cw = scene_w.max(1) as f32;
    let ch = scene_h.max(1) as f32;
    let scale = (sw / cw).min(sh / ch);
    let vw = (cw * scale).max(1.0);
    let vh = (ch * scale).max(1.0);
    let vx = ((sw - vw) * 0.5).max(0.0);
    let vy = ((sh - vh) * 0.5).max(0.0);
    [vx, vy, vw, vh]
}

fn draw_frame(
    ctx: &mut PreviewCtx,
    scene: &Scene,
    t: f64,
    hud_text: Option<&str>,
) -> Result<(), String> {
    let frame = match ctx.surface.get_current_texture() {
        wgpu::CurrentSurfaceTexture::Success(f)
        | wgpu::CurrentSurfaceTexture::Suboptimal(f) => f,
        wgpu::CurrentSurfaceTexture::Lost | wgpu::CurrentSurfaceTexture::Outdated => {
            ctx.surface.configure(ctx.renderer.device(), &ctx.config);
            return Ok(());
        }
        wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
            return Ok(());
        }
        wgpu::CurrentSurfaceTexture::Validation => {
            return Err("surface validation error".to_string());
        }
    };

    let view = frame.texture.create_view(&Default::default());
    let vp = compute_viewport(ctx.config.width, ctx.config.height, scene.width, scene.height);
    ctx.renderer
        .render_to_surface_with_hud(&view, vp, scene, t, hud_text)
        .map_err(|e| e.to_string())?;
    ctx.renderer.queue().present(frame);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewport_preserves_aspect_ratio_on_retina_and_letterbox() {
        let vp_retina = compute_viewport(2560, 1440, 1280, 720);
        assert_eq!(vp_retina, [0.0, 0.0, 2560.0, 1440.0]);

        let vp_tall = compute_viewport(1280, 1000, 1280, 720);
        assert!((vp_tall[0]).abs() < 1e-3);
        assert!((vp_tall[1] - 140.0).abs() < 1e-3);
        assert!((vp_tall[2] - 1280.0).abs() < 1e-3);
        assert!((vp_tall[3] - 720.0).abs() < 1e-3);
    }

    #[test]
    fn step_time_advances_and_clamps_by_frame() {
        // 30fps, 2.0s -> 60 frames (0..=59)
        let t1 = step_time(0.0, 1, 30, 2.0);
        assert!((t1 - 1.0 / 30.0).abs() < 1e-6);
        let t0 = step_time(0.0, -5, 30, 2.0);
        assert_eq!(t0, 0.0);
        let tend = step_time(1.9, 100, 30, 2.0);
        assert!((tend - 59.0 / 30.0).abs() < 1e-6);
    }

    #[test]
    fn file_watcher_detects_edits() {
        let p = std::env::temp_dir().join(format!("motix-watch-test-{}.json", std::process::id()));
        std::fs::write(&p, b"{}").unwrap();
        let mut w = FileWatcher::new(&p);
        assert!(!w.poll_changed(Instant::now() + Duration::from_secs(1), Duration::ZERO));
        std::fs::write(&p, b"{\"width\":640}").unwrap();
        assert!(w.poll_changed(Instant::now() + Duration::from_secs(2), Duration::ZERO));
        assert!(!w.poll_changed(Instant::now() + Duration::from_secs(3), Duration::ZERO));
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn hud_label_formats_time_frame_and_state() {
        let s = format_hud_label(1.5, 4.0, 30, true, false);
        assert_eq!(s, "1.50S / 4.00S | F45/120 | [PAUSED]");
        let err = format_hud_label(0.0, 2.0, 30, false, true);
        assert!(err.contains("[ERR]"));
    }
}
