//! Native window host loop combining `winit 0.30`, `wgpu 30`, `motix-render::SceneRenderer`,
//! `egui-winit 0.37`, and `egui-wgpu 0.37` with `#![forbid(unsafe_code)]`.

use crate::state::{StoryboardEntry, StudioState, ViewMode, HOT_RELOAD_INTERVAL};
use crate::theme::{apply_theme, install_studio_fonts, ThemeMode};
use crate::ui::draw_studio_ui;
use crate::StudioError;
use motix_render::{inspect_frame, OffscreenRenderer, SceneRenderer};
use scene_core::Scene;
use std::sync::Arc;
use std::time::Instant;
use winit::application::ApplicationHandler;
use winit::event::{ElementState, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{KeyCode, ModifiersState, PhysicalKey};
use winit::window::{Window, WindowId};

pub fn run_studio(scene: Scene, scene_path: String) -> Result<(), StudioError> {
    let event_loop = EventLoop::new().map_err(|e| StudioError(format!("{e}")))?;
    let mut app = StudioApp {
        state: StudioState::new(scene, scene_path),
        applied_theme: None,
        window: None,
        gpu: None,
        egui_state: None,
        egui_ctx: egui::Context::default(),
        modifiers: ModifiersState::empty(),
        fatal_error: None,
    };
    event_loop
        .run_app(&mut app)
        .map_err(|e| StudioError(format!("{e}")))?;
    if let Some(err) = app.fatal_error {
        return Err(StudioError(err));
    }
    Ok(())
}

struct StudioApp {
    state: StudioState,
    applied_theme: Option<ThemeMode>,
    window: Option<Arc<Window>>,
    gpu: Option<GpuContext>,
    egui_state: Option<egui_winit::State>,
    egui_ctx: egui::Context,
    modifiers: ModifiersState,
    fatal_error: Option<String>,
}

struct GpuContext {
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    renderer: SceneRenderer,
    egui_renderer: egui_wgpu::Renderer,
    canvas_tex_id: egui::TextureId,
}

impl StudioApp {
    fn sync_theme(&mut self) {
        if self.applied_theme != Some(self.state.theme) {
            apply_theme(&self.egui_ctx, self.state.theme);
            self.applied_theme = Some(self.state.theme);
        }
    }

    fn sync_gpu_canvas(&mut self) {
        if let Some(gpu) = &mut self.gpu {
            let new_w = self.state.scene.width;
            let new_h = self.state.scene.height;
            let resized = gpu.renderer.canvas() != [new_w, new_h];
            if let Err(e) = gpu.renderer.resize_canvas(new_w, new_h) {
                self.state.reload_error = Some(e.to_string());
                return;
            }
            gpu.renderer.clear_asset_cache();
            if resized {
                gpu.egui_renderer.update_egui_texture_from_wgpu_texture(
                    gpu.renderer.device(),
                    gpu.renderer.canvas_view(),
                    wgpu::FilterMode::Linear,
                    gpu.canvas_tex_id,
                );
            }
        }
        if let Some(w) = &self.window {
            w.set_title(&format!("Motix Studio — {}", self.state.scene_path));
            w.request_redraw();
        }
    }

    fn handle_pending_scene_switch(&mut self) {
        let Some(next_path) = self.state.pending_scene_switch.take() else {
            return;
        };
        match self.state.switch_scene(next_path) {
            Ok(()) => self.sync_gpu_canvas(),
            Err(err) => {
                self.state.scene_picker_error = Some(err);
                self.state.scene_picker_open = true;
            }
        }
    }

    fn handle_hot_reload(&mut self) {
        self.handle_pending_scene_switch();
        if self.state.check_pins_reload() {
            if let Some(w) = &self.window {
                w.request_redraw();
            }
        }
        if !self.state.check_hot_reload() {
            return;
        }
        self.sync_gpu_canvas();
    }

    fn maybe_rebuild_storyboard(&mut self) {
        if self.state.view_mode != ViewMode::Storyboard || !self.state.storyboard_dirty {
            return;
        }
        self.state.storyboard_dirty = false;
        self.state.storyboard.clear();

        let count = self.state.storyboard_frames.clamp(1, 24);
        let dur = self.state.scene.duration.max(0.01);
        let max_t = (dur - 1e-4).max(0.0);
        let Ok(mut off) =
            OffscreenRenderer::new_blocking(self.state.scene.width, self.state.scene.height)
        else {
            return;
        };

        let w = self.state.scene.width as usize;
        let h = self.state.scene.height as usize;
        for i in 0..count {
            let t = if count == 1 {
                0.0
            } else {
                (i as f64 / (count - 1) as f64) * max_t
            };
            let frame_idx = (t * self.state.scene.fps.max(1) as f64).floor() as u32;
            let Ok(rgba) = off.render_frame(&self.state.scene, t) else {
                continue;
            };
            let color_img = egui::ColorImage::from_rgba_unmultiplied([w, h], &rgba);
            let tex = self.egui_ctx.load_texture(
                format!("motix_sb_{}_{count}_{i}", self.state.scene_revision),
                color_img,
                egui::TextureOptions::LINEAR,
            );
            let (active_count, overlap_count) =
                match inspect_frame(&self.state.scene, t, &mut self.state.text_engine) {
                    Ok(rep) => (rep.active_layers.len(), rep.overlaps.len()),
                    Err(_) => (0, 0),
                };
            self.state.storyboard.push(StoryboardEntry {
                t,
                frame_idx,
                texture: tex,
                active_count,
                overlap_count,
            });
        }
    }

    fn render_frame(&mut self) -> Result<(), String> {
        self.sync_theme();
        self.handle_hot_reload();
        self.state.advance_playback();
        self.maybe_rebuild_storyboard();

        let (Some(window), Some(gpu), Some(egui_state)) =
            (&self.window, &mut self.gpu, &mut self.egui_state)
        else {
            return Ok(());
        };

        // Render Motix scene directly into SceneRenderer's internal GPU canvas texture (zero-copy).
        let t0 = Instant::now();
        gpu.renderer
            .render_to_canvas(&self.state.scene, self.state.time)
            .map_err(|e| e.to_string())?;
        self.state.last_render_ms = t0.elapsed().as_secs_f32() * 1000.0;

        let frame = match gpu.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(f)
            | wgpu::CurrentSurfaceTexture::Suboptimal(f) => f,
            wgpu::CurrentSurfaceTexture::Lost | wgpu::CurrentSurfaceTexture::Outdated => {
                gpu.surface.configure(gpu.renderer.device(), &gpu.config);
                return Ok(());
            }
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                return Ok(());
            }
            wgpu::CurrentSurfaceTexture::Validation => {
                return Err("surface validation error".to_string());
            }
        };

        let raw_input = egui_state.take_egui_input(window);
        let canvas_tex_id = gpu.canvas_tex_id;
        let full_output = self.egui_ctx.run_ui(raw_input, |ui| {
            draw_studio_ui(ui, &mut self.state, canvas_tex_id);
        });
        egui_state.handle_platform_output(window, full_output.platform_output);

        let tris = self
            .egui_ctx
            .tessellate(full_output.shapes, full_output.pixels_per_point);
        let screen_desc = egui_wgpu::ScreenDescriptor {
            size_in_pixels: [gpu.config.width, gpu.config.height],
            pixels_per_point: full_output.pixels_per_point,
        };

        let device = gpu.renderer.device();
        let queue = gpu.renderer.queue();

        let mut textures_delta = full_output.textures_delta;
        for (id, deltas) in &textures_delta.set {
            for delta in deltas {
                gpu.egui_renderer
                    .update_texture(device, queue, *id, delta);
            }
        }

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("motix-studio.encoder"),
        });
        let user_cmds = gpu.egui_renderer.update_buffers(
            device,
            queue,
            &mut encoder,
            &tris,
            &screen_desc,
        );

        let surface_view = frame.texture.create_view(&Default::default());
        {
            let rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("motix-studio.render_pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &surface_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            let mut rpass_static = rpass.forget_lifetime();
            gpu.egui_renderer
                .render(&mut rpass_static, &tris, &screen_desc);
        }

        queue.submit(user_cmds.into_iter().chain(std::iter::once(encoder.finish())));
        queue.present(frame);

        for id in &textures_delta.free {
            gpu.egui_renderer.free_texture(id);
        }
        textures_delta.clear();

        Ok(())
    }
}

