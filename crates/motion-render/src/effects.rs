//! Sumber daya GPU efek fase 3 (diintegrasikan dengan Vello 0.12 + wgpu 30):
//! - Lazy-initialized: hanya dialokasikan bila scene benar-benar punya `effects`.
//! - Hemat VRAM: memakai ulang `tex_a` sebagai scratch horizontal untuk semua rantai.
//! - Bobot Gaussian diprekomputasi & dinormalisasi sekali di CPU per pass blur.
//! - Dispatch compute & scissor komposit dibatasi ke region bounding-box lapisan.
//! - Menangani konversi straight-alpha keluaran Vello → premultiplied pada pass H
//!   dan pada `cs_compose` untuk mencegah dark fringing.

use crate::frame::{sigma_gaussian, tap_gaussian, FrameItem, RenderError, MAKS_LAPISAN_EFEK};

/// Stride slot uniform dinamis untuk `BlurParams` (304 byte → kelipatan 256 = 512B).
const BLUR_SLOT_STRIDE: u64 = 512;
/// Ukuran struct `BlurParams` dalam byte: dir_k (16) + region (16) + weights[17] (272) = 304B.
const BLUR_PARAMS_BYTES: u64 = 304;

/// Stride slot uniform dinamis untuk `ComposeParams` (80 byte → kelipatan 256 = 256B).
const COMPOSE_SLOT_STRIDE: u64 = 256;
/// Ukuran struct `ComposeParams` dalam byte: 5 × vec4 = 80B.
const COMPOSE_PARAMS_BYTES: u64 = 80;

/// Prekomputasi bobot Gaussian ternormalisasi `weights[0..=k]` (dikemas ke `[f32; 68]`).
pub(crate) fn bobot_gaussian(radius: f32) -> (u32, [f32; 68]) {
    let sigma = sigma_gaussian(radius);
    let k = tap_gaussian(radius);
    let mut w = [0.0f32; 68];
    let inv_2s2 = 1.0 / (2.0 * sigma * sigma);
    w[0] = 1.0;
    let mut total = 1.0f32;
    for i in 1..=k as usize {
        let val = (-((i * i) as f32) * inv_2s2).exp();
        w[i] = val;
        total += 2.0 * val;
    }
    let inv_total = 1.0 / total;
    for item in w.iter_mut().take(k as usize + 1) {
        *item *= inv_total;
    }
    (k, w)
}

/// Sumber daya GPU efek untuk satu kanvas `Rgba8Unorm` berukuran tetap.
///
/// Peta tekstur (semuanya `w × h`, `Rgba8Unorm`):
/// - `layer` : target render Vello untuk satu lapisan / run (STORAGE_BINDING + TEXTURE_BINDING)
/// - `a`     : ping-pong scratch horizontal (dipakai ulang oleh glow, blur utama, shadow)
/// - `b`     : hasil blur glow (vertikal, premultiplied)
/// - `d`     : hasil blur utama (vertikal, premultiplied)
/// - `e`     : hasil mask siluet bayangan (vertikal, premultiplied)
/// - `f`     : hasil komposisi (premultiplied, dikomposit ke `canvas_tex`)
pub(crate) struct EfekResources {
    pub(crate) layer_view: wgpu::TextureView,
    pub(crate) blur_pipeline: wgpu::ComputePipeline,
    pub(crate) compose_pipeline: wgpu::ComputePipeline,
    /// Komposit `tex_f` (premultiplied + additive glow) ke `canvas_tex`.
    pub(crate) composite_efek_pipeline: wgpu::RenderPipeline,
    /// Komposit `layer_tex` (straight alpha dari Vello) ke `canvas_tex` untuk `FrameItem::Run`.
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
    pub(crate) composite_efek_bg: wgpu::BindGroup,
    pub(crate) composite_layer_bg: wgpu::BindGroup,
}

