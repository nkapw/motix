//! GPU post-processing resources integrated with Vello 0.12 and wgpu 30:
//! - Lazily initialized only when a frame contains active `effects`.
//! - Reuses `tex_a` as the horizontal scratch target across all blur chains.
//! - Precomputes normalized Gaussian weights on the CPU per blur pass.
//! - Restricts compute dispatch and composite scissor rects to each layer's bounding box.
//! - Converts Vello's straight-alpha output to premultiplied alpha in the horizontal
//!   blur pass and in `cs_compose` to prevent dark fringing.

use crate::frame::{gaussian_sigma, gaussian_taps, FrameItem, RenderError, MAX_EFFECT_LAYERS};

/// Dynamic uniform slot stride for `BlurParams` (304 bytes aligned to 256 -> 512 bytes).
const BLUR_SLOT_STRIDE: u64 = 512;
/// Byte size of `BlurParams`: `dir_k` (16) + `region` (16) + `weights[17]` (272) = 304 bytes.
const BLUR_PARAMS_BYTES: u64 = 304;

/// Dynamic uniform slot stride for `ComposeParams` (112 bytes aligned to 256 -> 256 bytes).
const COMPOSE_SLOT_STRIDE: u64 = 256;
/// Byte size of `ComposeParams`: 7 × vec4 = 112 bytes.
const COMPOSE_PARAMS_BYTES: u64 = 112;

/// Precomputes normalized Gaussian kernel weights `weights[0..=k]` packed into `[f32; 68]`.
pub(crate) fn gaussian_weights(radius: f32) -> (u32, [f32; 68]) {
    let sigma = gaussian_sigma(radius);
    let k = gaussian_taps(radius);
    let mut w = [0.0f32; 68];
    let inv_2s2 = 1.0 / (2.0 * sigma * sigma);
    w[0] = 1.0;
    let mut total = 1.0f32;
    for (i, slot) in w.iter_mut().enumerate().take(k as usize + 1).skip(1) {
        let val = (-((i * i) as f32) * inv_2s2).exp();
        *slot = val;
        total += 2.0 * val;
    }
    let inv_total = 1.0 / total;
    for item in w.iter_mut().take(k as usize + 1) {
        *item *= inv_total;
    }
    (k, w)
}

/// GPU post-processing pipeline and scratch textures for a fixed `Rgba8Unorm` canvas.
///
/// Texture layout (all `w × h`, `Rgba8Unorm`):
/// - `layer`: Vello render target for a single layer or run (`STORAGE_BINDING | TEXTURE_BINDING`)
/// - `a`: horizontal blur scratch target (shared across glow, primary blur, and shadow)
/// - `b`: vertical glow blur output (premultiplied)
/// - `d`: vertical primary blur output (premultiplied)
/// - `e`: vertical drop shadow mask output (premultiplied)
/// - `f`: composed effect output (premultiplied, composited onto `canvas_tex`)
pub(crate) struct EffectResources {
    pub(crate) layer_view: wgpu::TextureView,
    pub(crate) blur_pipeline: wgpu::ComputePipeline,
    pub(crate) compose_pipeline: wgpu::ComputePipeline,
    /// Composites `tex_f` (premultiplied + additive glow) onto `canvas_tex`.
    pub(crate) composite_effect_pipeline: wgpu::RenderPipeline,
    /// Composites `layer_tex` (straight alpha from Vello) onto `canvas_tex` for `FrameItem::Run`.
    pub(crate) composite_run_pipeline: wgpu::RenderPipeline,
    blur_ubo: wgpu::Buffer,
    compose_ubo: wgpu::Buffer,
    blur_data: Vec<u8>,
    compose_data: Vec<u8>,
    pub(crate) blur_bg_layer_a: wgpu::BindGroup,
    pub(crate) blur_bg_a_b: wgpu::BindGroup,
    pub(crate) blur_bg_a_d: wgpu::BindGroup,
    pub(crate) blur_bg_a_e: wgpu::BindGroup,
    pub(crate) compose_bg: wgpu::BindGroup,
    pub(crate) composite_effect_bg: wgpu::BindGroup,
    pub(crate) composite_layer_bg: wgpu::BindGroup,
}

