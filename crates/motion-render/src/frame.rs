//! Evaluasi frame murni CPU & pengkodean primitif vektor ke [`vello::Scene`].
//!
//! Mendukung:
//! - Jendela waktu `start`/`end` per lapisan
//! - `Shape::Group` hierarkis (komposisi affine + opacity dari induk ke anak)
//! - `Shape::Image` PNG tercache (`peniko::ImageData`) + opsional clip sudut membulat
//! - Parameter efek ber-track (animasi `radius`/`intensity`/`offset` per waktu `t`)
//! - Teks Parley (BiDi/RTL, letter-spacing, line-height, variable weight, fallback font)

use motion_text::{TextEngine, TextLayout, TextSpec};
use peniko::kurbo::{Affine, Circle, Point, RoundedRect};
use peniko::{Blob, Color, Fill, Gradient, ImageAlphaType, ImageBrush, ImageData, ImageFormat};
use scene_core::particle::{sampel_partikel_jejak, ParticleSpec};
use scene_core::{parse_color_hex, Layer, LayerState, Scene};
use std::collections::HashMap;
use std::fs::File;
use std::io::BufReader;
use std::sync::Arc;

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

/// Cache gambar PNG terdekode antar frame agar file tidak dibaca ulang tiap frame.
#[derive(Default)]
pub struct ImageCache {
    cache: HashMap<String, ImageData>,
}

impl ImageCache {
    pub fn baru() -> Self {
        Self::default()
    }

    pub fn muat_png(&mut self, path: &str) -> Result<ImageData, RenderError> {
        if let Some(img) = self.cache.get(path) {
            return Ok(img.clone());
        }
        let file = File::open(path)
            .map_err(|e| RenderError(format!("tidak bisa membuka gambar '{path}': {e}")))?;
        let mut decoder = png::Decoder::new(BufReader::new(file));
        decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::ALPHA);
        let mut reader = decoder
            .read_info()
            .map_err(|e| RenderError(format!("gambar PNG '{path}' tidak sah: {e}")))?;
        let buf_len = reader
            .output_buffer_size()
            .ok_or_else(|| RenderError(format!("ukuran gambar PNG '{path}' meluap")))?;
        let mut buf = vec![0u8; buf_len];
        let info = reader
            .next_frame(&mut buf)
            .map_err(|e| RenderError(format!("gagal mendekode PNG '{path}': {e}")))?;
        let raw = &buf[..info.buffer_size()];
        let rgba: Vec<u8> = match info.color_type {
            png::ColorType::Rgba => raw.to_vec(),
            png::ColorType::Rgb => {
                let mut out = Vec::with_capacity((info.width * info.height * 4) as usize);
                for px in raw.chunks_exact(3) {
                    out.extend_from_slice(&[px[0], px[1], px[2], 255]);
                }
                out
            }
            png::ColorType::GrayscaleAlpha => {
                let mut out = Vec::with_capacity((info.width * info.height * 4) as usize);
                for px in raw.chunks_exact(2) {
                    out.extend_from_slice(&[px[0], px[0], px[0], px[1]]);
                }
                out
            }
            png::ColorType::Grayscale => {
                let mut out = Vec::with_capacity((info.width * info.height * 4) as usize);
                for &g in raw {
                    out.extend_from_slice(&[g, g, g, 255]);
                }
                out
            }
            lain => {
                return Err(RenderError(format!(
                    "format warna PNG '{path}' ({lain:?}) tidak didukung"
                )));
            }
        };
        let img = ImageData {
            data: Blob::new(Arc::new(rgba)),
            format: ImageFormat::Rgba8,
            alpha_type: ImageAlphaType::Alpha,
            width: info.width,
            height: info.height,
        };
        self.cache.insert(path.to_string(), img.clone());
        Ok(img)
    }
}

/// Satu partikel siap gambar.
#[derive(Debug, Clone, Copy)]
pub struct PartikelDraw {
    pub pos: [f32; 2],
    pub radius: f32,
    pub softness: f32,
    pub color: [f32; 4],
}

/// Primitif gambar yang sudah diresolusi warna, gambar, & layout teksnya.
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
    Image {
        image: ImageData,
        width: f32,
        height: f32,
        radius: f32,
    },
    Group {
        children: Vec<LayerDraw>,
    },
}

/// Satu lapisan visual siap dikodekan ke [`vello::Scene`], membawa transformasi
/// affine & opacity terkomposisi (termasuk pewarisan dari `Group` induk).
#[derive(Debug, Clone)]
pub struct LayerDraw {
    pub transform: Affine,
    pub opacity: f32,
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
        region: [u32; 4],
    },
}

