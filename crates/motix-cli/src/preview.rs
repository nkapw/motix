//! Realtime preview window powered by `winit`, `wgpu`, and the shared
//! [`SceneRenderer`] from `motix-render`.
//!
//! Supports text, particles, post-processing effects, HiDPI/Retina scaling,
//! aspect-ratio-preserving letterboxing on resize, and 100% safe Rust via `Arc<Window>`.

use motix_render::SceneRenderer;
use scene_core::Scene;
use std::sync::Arc;
use winit::application::ApplicationHandler;
use winit::event::{ElementState, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::{Window, WindowId};

/// Preview window error.
#[derive(Debug)]
pub struct PreviewError(pub String);

impl std::fmt::Display for PreviewError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Opens a preview window and loops `scene` from `t = 0`.
///
/// Controls: `Space` pause/resume, `R` restart from `t = 0`, `Esc` quit.
pub fn run(scene: Scene) -> Result<(), PreviewError> {
    let event_loop = EventLoop::new().map_err(|e| PreviewError(format!("{e}")))?;
    let mut app = PreviewApp {
        ctx: None,
        window: None,
        scene,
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
    time: f64,
    paused: bool,
    last_frame: Option<std::time::Instant>,
    fatal_error: Option<String>,
}

struct PreviewCtx {
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    renderer: SceneRenderer,
}

impl ApplicationHandler for PreviewApp {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attrs = Window::default_attributes()
            .with_title("motix preview — Space: pause | R: restart | Esc: quit")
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
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => el.exit(),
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
                match event.physical_key {
                    PhysicalKey::Code(KeyCode::Escape) => el.exit(),
                    PhysicalKey::Code(KeyCode::Space) => {
                        self.paused = !self.paused;
                        self.last_frame = None;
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
                    _ => {}
                }
            }
            WindowEvent::RedrawRequested => {
                if !self.paused {
                    let now = std::time::Instant::now();
                    let dt = self
                        .last_frame
                        .map(|t| now.duration_since(t).as_secs_f64())
                        .unwrap_or(0.0);
                    self.last_frame = Some(now);
                    self.time = (self.time + dt) % self.scene.duration;
                }
                if let Some(ctx) = &mut self.ctx {
                    if let Err(e) = draw_frame(ctx, &self.scene, self.time) {
                        self.fatal_error = Some(format!("preview render failed: {e}"));
                        el.exit();
                        return;
                    }
                }
                if self.paused {
                    el.set_control_flow(ControlFlow::Wait);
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

fn draw_frame(ctx: &mut PreviewCtx, scene: &Scene, t: f64) -> Result<(), String> {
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
        .render_to_surface(&view, vp, scene, t)
        .map_err(|e| e.to_string())?;
    ctx.renderer.queue().present(frame);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewport_preserves_aspect_ratio_on_retina_and_letterbox() {
        // 2x Retina: 2560x1440 for 1280x720 scene -> fills surface without offset.
        let vp_retina = compute_viewport(2560, 1440, 1280, 720);
        assert_eq!(vp_retina, [0.0, 0.0, 2560.0, 1440.0]);

        // Taller window (1280x1000) -> top/bottom letterboxing.
        let vp_tall = compute_viewport(1280, 1000, 1280, 720);
        assert!((vp_tall[0]).abs() < 1e-3);
        assert!((vp_tall[1] - 140.0).abs() < 1e-3);
        assert!((vp_tall[2] - 1280.0).abs() < 1e-3);
        assert!((vp_tall[3] - 720.0).abs() < 1e-3);
    }
}
