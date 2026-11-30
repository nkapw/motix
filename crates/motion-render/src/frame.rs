//! Evaluasi frame murni CPU & pengkodean primitif vektor ke [`vello::Scene`].
//!
//! Seluruh fungsi evaluasi (`build_frame`, `rencana_efek`, perhitungan bounding
//! box efek) berjalan 100% di CPU tanpa GPU sehingga mudah diuji di `cargo test`
//! dan deterministik bit-per-bit.

use motion_text::{TextEngine, TextLayout, TextSpec};
use peniko::kurbo::{Affine, Circle, Point, RoundedRect};
use peniko::{Color, Fill, Gradient};
use scene_core::particle::{sampel_partikel_jejak, ParticleSpec};
use scene_core::{parse_color_hex, LayerState, Scene};

/// Batas lapisan ber-efek per frame — disinkronkan dari `scene-core`.
pub use scene_core::MAKS_LAPISAN_EFEK;

/// Galat render dengan pesan yang bisa langsung ditampilkan ke agen.
#[derive(Debug)]
pub struct RenderError(pub String);

impl std::fmt::Display for RenderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for RenderError {}

/// Satu partikel siap gambar.
#[derive(Debug, Clone, Copy)]
pub struct PartikelDraw {
    pub pos: [f32; 2],
    pub radius: f32,
    pub softness: f32,
    pub color: [f32; 4],
}

/// Primitif gambar yang sudah diresolusi warna & layout teksnya.
#[derive(Debug, Clone)]
pub enum DrawKind {
    Rect {
        width: f32,
        height: f32,
        radius: f32,
        color: [f32; 4],
    },
    Circle {
        radius: f32,
        color: [f32; 4],
    },
    Text {
        layout: TextLayout,
        color: [f32; 4],
    },
    Particles {
        items: Vec<PartikelDraw>,
    },
}

/// Satu lapisan visual siap dikodekan ke [`vello::Scene`].
#[derive(Debug, Clone)]
pub struct LayerDraw {
    pub state: LayerState,
    pub kind: DrawKind,
}

/// Hasil evaluasi murni CPU: scene + waktu → daftar item render berurutan z-order.
#[derive(Debug, Clone)]
pub struct BuiltFrame {
    pub background: [f32; 4],
    pub items: Vec<FrameItem>,
}

/// Satu item pada urutan gambar frame.
#[derive(Debug, Clone)]
pub enum FrameItem {
    /// Rangkaian lapisan tanpa efek — dikodekan bersama dalam satu `vello::Scene`.
    Run { layers: Vec<LayerDraw> },
    /// Satu lapisan ber-efek — dirender Vello ke buffer lapisan transparan + rantai compute.
    Efek {
        layer: LayerDraw,
        rencana: RencanaEfek,
        /// Region bounding-box aktif `[x0, y0, x1, y1]` (inklusif-eksklusif)
        /// dalam piksel kanvas, sudah mencakup margin blur & offset bayangan.
        region: [u32; 4],
    },
}

/// Rencana efek satu lapisan, warna sudah diresolusi ke float GPU.
#[derive(Debug, Clone, Default)]
pub struct RencanaEfek {
    pub blur: Option<f32>,
    pub glow: Option<RencanaGlow>,
    pub shadow: Option<RencanaShadow>,
}

#[derive(Debug, Clone, Copy)]
pub struct RencanaGlow {
    /// RGB warna cahaya.
    pub warna: [f32; 3],
    /// Intensitas efektif (intensitas × alpha warna hex).
    pub intensitas: f32,
    pub radius: f32,
}

#[derive(Debug, Clone, Copy)]
pub struct RencanaShadow {
    /// RGB warna bayangan.
    pub warna: [f32; 3],
    /// Kepekatan (alpha warna hex).
    pub alpha: f32,
    /// Geseran [x, y] piksel.
    pub offset: [f32; 2],
    pub radius: f32,
}

/// Sigma kernel Gaussian: setengah radius scene, minimum 0.5 agar tidak nol.
pub fn sigma_gaussian(radius: f32) -> f32 {
    (radius * 0.5).max(0.5)
}

/// Jumlah tap per sisi untuk sebuah radius blur (maksimum 64 sesuai shader).
pub fn tap_gaussian(radius: f32) -> u32 {
    let sigma = sigma_gaussian(radius);
    (3.0 * sigma).ceil().clamp(1.0, 64.0) as u32
}

