//! Core GPU renderer (`SceneRenderer`) berbasis **Vello 0.12** + **wgpu 30** +
//! compute shader efek kustom (`effects.wgsl`), dipakai bersama oleh jalur
//! offscreen (`OffscreenRenderer`) maupun jendela pratinjau (`preview`).

use crate::effects::EfekResources;
use crate::frame::{
    build_frame_with_cache, encode_layer_draw, warna_peniko, FrameItem, ImageCache, RenderError,
};
use motion_text::TextEngine;
use scene_core::Scene;
use std::num::NonZeroUsize;
use vello::{AaConfig, AaSupport, RenderParams, Renderer, RendererOptions};

/// Core renderer terpadu: merender `Scene` ke kanvas internal `Rgba8Unorm`
/// lewat Vello (+ rantai compute `effects`), lalu dapat dibaca balik (offscreen)
/// atau di-blit dengan letterboxing ke permukaan jendela (`preview`).
pub struct SceneRenderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    vello: Renderer,
    vello_scene: vello::Scene,
    canvas: [u32; 2],
    canvas_tex: wgpu::Texture,
    canvas_view: wgpu::TextureView,
    blit_pipeline: Option<wgpu::RenderPipeline>,
    blit_bg: Option<wgpu::BindGroup>,
    teks: TextEngine,
    images: ImageCache,
    /// Lazy-initialized: baru dialokasikan ketika frame pertama memiliki `effects`.
    efek: Option<EfekResources>,
}

impl SceneRenderer {
    /// Bangun renderer inti pada `(device, queue)` yang sudah ada untuk kanvas
    /// logis `canvas_w × canvas_h`.
    ///
    /// Bila `surface_format` diset `Some(fmt)` (mode preview), juga menyiapkan
    /// pipeline blit ringan dari kanvas internal `Rgba8Unorm` ke `fmt`.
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
        .map_err(|e| RenderError(format!("gagal menginisialisasi renderer Vello: {e}")))?;

        let canvas_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("motion-render.canvas"),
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
                let (p, bg) = buat_blit_pipeline(&device, fmt, &canvas_view);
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
            blit_pipeline,
            blit_bg,
            teks: TextEngine::baru(),
            images: ImageCache::baru(),
            efek: None,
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

    pub(crate) fn canvas_texture(&self) -> &wgpu::Texture {
        &self.canvas_tex
    }