impl EfekResources {
    pub(crate) fn baru(device: &wgpu::Device, w: u32, h: u32) -> Result<Self, RenderError> {
        let ukuran = wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 };
        let buat_tex = |label: &'static str, usage: wgpu::TextureUsages| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: ukuran,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage,
                view_formats: &[],
            })
        };
        // Vello menulis lewat compute shader (`STORAGE_BINDING`), lalu dibaca oleh
        // compute blur/compose atau fragment composite (`TEXTURE_BINDING`).
        let layer_tex = buat_tex(
            "efek.layer",
            wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
        );
        let scratch = wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING;
        let tex_a = buat_tex("efek.a", scratch);
        let tex_b = buat_tex("efek.b", scratch);
        let tex_d = buat_tex("efek.d", scratch);
        let tex_e = buat_tex("efek.e", scratch);
        let tex_f = buat_tex("efek.f", scratch);
        let lihat = |t: &wgpu::Texture| t.create_view(&Default::default());
        let layer_view = lihat(&layer_tex);
        let va = lihat(&tex_a);
        let vb = lihat(&tex_b);
        let vd = lihat(&tex_d);
        let ve = lihat(&tex_e);
        let vf = lihat(&tex_f);

        let modul = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("motion-render.efek.shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("effects.wgsl").into()),
        });

        let tekstur_load = wgpu::BindingType::Texture {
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
            label: Some("efek.bgl.blur"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: tekstur_load,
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
            label: Some("efek.pl.blur"),
            bind_group_layouts: &[Some(&blur_bgl)],
            immediate_size: 0,
        });
        let blur_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("efek.pipeline.blur"),
            layout: Some(&blur_pl),
            module: &modul,
            entry_point: Some("cs_blur"),
            compilation_options: Default::default(),
            cache: None,
        });

        // --- Compose compute pipeline ---
        let compose_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("efek.bgl.compose"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: tekstur_load,
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: tekstur_load,
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: tekstur_load,
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: tekstur_load,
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
            label: Some("efek.pl.compose"),
            bind_group_layouts: &[Some(&compose_bgl)],
            immediate_size: 0,
        });
        let compose_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("efek.pipeline.compose"),
            layout: Some(&compose_pl),
            module: &modul,
            entry_point: Some("cs_compose"),
            compilation_options: Default::default(),
            cache: None,
        });

        // --- Composite render pipelines (`Rgba8Unorm` canvas_tex) ---
        let composite_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("efek.bgl.composite"),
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
            label: Some("efek.pl.composite"),
            bind_group_layouts: &[Some(&composite_bgl)],
            immediate_size: 0,
        });
        let buat_comp_pipeline = |label: &'static str, blend: wgpu::BlendState| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&composite_pl),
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
        let composite_efek_pipeline = buat_comp_pipeline(
            "efek.pipeline.composite_efek",
            wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING,
        );
        let composite_run_pipeline = buat_comp_pipeline(
            "efek.pipeline.composite_run",
            wgpu::BlendState::ALPHA_BLENDING,
        );

        // --- Buffer uniform slot (reused antar frame) ---
        let blur_buf_size = BLUR_SLOT_STRIDE * 6 * MAKS_LAPISAN_EFEK as u64;
        let compose_buf_size = COMPOSE_SLOT_STRIDE * MAKS_LAPISAN_EFEK as u64;
        let blur_ubo = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("efek.blur.ubo"),
            size: blur_buf_size,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let compose_ubo = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("efek.compose.ubo"),
            size: compose_buf_size,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let slot_blur = wgpu::BindingResource::Buffer(wgpu::BufferBinding {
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
                    wgpu::BindGroupEntry { binding: 2, resource: slot_blur.clone() },
                ],
            })
        };
        let blur_bg_layer_a = blur_bg("efek.bg.layer_a", &layer_view, &va);
        let blur_bg_a_b = blur_bg("efek.bg.a_b", &va, &vb);
        let blur_bg_a_d = blur_bg("efek.bg.a_d", &va, &vd);
        let blur_bg_a_e = blur_bg("efek.bg.a_e", &va, &ve);

        let compose_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("efek.bg.compose"),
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
            label: Some("efek.composite.sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..Default::default()
        });
        let buat_comp_bg = |label, view: &wgpu::TextureView| {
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
        let composite_efek_bg = buat_comp_bg("efek.bg.composite_efek", &vf);
        let composite_layer_bg = buat_comp_bg("efek.bg.composite_layer", &layer_view);

        Ok(Self {
            layer_view,
            blur_pipeline,
            compose_pipeline,
            composite_efek_pipeline,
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
            composite_efek_bg,
            composite_layer_bg,
        })
    }

    /// Isi uniform buffer blur + compose untuk seluruh item efek pada satu frame.
    pub(crate) fn unggah_uniform_frame(
        &mut self,
        queue: &wgpu::Queue,
        items: &[FrameItem],
    ) -> Result<usize, RenderError> {
        let jumlah_efek = items
            .iter()
            .filter(|it| matches!(it, FrameItem::Efek { .. }))
            .count();
        if jumlah_efek > MAKS_LAPISAN_EFEK {
            return Err(RenderError(format!(
                "frame punya {jumlah_efek} lapisan ber-efek, melebihi batas {MAKS_LAPISAN_EFEK} per scene. Kurangi jumlah lapisan dengan field effects"
            )));
        }

        let tulis_blur = |data: &mut [u8],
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
            let FrameItem::Efek { rencana, region, .. } = item else {
                continue;
            };
            let mut s = slot * 6;
            if let Some(g) = &rencana.glow {
                let (k, w) = bobot_gaussian(g.radius);
                // Pass H membaca `layer_tex` (straight alpha dari Vello) → premul = 1.
                tulis_blur(&mut self.blur_data, s, [1, 0], k, 1, *region, &w);
                s += 1;
                tulis_blur(&mut self.blur_data, s, [0, 1], k, 0, *region, &w);
                s += 1;
            }
            if let Some(b) = rencana.blur {
                let (k, w) = bobot_gaussian(b);
                tulis_blur(&mut self.blur_data, s, [1, 0], k, 1, *region, &w);
                s += 1;
                tulis_blur(&mut self.blur_data, s, [0, 1], k, 0, *region, &w);
                s += 1;
            }
            if let Some(sh) = &rencana.shadow {
                let (k, w) = bobot_gaussian(sh.radius);
                tulis_blur(&mut self.blur_data, s, [1, 0], k, 1, *region, &w);
                s += 1;
                tulis_blur(&mut self.blur_data, s, [0, 1], k, 0, *region, &w);
            }

            let o = slot * COMPOSE_SLOT_STRIDE as usize;
            let bayangan = rencana.shadow.as_ref();
            let glow = rencana.glow.as_ref();
            let floats: [[f32; 4]; 4] = [
                [
                    bayangan.map(|s| s.offset[0]).unwrap_or(0.0),
                    bayangan.map(|s| s.offset[1]).unwrap_or(0.0),
                    if bayangan.is_some() { 1.0 } else { 0.0 },
                    if glow.is_some() { 1.0 } else { 0.0 },
                ],
                bayangan
                    .map(|s| [s.warna[0], s.warna[1], s.warna[2], s.alpha])
                    .unwrap_or([0.0; 4]),
                glow.map(|g| [g.warna[0], g.warna[1], g.warna[2], g.intensitas])
                    .unwrap_or([0.0; 4]),
                [if rencana.blur.is_some() { 1.0 } else { 0.0 }, 0.0, 0.0, 0.0],
            ];
            self.compose_data[o..o + 64].copy_from_slice(bytemuck::cast_slice(&floats));
            self.compose_data[o + 64..o + 80].copy_from_slice(bytemuck::cast_slice(region));
            slot += 1;
        }

        let blur_len = jumlah_efek * 6 * BLUR_SLOT_STRIDE as usize;
        let compose_len = jumlah_efek * COMPOSE_SLOT_STRIDE as usize;
        if blur_len > 0 {
            queue.write_buffer(&self.blur_ubo, 0, &self.blur_data[..blur_len]);
            queue.write_buffer(&self.compose_ubo, 0, &self.compose_data[..compose_len]);
        }
        Ok(jumlah_efek)
    }

    pub(crate) fn blur_stride(&self) -> u32 {
        BLUR_SLOT_STRIDE as u32
    }

    pub(crate) fn compose_stride(&self) -> u32 {
        COMPOSE_SLOT_STRIDE as u32
    }
}
