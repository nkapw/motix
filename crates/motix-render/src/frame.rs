//! Pure-CPU frame evaluation and encoding of vector primitives into [`vello::Scene`].
//!
//! Supports per-layer `[start, end)` visibility windows, hierarchical
//! `Shape::Group` transforms/opacity, cached PNG `Shape::Image` layers,
//! keyframe-animated effect parameters, and Parley text layouts.

use crate::audio::AudioAnalysisCache;
use crate::lottie::{encode_lottie_frame, LottieAnim, LottieCache};
use crate::svg::{encode_usvg_tree, SvgCache};
use crate::video::VideoCache;
use motix_text::{TextEngine, TextLayout, TextSpanSpec, TextSpec};
use peniko::kurbo::{
    Affine, BezPath, Cap, Circle, Join, ParamCurve, ParamCurveArclen, Point, Rect, RoundedRect,
    Shape as KurboShape, Stroke,
};
use peniko::{
    BlendMode as PenikoBlendMode, Blob, Brush, Color, Compose, Fill, Gradient, ImageAlphaType,
    ImageBrush, ImageData, ImageFormat, Mix,
};
use scene_core::particle::{sample_particles_with_trail, ParticleSpec};
use scene_core::{
    parse_color_hex, AudioReactiveTarget, BlendMode, GroupLayout, Layer, LayerState, LayoutAlign,
    LayoutDirection, LineCap, LineJoin, Scene, Transition, TransitionKind,
};
use serde::Serialize;
use std::collections::HashMap;
use std::sync::Arc;

/// Maximum number of layers with active effects per frame (re-exported from `scene-core`).
pub use scene_core::MAX_EFFECT_LAYERS;

/// Rendering error carrying a single-line diagnostic message.
#[derive(Debug)]
pub struct RenderError(pub String);

impl std::fmt::Display for RenderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for RenderError {}

/// Decoded raster image cache (`PNG`, `JPEG`, `WebP`) reused across frames.
#[derive(Default)]
pub struct ImageCache {
    cache: HashMap<String, ImageData>,
}

impl ImageCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// Loads and decodes a PNG, JPEG, or WebP image into RGBA8 [`ImageData`].
    pub fn load_image(&mut self, path: &str) -> Result<ImageData, RenderError> {
        if let Some(img) = self.cache.get(path) {
            return Ok(img.clone());
        }
        let reader = image::ImageReader::open(path)
            .map_err(|e| RenderError(format!("cannot open image '{path}': {e}")))?
            .with_guessed_format()
            .map_err(|e| RenderError(format!("cannot detect image format for '{path}': {e}")))?;
        let decoded = reader
            .decode()
            .map_err(|e| RenderError(format!("failed to decode image '{path}': {e}")))?;
        let rgba = decoded.to_rgba8();
        let (width, height) = rgba.dimensions();
        let img = ImageData {
            data: Blob::new(Arc::new(rgba.into_raw())),
            format: ImageFormat::Rgba8,
            alpha_type: ImageAlphaType::Alpha,
            width,
            height,
        };
        self.cache.insert(path.to_string(), img.clone());
        Ok(img)
    }

    /// Backward-compatible alias for [`Self::load_image`].
    pub fn load_png(&mut self, path: &str) -> Result<ImageData, RenderError> {
        self.load_image(path)
    }
}

/// Combined media asset cache reused across frames by [`crate::SceneRenderer`].
#[derive(Default)]
pub struct AssetCache {
    pub images: ImageCache,
    pub svgs: SvgCache,
    pub lotties: LottieCache,
    pub videos: VideoCache,
    pub audio: AudioAnalysisCache,
}

impl AssetCache {
    pub fn new() -> Self {
        Self::default()
    }
}

/// A single resolved particle ready for vector encoding.
#[derive(Debug, Clone, Copy)]
pub struct ParticleDraw {
    pub pos: [f32; 2],
    pub radius: f32,
    pub softness: f32,
    pub color: [f32; 4],
}

/// Resolved fill brush at timestamp `t` (solid color or linear/radial gradient).
#[derive(Debug, Clone)]
pub enum ResolvedFill {
    Solid([f32; 4]),
    LinearGradient {
        start: [f32; 2],
        end: [f32; 2],
        stops: Vec<(f32, [f32; 4])>,
    },
    RadialGradient {
        center: [f32; 2],
        radius: f32,
        stops: Vec<(f32, [f32; 4])>,
    },
}

/// Resolved stroke outline style at timestamp `t`.
#[derive(Debug, Clone)]
pub struct ResolvedStroke {
    pub color: [f32; 4],
    pub width: f32,
    pub line_cap: LineCap,
    pub line_join: LineJoin,
    pub dash: Vec<f32>,
    pub dash_offset: f32,
}

/// Resolved vector clip shape in group-local coordinates at timestamp `t`.
#[derive(Debug, Clone)]
pub enum ResolvedClip {
    Rect {
        width: f32,
        height: f32,
        radius: f32,
        offset: [f32; 2],
    },
    Circle {
        radius: f32,
        offset: [f32; 2],
    },
    Path {
        path: BezPath,
        offset: [f32; 2],
    },
}

/// Resolved automatic background box / pill for a [`DrawKind::Text`] primitive.
#[derive(Debug, Clone)]
pub struct ResolvedTextBackground {
    pub fill: ResolvedFill,
    pub padding: [f32; 2],
    pub radius: f32,
    pub stroke: Option<ResolvedStroke>,
}

/// Resolved drawable primitive with parsed colors, gradients, strokes, images, and text layout.
#[derive(Debug, Clone)]
pub enum DrawKind {
    Rect {
        width: f32,
        height: f32,
        radius: f32,
        fill: Option<ResolvedFill>,
        stroke: Option<ResolvedStroke>,
        trim_start: f32,
        trim_end: f32,
    },
    Circle {
        radius: f32,
        fill: Option<ResolvedFill>,
        stroke: Option<ResolvedStroke>,
        trim_start: f32,
        trim_end: f32,
    },
    Path {
        path: BezPath,
        fill: Option<ResolvedFill>,
        stroke: Option<ResolvedStroke>,
        trim_start: f32,
        trim_end: f32,
    },
    Text {
        layout: TextLayout,
        /// Index `0` is the block's default fill; indices `1..` are span-specific fill overrides.
        fills: Vec<ResolvedFill>,
        background: Option<ResolvedTextBackground>,
    },
    Particles {
        items: Vec<ParticleDraw>,
    },
    Image {
        image: ImageData,
        width: f32,
        height: f32,
        radius: f32,
    },
    Svg {
        tree: Arc<usvg::Tree>,
        width: f32,
        height: f32,
    },
    Lottie {
        anim: Arc<LottieAnim>,
        frame: f64,
        width: f32,
        height: f32,
    },
    Group {
        children: Vec<LayerDraw>,
        clip: Option<ResolvedClip>,
        mask: Option<Box<LayerDraw>>,
    },
}

/// A resolved visual layer with its ID, world affine transform, opacity, and blend mode.
#[derive(Debug, Clone)]
pub struct LayerDraw {
    pub id: String,
    pub transform: Affine,
    pub opacity: f32,
    pub blend_mode: BlendMode,
    pub kind: DrawKind,
}

/// Per-layer bounding box and canvas visibility diagnostic produced by [`inspect_frame`].
#[derive(Debug, Clone, Serialize)]
pub struct LayerBoundsReport {
    pub id: String,
    pub shape: &'static str,
    /// Axis-aligned bounding box `[x0, y0, x1, y1]` in canvas pixels.
    pub bounds: [f32; 4],
    pub width: f32,
    pub height: f32,
    /// `true` when the layer lies completely outside `[0, canvas_w] × [0, canvas_h]`.
    pub out_of_canvas: bool,
    /// `true` when the layer intersects the canvas edge (partially off-screen).
    pub partially_clipped: bool,
}

/// Pairwise AABB overlap between two active layers reported by [`inspect_frame`].
#[derive(Debug, Clone, Serialize)]
pub struct LayerOverlap {
    pub a: String,
    pub b: String,
    /// Intersection box `[x0, y0, x1, y1]` in canvas pixels.
    pub intersection: [f32; 4],
    /// Intersection area in square pixels.
    pub area: f32,
}

/// Pure-CPU layout and bounding-box inspection report at timestamp `t`.
#[derive(Debug, Clone, Serialize)]
pub struct FrameInspection {
    pub t: f64,
    pub canvas: [u32; 2],
    pub active_layers: Vec<LayerBoundsReport>,
    pub out_of_canvas_ids: Vec<String>,
    pub overlaps: Vec<LayerOverlap>,
}