/// Resolusi efek lapisan menjadi rencana float — murni CPU, bisa diuji.
pub fn rencana_efek(
    effects: &[scene_core::Effect],
    id_lapisan: &str,
) -> Result<RencanaEfek, RenderError> {
    let mut r = RencanaEfek::default();
    for efek in effects {
        match efek {
            scene_core::Effect::Blur { radius } => r.blur = Some(*radius),
            scene_core::Effect::Glow { radius, intensity, color } => {
                let c = parse_color_hex(color)
                    .map_err(|e| RenderError(format!("lapisan '{id_lapisan}': {e}")))?
                    .to_array();
                r.glow = Some(RencanaGlow {
                    warna: [c[0], c[1], c[2]],
                    intensitas: *intensity * c[3],
                    radius: *radius,
                });
            }
            scene_core::Effect::DropShadow { radius, offset, color } => {
                let c = parse_color_hex(color)
                    .map_err(|e| RenderError(format!("lapisan '{id_lapisan}': {e}")))?
                    .to_array();
                r.shadow = Some(RencanaShadow {
                    warna: [c[0], c[1], c[2]],
                    alpha: c[3],
                    offset: *offset,
                    radius: *radius,
                });
            }
        }
    }
    Ok(r)
}

/// Konversi warna float RGBA `[0..=1]` ke [`peniko::Color`].
pub(crate) fn warna_peniko(c: [f32; 4]) -> Color {
    Color::new([
        c[0].clamp(0.0, 1.0),
        c[1].clamp(0.0, 1.0),
        c[2].clamp(0.0, 1.0),
        c[3].clamp(0.0, 1.0),
    ])
}

/// Transformasi affine lapisan: translasi ke `position` → rotasi → skala.
fn affine_lapisan(st: LayerState) -> Affine {
    Affine::translate((st.position[0] as f64, st.position[1] as f64))
        * Affine::rotate(st.rotation as f64)
        * Affine::scale(st.scale as f64)
}

/// Hitung AABB lokal `[min_x, min_y, max_x, max_y]` di ruang kanvas untuk satu `LayerDraw`.
fn aabb_layer(draw: &LayerDraw) -> Option<[f32; 4]> {
    let st = draw.state;
    let transform_box = |lx0: f32, ly0: f32, lx1: f32, ly1: f32| -> [f32; 4] {
        let a = affine_lapisan(st);
        let corners = [
            a * Point::new(lx0 as f64, ly0 as f64),
            a * Point::new(lx1 as f64, ly0 as f64),
            a * Point::new(lx1 as f64, ly1 as f64),
            a * Point::new(lx0 as f64, ly1 as f64),
        ];
        let mut min_x = f64::INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        for p in corners {
            min_x = min_x.min(p.x);
            min_y = min_y.min(p.y);
            max_x = max_x.max(p.x);
            max_y = max_y.max(p.y);
        }
        [min_x as f32 - 2.0, min_y as f32 - 2.0, max_x as f32 + 2.0, max_y as f32 + 2.0]
    };

    match &draw.kind {
        DrawKind::Rect { width, height, .. } => {
            Some(transform_box(-width * 0.5, -height * 0.5, width * 0.5, height * 0.5))
        }
        DrawKind::Circle { radius, .. } => {
            Some(transform_box(-radius, -radius, *radius, *radius))
        }
        DrawKind::Text { layout, .. } => {
            if layout.runs.is_empty() {
                return None;
            }
            let [x0, y0, x1, y1] = layout.bounds;
            // Margin ekstra 4 px untuk overhang glyph miring/curve.
            Some(transform_box(x0 - 4.0, y0 - 4.0, x1 + 4.0, y1 + 4.0))
        }
        DrawKind::Particles { items } => {
            if items.is_empty() {
                return None;
            }
            let mut min_x = f32::INFINITY;
            let mut min_y = f32::INFINITY;
            let mut max_x = f32::NEG_INFINITY;
            let mut max_y = f32::NEG_INFINITY;
            for p in items {
                let r = p.radius + p.softness + 2.0;
                min_x = min_x.min(p.pos[0] - r);
                min_y = min_y.min(p.pos[1] - r);
                max_x = max_x.max(p.pos[0] + r);
                max_y = max_y.max(p.pos[1] + r);
            }
            Some([min_x, min_y, max_x, max_y])
        }
    }
}