impl ApplicationHandler for StudioApp {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attrs = Window::default_attributes()
            .with_title(format!("Motix Studio — {}", self.state.scene_path))
            .with_inner_size(winit::dpi::LogicalSize::new(1440.0_f64, 900.0_f64))
            .with_min_inner_size(winit::dpi::LogicalSize::new(960.0_f64, 640.0_f64));
        let window = match el.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                self.fatal_error = Some(format!("failed to create studio window: {e}"));
                el.exit();
                return;
            }
        };

        let gpu = match pollster::block_on(create_gpu_context(window.clone(), &self.state.scene)) {
            Ok(c) => c,
            Err(e) => {
                self.fatal_error = Some(e.0);
                el.exit();
                return;
            }
        };

        let egui_state = egui_winit::State::new(
            self.egui_ctx.clone(),
            egui::ViewportId::ROOT,
            &*window,
            Some(window.scale_factor() as f32),
            None,
            None,
        );
        install_studio_fonts(&self.egui_ctx);
        apply_theme(&self.egui_ctx, self.state.theme);
        self.applied_theme = Some(self.state.theme);

        window.request_redraw();
        self.window = Some(window);
        self.gpu = Some(gpu);
        self.egui_state = Some(egui_state);
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        self.handle_hot_reload();
        if let Some(res) = self.state.storyboard_export.poll_job() {
            match res {
                Ok(msg) => self.state.set_toast(msg),
                Err(err) => self.state.set_toast(format!("Storyboard error: {err}")),
            }
            if let Some(w) = &self.window {
                w.request_redraw();
            }
        }
        let bg_busy =
            self.state.export.is_running() || self.state.storyboard_export.is_running();
        if self.state.paused && !bg_busy {
            el.set_control_flow(ControlFlow::WaitUntil(Instant::now() + HOT_RELOAD_INTERVAL));
        } else {
            el.set_control_flow(ControlFlow::Poll);
            if let Some(w) = &self.window {
                w.request_redraw();
            }
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        if let (Some(w), Some(es)) = (&self.window, &mut self.egui_state) {
            let resp = es.on_window_event(w, &event);
            if resp.repaint {
                w.request_redraw();
            }
        }

        match event {
            WindowEvent::CloseRequested => el.exit(),
            WindowEvent::ModifiersChanged(m) => {
                self.modifiers = m.state();
            }
            WindowEvent::Resized(size) => {
                if let Some(gpu) = &mut self.gpu {
                    if size.width > 0 && size.height > 0 {
                        gpu.config.width = size.width;
                        gpu.config.height = size.height;
                        gpu.surface.configure(gpu.renderer.device(), &gpu.config);
                    }
                }
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
            WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Pressed && !self.egui_ctx.egui_wants_keyboard_input() =>
            {
                let step = if self.modifiers.shift_key() { 10 } else { 1 };
                match event.physical_key {
                    PhysicalKey::Code(KeyCode::Escape) => {
                        if self.state.export.open {
                            self.state.export.open = false;
                        } else if self.state.scene_picker_open {
                            self.state.scene_picker_open = false;
                        } else if self.state.pin_mode {
                            self.state.pin_mode = false;
                        } else {
                            el.exit();
                        }
                    }
                    PhysicalKey::Code(KeyCode::Space) => {
                        self.state.toggle_playback();
                    }
                    PhysicalKey::Code(KeyCode::ArrowLeft) => self.state.step_frames(-step),
                    PhysicalKey::Code(KeyCode::ArrowRight) => self.state.step_frames(step),
                    PhysicalKey::Code(KeyCode::Home) => {
                        self.state.pause();
                        self.state.seek(0.0);
                    }
                    PhysicalKey::Code(KeyCode::End) => {
                        self.state.pause();
                        let dur = self.state.scene.duration;
                        self.state.seek(dur);
                    }
                    PhysicalKey::Code(KeyCode::KeyR) => {
                        self.state.seek(0.0);
                    }
                    PhysicalKey::Code(KeyCode::KeyM) => {
                        self.state.toggle_mute();
                    }
                    _ => {}
                }
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
            WindowEvent::RedrawRequested => {
                if let Err(e) = self.render_frame() {
                    self.fatal_error = Some(format!("studio render failed: {e}"));
                    el.exit();
                }
            }
            _ => {}
        }
    }
}

async fn create_gpu_context(
    window: Arc<Window>,
    scene: &Scene,
) -> Result<GpuContext, StudioError> {
    let instance = wgpu::Instance::default();
    let surface = instance
        .create_surface(window.clone())
        .map_err(|e| StudioError(format!("failed to create surface: {e}")))?;

    let adapter = wgpu::util::initialize_adapter_from_env_or_default(&instance, Some(&surface))
        .await
        .map_err(|e| StudioError(format!("no GPU adapter available for studio: {e}")))?;

    let (device, queue) = adapter
        .request_device(&wgpu::DeviceDescriptor {
            label: Some("motix-studio.device"),
            required_features: wgpu::Features::empty(),
            required_limits: adapter.limits(),
            ..Default::default()
        })
        .await
        .map_err(|e| StudioError(format!("failed to create GPU device: {e}")))?;

    let caps = surface.get_capabilities(&adapter);
    let format = caps
        .formats
        .iter()
        .copied()
        .find(|f| *f == wgpu::TextureFormat::Bgra8UnormSrgb)
        .or_else(|| {
            caps.formats
                .iter()
                .copied()
                .find(|f| *f == wgpu::TextureFormat::Rgba8UnormSrgb)
        })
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

    let renderer = SceneRenderer::new(device, queue, None, scene.width, scene.height)
        .map_err(|e| StudioError(e.to_string()))?;

    let mut egui_renderer = egui_wgpu::Renderer::new(
        renderer.device(),
        format,
        egui_wgpu::RendererOptions::default(),
    );
    let canvas_tex_id = egui_renderer.register_native_texture(
        renderer.device(),
        renderer.canvas_view(),
        wgpu::FilterMode::Linear,
    );

    Ok(GpuContext {
        surface,
        config,
        renderer,
        egui_renderer,
        canvas_tex_id,
    })
}