/// Pure-CPU evaluation result for a single timestamp in back-to-front z-order.
#[derive(Debug, Clone)]
pub struct BuiltFrame {
    pub background: [f32; 4],
    pub items: Vec<FrameItem>,
}

/// A render pass item in a [`BuiltFrame`].
#[derive(Debug, Clone)]
pub enum FrameItem {
    /// Contiguous sequence of layers without active effects, batched into one `vello::Scene`.
    Run { layers: Vec<LayerDraw> },
    /// Single layer with active effects rendered to an offscreen buffer and processed via compute.
    Effect {
        layer: Box<LayerDraw>,
        plan: EffectPlan,
        region: [u32; 4],
    },
}

/// Evaluated per-layer post-processing parameters at timestamp `t`.
#[derive(Debug, Clone, Default)]
pub struct EffectPlan {
    pub blur: Option<f32>,
    pub glow: Option<GlowPlan>,
    pub shadow: Option<ShadowPlan>,
    pub motion_blur: Option<MotionBlurPlan>,
}

impl EffectPlan {
    pub fn is_empty(&self) -> bool {
        self.blur.is_none()
            && self.glow.is_none()
            && self.shadow.is_none()
            && self.motion_blur.is_none()
    }
}

/// Evaluated glow effect parameters (supports optional dual-color outer halo).
#[derive(Debug, Clone, Copy)]
pub struct GlowPlan {
    pub color: [f32; 3],
    pub color_outer: Option<[f32; 3]>,
    pub intensity: f32,
    pub radius: f32,
}

/// Evaluated directional motion blur parameters.
#[derive(Debug, Clone, Copy)]
pub struct MotionBlurPlan {
    pub angle_rad: f32,
    pub distance: f32,
}

/// Evaluated drop shadow effect parameters.
#[derive(Debug, Clone, Copy)]
pub struct ShadowPlan {
    pub color: [f32; 3],
    pub alpha: f32,
    pub offset: [f32; 2],
    pub radius: f32,
}

/// Gaussian kernel sigma: half the scene blur radius, clamped to a minimum of `0.5`.
pub fn gaussian_sigma(radius: f32) -> f32 {
    (radius * 0.5).max(0.5)
}

/// Number of kernel taps per side for a given blur radius (capped at 64 to match the shader).
pub fn gaussian_taps(radius: f32) -> u32 {
    let sigma = gaussian_sigma(radius);
    (3.0 * sigma).ceil().clamp(1.0, 64.0) as u32
}

/// Evaluates a layer's effect tracks at timestamp `t` into an [`EffectPlan`].
pub fn resolve_effect_plan(
    effects: &[scene_core::Effect],
    t: f64,
    layer_id: &str,
) -> Result<EffectPlan, RenderError> {
    let mut plan = EffectPlan::default();
    for effect in effects {
        match effect {
            scene_core::Effect::Blur { radius } => {
                let rad = radius.sample(t, 0.0).clamp(0.0, 40.0);
                if rad > 0.0 {
                    plan.blur = Some(rad);
                }
            }
            scene_core::Effect::Glow { radius, intensity, color, color_outer } => {
                let rad = radius.sample(t, 0.0).clamp(0.0, 40.0);
                let int = intensity.sample(t, 0.8).clamp(0.0, 5.0);
                if rad > 0.0 && int > 0.0 {
                    let c = color
                        .sample_color(t, [1.0, 1.0, 1.0, 1.0])
                        .map_err(|e| RenderError(format!("layer '{layer_id}': {e}")))?;
                    let outer = match color_outer {
                        Some(co) => {
                            let oc = co
                                .sample_color(t, [1.0, 1.0, 1.0, 1.0])
                                .map_err(|e| RenderError(format!("layer '{layer_id}': {e}")))?;
                            Some([oc[0], oc[1], oc[2]])
                        }
                        None => None,
                    };
                    plan.glow = Some(GlowPlan {
                        color: [c[0], c[1], c[2]],
                        color_outer: outer,
                        intensity: int * c[3],
                        radius: rad,
                    });
                }
            }
            scene_core::Effect::DropShadow { radius, offset, color } => {
                let rad = radius.sample(t, 0.0).clamp(0.0, 40.0);
                if rad > 0.0 {
                    let c = color
                        .sample_color(t, [0.0, 0.0, 0.0, 1.0])
                        .map_err(|e| RenderError(format!("layer '{layer_id}': {e}")))?;
                    let off = offset.sample(t, [0.0, 0.0]);
                    plan.shadow = Some(ShadowPlan {
                        color: [c[0], c[1], c[2]],
                        alpha: c[3],
                        offset: off,
                        radius: rad,
                    });
                }
            }
            scene_core::Effect::MotionBlur { angle, distance } => {
                let dist = distance.sample(t, 12.0).clamp(0.0, 64.0);
                if dist > 0.0 {
                    plan.motion_blur = Some(MotionBlurPlan {
                        angle_rad: angle.sample(t, 0.0).to_radians(),
                        distance: dist,
                    });
                }
            }
        }
    }
    Ok(plan)
}

pub(crate) fn to_peniko_color(c: [f32; 4]) -> Color {
    Color::new([
        c[0].clamp(0.0, 1.0),
        c[1].clamp(0.0, 1.0),
        c[2].clamp(0.0, 1.0),
        c[3].clamp(0.0, 1.0),
    ])
}

fn layer_affine(st: LayerState) -> Affine {
    Affine::translate((st.position[0] as f64, st.position[1] as f64))
        * Affine::rotate(st.rotation as f64)
        * Affine::scale_non_uniform(st.scale[0] as f64, st.scale[1] as f64)
        * Affine::translate((-st.anchor[0] as f64, -st.anchor[1] as f64))
}

fn to_peniko_blend(mode: BlendMode) -> PenikoBlendMode {
    match mode {
        BlendMode::Normal => PenikoBlendMode::new(Mix::Normal, Compose::SrcOver),
        BlendMode::Multiply => PenikoBlendMode::new(Mix::Multiply, Compose::SrcOver),
        BlendMode::Screen => PenikoBlendMode::new(Mix::Screen, Compose::SrcOver),
        BlendMode::Overlay => PenikoBlendMode::new(Mix::Overlay, Compose::SrcOver),
        BlendMode::Add => PenikoBlendMode::new(Mix::Normal, Compose::Plus),
    }
}

fn to_kurbo_stroke(s: &ResolvedStroke) -> Stroke {
    let cap = match s.line_cap {
        LineCap::Butt => Cap::Butt,
        LineCap::Round => Cap::Round,
        LineCap::Square => Cap::Square,
    };
    let join = match s.line_join {
        LineJoin::Miter => Join::Miter,
        LineJoin::Round => Join::Round,
        LineJoin::Bevel => Join::Bevel,
    };
    let mut stroke = Stroke::new(s.width as f64).with_caps(cap).with_join(join);
    if !s.dash.is_empty() {
        stroke = stroke.with_dashes(s.dash_offset as f64, s.dash.iter().map(|&d| d as f64));
    }
    stroke
}

fn resolved_fill_to_brush(fill: &ResolvedFill, opacity: f32) -> Brush {
    match fill {
        ResolvedFill::Solid(c) => {
            Brush::Solid(to_peniko_color([c[0], c[1], c[2], c[3] * opacity]))
        }
        ResolvedFill::LinearGradient { start, end, stops } => {
            let color_stops: Vec<(f32, Color)> = stops
                .iter()
                .map(|&(off, c)| (off, to_peniko_color([c[0], c[1], c[2], c[3] * opacity])))
                .collect();
            let grad = Gradient::new_linear((start[0], start[1]), (end[0], end[1]))
                .with_stops(color_stops.as_slice());
            Brush::Gradient(grad)
        }
        ResolvedFill::RadialGradient { center, radius, stops } => {
            let color_stops: Vec<(f32, Color)> = stops
                .iter()
                .map(|&(off, c)| (off, to_peniko_color([c[0], c[1], c[2], c[3] * opacity])))
                .collect();
            let grad = Gradient::new_radial((center[0], center[1]), *radius)
                .with_stops(color_stops.as_slice());
            Brush::Gradient(grad)
        }
    }
}

