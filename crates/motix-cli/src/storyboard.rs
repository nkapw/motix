//! Contact sheet / storyboard renderer (`motix storyboard` and MCP `storyboard`).
//!
//! Renders multiple timestamps into a single labeled PNG grid for fast
//! multimodal LLM visual verification.

use crate::png;
use motix_render::OffscreenRenderer;
use scene_core::Scene;

pub use motix_render::storyboard::{compose_contact_sheet, even_timestamps};

/// Configuration for generating a contact sheet PNG grid.
pub struct StoryboardOptions {
    /// Timestamps in seconds to render into grid cells.
    pub times: Vec<f64>,
    /// Number of columns in the grid (`>= 1`).
    pub cols: u32,
    /// Target thumbnail width in pixels (`>= 64`).
    pub thumb_width: u32,
}

/// Renders `scene` at each timestamp in `opts.times` and writes a labeled contact sheet PNG.
pub fn render_storyboard(
    scene: &Scene,
    opts: &StoryboardOptions,
    out_path: &str,
) -> Result<String, String> {
    if opts.times.is_empty() || opts.times.len() > 64 {
        return Err(format!(
            "storyboard requires between 1 and 64 timestamps, got {}",
            opts.times.len()
        ));
    }
    for &t in &opts.times {
        if !t.is_finite() || t < 0.0 || t > scene.duration {
            return Err(format!(
                "timestamp {t:.2}s is outside scene range 0.00-{:.2}s",
                scene.duration
            ));
        }
    }
    let cols = opts.cols.clamp(1, opts.times.len() as u32);
    let thumb_w = opts.thumb_width.clamp(64, 1920);

    let mut renderer = OffscreenRenderer::new_blocking(scene.width, scene.height)
        .map_err(|e| e.to_string())?;
    let mut frames = Vec::with_capacity(opts.times.len());
    for &t in &opts.times {
        let rgba = renderer
            .render_frame(scene, t)
            .map_err(|e| format!("t={t:.3}s: {e}"))?;
        frames.push((t, rgba));
    }

    let (grid_w, grid_h, grid_rgba) =
        compose_contact_sheet(&frames, scene.width, scene.height, cols, thumb_w);
    png::write_png(out_path, grid_w, grid_h, &grid_rgba)
        .map_err(|e| format!("failed to write storyboard PNG: {e}"))?;
    let rows = (frames.len() as u32).div_ceil(cols);
    Ok(format!(
        "STORYBOARD: {} frame(s) ({cols}x{rows}, {grid_w}x{grid_h}) -> {out_path}",
        frames.len()
    ))
}
