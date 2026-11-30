//! Offscreen renderer wrapping [`SceneRenderer`] with a GPU-to-CPU readback
//! buffer for `motix render` and `motix frame`.

use crate::frame::RenderError;
use crate::renderer::SceneRenderer;
use scene_core::Scene;

/// Renders scenes into an internal Vello canvas and reads back RGBA8 pixels to RAM.
pub struct OffscreenRenderer {
    inner: SceneRenderer,
    readback: wgpu::Buffer,
    bytes_per_row: u32,
}

impl OffscreenRenderer {
    /// Blocking wrapper around [`Self::new`] for synchronous CLI workflows.
    pub fn new_blocking(canvas_w: u32, canvas_h: u32) -> Result<Self, RenderError> {
        pollster::block_on(Self::new(canvas_w, canvas_h))
    }

    /// Initializes a headless GPU device and readback buffer for a fixed canvas size.
    pub async fn new(canvas_w: u32, canvas_h: u32) -> Result<Self, RenderError> {
        let instance = wgpu::Instance::default();
        let adapter = wgpu::util::initialize_adapter_from_env_or_default(&instance, None)
            .await
            .map_err(|e| {
                RenderError(format!(
                    "no GPU adapter (Vulkan/Metal/DX12/GL) found on this machine: {e}. \
                     Install a GPU driver or configure a software Vulkan ICD (lavapipe)"
                ))
            })?;

        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("motix-render.device"),
                required_features: wgpu::Features::empty(),
                required_limits: adapter.limits(),
                ..Default::default()
            })
            .await
            .map_err(|e| RenderError(format!("failed to create GPU device: {e}")))?;

        // wgpu requires copy_texture_to_buffer bytes_per_row to be a multiple of 256.
        let bytes_per_row = (canvas_w * 4).div_ceil(256) * 256;
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("motix-render.readback"),
            size: (bytes_per_row * canvas_h) as u64,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let inner = SceneRenderer::new(device, queue, None, canvas_w, canvas_h)?;

        Ok(Self { inner, readback, bytes_per_row })
    }

    /// Renders a single frame at timestamp `t` and returns tight RGBA8 pixel data (top row first).
    pub fn render_frame(&mut self, scene: &Scene, t: f64) -> Result<Vec<u8>, RenderError> {
        let [cw, ch] = self.inner.canvas();
        self.inner.render_to_canvas(scene, t)?;

        let mut encoder = self
            .inner
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("motix-render.readback.encoder"),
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
            .map_err(|e| RenderError(format!("GPU poll failed: {e}")))?;
        rx.recv()
            .map_err(|_| RenderError("map_async callback dropped".into()))?
            .map_err(|e| RenderError(format!("failed to map readback buffer: {e}")))?;

        let data = slice
            .get_mapped_range()
            .map_err(|e| RenderError(format!("failed to read mapped buffer range: {e}")))?;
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