/// Rencana efek satu lapisan pada waktu `t`, warna & track sudah dievaluasi.
#[derive(Debug, Clone, Default)]
pub struct RencanaEfek {
    pub blur: Option<f32>,
    pub glow: Option<RencanaGlow>,
    pub shadow: Option<RencanaShadow>,
}

impl RencanaEfek {
    pub fn kosong(&self) -> bool {
        self.blur.is_none() && self.glow.is_none() && self.shadow.is_none()
    }
}

#[derive(Debug, Clone, Copy)]
pub struct RencanaGlow {
    pub warna: [f32; 3],
    pub intensitas: f32,
    pub radius: f32,
}

#[derive(Debug, Clone, Copy)]
pub struct RencanaShadow {
    pub warna: [f32; 3],
    pub alpha: f32,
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

/// Resolusi efek lapisan pada detik `t` (mendukung track animasi pada radius/intensity/offset).
pub fn rencana_efek(
    effects: &[scene_core::Effect],
    t: f64,
    id_lapisan: &str,
) -> Result<RencanaEfek, RenderError> {
    let mut r = RencanaEfek::default();
    for efek in effects {
        match efek {
            scene_core::Effect::Blur { radius } => {
                let rad = radius.sample(t, 0.0).clamp(0.0, 40.0);
                if rad > 0.0 {
                    r.blur = Some(rad);
                }
            }
            scene_core::Effect::Glow { radius, intensity, color } => {
                let rad = radius.sample(t, 0.0).clamp(0.0, 40.0);
                let int = intensity.sample(t, 0.8).clamp(0.0, 5.0);
                if rad > 0.0 && int > 0.0 {
                    let c = parse_color_hex(color)
                        .map_err(|e| RenderError(format!("lapisan '{id_lapisan}': {e}")))?
                        .to_array();
                    r.glow = Some(RencanaGlow {
                        warna: [c[0], c[1], c[2]],
                        intensitas: int * c[3],
                        radius: rad,
                    });
                }
            }
            scene_core::Effect::DropShadow { radius, offset, color } => {
                let rad = radius.sample(t, 0.0).clamp(0.0, 40.0);
                if rad > 0.0 {
                    let c = parse_color_hex(color)
                        .map_err(|e| RenderError(format!("lapisan '{id_lapisan}': {e}")))?
                        .to_array();
                    let off = offset.sample(t, [0.0, 0.0]);
                    r.shadow = Some(RencanaShadow {
                        warna: [c[0], c[1], c[2]],
                        alpha: c[3],
                        offset: off,
                        radius: rad,
                    });
                }
            }
        }
    }
    Ok(r)
}

pub(crate) fn warna_peniko(c: [f32; 4]) -> Color {
    Color::new([
        c[0].clamp(0.0, 1.0),
        c[1].clamp(0.0, 1.0),
        c[2].clamp(0.0, 1.0),
        c[3].clamp(0.0, 1.0),
    ])
}

fn affine_lapisan(st: LayerState) -> Affine {
    Affine::translate((st.position[0] as f64, st.position[1] as f64))
        * Affine::rotate(st.rotation as f64)
        * Affine::scale(st.scale as f64)
}

fn aabb_layer(draw: &LayerDraw) -> Option<[f32; 4]> {
    let a = draw.transform;
    let transform_box = |lx0: f32, ly0: f32, lx1: f32, ly1: f32| -> [f32; 4] {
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
        DrawKind::Rect { width, height, .. } | DrawKind::Image { width, height, .. } => {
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
                let pt = a * Point::new(p.pos[0] as f64, p.pos[1] as f64);
                let r = p.radius + p.softness + 2.0;
                min_x = min_x.min(pt.x as f32 - r);
                min_y = min_y.min(pt.y as f32 - r);
                max_x = max_x.max(pt.x as f32 + r);
                max_y = max_y.max(pt.y as f32 + r);
            }
            Some([min_x, min_y, max_x, max_y])
        }
        DrawKind::Group { children } => {
            let mut min_x = f32::INFINITY;
            let mut min_y = f32::INFINITY;
            let mut max_x = f32::NEG_INFINITY;
            let mut max_y = f32::NEG_INFINITY;
            let mut ada = false;
            for child in children {
                if let Some([x0, y0, x1, y1]) = aabb_layer(child) {
                    min_x = min_x.min(x0);
                    min_y = min_y.min(y0);
                    max_x = max_x.max(x1);
                    max_y = max_y.max(y1);
                    ada = true;
                }
            }
            ada.then_some([min_x, min_y, max_x, max_y])
        }
    }
}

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
    let mut images = ImageCache::baru();
    build_frame_with_cache(scene, t, teks, &mut images)
}

