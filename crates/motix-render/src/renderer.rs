//! Core GPU renderer ([`SceneRenderer`]) built on **Vello 0.12**, **wgpu 30**,
//! and custom post-processing compute shaders (`effects.wgsl`), shared by both
//! offscreen rendering and the interactive preview window.

use crate::effects::EffectResources;
use crate::frame::{
    build_frame_with_assets, encode_layer_draw, to_peniko_color, AssetCache, FrameItem,
    RenderError,
};
use crate::hud::encode_hud_pill;
use motix_text::TextEngine;
use peniko::kurbo::Rect;
use scene_core::Scene;
use std::num::NonZeroUsize;
use vello::{AaConfig, AaSupport, RenderParams, Renderer, RendererOptions};

/// Unified GPU renderer that renders a [`Scene`] into an internal `Rgba8Unorm`
/// canvas via Vello and optional effect compute passes, supporting both CPU
/// readback and letterboxed presentation to a window surface.
pub struct SceneRenderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    vello: Renderer,
    vello_scene: vello::Scene,
    canvas: [u32; 2],
    canvas_tex: wgpu::Texture,
    canvas_view: wgpu::TextureView,
    surface_format: Option<wgpu::TextureFormat>,
    blit_pipeline: Option<wgpu::RenderPipeline>,
    blit_bg: Option<wgpu::BindGroup>,
    text_engine: TextEngine,
    assets: AssetCache,
    /// Lazily initialized on the first frame containing active effects.
    effects: Option<EffectResources>,
}

