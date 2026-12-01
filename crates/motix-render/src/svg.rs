//! Pure-Rust SVG importer powered by `usvg` and encoded natively into [`vello::Scene`].

use crate::frame::RenderError;
use peniko::kurbo::{Affine, BezPath, Cap, Join, Point, Stroke};
use peniko::{Brush, Color, Extend, Fill, Gradient};
use std::collections::HashMap;
use std::sync::Arc;
use usvg::tiny_skia_path::PathSegment;

/// Cached parsed [`usvg::Tree`] instances keyed by file path.
#[derive(Default)]
pub struct SvgCache {
    cache: HashMap<String, Arc<usvg::Tree>>,
}

impl SvgCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn load_svg(&mut self, path: &str) -> Result<Arc<usvg::Tree>, RenderError> {
        if let Some(tree) = self.cache.get(path) {
            return Ok(tree.clone());
        }
        let data = std::fs::read(path)
            .map_err(|e| RenderError(format!("cannot read SVG '{path}': {e}")))?;
        let opts = usvg::Options::default();
        let tree = usvg::Tree::from_data(&data, &opts)
            .map_err(|e| RenderError(format!("invalid SVG '{path}': {e}")))?;
        let arc = Arc::new(tree);
        self.cache.insert(path.to_string(), arc.clone());
        Ok(arc)
    }
}

/// Encodes a parsed [`usvg::Tree`] centered at `(0, 0)` in layer-local coordinates,
/// scaled to `(target_w, target_h)`.
pub fn encode_usvg_tree(
    vello_scene: &mut vello::Scene,
    tree: &usvg::Tree,
    affine: Affine,
    target_w: f32,
    target_h: f32,
    opacity: f32,
) {
    let size = tree.size();
    let sx = target_w as f64 / size.width().max(1.0) as f64;
    let sy = target_h as f64 / size.height().max(1.0) as f64;
    let base_xform = affine
        * Affine::translate(((-target_w * 0.5) as f64, (-target_h * 0.5) as f64))
        * Affine::scale_non_uniform(sx, sy);

    encode_group(vello_scene, tree.root(), base_xform, opacity);
}

fn to_affine(t: usvg::Transform) -> Affine {
    Affine::new([
        t.sx as f64,
        t.ky as f64,
        t.kx as f64,
        t.sy as f64,
        t.tx as f64,
        t.ty as f64,
    ])
}

fn to_bez_path(path: &usvg::tiny_skia_path::Path) -> BezPath {
    let mut out = BezPath::new();
    for seg in path.segments() {
        match seg {
            PathSegment::MoveTo(p) => out.move_to(Point::new(p.x as f64, p.y as f64)),
            PathSegment::LineTo(p) => out.line_to(Point::new(p.x as f64, p.y as f64)),
            PathSegment::QuadTo(p1, p2) => out.quad_to(
                Point::new(p1.x as f64, p1.y as f64),
                Point::new(p2.x as f64, p2.y as f64),
            ),
            PathSegment::CubicTo(p1, p2, p3) => out.curve_to(
                Point::new(p1.x as f64, p1.y as f64),
                Point::new(p2.x as f64, p2.y as f64),
                Point::new(p3.x as f64, p3.y as f64),
            ),
            PathSegment::Close => out.close_path(),
        }
    }
    out
}

fn to_extend(spread: usvg::SpreadMethod) -> Extend {
    match spread {
        usvg::SpreadMethod::Pad => Extend::Pad,
        usvg::SpreadMethod::Reflect => Extend::Reflect,
        usvg::SpreadMethod::Repeat => Extend::Repeat,
    }
}

fn to_brush(paint: &usvg::Paint, alpha: f32) -> Option<(Brush, Option<Affine>)> {
    match paint {
        usvg::Paint::Color(c) => Some((
            Brush::Solid(Color::from_rgba8(
                c.red,
                c.green,
                c.blue,
                (alpha.clamp(0.0, 1.0) * 255.0).round() as u8,
            )),
            None,
        )),
        usvg::Paint::LinearGradient(lg) => {
            let stops: Vec<(f32, Color)> = lg
                .stops()
                .iter()
                .map(|s| {
                    let c = s.color();
                    let a = (s.opacity().get() * alpha).clamp(0.0, 1.0);
                    (
                        s.offset().get(),
                        Color::from_rgba8(c.red, c.green, c.blue, (a * 255.0).round() as u8),
                    )
                })
                .collect();
            let grad = Gradient::new_linear((lg.x1(), lg.y1()), (lg.x2(), lg.y2()))
                .with_extend(to_extend(lg.spread_method()))
                .with_stops(stops.as_slice());
            Some((Brush::Gradient(grad), Some(to_affine(lg.transform()))))
        }
        usvg::Paint::RadialGradient(rg) => {
            let stops: Vec<(f32, Color)> = rg
                .stops()
                .iter()
                .map(|s| {
                    let c = s.color();
                    let a = (s.opacity().get() * alpha).clamp(0.0, 1.0);
                    (
                        s.offset().get(),
                        Color::from_rgba8(c.red, c.green, c.blue, (a * 255.0).round() as u8),
                    )
                })
                .collect();
            let grad = Gradient::new_two_point_radial(
                (rg.fx(), rg.fy()),
                0.0,
                (rg.cx(), rg.cy()),
                rg.r().get(),
            )
            .with_extend(to_extend(rg.spread_method()))
            .with_stops(stops.as_slice());
            Some((Brush::Gradient(grad), Some(to_affine(rg.transform()))))
        }
        usvg::Paint::Pattern(_) => None,
    }
}

