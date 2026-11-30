//! Preview realtime: jendela `winit` + permukaan `wgpu` memakai [`SceneRenderer`]
//! terpadu dari `motion-render` — mendukung penuh teks, partikel, dan `effects`,
//! HiDPI/Retina, resize jendela dengan letterboxing rasio aspek, dan 100% safe Rust
//! (tanpa `unsafe` raw handle).

use motion_render::SceneRenderer;
use scene_core::Scene;
use std::sync::Arc;
use winit::application::ApplicationHandler;
use winit::event::{ElementState, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::{Window, WindowId};

/// Galat preview.
#[derive(Debug)]
pub struct PreviewError(pub String);

impl std::fmt::Display for PreviewError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Buka jendela dan putar scene dari `t = 0` dalam loop.
/// Kontrol: `Space` jeda/lanjut, `R` ulang dari awal, `Esc` keluar.
pub fn jalankan(scene: Scene) -> Result<(), PreviewError> {
    let event_loop = EventLoop::new().map_err(|e| PreviewError(format!("{e}")))?;
    let mut app = PreviewApp {
        ctx: None,
        window: None,
        scene,
        waktu: 0.0,
        dijeda: false,
        frame_terakhir: None,
        galat_fatal: None,
    };
    event_loop
        .run_app(&mut app)
        .map_err(|e| PreviewError(format!("{e}")))?;
    if let Some(e) = app.galat_fatal {
        return Err(PreviewError(e));
    }
    Ok(())
}

struct PreviewApp {
    ctx: Option<PreviewCtx>,
    window: Option<Arc<Window>>,
    scene: Scene,
    waktu: f64,
    dijeda: bool,
    frame_terakhir: Option<std::time::Instant>,
    galat_fatal: Option<String>,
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
            .with_title("motion preview — Space: jeda | R: ulang | Esc: keluar")
            .with_inner_size(winit::dpi::LogicalSize::new(
                self.scene.width.min(1280),
                self.scene.height.min(720),
            ));
        let window = match el.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                self.galat_fatal = Some(format!("gagal membuat jendela: {e}"));
                el.exit();
                return;
            }
        };
        let ctx = match pollster::block_on(buat_context(window.clone(), &self.scene)) {
            Ok(c) => c,
            Err(e) => {
                self.galat_fatal = Some(e.0);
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
            WindowEvent::Resized(ukuran) => {
                if let Some(ctx) = &mut self.ctx {
                    if ukuran.width > 0 && ukuran.height > 0 {
                        ctx.config.width = ukuran.width;
                        ctx.config.height = ukuran.height;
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
                        self.dijeda = !self.dijeda;
                        self.frame_terakhir = None;
                        if let Some(w) = &self.window {
                            w.request_redraw();
                        }
                    }
                    PhysicalKey::Code(KeyCode::KeyR) => {
                        self.waktu = 0.0;
                        self.frame_terakhir = None;
                        if let Some(w) = &self.window {
                            w.request_redraw();
                        }
                    }
                    _ => {}
                }
            }
            WindowEvent::RedrawRequested => {
                if !self.dijeda {
                    let now = std::time::Instant::now();
                    let dt = self
                        .frame_terakhir
                        .map(|t| now.duration_since(t).as_secs_f64())
                        .unwrap_or(0.0);
                    self.frame_terakhir = Some(now);
                    self.waktu = (self.waktu + dt) % self.scene.duration;
                }
                if let Some(ctx) = &mut self.ctx {
                    if let Err(e) = gambar_frame(ctx, &self.scene, self.waktu) {
                        self.galat_fatal = Some(format!("render preview: {e}"));
                        el.exit();
                        return;
                    }
                }
                if self.dijeda {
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

async fn buat_context(window: Arc<Window>, scene: &Scene) -> Result<PreviewCtx, PreviewError> {
    let instance = wgpu::Instance::default();
    // 100% safe Rust: `Arc<Window>` memenuhi `'static` untuk `Surface<'static>`.
    let surface = instance
        .create_surface(window.clone())
        .map_err(|e| PreviewError(format!("gagal membuat surface: {e}")))?;

    let adapter = wgpu::util::initialize_adapter_from_env_or_default(&instance, Some(&surface))
        .await
        .map_err(|e| PreviewError(format!("tidak ada adapter GPU untuk preview: {e}")))?;

    let (device, queue) = adapter
        .request_device(&wgpu::DeviceDescriptor {
            label: Some("motion-preview.device"),
            required_features: wgpu::Features::empty(),
            required_limits: adapter.limits(),
            ..Default::default()
        })
        .await
        .map_err(|e| PreviewError(format!("gagal membuat device: {e}")))?;

    let caps = surface.get_capabilities(&adapter);
    // Pilih format non-sRGB (Rgba8Unorm / Bgra8Unorm) agar gamma identik dengan
    // jalur offscreen (`Rgba8Unorm`), bukan `*Srgb`.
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

    let ukuran = window.inner_size();
    let config = wgpu::SurfaceConfiguration {
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        format,
        color_space: wgpu::SurfaceColorSpace::Auto,
        width: ukuran.width.max(1),
        height: ukuran.height.max(1),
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

/// Hitung kotak viewport ber-letterbox yang menjaga rasio aspek scene di dalam
/// ukuran surface fisik (termasuk HiDPI/Retina dan saat jendela di-resize).
fn hitung_viewport(surface_w: u32, surface_h: u32, scene_w: u32, scene_h: u32) -> [f32; 4] {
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

fn gambar_frame(ctx: &mut PreviewCtx, scene: &Scene, t: f64) -> Result<(), String> {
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
    let vp = hitung_viewport(ctx.config.width, ctx.config.height, scene.width, scene.height);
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
    fn viewport_retina_dan_letterbox_menjaga_rasio_aspek() {
        // Retina 2x: 2560x1440 untuk scene 1280x720 → isi penuh tanpa offset.
        let vp_retina = hitung_viewport(2560, 1440, 1280, 720);
        assert_eq!(vp_retina, [0.0, 0.0, 2560.0, 1440.0]);

        // Jendela lebih tinggi (1280x1000) → letterbox atas-bawah.
        let vp_tall = hitung_viewport(1280, 1000, 1280, 720);
        assert!((vp_tall[0]).abs() < 1e-3);
        assert!((vp_tall[1] - 140.0).abs() < 1e-3);
        assert!((vp_tall[2] - 1280.0).abs() < 1e-3);
        assert!((vp_tall[3] - 720.0).abs() < 1e-3);
    }
}