/// Hitung region aktif `[x0, y0, x1, y1]` dalam piksel kanvas untuk lapisan ber-efek.
fn hitung_region_efek(
    draw: &LayerDraw,
    rencana: &RencanaEfek,
    canvas_w: u32,
    canvas_h: u32,
) -> [u32; 4] {
    let Some([min_x, min_y, max_x, max_y]) = aabb_layer(draw) else {
        return [0, 0, 0, 0];
    };
    if canvas_w == 0 || canvas_h == 0 {
        return [0, 0, 0, 0];
    }

    let mut k_maks = 0u32;
    if let Some(r) = rencana.blur {
        k_maks = k_maks.max(tap_gaussian(r));
    }
    if let Some(g) = &rencana.glow {
        k_maks = k_maks.max(tap_gaussian(g.radius));
    }
    let mut pad_l = k_maks as f32;
    let mut pad_r = k_maks as f32;
    let mut pad_t = k_maks as f32;
    let mut pad_b = k_maks as f32;
    if let Some(sh) = &rencana.shadow {
        let ks = tap_gaussian(sh.radius) as f32;
        pad_l = pad_l.max(ks + (-sh.offset[0]).max(0.0));
        pad_r = pad_r.max(ks + sh.offset[0].max(0.0));
        pad_t = pad_t.max(ks + (-sh.offset[1]).max(0.0));
        pad_b = pad_b.max(ks + sh.offset[1].max(0.0));
    }

    let x0 = (min_x - pad_l - 1.0).floor().clamp(0.0, canvas_w as f32) as u32;
    let y0 = (min_y - pad_t - 1.0).floor().clamp(0.0, canvas_h as f32) as u32;
    let x1 = (max_x + pad_r + 1.0).ceil().clamp(0.0, canvas_w as f32) as u32;
    let y1 = (max_y + pad_b + 1.0).ceil().clamp(0.0, canvas_h as f32) as u32;
    if x0 >= x1 || y0 >= y1 {
        [0, 0, 0, 0]
    } else {
        [x0, y0, x1, y1]
    }
}

/// Evaluasi murni CPU: scene + waktu → [`BuiltFrame`] berurutan z-order.
pub fn build_frame(
    scene: &Scene,
    t: f64,
    teks: &mut TextEngine,
) -> Result<BuiltFrame, RenderError> {
    let bg = parse_color_hex(&scene.background)
        .map_err(|e| RenderError(format!("background tidak sah: {e}")))?
        .to_array();

    let mut items: Vec<FrameItem> = Vec::new();
    let mut run_layers: Vec<LayerDraw> = Vec::new();

    for layer in &scene.layers {
        let st = layer.sample(t);
        if st.opacity <= 0.0 || st.scale <= 0.0 {
            continue;
        }
        let kind = match &layer.shape {
            scene_core::Shape::Rect { width, height, radius, fill } => {
                let color = parse_color_hex(fill)
                    .map_err(|e| RenderError(format!("lapisan '{}': {e}", layer.id)))?
                    .to_array();
                DrawKind::Rect {
                    width: *width,
                    height: *height,
                    radius: radius.min(0.5 * width.min(*height)),
                    color,
                }
            }
            scene_core::Shape::Circle { radius, fill } => {
                let color = parse_color_hex(fill)
                    .map_err(|e| RenderError(format!("lapisan '{}': {e}", layer.id)))?
                    .to_array();
                DrawKind::Circle { radius: *radius, color }
            }
            scene_core::Shape::Text { content, font, size, fill, align, max_width } => {
                let color = parse_color_hex(fill)
                    .map_err(|e| RenderError(format!("lapisan '{}': {e}", layer.id)))?
                    .to_array();
                let layout = teks
                    .layout_teks(&TextSpec {
                        font,
                        content,
                        size: *size,
                        align: *align,
                        max_width: *max_width,
                    })
                    .map_err(|e| RenderError(format!("lapisan '{}': {e}", layer.id)))?;
                if layout.runs.is_empty() {
                    continue;
                }
                DrawKind::Text { layout, color }
            }
            scene_core::Shape::Particle {
                rate,
                life,
                speed_min,
                speed_max,
                angle,
                spread,
                size_start,
                size_end,
                gravity,
                color_start,
                color_end,
                softness,
                seed,
            } => {
                let cs = parse_color_hex(color_start)
                    .map_err(|e| RenderError(format!("lapisan '{}': {e}", layer.id)))?
                    .to_array();
                let ce = parse_color_hex(color_end)
                    .map_err(|e| RenderError(format!("lapisan '{}': {e}", layer.id)))?
                    .to_array();
                let spec = ParticleSpec {
                    rate: *rate,
                    life: *life,
                    speed_min: *speed_min,
                    speed_max: *speed_max,
                    angle_deg: *angle,
                    spread_deg: *spread,
                    size_start: *size_start,
                    size_end: *size_end,
                    gravity: *gravity,
                    color_start: cs,
                    color_end: ce,
                    softness: *softness,
                    seed: *seed,
                };
                let mut partikel_out = Vec::new();
                for p in sampel_partikel_jejak(&spec, |bt| layer.position.sample(bt, [0.0, 0.0]), t)
                {
                    let u = p.ukuran * st.scale;
                    if u <= 0.0 || p.warna[3] <= 0.0 {
                        continue;
                    }
                    let soft = p.kelembutan * u * 0.5;
                    partikel_out.push(PartikelDraw {
                        pos: p.pos,
                        radius: u,
                        softness: soft,
                        color: [p.warna[0], p.warna[1], p.warna[2], p.warna[3] * st.opacity],
                    });
                }
                if partikel_out.is_empty() {
                    continue;
                }
                DrawKind::Particles { items: partikel_out }
            }
        };

        let draw = LayerDraw { state: st, kind };
        if layer.effects.is_empty() {
            run_layers.push(draw);
        } else {
            if !run_layers.is_empty() {
                items.push(FrameItem::Run { layers: std::mem::take(&mut run_layers) });
            }
            let rencana = rencana_efek(&layer.effects, &layer.id)?;
            let region = hitung_region_efek(&draw, &rencana, scene.width, scene.height);
            if region[2] > region[0] && region[3] > region[1] {
                items.push(FrameItem::Efek { layer: draw, rencana, region });
            }
        }
    }

    if !run_layers.is_empty() {
        items.push(FrameItem::Run { layers: run_layers });
    }

    Ok(BuiltFrame { background: bg, items })
}