/// Trims a [`BezPath`] to the normalized arc-length interval `[start, end]` (`0.0..=1.0`).
pub fn trim_bez_path(path: &BezPath, start: f32, end: f32) -> BezPath {
    let s = start.clamp(0.0, 1.0) as f64;
    let e = end.clamp(0.0, 1.0) as f64;
    if s <= 0.0 && e >= 1.0 {
        return path.clone();
    }
    if e <= s {
        return BezPath::new();
    }
    const ARCLEN_ACCURACY: f64 = 1e-3;
    let segs: Vec<(peniko::kurbo::PathSeg, f64)> = path
        .segments()
        .map(|seg| (seg, seg.arclen(ARCLEN_ACCURACY)))
        .collect();
    let total_len: f64 = segs.iter().map(|(_, l)| *l).sum();
    if total_len <= 0.0 {
        return BezPath::new();
    }
    let s_len = total_len * s;
    let e_len = total_len * e;
    let mut cur_len = 0.0;
    let mut out_segs = Vec::new();
    for (seg, seg_len) in segs {
        let next_len = cur_len + seg_len;
        if seg_len > 0.0 && next_len > s_len && cur_len < e_len {
            let t0 = if s_len <= cur_len {
                0.0
            } else {
                seg.inv_arclen(s_len - cur_len, ARCLEN_ACCURACY)
            };
            let t1 = if e_len >= next_len {
                1.0
            } else {
                seg.inv_arclen(e_len - cur_len, ARCLEN_ACCURACY)
            };
            if t1 > t0 {
                out_segs.push(seg.subsegment(t0..t1));
            }
        }
        cur_len = next_len;
    }
    BezPath::from_path_segments(out_segs.into_iter())
}

fn resolve_fill(
    fill: &scene_core::Fill,
    t: f64,
    layer_id: &str,
) -> Result<ResolvedFill, RenderError> {
    match fill {
        scene_core::Fill::Solid(track) => {
            let c = track
                .sample_color(t, [1.0, 1.0, 1.0, 1.0])
                .map_err(|e| RenderError(format!("layer '{layer_id}': {e}")))?;
            Ok(ResolvedFill::Solid(c))
        }
        scene_core::Fill::Gradient(spec) => match spec {
            scene_core::GradientSpec::Linear { start, end, stops } => {
                let mut resolved_stops = Vec::with_capacity(stops.len());
                for s in stops {
                    let c = s
                        .color
                        .sample_color(t, [1.0, 1.0, 1.0, 1.0])
                        .map_err(|e| RenderError(format!("layer '{layer_id}': {e}")))?;
                    resolved_stops.push((s.offset.clamp(0.0, 1.0), c));
                }
                Ok(ResolvedFill::LinearGradient {
                    start: *start,
                    end: *end,
                    stops: resolved_stops,
                })
            }
            scene_core::GradientSpec::Radial { center, radius, stops } => {
                let mut resolved_stops = Vec::with_capacity(stops.len());
                for s in stops {
                    let c = s
                        .color
                        .sample_color(t, [1.0, 1.0, 1.0, 1.0])
                        .map_err(|e| RenderError(format!("layer '{layer_id}': {e}")))?;
                    resolved_stops.push((s.offset.clamp(0.0, 1.0), c));
                }
                Ok(ResolvedFill::RadialGradient {
                    center: *center,
                    radius: *radius,
                    stops: resolved_stops,
                })
            }
        },
    }
}

fn resolve_stroke(
    stroke: &scene_core::StrokeStyle,
    t: f64,
    layer_id: &str,
) -> Result<Option<ResolvedStroke>, RenderError> {
    let width = stroke.width.sample(t, 2.0).max(0.0);
    if width <= 0.0 {
        return Ok(None);
    }
    let color = stroke
        .color
        .sample_color(t, [1.0, 1.0, 1.0, 1.0])
        .map_err(|e| RenderError(format!("layer '{layer_id}': {e}")))?;
    let dash_offset = stroke.dash_offset.sample(t, 0.0);
    Ok(Some(ResolvedStroke {
        color,
        width,
        line_cap: stroke.line_cap,
        line_join: stroke.line_join,
        dash: stroke.dash.clone(),
        dash_offset,
    }))
}

fn resolve_clip(
    clip: &scene_core::ClipShape,
    t: f64,
    layer_id: &str,
) -> Result<ResolvedClip, RenderError> {
    match clip {
        scene_core::ClipShape::Rect { width, height, radius, position } => Ok(ResolvedClip::Rect {
            width: *width,
            height: *height,
            radius: radius.min(0.5 * width.min(*height)),
            offset: position.sample(t, [0.0, 0.0]),
        }),
        scene_core::ClipShape::Circle { radius, position } => Ok(ResolvedClip::Circle {
            radius: *radius,
            offset: position.sample(t, [0.0, 0.0]),
        }),
        scene_core::ClipShape::Path { d, position } => {
            let path = BezPath::from_svg(d)
                .map_err(|e| RenderError(format!("layer '{layer_id}': invalid clip path: {e}")))?;
            Ok(ResolvedClip::Path {
                path,
                offset: position.sample(t, [0.0, 0.0]),
            })
        }
    }
}

/// Computes the exact world-space AABB `[x0, y0, x1, y1]` of a [`LayerDraw`] without extra padding.
pub fn tight_aabb_layer(draw: &LayerDraw) -> Option<[f32; 4]> {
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
        [min_x as f32, min_y as f32, max_x as f32, max_y as f32]
    };

    match &draw.kind {
        DrawKind::Rect { width, height, stroke, .. } => {
            let pad = stroke.as_ref().map_or(0.0, |s| s.width * 0.5);
            Some(transform_box(
                -width * 0.5 - pad,
                -height * 0.5 - pad,
                width * 0.5 + pad,
                height * 0.5 + pad,
            ))
        }
        DrawKind::Image { width, height, .. }
        | DrawKind::Svg { width, height, .. }
        | DrawKind::Lottie { width, height, .. } => {
            Some(transform_box(-width * 0.5, -height * 0.5, width * 0.5, height * 0.5))
        }
        DrawKind::Circle { radius, stroke, .. } => {
            let pad = stroke.as_ref().map_or(0.0, |s| s.width * 0.5);
            let r = *radius + pad;
            Some(transform_box(-r, -r, r, r))
        }
        DrawKind::Path { path, stroke, .. } => {
            let bb = path.bounding_box();
            if bb.width() == 0.0 && bb.height() == 0.0 && path.elements().is_empty() {
                return None;
            }
            let pad = stroke.as_ref().map_or(0.0, |s| s.width * 0.5);
            Some(transform_box(
                bb.x0 as f32 - pad,
                bb.y0 as f32 - pad,
                bb.x1 as f32 + pad,
                bb.y1 as f32 + pad,
            ))
        }
        DrawKind::Text { layout, background, .. } => {
            if layout.runs.is_empty() && background.is_none() {
                return None;
            }
            let [x0, y0, x1, y1] = layout.bounds;
            let (pad_x, pad_y) = match background {
                Some(bg) => {
                    let sp = bg.stroke.as_ref().map_or(0.0, |s| s.width * 0.5);
                    (bg.padding[0] + sp, bg.padding[1] + sp)
                }
                None => (0.0, 0.0),
            };
            Some(transform_box(x0 - pad_x, y0 - pad_y, x1 + pad_x, y1 + pad_y))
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
                let r = p.radius + p.softness;
                min_x = min_x.min(pt.x as f32 - r);
                min_y = min_y.min(pt.y as f32 - r);
                max_x = max_x.max(pt.x as f32 + r);
                max_y = max_y.max(pt.y as f32 + r);
            }
            Some([min_x, min_y, max_x, max_y])
        }
        DrawKind::Group { children, .. } => {
            let mut min_x = f32::INFINITY;
            let mut min_y = f32::INFINITY;
            let mut max_x = f32::NEG_INFINITY;
            let mut max_y = f32::NEG_INFINITY;
            let mut found = false;
            for child in children {
                if let Some([x0, y0, x1, y1]) = tight_aabb_layer(child) {
                    min_x = min_x.min(x0);
                    min_y = min_y.min(y0);
                    max_x = max_x.max(x1);
                    max_y = max_y.max(y1);
                    found = true;
                }
            }
            found.then_some([min_x, min_y, max_x, max_y])
        }
    }
}

fn aabb_layer(draw: &LayerDraw) -> Option<[f32; 4]> {
    let [x0, y0, x1, y1] = tight_aabb_layer(draw)?;
    Some([x0 - 4.0, y0 - 4.0, x1 + 4.0, y1 + 4.0])
}

