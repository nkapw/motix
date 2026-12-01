//! Pure-Rust Lottie JSON vector animation parser and Vello GPU encoder.
//!
//! Supports Lottie compositions (`w`, `h`, `fr`, `ip`, `op`), solid/shape/null/precomp
//! layers, parent chaining, keyframed transforms (`a`, `p`, `s`, `r`, `o`), and vector
//! shape items (`gr`, `rc`, `el`, `sh`, `fl`, `st`, `tr`).

use crate::frame::RenderError;
use peniko::kurbo::{Affine, BezPath, Cap, Ellipse, Join, Point, RoundedRect, Stroke};
use peniko::{Color, Fill};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;

/// Parsed Lottie composition ready for deterministic per-timestamp evaluation.
#[derive(Debug, Clone)]
pub struct LottieAnim {
    pub width: f32,
    pub height: f32,
    pub fps: f64,
    pub in_frame: f64,
    pub out_frame: f64,
    raw: Value,
}

impl LottieAnim {
    /// Duration of the Lottie composition in seconds.
    pub fn duration_secs(&self) -> f64 {
        ((self.out_frame - self.in_frame).max(0.0)) / self.fps.max(1.0)
    }

    /// Maps scene time `t` (seconds) to a Lottie frame number.
    pub fn frame_at(&self, t: f64, speed: f32, loop_playback: bool, time_offset: f64) -> f64 {
        let local_t = (t * speed as f64 + time_offset).max(0.0);
        let span = (self.out_frame - self.in_frame).max(1.0);
        let raw_f = local_t * self.fps;
        if loop_playback {
            self.in_frame + raw_f.rem_euclid(span)
        } else {
            (self.in_frame + raw_f).min(self.out_frame)
        }
    }
}

/// Cached parsed [`LottieAnim`] instances keyed by file path.
#[derive(Default)]
pub struct LottieCache {
    cache: HashMap<String, Arc<LottieAnim>>,
}

impl LottieCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn load_lottie(&mut self, path: &str) -> Result<Arc<LottieAnim>, RenderError> {
        if let Some(anim) = self.cache.get(path) {
            return Ok(anim.clone());
        }
        let text = std::fs::read_to_string(path)
            .map_err(|e| RenderError(format!("cannot read Lottie '{path}': {e}")))?;
        let raw: Value = serde_json::from_str(&text)
            .map_err(|e| RenderError(format!("invalid Lottie JSON '{path}': {e}")))?;
        let width = raw.get("w").and_then(Value::as_f64).unwrap_or(512.0) as f32;
        let height = raw.get("h").and_then(Value::as_f64).unwrap_or(512.0) as f32;
        let fps = raw.get("fr").and_then(Value::as_f64).unwrap_or(30.0).max(1.0);
        let in_frame = raw.get("ip").and_then(Value::as_f64).unwrap_or(0.0);
        let out_frame = raw.get("op").and_then(Value::as_f64).unwrap_or(in_frame + fps);
        let anim = Arc::new(LottieAnim {
            width: width.max(1.0),
            height: height.max(1.0),
            fps,
            in_frame,
            out_frame,
            raw,
        });
        self.cache.insert(path.to_string(), anim.clone());
        Ok(anim)
    }
}

/// Encodes a Lottie animation at `frame` centered at `(0, 0)` in layer-local coordinates.
pub fn encode_lottie_frame(
    vello_scene: &mut vello::Scene,
    anim: &LottieAnim,
    frame: f64,
    affine: Affine,
    target_w: f32,
    target_h: f32,
    opacity: f32,
) {
    let sx = target_w as f64 / anim.width.max(1.0) as f64;
    let sy = target_h as f64 / anim.height.max(1.0) as f64;
    let base_xform = affine
        * Affine::translate(((-target_w * 0.5) as f64, (-target_h * 0.5) as f64))
        * Affine::scale_non_uniform(sx, sy);

    let empty_assets = Vec::new();
    let assets = anim
        .raw
        .get("assets")
        .and_then(Value::as_array)
        .unwrap_or(&empty_assets);

    if let Some(layers) = anim.raw.get("layers").and_then(Value::as_array) {
        encode_layer_list(vello_scene, layers, assets, frame, base_xform, opacity, 0);
    }
}