/// Sama seperti [`build_frame`], memakai ulang `ImageCache` antar frame.
pub fn build_frame_with_cache(
    scene: &Scene,
    t: f64,
    teks: &mut TextEngine,
    images: &mut ImageCache,
) -> Result<BuiltFrame, RenderError> {
    let bg = parse_color_hex(&scene.background)
        .map_err(|e| RenderError(format!("background tidak sah: {e}")))?
        .to_array();

    let mut items: Vec<FrameItem> = Vec::new();
    let mut run_layers: Vec<LayerDraw> = Vec::new();

    kumpulkan_lapisan(
        &scene.layers,
        Affine::IDENTITY,
        1.0,
        t,
        scene.width,
        scene.height,
        teks,
        images,
        &mut run_layers,
        &mut items,
    )?;

    if !run_layers.is_empty() {
        items.push(FrameItem::Run { layers: run_layers });
    }

    Ok(BuiltFrame { background: bg, items })
}

#[allow(clippy::too_many_arguments)]
fn bangun_draw_leaf(
    layer: &Layer,
    st: LayerState,
    parent_xform: Affine,
    eff_opacity: f32,
    t: f64,
    teks: &mut TextEngine,
    images: &mut ImageCache,
) -> Result<Option<LayerDraw>, RenderError> {
    let world_xform = parent_xform * affine_lapisan(st);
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
        scene_core::Shape::Text {
            content,
            font,
            size,
            fill,
            align,
            max_width,
            direction,
            letter_spacing,
            line_height,
            font_weight,
            fallback_fonts,
        } => {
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
                    direction: *direction,
                    letter_spacing: *letter_spacing,
                    line_height: *line_height,
                    font_weight: *font_weight,
                    fallback_fonts,
                })
                .map_err(|e| RenderError(format!("lapisan '{}': {e}", layer.id)))?;
            if layout.runs.is_empty() {
                return Ok(None);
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
            for p in sampel_partikel_jejak(&spec, |bt| layer.position.sample(bt, [0.0, 0.0]), t) {
                let u = p.ukuran * st.scale;
                if u <= 0.0 || p.warna[3] <= 0.0 {
                    continue;
                }
                let soft = p.kelembutan * u * 0.5;
                partikel_out.push(PartikelDraw {
                    pos: p.pos,
                    radius: u,
                    softness: soft,
                    color: [p.warna[0], p.warna[1], p.warna[2], p.warna[3] * eff_opacity],
                });
            }
            if partikel_out.is_empty() {
                return Ok(None);
            }
            // Posisi partikel sudah dalam ruang parent (emitter.position dievaluasi per birth_t).
            return Ok(Some(LayerDraw {
                transform: parent_xform,
                opacity: eff_opacity,
                kind: DrawKind::Particles { items: partikel_out },
            }));
        }
        scene_core::Shape::Image { src, width, height, radius } => {
            let img = images
                .muat_png(src)
                .map_err(|e| RenderError(format!("lapisan '{}': {e}", layer.id)))?;
            let w = width.unwrap_or(img.width as f32);
            let h = height.unwrap_or(img.height as f32);
            DrawKind::Image {
                image: img,
                width: w,
                height: h,
                radius: radius.min(0.5 * w.min(h)),
            }
        }
        scene_core::Shape::Group { children } => {
            let mut flat = Vec::new();
            kumpulkan_anak_grup(children, world_xform, eff_opacity, t, teks, images, &mut flat)?;
            if flat.is_empty() {
                return Ok(None);
            }
            return Ok(Some(LayerDraw {
                transform: Affine::IDENTITY,
                opacity: 1.0,
                kind: DrawKind::Group { children: flat },
            }));
        }
    };

    Ok(Some(LayerDraw {
        transform: world_xform,
        opacity: eff_opacity,
        kind,
    }))
}