fn prepend_affine(draw: &mut LayerDraw, prefix: Affine) {
    draw.transform = prefix * draw.transform;
    if let DrawKind::Group { children, mask, .. } = &mut draw.kind {
        for child in children {
            prepend_affine(child, prefix);
        }
        if let Some(m) = mask {
            prepend_affine(m, prefix);
        }
    }
}

fn apply_group_layout(children: &mut [LayerDraw], layout: &GroupLayout, world_xform: Affine) {
    let boxes: Vec<Option<[f32; 4]>> = children.iter().map(tight_aabb_layer).collect();
    let [px, py] = layout.padding.to_xy();
    let measured_count = boxes.iter().filter(|b| b.is_some()).count();
    if measured_count == 0 {
        for child in children {
            prepend_affine(child, world_xform);
        }
        return;
    }

    match layout.direction {
        LayoutDirection::Row => {
            let total_child_w: f32 = boxes
                .iter()
                .flatten()
                .map(|b| (b[2] - b[0]).max(0.0))
                .sum();
            let max_h: f32 = boxes
                .iter()
                .flatten()
                .map(|b| (b[3] - b[1]).max(0.0))
                .fold(0.0f32, f32::max);
            let total_w = total_child_w + layout.gap * (measured_count.saturating_sub(1) as f32) + 2.0 * px;
            let mut cur_x = -total_w * 0.5 + px;

            for (child, bb) in children.iter_mut().zip(boxes) {
                let Some([x0, y0, x1, y1]) = bb else {
                    prepend_affine(child, world_xform);
                    continue;
                };
                let w = (x1 - x0).max(0.0);
                let cy = (y0 + y1) * 0.5;
                let dx = cur_x - x0;
                let dy = match layout.align {
                    LayoutAlign::Start => -max_h * 0.5 - y0,
                    LayoutAlign::Center => -cy,
                    LayoutAlign::End => max_h * 0.5 - y1,
                };
                prepend_affine(child, world_xform * Affine::translate((dx as f64, dy as f64)));
                cur_x += w + layout.gap;
            }
        }
        LayoutDirection::Column => {
            let total_child_h: f32 = boxes
                .iter()
                .flatten()
                .map(|b| (b[3] - b[1]).max(0.0))
                .sum();
            let max_w: f32 = boxes
                .iter()
                .flatten()
                .map(|b| (b[2] - b[0]).max(0.0))
                .fold(0.0f32, f32::max);
            let total_h = total_child_h + layout.gap * (measured_count.saturating_sub(1) as f32) + 2.0 * py;
            let mut cur_y = -total_h * 0.5 + py;

            for (child, bb) in children.iter_mut().zip(boxes) {
                let Some([x0, y0, x1, y1]) = bb else {
                    prepend_affine(child, world_xform);
                    continue;
                };
                let h = (y1 - y0).max(0.0);
                let cx = (x0 + x1) * 0.5;
                let dx = match layout.align {
                    LayoutAlign::Start => -max_w * 0.5 - x0,
                    LayoutAlign::Center => -cx,
                    LayoutAlign::End => max_w * 0.5 - x1,
                };
                let dy = cur_y - y0;
                prepend_affine(child, world_xform * Affine::translate((dx as f64, dy as f64)));
                cur_y += h + layout.gap;
            }
        }
    }
}