impl SceneRenderer {
    /// Creates a renderer on an existing `(device, queue)` for a fixed logical
    /// canvas of `canvas_w × canvas_h` pixels.
    ///
    /// When `surface_format` is `Some(fmt)` (preview mode), also builds a blit
    /// pipeline from the internal `Rgba8Unorm` canvas to `fmt`.
    pub fn new(
        device: wgpu::Device,
        queue: wgpu::Queue,
        surface_format: Option<wgpu::TextureFormat>,
        canvas_w: u32,
        canvas_h: u32,
    ) -> Result<Self, RenderError> {
        let vello = Renderer::new(
            &device,
            RendererOptions {
                use_cpu: false,
                antialiasing_support: AaSupport::area_only(),
                #[cfg(target_os = "macos")]
                num_init_threads: NonZeroUsize::new(1),
                #[cfg(not(target_os = "macos"))]
                num_init_threads: None,
                pipeline_cache: None,
            },
        )
        .map_err(|e| RenderError(format!("failed to initialize Vello renderer: {e}")))?;

        let canvas_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("motix-render.canvas"),
            size: wgpu::Extent3d { width: canvas_w, height: canvas_h, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::STORAGE_BINDING
                | wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let canvas_view = canvas_tex.create_view(&Default::default());

        let (blit_pipeline, blit_bg) = match surface_format {
            Some(fmt) => {
                let (p, bg) = create_blit_pipeline(&device, fmt, &canvas_view);
                (Some(p), Some(bg))
            }
            None => (None, None),
        };

        Ok(Self {
            device,
            queue,
            vello,
            vello_scene: vello::Scene::new(),
            canvas: [canvas_w, canvas_h],
            canvas_tex,
            canvas_view,
            surface_format,
            blit_pipeline,
            blit_bg,
            text_engine: TextEngine::new(),
            assets: AssetCache::new(),
            effects: None,
        })
    }

    pub fn device(&self) -> &wgpu::Device {
        &self.device
    }

    pub fn queue(&self) -> &wgpu::Queue {
        &self.queue
    }

    pub fn canvas(&self) -> [u32; 2] {
        self.canvas
    }

    /// Returns the internal `Rgba8Unorm` canvas texture view for zero-copy UI embedding (e.g. `egui-wgpu`).
    pub fn canvas_view(&self) -> &wgpu::TextureView {
        &self.canvas_view
    }

    /// Clears cached media assets (images, SVGs, Lotties, videos, audio) — e.g. on hot-reload.
    pub fn clear_asset_cache(&mut self) {
        self.assets = AssetCache::new();
    }

    /// Reallocates internal canvas and effect textures if the logical scene dimensions change.
    pub fn resize_canvas(&mut self, canvas_w: u32, canvas_h: u32) -> Result<(), RenderError> {
        if self.canvas == [canvas_w, canvas_h] {
            return Ok(());
        }
        let canvas_tex = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("motix-render.canvas"),
            size: wgpu::Extent3d {
                width: canvas_w,
                height: canvas_h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::STORAGE_BINDING
                | wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let canvas_view = canvas_tex.create_view(&Default::default());
        let (blit_pipeline, blit_bg) = match self.surface_format {
            Some(fmt) => {
                let (p, bg) = create_blit_pipeline(&self.device, fmt, &canvas_view);
                (Some(p), Some(bg))
            }
            None => (None, None),
        };
        self.canvas = [canvas_w, canvas_h];
        self.canvas_tex = canvas_tex;
        self.canvas_view = canvas_view;
        self.blit_pipeline = blit_pipeline;
        self.blit_bg = blit_bg;
        // Drop lazily allocated effect textures so they recreate at the new size on demand.
        self.effects = None;
        Ok(())
    }

    pub(crate) fn canvas_texture(&self) -> &wgpu::Texture {
        &self.canvas_tex
    }

    /// Renders a single frame at timestamp `t` into the internal `Rgba8Unorm` canvas.
    pub fn render_to_canvas(&mut self, scene: &Scene, t: f64) -> Result<[f32; 4], RenderError> {
        self.render_to_canvas_with_hud(scene, t, None)
    }

    /// Renders a single frame at timestamp `t` with an optional vector HUD text overlay.
    pub fn render_to_canvas_with_hud(
        &mut self,
        scene: &Scene,
        t: f64,
        hud_text: Option<&str>,
    ) -> Result<[f32; 4], RenderError> {
        let [cw, ch] = self.canvas;
        if scene.width != cw || scene.height != ch {
            return Err(RenderError(format!(
                "scene dimensions ({}x{}) do not match renderer canvas ({cw}x{ch})",
                scene.width, scene.height
            )));
        }

        let built = build_frame_with_assets(scene, t, &mut self.text_engine, &mut self.assets)?;
        let bg = built.background;
        let bg_peniko = to_peniko_color(bg);
        let bg_wgpu = wgpu::Color {
            r: bg[0] as f64,
            g: bg[1] as f64,
            b: bg[2] as f64,
            a: bg[3] as f64,
        };

        let canvas_rect = Rect::new(0.0, 0.0, cw as f64, ch as f64);

        let has_effects = built
            .items
            .iter()
            .any(|it| matches!(it, FrameItem::Effect { .. }));

        if !has_effects {
            // Fast path: single Vello render pass directly into `canvas_view`.
            self.vello_scene.reset();
            for item in &built.items {
                if let FrameItem::Run { layers } = item {
                    for l in layers {
                        encode_layer_draw(&mut self.vello_scene, l, canvas_rect);
                    }
                }
            }
            if let Some(hud) = hud_text {
                encode_hud_pill(&mut self.vello_scene, hud, cw, ch);
            }
            self.vello
                .render_to_texture(
                    &self.device,
                    &self.queue,
                    &self.vello_scene,
                    &self.canvas_view,
                    &RenderParams {
                        base_color: bg_peniko,
                        width: cw,
                        height: ch,
                        antialiasing_method: AaConfig::Area,
                    },
                )
                .map_err(|e| RenderError(format!("Vello frame render failed: {e}")))?;
            return Ok(bg);
        }

        // Effect path: lazily allocate effect resources on first use.
        if self.effects.is_none() {
            self.effects = Some(EffectResources::new(&self.device, cw, ch)?);
        }
        let effects = self
            .effects
            .as_mut()
            .expect("effect resources were just initialized");
        effects.upload_frame_uniforms(&self.queue, &built.items)?;

        let blur_stride = effects.blur_stride();
        let compose_stride = effects.compose_stride();
        let transparent = peniko::Color::TRANSPARENT;
        let mut first_pass = true;
        let mut effect_slot = 0usize;

        for item in &built.items {
            match item {
                FrameItem::Run { layers } => {
                    self.vello_scene.reset();
                    for l in layers {
                        encode_layer_draw(&mut self.vello_scene, l, canvas_rect);
                    }
                    self.vello
                        .render_to_texture(
                            &self.device,
                            &self.queue,
                            &self.vello_scene,
                            &effects.layer_view,
                            &RenderParams {
                                base_color: transparent,
                                width: cw,
                                height: ch,
                                antialiasing_method: AaConfig::Area,
                            },
                        )
                        .map_err(|e| RenderError(format!("Vello run render failed: {e}")))?;

                    let mut encoder = self.device.create_command_encoder(
                        &wgpu::CommandEncoderDescriptor {
                            label: Some("motix-render.run.composite"),
                        },
                    );
                    {
                        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                            label: Some("motix-render.pass"),
                            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                view: &self.canvas_view,
                                depth_slice: None,
                                resolve_target: None,
                                ops: wgpu::Operations {
                                    load: if first_pass {
                                        wgpu::LoadOp::Clear(bg_wgpu)
                                    } else {
                                        wgpu::LoadOp::Load
                                    },
                                    store: wgpu::StoreOp::Store,
                                },
                            })],
                            depth_stencil_attachment: None,
                            timestamp_writes: None,
                            occlusion_query_set: None,
                            multiview_mask: None,
                        });
                        pass.set_pipeline(&effects.composite_run_pipeline);
                        pass.set_bind_group(0, &effects.composite_layer_bg, &[]);
                        pass.draw(0..3, 0..1);
                    }
                    self.queue.submit(Some(encoder.finish()));
                    first_pass = false;
                }
                FrameItem::Effect { layer, plan, region } => {
                    let [rx0, ry0, rx1, ry1] = *region;
                    let rw = rx1 - rx0;
                    let rh = ry1 - ry0;

                    // 1) Render isolated layer via Vello into transparent `effects.layer_view`.
                    self.vello_scene.reset();
                    encode_layer_draw(&mut self.vello_scene, layer, canvas_rect);
                    self.vello
                        .render_to_texture(
                            &self.device,
                            &self.queue,
                            &self.vello_scene,
                            &effects.layer_view,
                            &RenderParams {
                                base_color: transparent,
                                width: cw,
                                height: ch,
                                antialiasing_method: AaConfig::Area,
                            },
                        )
                        .map_err(|e| {
                            RenderError(format!("Vello effect layer render failed: {e}"))
                        })?;

                    // 2) Run compute blur/compose passes (bounded to region) and composite onto canvas.
                    let mut encoder = self.device.create_command_encoder(
                        &wgpu::CommandEncoderDescriptor {
                            label: Some("motix-render.effect.encoder"),
                        },
                    );
                    {
                        let gx = rw.div_ceil(8);
                        let gy = rh.div_ceil(8);
                        let mut cp = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                            label: Some("motix-render.effect.compute"),
                            timestamp_writes: None,
                        });
                        let mut ofs = (effect_slot as u32) * 6 * blur_stride;
                        cp.set_pipeline(&effects.blur_pipeline);
                        if plan.glow.is_some() {
                            cp.set_bind_group(0, &effects.blur_bg_layer_a, &[ofs]);
                            cp.dispatch_workgroups(gx, gy, 1);
                            ofs += blur_stride;
                            cp.set_bind_group(0, &effects.blur_bg_a_b, &[ofs]);
                            cp.dispatch_workgroups(gx, gy, 1);
                            ofs += blur_stride;
                        }
                        if plan.blur.is_some() {
                            cp.set_bind_group(0, &effects.blur_bg_layer_a, &[ofs]);
                            cp.dispatch_workgroups(gx, gy, 1);
                            ofs += blur_stride;
                            cp.set_bind_group(0, &effects.blur_bg_a_d, &[ofs]);
                            cp.dispatch_workgroups(gx, gy, 1);
                            ofs += blur_stride;
                        }
                        if plan.shadow.is_some() {
                            cp.set_bind_group(0, &effects.blur_bg_layer_a, &[ofs]);
                            cp.dispatch_workgroups(gx, gy, 1);
                            ofs += blur_stride;
                            cp.set_bind_group(0, &effects.blur_bg_a_e, &[ofs]);
                            cp.dispatch_workgroups(gx, gy, 1);
                        }
                        cp.set_pipeline(&effects.compose_pipeline);
                        cp.set_bind_group(
                            0,
                            &effects.compose_bg,
                            &[(effect_slot as u32) * compose_stride],
                        );
                        cp.dispatch_workgroups(gx, gy, 1);
                    }
                    {
                        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                            label: Some("motix-render.pass"),
                            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                view: &self.canvas_view,
                                depth_slice: None,
                                resolve_target: None,
                                ops: wgpu::Operations {
                                    load: if first_pass {
                                        wgpu::LoadOp::Clear(bg_wgpu)
                                    } else {
                                        wgpu::LoadOp::Load
                                    },
                                    store: wgpu::StoreOp::Store,
                                },
                            })],
                            depth_stencil_attachment: None,
                            timestamp_writes: None,
                            occlusion_query_set: None,
                            multiview_mask: None,
                        });
                        pass.set_scissor_rect(rx0, ry0, rw, rh);
                        pass.set_pipeline(&effects.composite_effect_pipeline);
                        pass.set_bind_group(0, &effects.composite_effect_bg, &[]);
                        pass.draw(0..3, 0..1);
                    }
                    self.queue.submit(Some(encoder.finish()));
                    first_pass = false;
                    effect_slot += 1;
                }
            }
        }
        if let Some(hud) = hud_text {
            self.vello_scene.reset();
            encode_hud_pill(&mut self.vello_scene, hud, cw, ch);
            self.vello
                .render_to_texture(
                    &self.device,
                    &self.queue,
                    &self.vello_scene,
                    &effects.layer_view,
                    &RenderParams {
                        base_color: transparent,
                        width: cw,
                        height: ch,
                        antialiasing_method: AaConfig::Area,
                    },
                )
                .map_err(|e| RenderError(format!("Vello HUD render failed: {e}")))?;
            let mut encoder = self.device.create_command_encoder(
                &wgpu::CommandEncoderDescriptor {
                    label: Some("motix-render.hud.composite"),
                },
            );
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("motix-render.hud.pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &self.canvas_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: if first_pass {
                                wgpu::LoadOp::Clear(bg_wgpu)
                            } else {
                                wgpu::LoadOp::Load
                            },
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_pipeline(&effects.composite_run_pipeline);
                pass.set_bind_group(0, &effects.composite_layer_bg, &[]);
                pass.draw(0..3, 0..1);
            }
            self.queue.submit(Some(encoder.finish()));
        }
        Ok(bg)
    }

    /// Renders a frame and blits it onto a preview window surface using a
    /// letterboxed viewport `[x, y, width, height]`.
    pub fn render_to_surface(
        &mut self,
        surface_view: &wgpu::TextureView,
        viewport: [f32; 4],
        scene: &Scene,
        t: f64,
    ) -> Result<(), RenderError> {
        self.render_to_surface_with_hud(surface_view, viewport, scene, t, None)
    }

    /// Renders a frame with an optional HUD timestamp overlay and blits it onto a
    /// preview window surface using a letterboxed viewport `[x, y, width, height]`.
    pub fn render_to_surface_with_hud(
        &mut self,
        surface_view: &wgpu::TextureView,
        viewport: [f32; 4],
        scene: &Scene,
        t: f64,
        hud_text: Option<&str>,
    ) -> Result<(), RenderError> {
        let bg = self.render_to_canvas_with_hud(scene, t, hud_text)?;
        let (Some(pipeline), Some(bg_bind)) = (&self.blit_pipeline, &self.blit_bg) else {
            return Err(RenderError(
                "SceneRenderer was created without a surface_format for preview blitting".into(),
            ));
        };
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("motix-render.blit.encoder"),
            });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("motix-render.blit.pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: surface_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: bg[0] as f64,
                            g: bg[1] as f64,
                            b: bg[2] as f64,
                            a: 1.0,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_viewport(viewport[0], viewport[1], viewport[2], viewport[3], 0.0, 1.0);
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, bg_bind, &[]);
            pass.draw(0..3, 0..1);
        }
        self.queue.submit(Some(encoder.finish()));
        Ok(())
    }
}

fn create_blit_pipeline(
    device: &wgpu::Device,
    surface_format: wgpu::TextureFormat,
    canvas_view: &wgpu::TextureView,
) -> (wgpu::RenderPipeline, wgpu::BindGroup) {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("motix-render.blit.shader"),
        source: wgpu::ShaderSource::Wgsl(include_str!("effects.wgsl").into()),
    });
    let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("motix-render.blit.bgl"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
        ],
    });
    let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("motix-render.blit.pl"),
        bind_group_layouts: &[Some(&bgl)],
        immediate_size: 0,
    });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("motix-render.blit.pipeline"),
        layout: Some(&pl),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_composite"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_composite"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: surface_format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            ..Default::default()
        },
        depth_stencil: None,
        multisample: Default::default(),
        multiview_mask: None,
        cache: None,
    });
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("motix-render.blit.sampler"),
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        mipmap_filter: wgpu::MipmapFilterMode::Nearest,
        ..Default::default()
    });
    let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("motix-render.blit.bg"),
        layout: &bgl,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(canvas_view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(&sampler),
            },
        ],
    });
    (pipeline, bg)
}