fn kumpulkan_anak_grup(
    layers: &[Layer],
    parent_xform: Affine,
    parent_opacity: f32,
    t: f64,
    teks: &mut TextEngine,
    images: &mut ImageCache,
    out: &mut Vec<LayerDraw>,
) -> Result<(), RenderError> {
    for layer in layers {
        if !layer.aktif_pada(t) {
            continue;
        }
        let st = layer.sample(t);
        let eff_opacity = (parent_opacity * st.opacity).clamp(0.0, 1.0);
        if eff_opacity <= 0.0 || st.scale <= 0.0 {
            continue;
        }
        if let Some(d) = bangun_draw_leaf(layer, st, parent_xform, eff_opacity, t, teks, images)? {
            out.push(d);
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn kumpulkan_lapisan(
    layers: &[Layer],
    parent_xform: Affine,
    parent_opacity: f32,
    t: f64,
    canvas_w: u32,
    canvas_h: u32,
    teks: &mut TextEngine,
    images: &mut ImageCache,
    run_layers: &mut Vec<LayerDraw>,
    items: &mut Vec<FrameItem>,
) -> Result<(), RenderError> {
    for layer in layers {
        if !layer.aktif_pada(t) {
            continue;
        }
        let st = layer.sample(t);
        let eff_opacity = (parent_opacity * st.opacity).clamp(0.0, 1.0);
        if eff_opacity <= 0.0 || st.scale <= 0.0 {
            continue;
        }

        let rencana = rencana_efek(&layer.effects, t, &layer.id)?;

        // Grup tanpa efek aktif: ratakan anak-anaknya langsung ke aliran z-order
        // sehingga anak di dalam grup tetap bisa memiliki `effects` sendiri.
        if let scene_core::Shape::Group { children } = &layer.shape {
            if rencana.kosong() {
                let group_xform = parent_xform * affine_lapisan(st);
                kumpulkan_lapisan(
                    children,
                    group_xform,
                    eff_opacity,
                    t,
                    canvas_w,
                    canvas_h,
                    teks,
                    images,
                    run_layers,
                    items,
                )?;
                continue;
            }
        }

        let Some(draw) = bangun_draw_leaf(layer, st, parent_xform, eff_opacity, t, teks, images)?
        else {
            continue;
        };

        if rencana.kosong() {
            run_layers.push(draw);
        } else {
            if !run_layers.is_empty() {
                items.push(FrameItem::Run { layers: std::mem::take(run_layers) });
            }
            let region = hitung_region_efek(&draw, &rencana, canvas_w, canvas_h);
            if region[2] > region[0] && region[3] > region[1] {
                items.push(FrameItem::Efek { layer: draw, rencana, region });
            }
        }
    }
    Ok(())
}

/// Kodekan satu [`LayerDraw`] menjadi primitif vektor tajam pada [`vello::Scene`].
pub(crate) fn encode_layer_draw(vello_scene: &mut vello::Scene, draw: &LayerDraw) {
    let affine = draw.transform;
    let opacity = draw.opacity;
    match &draw.kind {
        DrawKind::Rect { width, height, radius, color } => {
            let rect = RoundedRect::new(
                (-width * 0.5) as f64,
                (-height * 0.5) as f64,
                (width * 0.5) as f64,
                (height * 0.5) as f64,
                *radius as f64,
            );
            let brush = warna_peniko([color[0], color[1], color[2], color[3] * opacity]);
            vello_scene.fill(Fill::NonZero, affine, brush, None, &rect);
        }
        DrawKind::Circle { radius, color } => {
            let circle = Circle::new((0.0, 0.0), *radius as f64);
            let brush = warna_peniko([color[0], color[1], color[2], color[3] * opacity]);
            vello_scene.fill(Fill::NonZero, affine, brush, None, &circle);
        }
        DrawKind::Text { layout, color } => {
            let brush = warna_peniko([color[0], color[1], color[2], color[3] * opacity]);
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
                let xform = affine * Affine::translate((p.pos[0] as f64, p.pos[1] as f64));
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
        DrawKind::Image { image, width, height, radius } => {
            let sx = *width as f64 / image.width.max(1) as f64;
            let sy = *height as f64 / image.height.max(1) as f64;
            let img_xform = affine
                * Affine::translate(((-width * 0.5) as f64, (-height * 0.5) as f64))
                * Affine::scale_non_uniform(sx, sy);
            let brush = ImageBrush::new(image.clone()).with_alpha(opacity);
            if *radius > 0.0 {
                let clip = RoundedRect::new(
                    (-width * 0.5) as f64,
                    (-height * 0.5) as f64,
                    (width * 0.5) as f64,
                    (height * 0.5) as f64,
                    *radius as f64,
                );
                vello_scene.push_clip_layer(Fill::NonZero, affine, &clip);
                vello_scene.draw_image(&brush, img_xform);
                vello_scene.pop_layer();
            } else {
                vello_scene.draw_image(&brush, img_xform);
            }
        }
        DrawKind::Group { children } => {
            for child in children {
                encode_layer_draw(vello_scene, child);
            }
        }
    }
}

/// Hitung jumlah total primitif gambar (bentuk / glyph / partikel / gambar) pada waktu `t`.
pub fn draw_count_at(scene: &Scene, t: f64, teks: &mut TextEngine) -> Result<usize, RenderError> {
    let built = build_frame(scene, t, teks)?;
    fn count_layer(l: &LayerDraw) -> usize {
        match &l.kind {
            DrawKind::Rect { .. } | DrawKind::Circle { .. } | DrawKind::Image { .. } => 1,
            DrawKind::Text { layout, .. } => layout.runs.iter().map(|r| r.glyphs.len()).sum(),
            DrawKind::Particles { items } => items.len(),
            DrawKind::Group { children } => children.iter().map(count_layer).sum(),
        }
    }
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