impl EffectResources {
    pub(crate) fn new(device: &wgpu::Device, w: u32, h: u32) -> Result<Self, RenderError> {
        let size = wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 };
        let create_tex = |label: &'static str, usage: wgpu::TextureUsages| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage,
                view_formats: &[],
            })
        };
        let scratch = wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING;
        let layer_tex = create_tex("motix.effect.layer", scratch);
        let tex_a = create_tex("motix.effect.a", scratch);
        let tex_b = create_tex("motix.effect.b", scratch);
        let tex_d = create_tex("motix.effect.d", scratch);
        let tex_e = create_tex("motix.effect.e", scratch);
        let tex_f = create_tex("motix.effect.f", scratch);
        let view_of = |t: &wgpu::Texture| t.create_view(&Default::default());
        let layer_view = view_of(&layer_tex);
        let va = view_of(&tex_a);
        let vb = view_of(&tex_b);
        let vd = view_of(&tex_d);
        let ve = view_of(&tex_e);
        let vf = view_of(&tex_f);

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("motix-render.effect.shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("effects.wgsl").into()),
        });

        let texture_load = wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: false },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        };
        let storage_write = wgpu::BindingType::StorageTexture {
            access: wgpu::StorageTextureAccess::WriteOnly,
            format: wgpu::TextureFormat::Rgba8Unorm,
            view_dimension: wgpu::TextureViewDimension::D2,
        };

        // --- Blur compute pipeline ---
        let blur_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("motix.effect.bgl.blur"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: texture_load,
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: storage_write,
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: Some(
                            std::num::NonZeroU64::new(BLUR_PARAMS_BYTES).unwrap(),
                        ),
                    },
                    count: None,
                },
            ],
        });
        let blur_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("motix.effect.pl.blur"),
            bind_group_layouts: &[Some(&blur_bgl)],
            immediate_size: 0,
        });
        let blur_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("motix.effect.pipeline.blur"),
            layout: Some(&blur_pl),
            module: &shader,
            entry_point: Some("cs_blur"),
            compilation_options: Default::default(),
            cache: None,
        });

        // --- Compose compute pipeline ---
        let compose_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("motix.effect.bgl.compose"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: texture_load,
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: texture_load,
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: texture_load,
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: texture_load,
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: storage_write,
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: Some(
                            std::num::NonZeroU64::new(COMPOSE_PARAMS_BYTES).unwrap(),
                        ),
                    },
                    count: None,
                },
            ],
        });
        let compose_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("motix.effect.pl.compose"),
            bind_group_layouts: &[Some(&compose_bgl)],
            immediate_size: 0,
        });
        let compose_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("motix.effect.pipeline.compose"),
            layout: Some(&compose_pl),
            module: &shader,
            entry_point: Some("cs_compose"),
            compilation_options: Default::default(),
            cache: None,
        });

        // --- Composite render pipelines (`Rgba8Unorm` canvas_tex) ---
        let composite_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("motix.effect.bgl.composite"),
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
        let composite_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("motix.effect.pl.composite"),
            bind_group_layouts: &[Some(&composite_bgl)],
            immediate_size: 0,
        });
        let create_comp_pipeline = |label: &'static str, blend: wgpu::BlendState| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&composite_pl),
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
                        format: wgpu::TextureFormat::Rgba8Unorm,
                        blend: Some(blend),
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
            })
        };
        let composite_effect_pipeline = create_comp_pipeline(
            "motix.effect.pipeline.composite_effect",
            wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING,
        );
        let composite_run_pipeline = create_comp_pipeline(
            "motix.effect.pipeline.composite_run",
            wgpu::BlendState::ALPHA_BLENDING,
        );

        // --- Dynamic uniform buffers (reused across frames) ---
        let blur_buf_size = BLUR_SLOT_STRIDE * 6 * MAX_EFFECT_LAYERS as u64;
        let compose_buf_size = COMPOSE_SLOT_STRIDE * MAX_EFFECT_LAYERS as u64;
        let blur_ubo = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("motix.effect.blur.ubo"),
            size: blur_buf_size,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let compose_ubo = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("motix.effect.compose.ubo"),
            size: compose_buf_size,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let blur_slot = wgpu::BindingResource::Buffer(wgpu::BufferBinding {
            buffer: &blur_ubo,
            offset: 0,
            size: Some(std::num::NonZeroU64::new(BLUR_PARAMS_BYTES).unwrap()),
        });
        let blur_bg = |label, src: &wgpu::TextureView, dst: &wgpu::TextureView| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(label),
                layout: &blur_bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(src),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(dst),
                    },
                    wgpu::BindGroupEntry { binding: 2, resource: blur_slot.clone() },
                ],
            })
        };
        let blur_bg_layer_a = blur_bg("motix.effect.bg.layer_a", &layer_view, &va);
        let blur_bg_a_b = blur_bg("motix.effect.bg.a_b", &va, &vb);
        let blur_bg_a_d = blur_bg("motix.effect.bg.a_d", &va, &vd);
        let blur_bg_a_e = blur_bg("motix.effect.bg.a_e", &va, &ve);

        let compose_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("motix.effect.bg.compose"),
            layout: &compose_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&layer_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&vd),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&vb),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(&ve),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::TextureView(&vf),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &compose_ubo,
                        offset: 0,
                        size: Some(std::num::NonZeroU64::new(COMPOSE_PARAMS_BYTES).unwrap()),
                    }),
                },
            ],
        });

        let composite_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("motix.effect.composite.sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..Default::default()
        });
        let create_comp_bg = |label, view: &wgpu::TextureView| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(label),
                layout: &composite_bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&composite_sampler),
                    },
                ],
            })
        };
        let composite_effect_bg = create_comp_bg("motix.effect.bg.composite_effect", &vf);
        let composite_layer_bg = create_comp_bg("motix.effect.bg.composite_layer", &layer_view);

        Ok(Self {
            layer_view,
            blur_pipeline,
            compose_pipeline,
            composite_effect_pipeline,
            composite_run_pipeline,
            blur_ubo,
            compose_ubo,
            blur_data: vec![0u8; blur_buf_size as usize],
            compose_data: vec![0u8; compose_buf_size as usize],
            blur_bg_layer_a,
            blur_bg_a_b,
            blur_bg_a_d,
            blur_bg_a_e,
            compose_bg,
            composite_effect_bg,
            composite_layer_bg,
        })
    }

    /// Packs and uploads blur and compose uniforms for all effect items in a frame.
    pub(crate) fn upload_frame_uniforms(
        &mut self,
        queue: &wgpu::Queue,
        items: &[FrameItem],
    ) -> Result<usize, RenderError> {
        let effect_count = items
            .iter()
            .filter(|it| matches!(it, FrameItem::Effect { .. }))
            .count();
        if effect_count > MAX_EFFECT_LAYERS {
            return Err(RenderError(format!(
                "frame has {effect_count} effect layers, exceeding the limit of {MAX_EFFECT_LAYERS}. Reduce layers using `effects`"
            )));
        }

        let write_blur = |data: &mut [u8],
                          idx: usize,
                          dir: [i32; 2],
                          k: u32,
                          premul: i32,
                          region: [u32; 4],
                          w: &[f32; 68]| {
            let o = idx * BLUR_SLOT_STRIDE as usize;
            let dir_k: [i32; 4] = [dir[0], dir[1], k as i32, premul];
            data[o..o + 16].copy_from_slice(bytemuck::cast_slice(&dir_k));
            data[o + 16..o + 32].copy_from_slice(bytemuck::cast_slice(&region));
            data[o + 32..o + 304].copy_from_slice(bytemuck::cast_slice(w));
        };

        let mut slot = 0usize;
        for item in items {
            let FrameItem::Effect { plan, region, .. } = item else {
                continue;
            };
            let mut s = slot * 6;
            if let Some(g) = &plan.glow {
                let (k, w) = gaussian_weights(g.radius);
                // Horizontal pass reads straight-alpha `layer_tex` from Vello -> premul = 1.
                write_blur(&mut self.blur_data, s, [1, 0], k, 1, *region, &w);
                s += 1;
                write_blur(&mut self.blur_data, s, [0, 1], k, 0, *region, &w);
                s += 1;
            }
            if let Some(b) = plan.blur {
                let (k, w) = gaussian_weights(b);
                write_blur(&mut self.blur_data, s, [1, 0], k, 1, *region, &w);
                s += 1;
                write_blur(&mut self.blur_data, s, [0, 1], k, 0, *region, &w);
                s += 1;
            }
            if let Some(sh) = &plan.shadow {
                let (k, w) = gaussian_weights(sh.radius);
                write_blur(&mut self.blur_data, s, [1, 0], k, 1, *region, &w);
                s += 1;
                write_blur(&mut self.blur_data, s, [0, 1], k, 0, *region, &w);
            }

            let o = slot * COMPOSE_SLOT_STRIDE as usize;
            let shadow = plan.shadow.as_ref();
            let glow = plan.glow.as_ref();
            let mb = plan.motion_blur.as_ref();
            let glow_outer = glow
                .and_then(|g| g.color_outer)
                .map(|c| [c[0], c[1], c[2], 1.0])
                .unwrap_or([0.0; 4]);
            let motion_blur = mb
                .map(|m| {
                    let taps = (m.distance.ceil() as u32).clamp(1, 16);
                    let (sin, cos) = m.angle_rad.sin_cos();
                    let step = m.distance / (taps as f32 * 2.0);
                    [cos * step, sin * step, taps as f32, 1.0]
                })
                .unwrap_or([0.0; 4]);
            let floats: [[f32; 4]; 6] = [
                [
                    shadow.map(|s| s.offset[0]).unwrap_or(0.0),
                    shadow.map(|s| s.offset[1]).unwrap_or(0.0),
                    if shadow.is_some() { 1.0 } else { 0.0 },
                    if glow.is_some() { 1.0 } else { 0.0 },
                ],
                shadow
                    .map(|s| [s.color[0], s.color[1], s.color[2], s.alpha])
                    .unwrap_or([0.0; 4]),
                glow.map(|g| [g.color[0], g.color[1], g.color[2], g.intensity])
                    .unwrap_or([0.0; 4]),
                [if plan.blur.is_some() { 1.0 } else { 0.0 }, 0.0, 0.0, 0.0],
                glow_outer,
                motion_blur,
            ];
            self.compose_data[o..o + 96].copy_from_slice(bytemuck::cast_slice(&floats));
            self.compose_data[o + 96..o + 112].copy_from_slice(bytemuck::cast_slice(region));
            slot += 1;
        }

        let blur_len = effect_count * 6 * BLUR_SLOT_STRIDE as usize;
        let compose_len = effect_count * COMPOSE_SLOT_STRIDE as usize;
        if blur_len > 0 {
            queue.write_buffer(&self.blur_ubo, 0, &self.blur_data[..blur_len]);
            queue.write_buffer(&self.compose_ubo, 0, &self.compose_data[..compose_len]);
        }
        Ok(effect_count)
    }

    pub(crate) fn blur_stride(&self) -> u32 {
        BLUR_SLOT_STRIDE as u32
    }

    pub(crate) fn compose_stride(&self) -> u32 {
        COMPOSE_SLOT_STRIDE as u32
    }
}
