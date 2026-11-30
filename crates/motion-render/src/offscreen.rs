//! Renderer offscreen: membungkus [`SceneRenderer`] (Vello 0.12 + wgpu 30)
//! dengan buffer readback ke RAM untuk `motion render` / `motion frame`.

use crate::frame::RenderError;
use crate::renderer::SceneRenderer;
use scene_core::Scene;

/// Renderer offscreen: render ke kanvas internal Vello lalu baca hasilnya ke RAM.
pub struct OffscreenRenderer {
    inner: SceneRenderer,
    readback: wgpu::Buffer,
    bytes_per_row: u32,
}

impl OffscreenRenderer {
    /// Sama seperti [`new`] tetapi memblokir thread (dipakai CLI).
    pub fn new_blocking(canvas_w: u32, canvas_h: u32) -> Result<Self, RenderError> {
        pollster::block_on(Self::new(canvas_w, canvas_h))
    }

    /// Buat renderer offscreen untuk kanvas berukuran tetap.
    pub async fn new(canvas_w: u32, canvas_h: u32) -> Result<Self, RenderError> {
        let instance = wgpu::Instance::default();
        let adapter = wgpu::util::initialize_adapter_from_env_or_default(&instance, None)
            .await
            .map_err(|e| {
                RenderError(format!(
                    "tidak ditemukan adapter GPU (Vulkan/Metal/DX12/GL) pada mesin ini: {e}. \
                     Pastikan driver terpasang, atau jalankan di server dengan GPU"
                ))
            })?;

        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("motion-render.device"),
                required_features: wgpu::Features::empty(),
                required_limits: adapter.limits(),
                ..Default::default()
            })
            .await
            .map_err(|e| RenderError(format!("gagal membuat device GPU: {e}")))?;

        // Readback butuh bytes_per_row kelipatan 256.
        let bytes_per_row = (canvas_w * 4).div_ceil(256) * 256;
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("motion-render.readback"),
            size: (bytes_per_row * canvas_h) as u64,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let inner = SceneRenderer::new(device, queue, None, canvas_w, canvas_h)?;

        Ok(Self { inner, readback, bytes_per_row })
    }

    /// Render satu frame pada detik `t`, hasil RGBA8 (baris atas dulu).
    pub fn render_frame(&mut self, scene: &Scene, t: f64) -> Result<Vec<u8>, RenderError> {
        let [cw, ch] = self.inner.canvas();
        self.inner.render_to_canvas(scene, t)?;

        let mut encoder = self
            .inner
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("motion-render.readback.encoder"),
            });
        encoder.copy_texture_to_buffer(
            self.inner.canvas_texture().as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &self.readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(self.bytes_per_row),
                    rows_per_image: None,
                },
            },
            wgpu::Extent3d { width: cw, height: ch, depth_or_array_layers: 1 },
        );
        self.inner.queue().submit(Some(encoder.finish()));

        let (tx, rx) = std::sync::mpsc::channel();
        let slice = self.readback.slice(..);
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        self.inner
            .device()
            .poll(wgpu::PollType::wait_indefinitely())
            .map_err(|e| RenderError(format!("gagal menunggu GPU: {e}")))?;
        rx.recv()
            .map_err(|_| RenderError("callback map_async hilang".into()))?
            .map_err(|e| RenderError(format!("gagal memetakan buffer baca: {e}")))?;

        let data = slice
            .get_mapped_range()
            .map_err(|e| RenderError(format!("gagal membaca rentang buffer: {e}")))?;
        let row_bytes = (cw * 4) as usize;
        let mut out = Vec::with_capacity(row_bytes * ch as usize);
        if self.bytes_per_row as usize == row_bytes {
            out.extend_from_slice(&data[..row_bytes * ch as usize]);
        } else {
            for row in 0..ch as usize {
                let start = row * self.bytes_per_row as usize;
                out.extend_from_slice(&data[start..start + row_bytes]);
            }
        }
        drop(data);
        self.readback.unmap();
        Ok(out)
    }
}