/// Kodekan satu [`LayerDraw`] menjadi primitif vektor tajam pada [`vello::Scene`].
pub(crate) fn encode_layer_draw(vello_scene: &mut vello::Scene, draw: &LayerDraw) {
    let st = draw.state;
    let affine = affine_lapisan(st);
    match &draw.kind {
        DrawKind::Rect { width, height, radius, color } => {
            let rect = RoundedRect::new(
                (-width * 0.5) as f64,
                (-height * 0.5) as f64,
                (width * 0.5) as f64,
                (height * 0.5) as f64,
                *radius as f64,
            );
            let brush = warna_peniko([color[0], color[1], color[2], color[3] * st.opacity]);
            vello_scene.fill(Fill::NonZero, affine, brush, None, &rect);
        }
        DrawKind::Circle { radius, color } => {
            let circle = Circle::new((0.0, 0.0), *radius as f64);
            let brush = warna_peniko([color[0], color[1], color[2], color[3] * st.opacity]);
            vello_scene.fill(Fill::NonZero, affine, brush, None, &circle);
        }
        DrawKind::Text { layout, color } => {
            let brush = warna_peniko([color[0], color[1], color[2], color[3] * st.opacity]);
            for run in &layout.runs {
                vello_scene
                    .draw_glyphs(&run.font)
                    .font_size(run.font_size)
                    .normalized_coords(&run.normalized_coords)
                    .transform(affine)
                    .brush(brush)
                    .draw(
                        Fill::NonZero,
                        run.glyphs.iter().map(|g| vello::Glyph {
                            id: g.id,
                            x: g.x,
                            y: g.y,
                        }),
                    );
            }
        }
        DrawKind::Particles { items } => {
            for p in items {
                let r_total = (p.radius + p.softness).max(0.5);
                let circle = Circle::new((0.0, 0.0), r_total as f64);
                let xform = Affine::translate((p.pos[0] as f64, p.pos[1] as f64));
                if p.softness > 0.05 {
                    let c_inti = warna_peniko(p.color);
                    let c_tepi = warna_peniko([p.color[0], p.color[1], p.color[2], 0.0]);
                    let stop_inti = (p.radius / r_total).clamp(0.0, 0.99);
                    let grad = Gradient::new_radial((0.0, 0.0), r_total).with_stops([
                        (0.0f32, c_inti),
                        (stop_inti, c_inti),
                        (1.0f32, c_tepi),
                    ]);
                    vello_scene.fill(Fill::NonZero, xform, &grad, None, &circle);
                } else {
                    vello_scene.fill(Fill::NonZero, xform, warna_peniko(p.color), None, &circle);
                }
            }
        }
    }
}

/// Hitung jumlah total primitif gambar (bentuk / glyph / partikel) pada waktu `t`.
pub fn draw_count_at(scene: &Scene, t: f64, teks: &mut TextEngine) -> Result<usize, RenderError> {
    let built = build_frame(scene, t, teks)?;
    let count_layer = |l: &LayerDraw| match &l.kind {
        DrawKind::Rect { .. } | DrawKind::Circle { .. } => 1,
        DrawKind::Text { layout, .. } => layout.runs.iter().map(|r| r.glyphs.len()).sum(),
        DrawKind::Particles { items } => items.len(),
    };
    let total = built
        .items
        .iter()
        .map(|it| match it {
            FrameItem::Run { layers } => layers.iter().map(count_layer).sum(),
            FrameItem::Efek { layer, .. } => count_layer(layer),
        })
        .sum();
    Ok(total)
}