fn encode_layer_list(
    vello_scene: &mut vello::Scene,
    layers: &[Value],
    assets: &[Value],
    frame: f64,
    base_xform: Affine,
    parent_opacity: f32,
    depth: usize,
) {
    if depth > 8 {
        return;
    }
    let mut by_ind: HashMap<i64, &Value> = HashMap::new();
    for l in layers {
        if let Some(ind) = l.get("ind").and_then(Value::as_i64) {
            by_ind.insert(ind, l);
        }
    }

    // Lottie layers are ordered front-to-back, so render in reverse for back-to-front.
    for layer in layers.iter().rev() {
        if layer.get("hd").and_then(Value::as_bool).unwrap_or(false) {
            continue;
        }
        let ip = layer.get("ip").and_then(Value::as_f64).unwrap_or(0.0);
        let op = layer.get("op").and_then(Value::as_f64).unwrap_or(f64::INFINITY);
        if frame < ip || frame >= op {
            continue;
        }

        let (xform, layer_op) = resolve_layer_transform(layer, &by_ind, frame, 0);
        let world_xform = base_xform * xform;
        let eff_opacity = (parent_opacity * layer_op).clamp(0.0, 1.0);
        if eff_opacity <= 0.0 {
            continue;
        }

        let ty = layer.get("ty").and_then(Value::as_i64).unwrap_or(-1);
        match ty {
            // Solid color layer
            1 => {
                let sw = layer.get("sw").and_then(Value::as_f64).unwrap_or(0.0);
                let sh = layer.get("sh").and_then(Value::as_f64).unwrap_or(0.0);
                if let Some(sc) = layer.get("sc").and_then(Value::as_str) {
                    if let Ok(c) = scene_core::parse_color_hex(sc) {
                        let a = c.to_array();
                        let col = Color::new([a[0], a[1], a[2], a[3] * eff_opacity]);
                        let rect = RoundedRect::new(0.0, 0.0, sw, sh, 0.0);
                        vello_scene.fill(Fill::NonZero, world_xform, col, None, &rect);
                    }
                }
            }
            // Shape layer
            4 => {
                if let Some(shapes) = layer.get("shapes").and_then(Value::as_array) {
                    encode_shape_items(vello_scene, shapes, frame, world_xform, eff_opacity);
                }
            }
            // Precomp layer
            0 => {
                if let Some(ref_id) = layer.get("refId").and_then(Value::as_str) {
                    let st = layer.get("st").and_then(Value::as_f64).unwrap_or(0.0);
                    let sr = layer.get("sr").and_then(Value::as_f64).unwrap_or(1.0);
                    let sub_frame = (frame - st) / sr.max(1e-4);
                    if let Some(asset) = assets
                        .iter()
                        .find(|a| a.get("id").and_then(Value::as_str) == Some(ref_id))
                    {
                        if let Some(sub_layers) = asset.get("layers").and_then(Value::as_array) {
                            encode_layer_list(
                                vello_scene,
                                sub_layers,
                                assets,
                                sub_frame,
                                world_xform,
                                eff_opacity,
                                depth + 1,
                            );
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

fn resolve_layer_transform(
    layer: &Value,
    by_ind: &HashMap<i64, &Value>,
    frame: f64,
    depth: usize,
) -> (Affine, f32) {
    let ks = layer.get("ks").unwrap_or(&Value::Null);
    let (local, op) = eval_ks_transform(ks, frame);
    if depth < 8 {
        if let Some(parent_ind) = layer.get("parent").and_then(Value::as_i64) {
            if let Some(parent_layer) = by_ind.get(&parent_ind) {
                let (px, _) = resolve_layer_transform(parent_layer, by_ind, frame, depth + 1);
                return (px * local, op);
            }
        }
    }
    (local, op)
}

fn eval_ks_transform(ks: &Value, frame: f64) -> (Affine, f32) {
    let a = eval_vec2(ks.get("a"), frame, [0.0, 0.0]);
    let p = eval_vec2(ks.get("p"), frame, [0.0, 0.0]);
    let s = eval_vec2(ks.get("s"), frame, [100.0, 100.0]);
    let r = eval_scalar(ks.get("r"), frame, 0.0).to_radians();
    let o = (eval_scalar(ks.get("o"), frame, 100.0) / 100.0).clamp(0.0, 1.0) as f32;

    let xf = Affine::translate((p[0], p[1]))
        * Affine::rotate(r)
        * Affine::scale_non_uniform(s[0] / 100.0, s[1] / 100.0)
        * Affine::translate((-a[0], -a[1]));
    (xf, o)
}

fn encode_shape_items(
    vello_scene: &mut vello::Scene,
    items: &[Value],
    frame: f64,
    parent_xform: Affine,
    parent_opacity: f32,
) {
    let mut local_xform = parent_xform;
    let mut local_opacity = parent_opacity;
    for item in items {
        if item.get("ty").and_then(Value::as_str) == Some("tr") {
            let (xf, op) = eval_ks_transform(item, frame);
            local_xform *= xf;
            local_opacity = (local_opacity * op).clamp(0.0, 1.0);
        }
    }

    let mut paths: Vec<BezPath> = Vec::new();
    for item in items {
        if item.get("hd").and_then(Value::as_bool).unwrap_or(false) {
            continue;
        }
        let ty = item.get("ty").and_then(Value::as_str).unwrap_or("");
        match ty {
            "gr" => {
                if let Some(sub) = item.get("it").and_then(Value::as_array) {
                    encode_shape_items(vello_scene, sub, frame, local_xform, local_opacity);
                }
            }
            "rc" => {
                let s = eval_vec2(item.get("s"), frame, [0.0, 0.0]);
                let p = eval_vec2(item.get("p"), frame, [0.0, 0.0]);
                let r = eval_scalar(item.get("r"), frame, 0.0).min(0.5 * s[0].min(s[1]));
                let rr = RoundedRect::new(
                    p[0] - s[0] * 0.5,
                    p[1] - s[1] * 0.5,
                    p[0] + s[0] * 0.5,
                    p[1] + s[1] * 0.5,
                    r,
                );
                paths.push(peniko::kurbo::Shape::to_path(&rr, 0.1));
            }
            "el" => {
                let s = eval_vec2(item.get("s"), frame, [0.0, 0.0]);
                let p = eval_vec2(item.get("p"), frame, [0.0, 0.0]);
                let el = Ellipse::new((p[0], p[1]), (s[0] * 0.5, s[1] * 0.5), 0.0);
                paths.push(peniko::kurbo::Shape::to_path(&el, 0.1));
            }
            "sh" => {
                if let Some(bp) = eval_bezier_shape(item.get("ks"), frame) {
                    paths.push(bp);
                }
            }
            "fl" => {
                let c = eval_color(item.get("c"), frame);
                let o = (eval_scalar(item.get("o"), frame, 100.0) / 100.0) as f32;
                let rule = if item.get("r").and_then(Value::as_i64) == Some(2) {
                    Fill::EvenOdd
                } else {
                    Fill::NonZero
                };
                let col = Color::new([c[0], c[1], c[2], (c[3] * o * local_opacity).clamp(0.0, 1.0)]);
                for bp in &paths {
                    vello_scene.fill(rule, local_xform, col, None, bp);
                }
            }
            "st" => {
                let c = eval_color(item.get("c"), frame);
                let o = (eval_scalar(item.get("o"), frame, 100.0) / 100.0) as f32;
                let w = eval_scalar(item.get("w"), frame, 1.0);
                if w > 0.0 {
                    let cap = match item.get("lc").and_then(Value::as_i64).unwrap_or(2) {
                        1 => Cap::Butt,
                        3 => Cap::Square,
                        _ => Cap::Round,
                    };
                    let join = match item.get("lj").and_then(Value::as_i64).unwrap_or(2) {
                        1 => Join::Miter,
                        3 => Join::Bevel,
                        _ => Join::Round,
                    };
                    let ks = Stroke::new(w).with_caps(cap).with_join(join);
                    let col =
                        Color::new([c[0], c[1], c[2], (c[3] * o * local_opacity).clamp(0.0, 1.0)]);
                    for bp in &paths {
                        vello_scene.stroke(&ks, local_xform, col, None, bp);
                    }
                }
            }
            _ => {}
        }
    }
}

fn eval_scalar(prop: Option<&Value>, frame: f64, default: f64) -> f64 {
    let Some(prop) = prop else {
        return default;
    };
    let animated = prop.get("a").and_then(Value::as_i64).unwrap_or(0) == 1;
    let Some(k) = prop.get("k") else {
        return default;
    };
    if !animated {
        if let Some(n) = k.as_f64() {
            return n;
        }
        if let Some(arr) = k.as_array() {
            return arr.first().and_then(Value::as_f64).unwrap_or(default);
        }
        return default;
    }
    eval_keyframed_array(k, frame)
        .and_then(|v| v.first().copied())
        .unwrap_or(default)
}

fn eval_vec2(prop: Option<&Value>, frame: f64, default: [f64; 2]) -> [f64; 2] {
    let Some(prop) = prop else {
        return default;
    };
    let animated = prop.get("a").and_then(Value::as_i64).unwrap_or(0) == 1;
    let Some(k) = prop.get("k") else {
        return default;
    };
    if !animated {
        if let Some(arr) = k.as_array() {
            return [
                arr.first().and_then(Value::as_f64).unwrap_or(default[0]),
                arr.get(1).and_then(Value::as_f64).unwrap_or(default[1]),
            ];
        }
        return default;
    }
    eval_keyframed_array(k, frame)
        .map(|v| [v.first().copied().unwrap_or(default[0]), v.get(1).copied().unwrap_or(default[1])])
        .unwrap_or(default)
}

fn eval_color(prop: Option<&Value>, frame: f64) -> [f32; 4] {
    let Some(prop) = prop else {
        return [1.0, 1.0, 1.0, 1.0];
    };
    let animated = prop.get("a").and_then(Value::as_i64).unwrap_or(0) == 1;
    let Some(k) = prop.get("k") else {
        return [1.0, 1.0, 1.0, 1.0];
    };
    let vals = if !animated {
        value_to_f64_vec(k)
    } else {
        eval_keyframed_array(k, frame).unwrap_or_default()
    };
    if vals.len() >= 3 {
        // Lottie colors are 0..=1 (some older exporters emit 0..=255).
        let scale = if vals[0] > 1.0 || vals[1] > 1.0 || vals[2] > 1.0 {
            1.0 / 255.0
        } else {
            1.0
        };
        [
            (vals[0] * scale) as f32,
            (vals[1] * scale) as f32,
            (vals[2] * scale) as f32,
            vals.get(3).copied().unwrap_or(1.0) as f32,
        ]
    } else {
        [1.0, 1.0, 1.0, 1.0]
    }
}

fn value_to_f64_vec(v: &Value) -> Vec<f64> {
    if let Some(n) = v.as_f64() {
        return vec![n];
    }
    if let Some(arr) = v.as_array() {
        return arr.iter().filter_map(Value::as_f64).collect();
    }
    Vec::new()
}

fn eval_keyframed_array(k: &Value, frame: f64) -> Option<Vec<f64>> {
    let kfs = k.as_array()?;
    if kfs.is_empty() {
        return None;
    }
    let first_t = kfs[0].get("t").and_then(Value::as_f64).unwrap_or(0.0);
    if frame <= first_t {
        return kfs[0].get("s").map(value_to_f64_vec);
    }
    for i in 0..kfs.len() {
        let cur = &kfs[i];
        let t0 = cur.get("t").and_then(Value::as_f64).unwrap_or(0.0);
        let next = kfs.get(i + 1);
        let Some(next) = next else {
            return cur.get("s").map(value_to_f64_vec);
        };
        let t1 = next.get("t").and_then(Value::as_f64).unwrap_or(t0);
        if frame < t1 {
            let s = cur.get("s").map(value_to_f64_vec).unwrap_or_default();
            if cur.get("h").and_then(Value::as_i64).unwrap_or(0) == 1 || t1 <= t0 {
                return Some(s);
            }
            let e = cur
                .get("e")
                .or_else(|| next.get("s"))
                .map(value_to_f64_vec)
                .unwrap_or_else(|| s.clone());
            let raw_u = ((frame - t0) / (t1 - t0)).clamp(0.0, 1.0);
            let p = eval_lottie_easing(cur, raw_u);
            let len = s.len().min(e.len());
            return Some((0..len).map(|j| s[j] + (e[j] - s[j]) * p).collect());
        }
    }
    kfs.last()?.get("s").map(value_to_f64_vec)
}

fn eval_lottie_easing(kf: &Value, u: f64) -> f64 {
    let ox = kf
        .get("o")
        .and_then(|o| o.get("x"))
        .and_then(first_number);
    let oy = kf
        .get("o")
        .and_then(|o| o.get("y"))
        .and_then(first_number);
    let ix = kf
        .get("i")
        .and_then(|i| i.get("x"))
        .and_then(first_number);
    let iy = kf
        .get("i")
        .and_then(|i| i.get("y"))
        .and_then(first_number);
    if let (Some(x1), Some(y1), Some(x2), Some(y2)) = (ox, oy, ix, iy) {
        scene_core::easing::Easing::CubicBezier {
            x1: x1.clamp(0.0, 1.0),
            y1,
            x2: x2.clamp(0.0, 1.0),
            y2,
        }
        .eval(u)
    } else {
        u
    }
}

fn first_number(v: &Value) -> Option<f64> {
    v.as_f64()
        .or_else(|| v.as_array().and_then(|a| a.first()).and_then(Value::as_f64))
}

fn eval_bezier_shape(ks: Option<&Value>, frame: f64) -> Option<BezPath> {
    let ks = ks?;
    let animated = ks.get("a").and_then(Value::as_i64).unwrap_or(0) == 1;
    let k = ks.get("k")?;
    let shape_val = if !animated {
        k
    } else {
        let arr = k.as_array()?;
        let mut chosen = arr.first()?;
        for kf in arr {
            let t = kf.get("t").and_then(Value::as_f64).unwrap_or(0.0);
            if t <= frame {
                chosen = kf;
            }
        }
        chosen
            .get("s")
            .and_then(|s| s.as_array().and_then(|a| a.first()).or(Some(s)))?
    };

    let v = shape_val.get("v")?.as_array()?;
    if v.is_empty() {
        return None;
    }
    let i_arr = shape_val.get("i").and_then(Value::as_array);
    let o_arr = shape_val.get("o").and_then(Value::as_array);
    let closed = shape_val.get("c").and_then(Value::as_bool).unwrap_or(false);

    let pt = |arr: &[Value], idx: usize| -> [f64; 2] {
        arr.get(idx)
            .and_then(Value::as_array)
            .map(|p| {
                [
                    p.first().and_then(Value::as_f64).unwrap_or(0.0),
                    p.get(1).and_then(Value::as_f64).unwrap_or(0.0),
                ]
            })
            .unwrap_or([0.0, 0.0])
    };

    let mut path = BezPath::new();
    let p0 = pt(v, 0);
    path.move_to(Point::new(p0[0], p0[1]));
    let seg_count = if closed { v.len() } else { v.len().saturating_sub(1) };
    for idx in 0..seg_count {
        let next = (idx + 1) % v.len();
        let cur_p = pt(v, idx);
        let next_p = pt(v, next);
        let out_t = o_arr.map(|a| pt(a, idx)).unwrap_or([0.0, 0.0]);
        let in_t = i_arr.map(|a| pt(a, next)).unwrap_or([0.0, 0.0]);
        let c1 = Point::new(cur_p[0] + out_t[0], cur_p[1] + out_t[1]);
        let c2 = Point::new(next_p[0] + in_t[0], next_p[1] + in_t[1]);
        path.curve_to(c1, c2, Point::new(next_p[0], next_p[1]));
    }
    if closed {
        path.close_path();
    }
    Some(path)
}