    /// Render satu frame pada detik `t` ke kanvas internal `Rgba8Unorm`.
    pub fn render_to_canvas(&mut self, scene: &Scene, t: f64) -> Result<[f32; 4], RenderError> {
        let [cw, ch] = self.canvas;
        if scene.width != cw || scene.height != ch {
            return Err(RenderError(format!(
                "ukuran scene ({}x{}) tidak cocok dengan kanvas renderer ({cw}x{ch})",
                scene.width, scene.height
            )));
        }

        let built = build_frame_with_cache(scene, t, &mut self.teks, &mut self.images)?;
        let bg = built.background;
        let bg_peniko = warna_peniko(bg);
        let bg_wgpu = wgpu::Color {
            r: bg[0] as f64,
            g: bg[1] as f64,
            b: bg[2] as f64,
            a: bg[3] as f64,
        };

        let ada_efek = built
            .items
            .iter()
            .any(|it| matches!(it, FrameItem::Efek { .. }));

        if !ada_efek {
            // Jalur cepat: satu render Vello penuh langsung ke `canvas_view`.
            self.vello_scene.reset();
            for item in &built.items {
                if let FrameItem::Run { layers } = item {
                    for l in layers {
                        encode_layer_draw(&mut self.vello_scene, l);
                    }
                }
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
                .map_err(|e| RenderError(format!("gagal merender frame Vello: {e}")))?;
            return Ok(bg);
        }

        // Jalur efek: lazy-init sumber daya efek pada frame efek pertama.
        if self.efek.is_none() {
            self.efek = Some(EfekResources::baru(&self.device, cw, ch)?);
        }
        let efek = self.efek.as_mut().expect("efek baru saja diinisialisasi");
        efek.unggah_uniform_frame(&self.queue, &built.items)?;

        let blur_stride = efek.blur_stride();
        let compose_stride = efek.compose_stride();
        let transparan = peniko::Color::TRANSPARENT;
        let mut pass_pertama = true;
        let mut slot_efek = 0usize;

        for item in &built.items {
            match item {
                FrameItem::Run { layers } => {
                    self.vello_scene.reset();
                    for l in layers {
                        encode_layer_draw(&mut self.vello_scene, l);
                    }
                    self.vello
                        .render_to_texture(
                            &self.device,
                            &self.queue,
                            &self.vello_scene,
                            &efek.layer_view,
                            &RenderParams {
                                base_color: transparan,
                                width: cw,
                                height: ch,
                                antialiasing_method: AaConfig::Area,
                            },
                        )
                        .map_err(|e| RenderError(format!("gagal merender run Vello: {e}")))?;

                    let mut encoder = self.device.create_command_encoder(
                        &wgpu::CommandEncoderDescriptor {
                            label: Some("motion-render.run.composite"),
                        },
                    );
                    {
                        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                            label: Some("motion-render.pass"),
                            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                view: &self.canvas_view,
                                depth_slice: None,
                                resolve_target: None,
                                ops: wgpu::Operations {
                                    load: if pass_pertama {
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
                        pass.set_pipeline(&efek.composite_run_pipeline);
                        pass.set_bind_group(0, &efek.composite_layer_bg, &[]);
                        pass.draw(0..3, 0..1);
                    }
                    self.queue.submit(Some(encoder.finish()));
                    pass_pertama = false;
                }
                FrameItem::Efek { layer, rencana, region } => {
                    let [rx0, ry0, rx1, ry1] = *region;
                    let rw = rx1 - rx0;
                    let rh = ry1 - ry0;

                    // 1) Render lapisan tunggal via Vello ke `efek.layer_view` (transparan).
                    self.vello_scene.reset();
                    encode_layer_draw(&mut self.vello_scene, layer);
                    self.vello
                        .render_to_texture(
                            &self.device,
                            &self.queue,
                            &self.vello_scene,
                            &efek.layer_view,
                            &RenderParams {
                                base_color: transparan,
                                width: cw,
                                height: ch,
                                antialiasing_method: AaConfig::Area,
                            },
                        )
                        .map_err(|e| RenderError(format!("gagal merender lapisan efek Vello: {e}")))?;

                    // 2) Rantai compute blur + compose (terbatas ke region) → komposit ke kanvas.
                    let mut encoder = self.device.create_command_encoder(
                        &wgpu::CommandEncoderDescriptor {
                            label: Some("motion-render.efek.encoder"),
                        },
                    );
                    {
                        let gx = rw.div_ceil(8);
                        let gy = rh.div_ceil(8);
                        let mut cp = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                            label: Some("motion-render.efek.compute"),
                            timestamp_writes: None,
                        });
                        let mut ofs = (slot_efek as u32) * 6 * blur_stride;
                        cp.set_pipeline(&efek.blur_pipeline);
                        if rencana.glow.is_some() {
                            cp.set_bind_group(0, &efek.blur_bg_layer_a, &[ofs]);
                            cp.dispatch_workgroups(gx, gy, 1);
                            ofs += blur_stride;
                            cp.set_bind_group(0, &efek.blur_bg_a_b, &[ofs]);
                            cp.dispatch_workgroups(gx, gy, 1);
                            ofs += blur_stride;
                        }
                        if rencana.blur.is_some() {
                            cp.set_bind_group(0, &efek.blur_bg_layer_a, &[ofs]);
                            cp.dispatch_workgroups(gx, gy, 1);
                            ofs += blur_stride;
                            cp.set_bind_group(0, &efek.blur_bg_a_d, &[ofs]);
                            cp.dispatch_workgroups(gx, gy, 1);
                            ofs += blur_stride;
                        }
                        if rencana.shadow.is_some() {
                            cp.set_bind_group(0, &efek.blur_bg_layer_a, &[ofs]);
                            cp.dispatch_workgroups(gx, gy, 1);
                            ofs += blur_stride;
                            cp.set_bind_group(0, &efek.blur_bg_a_e, &[ofs]);
                            cp.dispatch_workgroups(gx, gy, 1);
                        }
                        cp.set_pipeline(&efek.compose_pipeline);
                        cp.set_bind_group(0, &efek.compose_bg, &[(slot_efek as u32) * compose_stride]);
                        cp.dispatch_workgroups(gx, gy, 1);
                    }
                    {
                        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                            label: Some("motion-render.pass"),
                            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                view: &self.canvas_view,
                                depth_slice: None,
                                resolve_target: None,
                                ops: wgpu::Operations {
                                    load: if pass_pertama {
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
                        pass.set_pipeline(&efek.composite_efek_pipeline);
                        pass.set_bind_group(0, &efek.composite_efek_bg, &[]);
                        pass.draw(0..3, 0..1);
                    }
                    self.queue.submit(Some(encoder.finish()));
                    pass_pertama = false;
                    slot_efek += 1;
                }
            }
        }
        Ok(bg)
    }

    /// Render satu frame lalu blit ke permukaan jendela pratinjau dengan viewport
    /// ber-letterbox yang menjaga rasio aspek scene.
    pub fn render_to_surface(
        &mut self,
        surface_view: &wgpu::TextureView,
        viewport: [f32; 4],
        scene: &Scene,
        t: f64,
    ) -> Result<(), RenderError> {
        let bg = self.render_to_canvas(scene, t)?;
        let (Some(pipeline), Some(bg_bind)) = (&self.blit_pipeline, &self.blit_bg) else {
            return Err(RenderError(
                "SceneRenderer dibuat tanpa surface_format untuk blit preview".into(),
            ));
        };
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("motion-render.blit.encoder"),
            });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("motion-render.blit.pass"),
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

fn buat_blit_pipeline(
    device: &wgpu::Device,
    surface_format: wgpu::TextureFormat,
    canvas_view: &wgpu::TextureView,
) -> (wgpu::RenderPipeline, wgpu::BindGroup) {
    let modul = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("motion-render.blit.shader"),
        source: wgpu::ShaderSource::Wgsl(include_str!("effects.wgsl").into()),
    });
    let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("motion-render.blit.bgl"),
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
        label: Some("motion-render.blit.pl"),
        bind_group_layouts: &[Some(&bgl)],
        immediate_size: 0,
    });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("motion-render.blit.pipeline"),
        layout: Some(&pl),
        vertex: wgpu::VertexState {
            module: &modul,
            entry_point: Some("vs_composite"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        fragment: Some(wgpu::FragmentState {
            module: &modul,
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
        label: Some("motion-render.blit.sampler"),
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        mipmap_filter: wgpu::MipmapFilterMode::Nearest,
        ..Default::default()
    });
    let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("motion-render.blit.bg"),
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