fn compute_effect_region(
    draw: &LayerDraw,
    plan: &EffectPlan,
    canvas_w: u32,
    canvas_h: u32,
) -> [u32; 4] {
    let Some([min_x, min_y, max_x, max_y]) = aabb_layer(draw) else {
        return [0, 0, 0, 0];
    };
    if canvas_w == 0 || canvas_h == 0 {
        return [0, 0, 0, 0];
    }

    let mut max_taps = 0u32;
    if let Some(r) = plan.blur {
        max_taps = max_taps.max(gaussian_taps(r));
    }
    if let Some(g) = &plan.glow {
        max_taps = max_taps.max(gaussian_taps(g.radius));
    }
    let mut pad_l = max_taps as f32;
    let mut pad_r = max_taps as f32;
    let mut pad_t = max_taps as f32;
    let mut pad_b = max_taps as f32;
    if let Some(sh) = &plan.shadow {
        let ks = gaussian_taps(sh.radius) as f32;
        pad_l = pad_l.max(ks + (-sh.offset[0]).max(0.0));
        pad_r = pad_r.max(ks + sh.offset[0].max(0.0));
        pad_t = pad_t.max(ks + (-sh.offset[1]).max(0.0));
        pad_b = pad_b.max(ks + sh.offset[1].max(0.0));
    }
    if let Some(mb) = &plan.motion_blur {
        let half_x = (mb.angle_rad.cos().abs() * mb.distance * 0.5).ceil();
        let half_y = (mb.angle_rad.sin().abs() * mb.distance * 0.5).ceil();
        pad_l = pad_l.max(half_x);
        pad_r = pad_r.max(half_x);
        pad_t = pad_t.max(half_y);
        pad_b = pad_b.max(half_y);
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

/// Evaluates `scene` at timestamp `t` into a z-ordered [`BuiltFrame`].
pub fn build_frame(
    scene: &Scene,
    t: f64,
    text_engine: &mut TextEngine,
) -> Result<BuiltFrame, RenderError> {
    let mut assets = AssetCache::new();
    build_frame_with_assets(scene, t, text_engine, &mut assets)
}

/// Evaluates the scene-level 2D camera transform around the canvas center.
fn camera_affine(scene: &Scene, t: f64) -> Affine {
    let Some(cam) = &scene.camera else {
        return Affine::IDENTITY;
    };
    let pan = cam.position.sample(t, [0.0, 0.0]);
    let zoom = cam.zoom.sample(t, 1.0).max(1e-4) as f64;
    let rot_rad = cam.rotation.sample(t, 0.0).to_radians() as f64;
    let cx = scene.width as f64 * 0.5;
    let cy = scene.height as f64 * 0.5;
    Affine::translate((cx, cy))
        * Affine::scale(zoom)
        * Affine::rotate(-rot_rad)
        * Affine::translate((-cx - pan[0] as f64, -cy - pan[1] as f64))
}

/// Active wipe clip returned by [`apply_transitions`] when a `wipe_*` preset is mid-transition.
#[derive(Debug, Clone, Copy)]
struct WipeClipSpec {
    kind: TransitionKind,
    /// Visible fraction in `0.0..=1.0`.
    progress: f32,
}

fn apply_audio_reactive(
    scene: &Scene,
    layer: &Layer,
    st: &mut LayerState,
    t: f64,
    assets: &mut AssetCache,
) -> Result<(), RenderError> {
    for binding in &layer.audio_reactive {
        let energy = assets.audio.sample_binding(scene, binding, t)?;
        let delta = energy * binding.gain + binding.offset;
        let clamp_val = |v: f32| -> f32 {
            let v = binding.min.map_or(v, |mn| v.max(mn));
            binding.max.map_or(v, |mx| v.min(mx))
        };
        match binding.target {
            AudioReactiveTarget::Scale => {
                st.scale[0] = clamp_val(st.scale[0] + delta);
                st.scale[1] = clamp_val(st.scale[1] + delta);
            }
            AudioReactiveTarget::ScaleX => {
                st.scale[0] = clamp_val(st.scale[0] + delta);
            }
            AudioReactiveTarget::ScaleY => {
                st.scale[1] = clamp_val(st.scale[1] + delta);
            }
            AudioReactiveTarget::Opacity => {
                st.opacity = clamp_val(st.opacity + delta).clamp(0.0, 1.0);
            }
            AudioReactiveTarget::PositionX => {
                st.position[0] = clamp_val(st.position[0] + delta);
            }
            AudioReactiveTarget::PositionY => {
                st.position[1] = clamp_val(st.position[1] + delta);
            }
            AudioReactiveTarget::Rotation => {
                let deg = clamp_val(st.rotation.to_degrees() + delta);
                st.rotation = deg.to_radians();
            }
        }
    }
    Ok(())
}

/// Evaluates `transition_in` and `transition_out` for `layer`, mutating `st` and
/// optionally returning a world-space wipe clip when a `wipe_*` transition is active.
fn apply_transitions(
    layer: &Layer,
    scene_duration: f64,
    st: &mut LayerState,
    t: f64,
) -> Option<WipeClipSpec> {
    let mut wipe: Option<WipeClipSpec> = None;
    let start = layer.start.unwrap_or(0.0);
    let end = layer.end.unwrap_or(scene_duration);

    let mut apply_one = |tr: &Transition, is_in: bool| {
        if tr.duration <= 0.0 {
            return;
        }
        let raw_u = if is_in {
            if t >= start + tr.duration {
                return;
            }
            ((t - start) / tr.duration).clamp(0.0, 1.0)
        } else {
            if t <= end - tr.duration {
                return;
            }
            ((end - t) / tr.duration).clamp(0.0, 1.0)
        };
        let p = tr.easing.eval(raw_u) as f32;
        let inv = 1.0 - p;
        let dist = tr.distance.unwrap_or(120.0);
        match tr.kind {
            TransitionKind::Fade => {
                st.opacity = (st.opacity * p).clamp(0.0, 1.0);
            }
            TransitionKind::SlideLeft => {
                let sign = if is_in { 1.0 } else { -1.0 };
                st.position[0] += sign * inv * dist;
                st.opacity = (st.opacity * p).clamp(0.0, 1.0);
            }
            TransitionKind::SlideRight => {
                let sign = if is_in { -1.0 } else { 1.0 };
                st.position[0] += sign * inv * dist;
                st.opacity = (st.opacity * p).clamp(0.0, 1.0);
            }
            TransitionKind::SlideUp => {
                let sign = if is_in { 1.0 } else { -1.0 };
                st.position[1] += sign * inv * dist;
                st.opacity = (st.opacity * p).clamp(0.0, 1.0);
            }
            TransitionKind::SlideDown => {
                let sign = if is_in { -1.0 } else { 1.0 };
                st.position[1] += sign * inv * dist;
                st.opacity = (st.opacity * p).clamp(0.0, 1.0);
            }
            TransitionKind::ZoomIn => {
                let s = p.max(0.0);
                st.scale[0] *= s;
                st.scale[1] *= s;
                st.opacity = (st.opacity * p).clamp(0.0, 1.0);
            }
            TransitionKind::ZoomOut => {
                let s = 1.0 + 0.5 * inv;
                st.scale[0] *= s;
                st.scale[1] *= s;
                st.opacity = (st.opacity * p).clamp(0.0, 1.0);
            }
            TransitionKind::WipeLeft
            | TransitionKind::WipeRight
            | TransitionKind::WipeUp
            | TransitionKind::WipeDown => {
                wipe = Some(WipeClipSpec { kind: tr.kind, progress: p.clamp(0.0, 1.0) });
            }
        }
    };

    if let Some(tr) = &layer.transition_in {
        apply_one(tr, true);
    }
    if let Some(tr) = &layer.transition_out {
        apply_one(tr, false);
    }
    wipe
}

/// Wraps `draw` in a clipped group matching its world AABB cropped by `wipe`.
fn wrap_with_wipe(draw: LayerDraw, wipe: WipeClipSpec) -> Option<LayerDraw> {
    if wipe.progress <= 1e-4 {
        return None;
    }
    if wipe.progress >= 1.0 - 1e-4 {
        return Some(draw);
    }
    let [x0, y0, x1, y1] = tight_aabb_layer(&draw)?;
    let w = (x1 - x0).max(0.0);
    let h = (y1 - y0).max(0.0);
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    let (cx0, cy0, cx1, cy1) = match wipe.kind {
        TransitionKind::WipeRight => (x0, y0, x0 + w * wipe.progress, y1),
        TransitionKind::WipeLeft => (x1 - w * wipe.progress, y0, x1, y1),
        TransitionKind::WipeDown => (x0, y0, x1, y0 + h * wipe.progress),
        TransitionKind::WipeUp => (x0, y1 - h * wipe.progress, x1, y1),
        _ => (x0, y0, x1, y1),
    };
    let cw = (cx1 - cx0).max(0.0);
    let ch = (cy1 - cy0).max(0.0);
    let clip = ResolvedClip::Rect {
        width: cw,
        height: ch,
        radius: 0.0,
        offset: [(cx0 + cx1) * 0.5, (cy0 + cy1) * 0.5],
    };
    let id = draw.id.clone();
    Some(LayerDraw {
        id,
        transform: Affine::IDENTITY,
        opacity: 1.0,
        blend_mode: BlendMode::Normal,
        kind: DrawKind::Group {
            children: vec![draw],
            clip: Some(clip),
            mask: None,
        },
    })
}

/// Evaluates `scene` at timestamp `t`, reusing `assets` (images, SVGs, Lotties, videos, audio) across frames.
pub fn build_frame_with_assets(
    scene: &Scene,
    t: f64,
    text_engine: &mut TextEngine,
    assets: &mut AssetCache,
) -> Result<BuiltFrame, RenderError> {
    let bg = parse_color_hex(&scene.background)
        .map_err(|e| RenderError(format!("invalid background color: {e}")))?
        .to_array();

    let cam_xform = camera_affine(scene, t);
    let mut items: Vec<FrameItem> = Vec::new();
    let mut run_layers: Vec<LayerDraw> = Vec::new();

    collect_layers(
        scene,
        &scene.layers,
        cam_xform,
        true,
        1.0,
        t,
        text_engine,
        assets,
        &mut run_layers,
        &mut items,
    )?;

    if !run_layers.is_empty() {
        items.push(FrameItem::Run { layers: run_layers });
    }

    Ok(BuiltFrame { background: bg, items })
}

#[allow(clippy::too_many_arguments)]
fn build_leaf_draw(
    scene: &Scene,
    layer: &Layer,
    st: LayerState,
    parent_xform: Affine,
    eff_opacity: f32,
    t: f64,
    text_engine: &mut TextEngine,
    assets: &mut AssetCache,
) -> Result<Option<LayerDraw>, RenderError> {
    let world_xform = parent_xform * layer_affine(st);
    let kind = match &layer.shape {
        scene_core::Shape::Rect {
            width,
            height,
            radius,
            fill,
            stroke,
            trim_start,
            trim_end,
        } => {
            let resolved_fill = fill
                .as_ref()
                .map(|f| resolve_fill(f, t, &layer.id))
                .transpose()?;
            let resolved_stroke = stroke
                .as_ref()
                .map(|s| resolve_stroke(s, t, &layer.id))
                .transpose()?
                .flatten();
            if resolved_fill.is_none() && resolved_stroke.is_none() {
                return Ok(None);
            }
            DrawKind::Rect {
                width: *width,
                height: *height,
                radius: radius.min(0.5 * width.min(*height)),
                fill: resolved_fill,
                stroke: resolved_stroke,
                trim_start: trim_start.sample(t, 0.0).clamp(0.0, 1.0),
                trim_end: trim_end.sample(t, 1.0).clamp(0.0, 1.0),
            }
        }
        scene_core::Shape::Circle { radius, fill, stroke, trim_start, trim_end } => {
            let resolved_fill = fill
                .as_ref()
                .map(|f| resolve_fill(f, t, &layer.id))
                .transpose()?;
            let resolved_stroke = stroke
                .as_ref()
                .map(|s| resolve_stroke(s, t, &layer.id))
                .transpose()?
                .flatten();
            if resolved_fill.is_none() && resolved_stroke.is_none() {
                return Ok(None);
            }
            DrawKind::Circle {
                radius: *radius,
                fill: resolved_fill,
                stroke: resolved_stroke,
                trim_start: trim_start.sample(t, 0.0).clamp(0.0, 1.0),
                trim_end: trim_end.sample(t, 1.0).clamp(0.0, 1.0),
            }
        }
        scene_core::Shape::Path { d, fill, stroke, trim_start, trim_end } => {
            let path = BezPath::from_svg(d)
                .map_err(|e| RenderError(format!("layer '{}': invalid SVG path: {e}", layer.id)))?;
            let resolved_fill = fill
                .as_ref()
                .map(|f| resolve_fill(f, t, &layer.id))
                .transpose()?;
            let resolved_stroke = stroke
                .as_ref()
                .map(|s| resolve_stroke(s, t, &layer.id))
                .transpose()?
                .flatten();
            if resolved_fill.is_none() && resolved_stroke.is_none() {
                return Ok(None);
            }
            DrawKind::Path {
                path,
                fill: resolved_fill,
                stroke: resolved_stroke,
                trim_start: trim_start.sample(t, 0.0).clamp(0.0, 1.0),
                trim_end: trim_end.sample(t, 1.0).clamp(0.0, 1.0),
            }
        }
        scene_core::Shape::Text {
            content,
            spans,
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
            reveal,
            reveal_mode,
            background,
        } => {
            let reveal_val = reveal.sample(t, 1.0).clamp(0.0, 1.0);
            if reveal_val <= 0.0 {
                return Ok(None);
            }
            let mut fills = Vec::with_capacity(1 + spans.len());
            fills.push(resolve_fill(fill, t, &layer.id)?);

            let mut span_specs = Vec::with_capacity(spans.len());
            for span in spans {
                let brush_index = if let Some(sf) = &span.fill {
                    let idx = fills.len();
                    fills.push(resolve_fill(sf, t, &layer.id)?);
                    Some(idx)
                } else {
                    None
                };
                span_specs.push(TextSpanSpec {
                    text: &span.text,
                    font: span.font.as_deref(),
                    size: span.size,
                    font_weight: span.font_weight,
                    letter_spacing: span.letter_spacing,
                    brush_index,
                });
            }

            let layout = text_engine
                .layout_text(&TextSpec {
                    font,
                    content,
                    spans: &span_specs,
                    size: *size,
                    align: *align,
                    max_width: *max_width,
                    direction: *direction,
                    letter_spacing: *letter_spacing,
                    line_height: *line_height,
                    font_weight: *font_weight,
                    fallback_fonts,
                    reveal: reveal_val,
                    reveal_mode: *reveal_mode,
                })
                .map_err(|e| RenderError(format!("layer '{}': {e}", layer.id)))?;
            if layout.runs.is_empty() {
                return Ok(None);
            }
            let resolved_bg = if let Some(bg) = background {
                Some(ResolvedTextBackground {
                    fill: resolve_fill(&bg.fill, t, &layer.id)?,
                    padding: bg.padding.to_xy(),
                    radius: bg.radius,
                    stroke: bg
                        .stroke
                        .as_ref()
                        .map(|s| resolve_stroke(s, t, &layer.id))
                        .transpose()?
                        .flatten(),
                })
            } else {
                None
            };
            DrawKind::Text { layout, fills, background: resolved_bg }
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
            turbulence,
            turbulence_freq,
        } => {
            let cs = parse_color_hex(color_start)
                .map_err(|e| RenderError(format!("layer '{}': {e}", layer.id)))?
                .to_array();
            let ce = parse_color_hex(color_end)
                .map_err(|e| RenderError(format!("layer '{}': {e}", layer.id)))?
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
                turbulence: *turbulence,
                turbulence_freq: *turbulence_freq,
            };
            let particle_scale = (st.scale[0].abs() + st.scale[1].abs()) * 0.5;
            let mut particle_out = Vec::new();
            for p in sample_particles_with_trail(
                &spec,
                |bt| layer.position.sample(bt, [0.0, 0.0]),
                t,
            ) {
                let radius = p.size * particle_scale;
                if radius <= 0.0 || p.color[3] <= 0.0 {
                    continue;
                }
                let soft = p.softness * radius * 0.5;
                particle_out.push(ParticleDraw {
                    pos: p.pos,
                    radius,
                    softness: soft,
                    color: [p.color[0], p.color[1], p.color[2], p.color[3] * eff_opacity],
                });
            }
            if particle_out.is_empty() {
                return Ok(None);
            }
            // Particle positions are already in parent space (emitter.position sampled at birth_t).
            return Ok(Some(LayerDraw {
                id: layer.id.clone(),
                transform: parent_xform,
                opacity: eff_opacity,
                blend_mode: layer.blend_mode,
                kind: DrawKind::Particles { items: particle_out },
            }));
        }
        scene_core::Shape::Image { src, width, height, radius } => {
            let img = assets
                .images
                .load_image(src)
                .map_err(|e| RenderError(format!("layer '{}': {e}", layer.id)))?;
            let (w, h) = resolve_aspect_size(*width, *height, img.width as f32, img.height as f32);
            DrawKind::Image {
                image: img,
                width: w,
                height: h,
                radius: radius.min(0.5 * w.min(h)),
            }
        }
        scene_core::Shape::Svg { src, width, height } => {
            let tree = assets
                .svgs
                .load_svg(src)
                .map_err(|e| RenderError(format!("layer '{}': {e}", layer.id)))?;
            let sz = tree.size();
            let (w, h) = resolve_aspect_size(*width, *height, sz.width(), sz.height());
            DrawKind::Svg { tree, width: w, height: h }
        }
        scene_core::Shape::Lottie {
            src,
            width,
            height,
            speed,
            loop_playback,
            time_offset,
        } => {
            let anim = assets
                .lotties
                .load_lottie(src)
                .map_err(|e| RenderError(format!("layer '{}': {e}", layer.id)))?;
            let (w, h) = resolve_aspect_size(*width, *height, anim.width, anim.height);
            let local_t = (t - layer.start.unwrap_or(0.0)).max(0.0);
            let frame = anim.frame_at(local_t, *speed, *loop_playback, *time_offset);
            DrawKind::Lottie { anim, frame, width: w, height: h }
        }
        scene_core::Shape::Video {
            src,
            width,
            height,
            radius,
            trim_start,
            speed,
            loop_playback,
        } => {
            let local_t = (t - layer.start.unwrap_or(0.0)).max(0.0);
            let img = assets
                .videos
                .decode_frame(src, local_t, *trim_start, *speed, *loop_playback)
                .map_err(|e| RenderError(format!("layer '{}': {e}", layer.id)))?;
            let (w, h) = resolve_aspect_size(*width, *height, img.width as f32, img.height as f32);
            DrawKind::Image {
                image: img,
                width: w,
                height: h,
                radius: radius.min(0.5 * w.min(h)),
            }
        }
        scene_core::Shape::Group { children, layout, clip, mask } => {
            let resolved_clip = clip
                .as_ref()
                .map(|c| resolve_clip(c, t, &layer.id))
                .transpose()?;
            let resolved_mask = if let Some(mask_layer) = mask {
                if !mask_layer.is_active_at(t) {
                    return Ok(None);
                }
                let mst = mask_layer.sample(t);
                if mst.opacity <= 0.0 || mst.scale[0] == 0.0 || mst.scale[1] == 0.0 {
                    return Ok(None);
                }
                match build_leaf_draw(
                    scene,
                    mask_layer,
                    mst,
                    world_xform,
                    mst.opacity,
                    t,
                    text_engine,
                    assets,
                )? {
                    Some(m) => Some(Box::new(m)),
                    None => return Ok(None),
                }
            } else {
                None
            };

            // When this group uses a composited Vello layer (mask, blend mode, or clip with
            // partial opacity), apply `eff_opacity` at the group layer boundary and keep
            // child parent_opacity = 1.0 so overlapping children composite as one unit.
            let uses_layer_opacity = resolved_mask.is_some()
                || layer.blend_mode != BlendMode::Normal
                || (resolved_clip.is_some() && eff_opacity < 1.0);
            let (child_parent_opacity, group_opacity) = if uses_layer_opacity {
                (1.0, eff_opacity)
            } else {
                (eff_opacity, 1.0)
            };

            let mut flat = Vec::new();
            if let Some(gl) = layout {
                // Measure children in group-local space, then position them via `gl` and transform
                // into world space.
                collect_group_children(
                    scene,
                    children,
                    Affine::IDENTITY,
                    child_parent_opacity,
                    t,
                    text_engine,
                    assets,
                    &mut flat,
                )?;
                if flat.is_empty() {
                    return Ok(None);
                }
                apply_group_layout(&mut flat, gl, world_xform);
            } else {
                collect_group_children(
                    scene,
                    children,
                    world_xform,
                    child_parent_opacity,
                    t,
                    text_engine,
                    assets,
                    &mut flat,
                )?;
                if flat.is_empty() {
                    return Ok(None);
                }
            }
            return Ok(Some(LayerDraw {
                id: layer.id.clone(),
                transform: world_xform,
                opacity: group_opacity,
                blend_mode: layer.blend_mode,
                kind: DrawKind::Group {
                    children: flat,
                    clip: resolved_clip,
                    mask: resolved_mask,
                },
            }));
        }
    };

    Ok(Some(LayerDraw {
        id: layer.id.clone(),
        transform: world_xform,
        opacity: eff_opacity,
        blend_mode: layer.blend_mode,
        kind,
    }))
}

fn resolve_aspect_size(
    width: Option<f32>,
    height: Option<f32>,
    native_w: f32,
    native_h: f32,
) -> (f32, f32) {
    let nw = native_w.max(1.0);
    let nh = native_h.max(1.0);
    match (width, height) {
        (Some(w), Some(h)) => (w, h),
        (Some(w), None) => (w, w * (nh / nw)),
        (None, Some(h)) => (h * (nw / nh), h),
        (None, None) => (nw, nh),
    }
}

#[allow(clippy::too_many_arguments)]
fn collect_group_children(
    scene: &Scene,
    layers: &[Layer],
    parent_xform: Affine,
    parent_opacity: f32,
    t: f64,
    text_engine: &mut TextEngine,
    assets: &mut AssetCache,
    out: &mut Vec<LayerDraw>,
) -> Result<(), RenderError> {
    for layer in layers {
        if !layer.is_active_at(t) {
            continue;
        }
        let mut st = layer.sample(t);
        if !layer.audio_reactive.is_empty() {
            apply_audio_reactive(scene, layer, &mut st, t, assets)?;
        }
        let wipe = apply_transitions(layer, scene.duration, &mut st, t);
        let eff_opacity = (parent_opacity * st.opacity).clamp(0.0, 1.0);
        if eff_opacity <= 0.0 || st.scale[0] == 0.0 || st.scale[1] == 0.0 {
            continue;
        }
        if let Some(d) = build_leaf_draw(
            scene,
            layer,
            st,
            parent_xform,
            eff_opacity,
            t,
            text_engine,
            assets,
        )? {
            let final_draw = match wipe {
                Some(w) => match wrap_with_wipe(d, w) {
                    Some(wrapped) => wrapped,
                    None => continue,
                },
                None => d,
            };
            out.push(final_draw);
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn collect_layers(
    scene: &Scene,
    layers: &[Layer],
    parent_xform: Affine,
    is_root: bool,
    parent_opacity: f32,
    t: f64,
    text_engine: &mut TextEngine,
    assets: &mut AssetCache,
    run_layers: &mut Vec<LayerDraw>,
    items: &mut Vec<FrameItem>,
) -> Result<(), RenderError> {
    for layer in layers {
        if !layer.is_active_at(t) {
            continue;
        }
        let layer_parent_xform = if is_root && layer.fixed {
            Affine::IDENTITY
        } else {
            parent_xform
        };
        let mut st = layer.sample(t);
        if !layer.audio_reactive.is_empty() {
            apply_audio_reactive(scene, layer, &mut st, t, assets)?;
        }
        let wipe = apply_transitions(layer, scene.duration, &mut st, t);
        let eff_opacity = (parent_opacity * st.opacity).clamp(0.0, 1.0);
        if eff_opacity <= 0.0 || st.scale[0] == 0.0 || st.scale[1] == 0.0 {
            continue;
        }

        let plan = resolve_effect_plan(&layer.effects, t, &layer.id)?;

        // Groups without active effects, auto-layout, clipping, masking, wipe, or non-normal blend modes
        // flatten directly into the z-order stream so individual child layers can
        // still run their own post-processing effects.
        if let scene_core::Shape::Group { children, layout, clip, mask } = &layer.shape {
            if plan.is_empty()
                && layout.is_none()
                && clip.is_none()
                && mask.is_none()
                && wipe.is_none()
                && layer.blend_mode == BlendMode::Normal
            {
                let group_xform = layer_parent_xform * layer_affine(st);
                collect_layers(
                    scene,
                    children,
                    group_xform,
                    false,
                    eff_opacity,
                    t,
                    text_engine,
                    assets,
                    run_layers,
                    items,
                )?;
                continue;
            }
        }

        let Some(draw) = build_leaf_draw(
            scene,
            layer,
            st,
            layer_parent_xform,
            eff_opacity,
            t,
            text_engine,
            assets,
        )?
        else {
            continue;
        };

        let draw = match wipe {
            Some(w) => match wrap_with_wipe(draw, w) {
                Some(wrapped) => wrapped,
                None => continue,
            },
            None => draw,
        };

        if plan.is_empty() {
            run_layers.push(draw);
        } else {
            if !run_layers.is_empty() {
                items.push(FrameItem::Run { layers: std::mem::take(run_layers) });
            }
            let region = compute_effect_region(&draw, &plan, scene.width, scene.height);
            if region[2] > region[0] && region[3] > region[1] {
                items.push(FrameItem::Effect { layer: Box::new(draw), plan, region });
            }
        }
    }
    Ok(())
}

fn encode_stroke_for_shape(
    vello_scene: &mut vello::Scene,
    affine: Affine,
    opacity: f32,
    stroke: &ResolvedStroke,
    trim_start: f32,
    trim_end: f32,
    full_shape: &impl KurboShape,
) {
    let kurbo_stroke = to_kurbo_stroke(stroke);
    let brush = to_peniko_color([
        stroke.color[0],
        stroke.color[1],
        stroke.color[2],
        stroke.color[3] * opacity,
    ]);
    if trim_start > 0.0 || trim_end < 1.0 {
        let base_path = full_shape.to_path(0.1);
        let trimmed = trim_bez_path(&base_path, trim_start, trim_end);
        if !trimmed.elements().is_empty() {
            vello_scene.stroke(&kurbo_stroke, affine, brush, None, &trimmed);
        }
    } else {
        vello_scene.stroke(&kurbo_stroke, affine, brush, None, full_shape);
    }
}

fn push_resolved_clip_layer(
    vello_scene: &mut vello::Scene,
    group_xform: Affine,
    clip: &ResolvedClip,
    blend: Option<(PenikoBlendMode, f32)>,
) {
    match clip {
        ResolvedClip::Rect { width, height, radius, offset } => {
            let xform = group_xform * Affine::translate((offset[0] as f64, offset[1] as f64));
            let shape = RoundedRect::new(
                (-width * 0.5) as f64,
                (-height * 0.5) as f64,
                (width * 0.5) as f64,
                (height * 0.5) as f64,
                *radius as f64,
            );
            if let Some((b, alpha)) = blend {
                vello_scene.push_layer(Fill::NonZero, b, alpha, xform, &shape);
            } else {
                vello_scene.push_clip_layer(Fill::NonZero, xform, &shape);
            }
        }
        ResolvedClip::Circle { radius, offset } => {
            let xform = group_xform * Affine::translate((offset[0] as f64, offset[1] as f64));
            let shape = Circle::new((0.0, 0.0), *radius as f64);
            if let Some((b, alpha)) = blend {
                vello_scene.push_layer(Fill::NonZero, b, alpha, xform, &shape);
            } else {
                vello_scene.push_clip_layer(Fill::NonZero, xform, &shape);
            }
        }
        ResolvedClip::Path { path, offset } => {
            let xform = group_xform * Affine::translate((offset[0] as f64, offset[1] as f64));
            if let Some((b, alpha)) = blend {
                vello_scene.push_layer(Fill::NonZero, b, alpha, xform, path);
            } else {
                vello_scene.push_clip_layer(Fill::NonZero, xform, path);
            }
        }
    }
}

/// Encodes a [`LayerDraw`] into vector primitives on `vello_scene`.
pub(crate) fn encode_layer_draw(
    vello_scene: &mut vello::Scene,
    draw: &LayerDraw,
    canvas_rect: Rect,
) {
    let affine = draw.transform;
    let opacity = draw.opacity;

    if let DrawKind::Group { children, clip, mask } = &draw.kind {
        let needs_blend_layer =
            mask.is_some() || draw.blend_mode != BlendMode::Normal || opacity < 1.0;
        let pushed_outer = if let Some(c) = clip {
            if needs_blend_layer {
                push_resolved_clip_layer(
                    vello_scene,
                    affine,
                    c,
                    Some((to_peniko_blend(draw.blend_mode), opacity)),
                );
            } else {
                push_resolved_clip_layer(vello_scene, affine, c, None);
            }
            true
        } else if needs_blend_layer {
            vello_scene.push_layer(
                Fill::NonZero,
                to_peniko_blend(draw.blend_mode),
                opacity,
                Affine::IDENTITY,
                &canvas_rect,
            );
            true
        } else {
            false
        };

        for child in children {
            encode_layer_draw(vello_scene, child, canvas_rect);
        }

        if let Some(mask_layer) = mask {
            vello_scene.push_luminance_mask_layer(
                Fill::NonZero,
                1.0,
                Affine::IDENTITY,
                &canvas_rect,
            );
            encode_layer_draw(vello_scene, mask_layer, canvas_rect);
            vello_scene.pop_layer();
        }

        if pushed_outer {
            vello_scene.pop_layer();
        }
        return;
    }

    let pushed_blend = if draw.blend_mode != BlendMode::Normal {
        vello_scene.push_layer(
            Fill::NonZero,
            to_peniko_blend(draw.blend_mode),
            1.0,
            Affine::IDENTITY,
            &canvas_rect,
        );
        true
    } else {
        false
    };

    match &draw.kind {
        DrawKind::Rect {
            width,
            height,
            radius,
            fill,
            stroke,
            trim_start,
            trim_end,
        } => {
            let rect = RoundedRect::new(
                (-width * 0.5) as f64,
                (-height * 0.5) as f64,
                (width * 0.5) as f64,
                (height * 0.5) as f64,
                *radius as f64,
            );
            if let Some(f) = fill {
                let brush = resolved_fill_to_brush(f, opacity);
                vello_scene.fill(Fill::NonZero, affine, &brush, None, &rect);
            }
            if let Some(s) = stroke {
                encode_stroke_for_shape(
                    vello_scene,
                    affine,
                    opacity,
                    s,
                    *trim_start,
                    *trim_end,
                    &rect,
                );
            }
        }
        DrawKind::Circle { radius, fill, stroke, trim_start, trim_end } => {
            let circle = Circle::new((0.0, 0.0), *radius as f64);
            if let Some(f) = fill {
                let brush = resolved_fill_to_brush(f, opacity);
                vello_scene.fill(Fill::NonZero, affine, &brush, None, &circle);
            }
            if let Some(s) = stroke {
                encode_stroke_for_shape(
                    vello_scene,
                    affine,
                    opacity,
                    s,
                    *trim_start,
                    *trim_end,
                    &circle,
                );
            }
        }
        DrawKind::Path { path, fill, stroke, trim_start, trim_end } => {
            if let Some(f) = fill {
                let brush = resolved_fill_to_brush(f, opacity);
                vello_scene.fill(Fill::NonZero, affine, &brush, None, path);
            }
            if let Some(s) = stroke {
                encode_stroke_for_shape(
                    vello_scene,
                    affine,
                    opacity,
                    s,
                    *trim_start,
                    *trim_end,
                    path,
                );
            }
        }
        DrawKind::Text { layout, fills, background } => {
            if let Some(bg) = background {
                let [x0, y0, x1, y1] = layout.bounds;
                let bx0 = (x0 - bg.padding[0]) as f64;
                let by0 = (y0 - bg.padding[1]) as f64;
                let bx1 = (x1 + bg.padding[0]) as f64;
                let by1 = (y1 + bg.padding[1]) as f64;
                let bw = (bx1 - bx0).max(0.0);
                let bh = (by1 - by0).max(0.0);
                let radius = (bg.radius as f64).min(0.5 * bw.min(bh));
                let bg_rect = RoundedRect::new(bx0, by0, bx1, by1, radius);
                let bg_brush = resolved_fill_to_brush(&bg.fill, opacity);
                vello_scene.fill(Fill::NonZero, affine, &bg_brush, None, &bg_rect);
                if let Some(s) = &bg.stroke {
                    encode_stroke_for_shape(vello_scene, affine, opacity, s, 0.0, 1.0, &bg_rect);
                }
            }
            let brushes: Vec<Brush> = fills
                .iter()
                .map(|f| resolved_fill_to_brush(f, opacity))
                .collect();
            for run in &layout.runs {
                let brush = brushes.get(run.brush_index).unwrap_or(&brushes[0]);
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
                    let core = to_peniko_color(p.color);
                    let edge = to_peniko_color([p.color[0], p.color[1], p.color[2], 0.0]);
                    let core_stop = (p.radius / r_total).clamp(0.0, 0.99);
                    let grad = Gradient::new_radial((0.0, 0.0), r_total).with_stops([
                        (0.0f32, core),
                        (core_stop, core),
                        (1.0f32, edge),
                    ]);
                    vello_scene.fill(Fill::NonZero, xform, &grad, None, &circle);
                } else {
                    vello_scene.fill(
                        Fill::NonZero,
                        xform,
                        to_peniko_color(p.color),
                        None,
                        &circle,
                    );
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
        DrawKind::Svg { tree, width, height } => {
            encode_usvg_tree(vello_scene, tree, affine, *width, *height, opacity);
        }
        DrawKind::Lottie { anim, frame, width, height } => {
            encode_lottie_frame(vello_scene, anim, *frame, affine, *width, *height, opacity);
        }
        DrawKind::Group { .. } => unreachable!("groups are handled above"),
    }

    if pushed_blend {
        vello_scene.pop_layer();
    }
}

/// Counts the total number of drawable primitives (shapes, glyphs, particles, images) at time `t`.
pub fn draw_count_at(
    scene: &Scene,
    t: f64,
    text_engine: &mut TextEngine,
) -> Result<usize, RenderError> {
    let built = build_frame(scene, t, text_engine)?;
    fn count_layer(l: &LayerDraw) -> usize {
        match &l.kind {
            DrawKind::Rect { .. }
            | DrawKind::Circle { .. }
            | DrawKind::Path { .. }
            | DrawKind::Image { .. }
            | DrawKind::Svg { .. }
            | DrawKind::Lottie { .. } => 1,
            DrawKind::Text { layout, .. } => layout.runs.iter().map(|r| r.glyphs.len()).sum(),
            DrawKind::Particles { items } => items.len(),
            DrawKind::Group { children, .. } => children.iter().map(count_layer).sum(),
        }
    }
    let total = built
        .items
        .iter()
        .map(|it| match it {
            FrameItem::Run { layers } => layers.iter().map(count_layer).sum(),
            FrameItem::Effect { layer, .. } => count_layer(layer),
        })
        .sum();
    Ok(total)
}

/// Evaluates `scene` at timestamp `t` purely on the CPU (no GPU required) and reports
/// every active leaf layer's exact bounding box, out-of-canvas status, and pairwise overlaps.
pub fn inspect_frame(
    scene: &Scene,
    t: f64,
    text_engine: &mut TextEngine,
) -> Result<FrameInspection, RenderError> {
    let built = build_frame(scene, t, text_engine)?;
    let cw = scene.width as f32;
    let ch = scene.height as f32;
    let mut reports: Vec<LayerBoundsReport> = Vec::new();

    fn collect_reports(draw: &LayerDraw, cw: f32, ch: f32, out: &mut Vec<LayerBoundsReport>) {
        if let DrawKind::Group { children, .. } = &draw.kind {
            for child in children {
                collect_reports(child, cw, ch, out);
            }
            return;
        }
        let Some([x0, y0, x1, y1]) = tight_aabb_layer(draw) else {
            return;
        };
        let shape = match &draw.kind {
            DrawKind::Rect { .. } => "rect",
            DrawKind::Circle { .. } => "circle",
            DrawKind::Path { .. } => "path",
            DrawKind::Text { .. } => "text",
            DrawKind::Particles { .. } => "particle",
            DrawKind::Image { .. } => "image",
            DrawKind::Svg { .. } => "svg",
            DrawKind::Lottie { .. } => "lottie",
            DrawKind::Group { .. } => "group",
        };
        let out_of_canvas = x1 <= 0.0 || y1 <= 0.0 || x0 >= cw || y0 >= ch;
        let partially_clipped =
            !out_of_canvas && (x0 < 0.0 || y0 < 0.0 || x1 > cw || y1 > ch);
        out.push(LayerBoundsReport {
            id: draw.id.clone(),
            shape,
            bounds: [x0, y0, x1, y1],
            width: (x1 - x0).max(0.0),
            height: (y1 - y0).max(0.0),
            out_of_canvas,
            partially_clipped,
        });
    }

    for item in &built.items {
        match item {
            FrameItem::Run { layers } => {
                for l in layers {
                    collect_reports(l, cw, ch, &mut reports);
                }
            }
            FrameItem::Effect { layer, .. } => {
                collect_reports(layer, cw, ch, &mut reports);
            }
        }
    }

    let out_of_canvas_ids: Vec<String> = reports
        .iter()
        .filter(|r| r.out_of_canvas)
        .map(|r| r.id.clone())
        .collect();

    let mut overlaps = Vec::new();
    for i in 0..reports.len() {
        for j in (i + 1)..reports.len() {
            let a = &reports[i];
            let b = &reports[j];
            let ix0 = a.bounds[0].max(b.bounds[0]);
            let iy0 = a.bounds[1].max(b.bounds[1]);
            let ix1 = a.bounds[2].min(b.bounds[2]);
            let iy1 = a.bounds[3].min(b.bounds[3]);
            if ix1 > ix0 && iy1 > iy0 {
                overlaps.push(LayerOverlap {
                    a: a.id.clone(),
                    b: b.id.clone(),
                    intersection: [ix0, iy0, ix1, iy1],
                    area: (ix1 - ix0) * (iy1 - iy0),
                });
            }
        }
    }

    Ok(FrameInspection {
        t,
        canvas: [scene.width, scene.height],
        active_layers: reports,
        out_of_canvas_ids,
        overlaps,
    })
}