fn encode_group(
    vello_scene: &mut vello::Scene,
    group: &usvg::Group,
    parent_xform: Affine,
    parent_opacity: f32,
) {
    let xform = parent_xform * to_affine(group.transform());
    let opacity = (parent_opacity * group.opacity().get()).clamp(0.0, 1.0);
    if opacity <= 0.0 {
        return;
    }

    let mut pushed_clip = false;
    if let Some(clip) = group.clip_path() {
        let clip_xform = xform * to_affine(clip.transform());
        let mut combined = BezPath::new();
        collect_clip_paths(clip.root(), Affine::IDENTITY, &mut combined);
        if !combined.elements().is_empty() {
            vello_scene.push_clip_layer(Fill::NonZero, clip_xform, &combined);
            pushed_clip = true;
        }
    }

    for child in group.children() {
        match child {
            usvg::Node::Group(g) => encode_group(vello_scene, g, xform, opacity),
            usvg::Node::Path(p) => encode_path(vello_scene, p, xform, opacity),
            usvg::Node::Text(_) | usvg::Node::Image(_) => {}
        }
    }

    if pushed_clip {
        vello_scene.pop_layer();
    }
}

fn collect_clip_paths(group: &usvg::Group, parent: Affine, out: &mut BezPath) {
    let xf = parent * to_affine(group.transform());
    for child in group.children() {
        match child {
            usvg::Node::Group(g) => collect_clip_paths(g, xf, out),
            usvg::Node::Path(p) => {
                let mut bp = to_bez_path(p.data());
                bp.apply_affine(xf);
                for el in bp.elements() {
                    out.push(*el);
                }
            }
            _ => {}
        }
    }
}

fn encode_path(
    vello_scene: &mut vello::Scene,
    path: &usvg::Path,
    xform: Affine,
    opacity: f32,
) {
    if !path.is_visible() {
        return;
    }
    let bez = to_bez_path(path.data());
    if bez.elements().is_empty() {
        return;
    }

    let do_fill = |scene: &mut vello::Scene| {
        if let Some(fill) = path.fill() {
            let alpha = fill.opacity().get() * opacity;
            if let Some((brush, brush_xf)) = to_brush(fill.paint(), alpha) {
                let rule = match fill.rule() {
                    usvg::FillRule::NonZero => Fill::NonZero,
                    usvg::FillRule::EvenOdd => Fill::EvenOdd,
                };
                scene.fill(rule, xform, &brush, brush_xf, &bez);
            }
        }
    };

    let do_stroke = |scene: &mut vello::Scene| {
        if let Some(stroke) = path.stroke() {
            let alpha = stroke.opacity().get() * opacity;
            if let Some((brush, brush_xf)) = to_brush(stroke.paint(), alpha) {
                let cap = match stroke.linecap() {
                    usvg::LineCap::Butt => Cap::Butt,
                    usvg::LineCap::Round => Cap::Round,
                    usvg::LineCap::Square => Cap::Square,
                };
                let join = match stroke.linejoin() {
                    usvg::LineJoin::Miter | usvg::LineJoin::MiterClip => Join::Miter,
                    usvg::LineJoin::Round => Join::Round,
                    usvg::LineJoin::Bevel => Join::Bevel,
                };
                let mut ks = Stroke::new(stroke.width().get() as f64)
                    .with_caps(cap)
                    .with_join(join)
                    .with_miter_limit(stroke.miterlimit().get() as f64);
                if let Some(dashes) = stroke.dasharray() {
                    ks = ks.with_dashes(
                        stroke.dashoffset() as f64,
                        dashes.iter().map(|&d| d as f64),
                    );
                }
                scene.stroke(&ks, xform, &brush, brush_xf, &bez);
            }
        }
    };

    match path.paint_order() {
        usvg::PaintOrder::FillAndStroke => {
            do_fill(vello_scene);
            do_stroke(vello_scene);
        }
        usvg::PaintOrder::StrokeAndFill => {
            do_stroke(vello_scene);
            do_fill(vello_scene);
        }
    }
}
