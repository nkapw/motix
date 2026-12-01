//! Contact sheet / storyboard renderer (`motix storyboard` and MCP `storyboard`).
//!
//! Renders multiple timestamps into a single labeled PNG grid for fast
//! multimodal LLM visual verification.

use crate::png;
use motix_render::OffscreenRenderer;
use scene_core::Scene;

/// Configuration for generating a contact sheet PNG grid.
pub struct StoryboardOptions {
    /// Timestamps in seconds to render into grid cells.
    pub times: Vec<f64>,
    /// Number of columns in the grid (`>= 1`).
    pub cols: u32,
    /// Target thumbnail width in pixels (`>= 64`).
    pub thumb_width: u32,
}

/// Generates `count` evenly spaced timestamps across `[0.0, duration]`.
pub fn even_timestamps(duration: f64, count: usize) -> Vec<f64> {
    let n = count.clamp(1, 64);
    if n == 1 {
        return vec![0.0];
    }
    (0..n)
        .map(|i| (duration * (i as f64) / ((n - 1) as f64)).clamp(0.0, duration))
        .collect()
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

/// Composites rendered RGBA frames into a labeled contact sheet grid on the CPU.
pub fn compose_contact_sheet(
    frames: &[(f64, Vec<u8>)],
    src_w: u32,
    src_h: u32,
    cols: u32,
    thumb_w: u32,
) -> (u32, u32, Vec<u8>) {
    let cols = cols.max(1).min(frames.len().max(1) as u32);
    let rows = (frames.len() as u32).div_ceil(cols).max(1);
    let thumb_w = thumb_w.max(64);
    let thumb_h = ((thumb_w as f64 * src_h.max(1) as f64 / src_w.max(1) as f64).round() as u32)
        .max(36);

    const PAD: u32 = 12;
    const HEADER_H: u32 = 24;
    let cell_w = thumb_w;
    let cell_h = HEADER_H + thumb_h;

    let grid_w = PAD + cols * (cell_w + PAD);
    let grid_h = PAD + rows * (cell_h + PAD);
    let mut out = vec![0u8; (grid_w * grid_h * 4) as usize];

    // Fill dark slate canvas background (#0b1120).
    for px in out.as_chunks_mut::<4>().0 {
        *px = [11, 17, 32, 255];
    }

    for (idx, (t, rgba)) in frames.iter().enumerate() {
        let col = (idx as u32) % cols;
        let row = (idx as u32) / cols;
        let ox = PAD + col * (cell_w + PAD);
        let oy = PAD + row * (cell_h + PAD);

        // Draw header strip (#1e293b).
        fill_rect(&mut out, grid_w, ox, oy, cell_w, HEADER_H, [30, 41, 59, 255]);

        // Draw timestamp label (e.g. "t=1.50s").
        let label = format!("t={t:.2}s");
        draw_bitmap_text(&mut out, grid_w, grid_h, ox + 8, oy + 5, 2, &label, [226, 232, 240, 255]);

        // Bilinear downsample frame into thumbnail area.
        blit_scaled(
            rgba,
            src_w,
            src_h,
            &mut out,
            grid_w,
            ox,
            oy + HEADER_H,
            thumb_w,
            thumb_h,
        );
    }

    (grid_w, grid_h, out)
}

fn fill_rect(
    dst: &mut [u8],
    dst_w: u32,
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    color: [u8; 4],
) {
    for dy in 0..h {
        let row_start = (((y + dy) * dst_w + x) * 4) as usize;
        for dx in 0..w {
            let o = row_start + (dx * 4) as usize;
            dst[o..o + 4].copy_from_slice(&color);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn blit_scaled(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    dst: &mut [u8],
    dst_w: u32,
    ox: u32,
    oy: u32,
    tw: u32,
    th: u32,
) {
    let sx_scale = src_w as f32 / tw as f32;
    let sy_scale = src_h as f32 / th as f32;
    for dy in 0..th {
        let sy = ((dy as f32 + 0.5) * sy_scale - 0.5).clamp(0.0, (src_h - 1) as f32);
        let y0 = sy.floor() as u32;
        let y1 = (y0 + 1).min(src_h - 1);
        let fy = sy - y0 as f32;

        for dx in 0..tw {
            let sx = ((dx as f32 + 0.5) * sx_scale - 0.5).clamp(0.0, (src_w - 1) as f32);
            let x0 = sx.floor() as u32;
            let x1 = (x0 + 1).min(src_w - 1);
            let fx = sx - x0 as f32;

            let p00 = sample_px(src, src_w, x0, y0);
            let p10 = sample_px(src, src_w, x1, y0);
            let p01 = sample_px(src, src_w, x0, y1);
            let p11 = sample_px(src, src_w, x1, y1);

            let out_o = (((oy + dy) * dst_w + (ox + dx)) * 4) as usize;
            for c in 0..4 {
                let top = p00[c] as f32 * (1.0 - fx) + p10[c] as f32 * fx;
                let bot = p01[c] as f32 * (1.0 - fx) + p11[c] as f32 * fx;
                dst[out_o + c] = (top * (1.0 - fy) + bot * fy).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
}

#[inline]
fn sample_px(src: &[u8], w: u32, x: u32, y: u32) -> [u8; 4] {
    let o = ((y * w + x) * 4) as usize;
    [src[o], src[o + 1], src[o + 2], src[o + 3]]
}

/// Minimal 5×7 monochrome bitmap font for timestamp labels (`0-9`, `t`, `s`, `=`, `.`, `-`).
fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch {
        '0' => [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110],
        '1' => [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        '2' => [0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b01000, 0b11111],
        '3' => [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110],
        '4' => [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
        '5' => [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
        '6' => [0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110],
        '7' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
        '8' => [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
        '9' => [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100],
        't' => [0b00100, 0b00100, 0b11111, 0b00100, 0b00100, 0b00101, 0b00010],
        's' => [0b00000, 0b00000, 0b01111, 0b10000, 0b01110, 0b00001, 0b11110],
        '=' => [0b00000, 0b00000, 0b11111, 0b00000, 0b11111, 0b00000, 0b00000],
        '.' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b01100, 0b01100],
        '-' => [0b00000, 0b00000, 0b00000, 0b11111, 0b00000, 0b00000, 0b00000],
        _ => [0; 7],
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_bitmap_text(
    dst: &mut [u8],
    dst_w: u32,
    dst_h: u32,
    mut x: u32,
    y: u32,
    scale: u32,
    text: &str,
    color: [u8; 4],
) {
    for ch in text.chars() {
        let rows = glyph_5x7(ch);
        for (ry, bits) in rows.iter().enumerate() {
            for rx in 0..5u32 {
                if (bits >> (4 - rx)) & 1 == 1 {
                    for sy in 0..scale {
                        for sx in 0..scale {
                            let px = x + rx * scale + sx;
                            let py = y + (ry as u32) * scale + sy;
                            if px < dst_w && py < dst_h {
                                let o = ((py * dst_w + px) * 4) as usize;
                                dst[o..o + 4].copy_from_slice(&color);
                            }
                        }
                    }
                }
            }
        }
        x += 6 * scale;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn even_timestamps_spans_duration_inclusively() {
        let ts = even_timestamps(2.0, 5);
        assert_eq!(ts, vec![0.0, 0.5, 1.0, 1.5, 2.0]);
        assert_eq!(even_timestamps(2.0, 1), vec![0.0]);
    }

    #[test]
    fn compose_contact_sheet_builds_labeled_grid() {
        let red_frame = [255u8, 0, 0, 255].repeat(32 * 18);
        let blue_frame = [0u8, 0, 255, 255].repeat(32 * 18);
        let frames = vec![(0.0, red_frame), (1.0, blue_frame)];
        let (w, h, rgba) = compose_contact_sheet(&frames, 32, 18, 2, 160);
        assert_eq!(rgba.len(), (w * h * 4) as usize);
        assert_eq!(w, 12 + 2 * (160 + 12));
        // Left cell thumbnail center should be red; right cell thumbnail center should be blue.
        let left_px = sample_px(&rgba, w, 12 + 80, 12 + 24 + 45);
        let right_px = sample_px(&rgba, w, 12 + 160 + 12 + 80, 12 + 24 + 45);
        assert_eq!(left_px, [255, 0, 0, 255]);
        assert_eq!(right_px, [0, 0, 255, 255]);
    }
}
