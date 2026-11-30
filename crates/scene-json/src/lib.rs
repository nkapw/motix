//! JSON scene loader, validator, and JSON Schema generator.
//!
//! Produces single-line, agent-friendly diagnostics with `line:column`
//! locations, full JSON paths, affected layer/field names, and actionable
//! hints. Also exposes [`json_schema`] generated directly from `scene-core`
//! types via `schemars`.

use scene_core::easing::Easing;
use scene_core::particle::MAX_PARTICLES;
use scene_core::track::Track;
use scene_core::{
    parse_color_hex, AudioTrack, Effect, Layer, Scene, Shape, MAX_EFFECT_LAYERS, MAX_GROUP_DEPTH,
};
use serde_json::Value;
use std::collections::HashSet;
use std::path::Path;
use thiserror::Error;

/// Maximum canvas width or height in pixels (up to 8K UHD) to guard against OOM.
pub const MAX_DIMENSION: u32 = 7680;
/// Maximum supported frame rate.
pub const MAX_FPS: u32 = 240;
/// Maximum scene duration in seconds (1 hour).
pub const MAX_DURATION: f64 = 3600.0;
/// Maximum total number of layers per scene (including nested `Group` children).
pub const MAX_LAYERS: usize = 1024;
/// Maximum font em size in pixels.
pub const MAX_FONT_SIZE: f32 = 2048.0;
/// Maximum text content length per layer in bytes.
pub const MAX_TEXT_BYTES: usize = 16_384;

/// Validation or deserialization error formatted as a concise diagnostic message.
#[derive(Debug, Error)]
#[error("{message}")]
pub struct SceneError {
    /// One-to-two sentence diagnostic describing what failed, where, and how to fix it.
    pub message: String,
}

impl SceneError {
    fn new(message: impl Into<String>) -> Self {
        Self { message: message.into() }
    }
}

/// Generates the official JSON Schema (draft 2020-12) directly from [`Scene`].
pub fn json_schema() -> String {
    let schema = schemars::schema_for!(Scene);
    serde_json::to_string_pretty(&schema).expect("JSON Schema serialization must succeed")
}

/// Parses and validates a [`Scene`] from a JSON string.
pub fn parse_scene(json: &str) -> Result<Scene, SceneError> {
    let mut de = serde_json::Deserializer::from_str(json);
    let scene: Scene = serde_path_to_error::deserialize(&mut de).map_err(|e| {
        let inner = e.inner();
        let path = e.path().to_string();
        SceneError::new(format!(
            "{}{}{}",
            location_prefix(inner),
            path_prefix(&path),
            format_serde_error(inner)
        ))
    })?;

    let value: Value = serde_json::from_str(json)
        .map_err(|e| SceneError::new(format!("invalid JSON: {e}")))?;
    validate_keys(&value)?;

    validate_semantics(&scene)?;
    Ok(scene)
}

fn resolve_path(base_dir: &Path, path: &mut String) {
    if !Path::new(path.as_str()).is_absolute() {
        *path = base_dir.join(path.as_str()).to_string_lossy().into_owned();
    }
}

fn resolve_layers_recursive(base_dir: &Path, layers: &mut [Layer]) {
    for layer in layers {
        match &mut layer.shape {
            Shape::Text { font, fallback_fonts, .. } => {
                resolve_path(base_dir, font);
                for fb in fallback_fonts {
                    resolve_path(base_dir, fb);
                }
            }
            Shape::Image { src, .. } => {
                resolve_path(base_dir, src);
            }
            Shape::Group { children } => {
                resolve_layers_recursive(base_dir, children);
            }
            _ => {}
        }
    }
}

fn verify_layer_assets(layers: &[Layer]) -> Result<(), SceneError> {
    for layer in layers {
        match &layer.shape {
            Shape::Text { font, fallback_fonts, .. } => {
                motix_text::FontFace::from_file(font)
                    .map_err(|e| SceneError::new(format!("layer '{}': {e}", layer.id)))?;
                for fb in fallback_fonts {
                    motix_text::FontFace::from_file(fb).map_err(|e| {
                        SceneError::new(format!("layer '{}' fallback_fonts: {e}", layer.id))
                    })?;
                }
            }
            Shape::Image { src, .. } => {
                if !Path::new(src).is_file() {
                    return Err(SceneError::new(format!(
                        "layer '{}': image file '{}' not found",
                        layer.id, src
                    )));
                }
            }
            Shape::Group { children } => {
                verify_layer_assets(children)?;
            }
            _ => {}
        }
    }
    Ok(())
}

/// Loads a [`Scene`] from disk, resolves relative asset paths (fonts, fallback
/// fonts, images, audio) against the scene file's parent directory, and
/// verifies all referenced assets before GPU initialization.
pub fn parse_scene_file(path: &str) -> Result<Scene, SceneError> {
    let json = std::fs::read_to_string(path)
        .map_err(|e| SceneError::new(format!("cannot read '{path}': {e}")))?;
    let mut scene = parse_scene(&json)?;
    let base_dir = Path::new(path).parent().unwrap_or(Path::new("."));
    resolve_layers_recursive(base_dir, &mut scene.layers);
    for clip in &mut scene.audio {
        resolve_path(base_dir, &mut clip.src);
    }
    verify_layer_assets(&scene.layers)?;
    for (idx, clip) in scene.audio.iter().enumerate() {
        if !Path::new(&clip.src).is_file() {
            return Err(SceneError::new(format!(
                "audio #{idx}: audio file '{}' not found",
                clip.src
            )));
        }
    }
    Ok(scene)
}

/// Parses and validates a [`Scene`] from an already-parsed [`serde_json::Value`].
pub fn parse_scene_value(value: &Value) -> Result<Scene, SceneError> {
    validate_keys(value)?;
    let scene: Scene = serde_path_to_error::deserialize(value).map_err(|e| {
        let inner = e.inner();
        let path = e.path().to_string();
        SceneError::new(format!(
            "{}{}{}",
            location_prefix(inner),
            path_prefix(&path),
            format_serde_error(inner)
        ))
    })?;

    validate_semantics(&scene)?;
    Ok(scene)
}

fn validate_layer_list_keys(layers: &[Value]) -> Result<(), SceneError> {
    const RECT_KEYS: [&str; 5] = ["type", "width", "height", "radius", "fill"];
    const CIRCLE_KEYS: [&str; 3] = ["type", "radius", "fill"];
    const TEXT_KEYS: [&str; 12] = [
        "type",
        "content",
        "font",
        "size",
        "fill",
        "align",
        "max_width",
        "direction",
        "letter_spacing",
        "line_height",
        "font_weight",
        "fallback_fonts",
    ];
    const PARTICLE_KEYS: [&str; 14] = [
        "type",
        "rate",
        "life",
        "speed_min",
        "speed_max",
        "angle",
        "spread",
        "size_start",
        "size_end",
        "gravity",
        "color_start",
        "color_end",
        "softness",
        "seed",
    ];
    const IMAGE_KEYS: [&str; 5] = ["type", "src", "width", "height", "radius"];
    const GROUP_KEYS: [&str; 2] = ["type", "children"];
    const KEYFRAME_KEYS: [&str; 3] = ["t", "v", "easing"];
    const BLUR_KEYS: [&str; 2] = ["type", "radius"];
    const GLOW_KEYS: [&str; 4] = ["type", "radius", "intensity", "color"];
    const SHADOW_KEYS: [&str; 4] = ["type", "radius", "offset", "color"];

    for layer in layers {
        let layer_id = layer.get("id").and_then(Value::as_str).unwrap_or("?");
        if let Some(shape) = layer.get("shape") {
            let kind = shape.get("type").and_then(Value::as_str);
            let allowed: &[&str] = match kind {
                Some("rect") => &RECT_KEYS,
                Some("circle") => &CIRCLE_KEYS,
                Some("text") => &TEXT_KEYS,
                Some("particle") => &PARTICLE_KEYS,
                Some("image") => &IMAGE_KEYS,
                Some("group") => &GROUP_KEYS,
                _ => &[],
            };
            if !allowed.is_empty() {
                if let Some(obj) = shape.as_object() {
                    for key in obj.keys() {
                        if !allowed.contains(&key.as_str()) {
                            return Err(SceneError::new(format!(
                                "unknown field '{key}' in shape of layer '{layer_id}'. \
                                 Valid fields: {}",
                                allowed.join(", ")
                            )));
                        }
                    }
                }
            }
            if kind == Some("group") {
                if let Some(children) = shape.get("children").and_then(Value::as_array) {
                    validate_layer_list_keys(children)?;
                }
            }
        }
        if let Some(effects) = layer.get("effects").and_then(Value::as_array) {
            for effect in effects {
                let allowed: &[&str] = match effect.get("type").and_then(Value::as_str) {
                    Some("blur") => &BLUR_KEYS,
                    Some("glow") => &GLOW_KEYS,
                    Some("drop_shadow") => &SHADOW_KEYS,
                    _ => &[],
                };
                if !allowed.is_empty() {
                    if let Some(obj) = effect.as_object() {
                        for key in obj.keys() {
                            if !allowed.contains(&key.as_str()) {
                                return Err(SceneError::new(format!(
                                    "unknown field '{key}' in effect of layer '{layer_id}'. \
                                     Valid fields: {}",
                                    allowed.join(", ")
                                )));
                            }
                        }
                    }
                }
            }
        }
        for prop in ["position", "rotation", "scale", "opacity"] {
            if let Some(kf) = layer.get(prop).and_then(Value::as_array) {
                for item in kf {
                    if let Some(obj) = item.as_object() {
                        for key in obj.keys() {
                            if !KEYFRAME_KEYS.contains(&key.as_str()) {
                                return Err(SceneError::new(format!(
                                    "unknown field '{key}' in {prop} keyframe of layer '{layer_id}'. \
                                     Valid fields: t, v, easing"
                                )));
                            }
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

/// Internally-tagged serde enums (`Shape`, `Effect`) do not support
/// `deny_unknown_fields`, so unknown keys are checked explicitly on [`Value`].
fn validate_keys(value: &Value) -> Result<(), SceneError> {
    if let Some(layers) = value.get("layers").and_then(Value::as_array) {
        validate_layer_list_keys(layers)?;
    }
    Ok(())
}

fn location_prefix(e: &serde_json::Error) -> String {
    if e.line() > 0 {
        format!("line {} column {}: ", e.line(), e.column())
    } else {
        String::new()
    }
}

fn path_prefix(path: &str) -> String {
    if path.is_empty() || path == "." {
        String::new()
    } else {
        format!("path `{path}`: ")
    }
}

fn format_serde_error(e: &serde_json::Error) -> String {
    let raw = e.to_string();
    let clean = raw
        .lines()
        .next()
        .unwrap_or(&raw)
        .split(" at line")
        .next()
        .unwrap_or(&raw)
        .to_string();
    if clean.contains("unknown field") {
        format!("{clean}. Check field spelling; run `motix schema` to inspect the full schema")
    } else if clean.contains("missing field") {
        format!("{clean}. Add the required field to the referenced layer or scene")
    } else if clean.contains("invalid type") {
        format!("{clean}. Match the expected JSON value type (unquoted numbers, quoted strings)")
    } else if clean.contains("expected") || clean.contains("EOF") || clean.contains("trailing") {
        format!("invalid JSON: {clean}. Check commas and brackets near the reported location")
    } else {
        clean
    }
}

struct ValidationContext<'a> {
    seen_ids: HashSet<&'a str>,
    total_layers: usize,
    effect_layer_count: usize,
}

fn validate_semantics(scene: &Scene) -> Result<(), SceneError> {
    if scene.width == 0 || scene.height == 0 {
        return Err(SceneError::new(
            "scene.width and scene.height must be > 0 (e.g. 1280x720)",
        ));
    }
    if scene.width > MAX_DIMENSION || scene.height > MAX_DIMENSION {
        return Err(SceneError::new(format!(
            "scene dimensions ({}x{}) exceed the maximum {MAX_DIMENSION}x{MAX_DIMENSION} pixels",
            scene.width, scene.height
        )));
    }
    if scene.fps == 0 || scene.fps > MAX_FPS {
        return Err(SceneError::new(format!(
            "scene.fps must be in 1..={MAX_FPS}, got {}. Use 30 or 60",
            scene.fps
        )));
    }
    if !scene.duration.is_finite() || scene.duration <= 0.0 || scene.duration > MAX_DURATION {
        return Err(SceneError::new(format!(
            "scene.duration must satisfy 0 < duration <= {MAX_DURATION} seconds, got {}",
            scene.duration
        )));
    }
    parse_color_hex(&scene.background)
        .map_err(|reason| SceneError::new(format!("invalid scene.background: {reason}")))?;

    let mut ctx = ValidationContext {
        seen_ids: HashSet::new(),
        total_layers: 0,
        effect_layer_count: 0,
    };
    validate_layer_list(&scene.layers, 0, &mut ctx)?;

    if ctx.effect_layer_count > MAX_EFFECT_LAYERS {
        return Err(SceneError::new(format!(
            "scene has {} effect layers, exceeding the limit of {MAX_EFFECT_LAYERS}. Reduce the number of layers using `effects`",
            ctx.effect_layer_count
        )));
    }

    for (idx, clip) in scene.audio.iter().enumerate() {
        validate_audio(idx, clip)?;
    }
    Ok(())
}

fn validate_audio(idx: usize, clip: &AudioTrack) -> Result<(), SceneError> {
    if clip.src.trim().is_empty() {
        return Err(SceneError::new(format!("audio #{idx}: src must not be empty")));
    }
    if !clip.start.is_finite() || clip.start < 0.0 {
        return Err(SceneError::new(format!(
            "audio #{idx}: start must be >= 0 seconds, got {}",
            clip.start
        )));
    }
    if !clip.trim_start.is_finite() || clip.trim_start < 0.0 {
        return Err(SceneError::new(format!(
            "audio #{idx}: trim_start must be >= 0 seconds, got {}",
            clip.trim_start
        )));
    }
    if let Some(d) = clip.duration {
        if !d.is_finite() || d <= 0.0 {
            return Err(SceneError::new(format!(
                "audio #{idx}: duration must be > 0 seconds, got {d}"
            )));
        }
    }
    if !clip.volume.is_finite() || !(0.0..=4.0).contains(&clip.volume) {
        return Err(SceneError::new(format!(
            "audio #{idx}: volume must be in 0.0..=4.0, got {}",
            clip.volume
        )));
    }
    if !clip.fade_in.is_finite() || clip.fade_in < 0.0 {
        return Err(SceneError::new(format!(
            "audio #{idx}: fade_in must be >= 0 seconds"
        )));
    }
    if !clip.fade_out.is_finite() || clip.fade_out < 0.0 {
        return Err(SceneError::new(format!(
            "audio #{idx}: fade_out must be >= 0 seconds"
        )));
    }
    Ok(())
}

fn validate_layer_list<'a>(
    layers: &'a [Layer],
    depth: usize,
    ctx: &mut ValidationContext<'a>,
) -> Result<(), SceneError> {
    if depth > MAX_GROUP_DEPTH {
        return Err(SceneError::new(format!(
            "group nesting depth exceeds the limit of {MAX_GROUP_DEPTH}"
        )));
    }
    for layer in layers {
        ctx.total_layers += 1;
        if ctx.total_layers > MAX_LAYERS {
            return Err(SceneError::new(format!(
                "layer count exceeds the limit of {MAX_LAYERS} per scene"
            )));
        }
        validate_layer(layer)?;
        if !ctx.seen_ids.insert(&layer.id) {
            return Err(SceneError::new(format!(
                "duplicate layer id '{}'. Use unique layer IDs so diagnostics identify the exact layer",
                layer.id
            )));
        }
        if !layer.effects.is_empty() {
            ctx.effect_layer_count += 1;
        }
        match &layer.shape {
            Shape::Rect { width, height, radius, fill } => {
                if !width.is_finite() || !height.is_finite() || *width <= 0.0 || *height <= 0.0 {
                    return Err(SceneError::new(format!(
                        "layer '{}': rect width and height must be finite numbers > 0",
                        layer.id
                    )));
                }
                if !radius.is_finite() || *radius < 0.0 {
                    return Err(SceneError::new(format!(
                        "layer '{}': rect radius must be >= 0, got {radius}",
                        layer.id
                    )));
                }
                validate_color(layer, "fill", fill)?;
            }
            Shape::Circle { radius, fill } => {
                if !radius.is_finite() || *radius <= 0.0 {
                    return Err(SceneError::new(format!(
                        "layer '{}': circle radius must be a finite number > 0",
                        layer.id
                    )));
                }
                validate_color(layer, "fill", fill)?;
            }
            Shape::Text {
                content,
                size,
                fill,
                max_width,
                letter_spacing,
                line_height,
                font_weight,
                ..
            } => {
                if content.trim().is_empty() {
                    return Err(SceneError::new(format!(
                        "layer '{}': text content must not be empty",
                        layer.id
                    )));
                }
                if content.len() > MAX_TEXT_BYTES {
                    return Err(SceneError::new(format!(
                        "layer '{}': text content is too long ({} bytes, maximum {MAX_TEXT_BYTES} bytes)",
                        layer.id,
                        content.len()
                    )));
                }
                if !size.is_finite() || *size <= 0.0 || *size > MAX_FONT_SIZE {
                    return Err(SceneError::new(format!(
                        "layer '{}': font size must satisfy 0 < size <= {MAX_FONT_SIZE} pixels, got {size}",
                        layer.id
                    )));
                }
                if !max_width.is_finite() || *max_width < 0.0 {
                    return Err(SceneError::new(format!(
                        "layer '{}': max_width must be >= 0 (0 disables wrapping)",
                        layer.id
                    )));
                }
                if !letter_spacing.is_finite() {
                    return Err(SceneError::new(format!(
                        "layer '{}': letter_spacing must be a finite number",
                        layer.id
                    )));
                }
                if !line_height.is_finite() || *line_height <= 0.0 || *line_height > 10.0 {
                    return Err(SceneError::new(format!(
                        "layer '{}': line_height must satisfy 0 < line_height <= 10.0, got {line_height}",
                        layer.id
                    )));
                }
                if let Some(w) = font_weight {
                    if !w.is_finite() || !(1.0..=1000.0).contains(w) {
                        return Err(SceneError::new(format!(
                            "layer '{}': font_weight must be in 1..=1000, got {w}",
                            layer.id
                        )));
                    }
                }
                validate_color(layer, "fill", fill)?;
            }
            Shape::Particle {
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
                ..
            } => {
                validate_particle_params(
                    layer, rate, life, speed_min, speed_max, angle, spread, size_start, size_end,
                    gravity, softness,
                )?;
                validate_color(layer, "color_start", color_start)?;
                validate_color(layer, "color_end", color_end)?;
            }
            Shape::Image { src, width, height, radius } => {
                if src.trim().is_empty() {
                    return Err(SceneError::new(format!(
                        "layer '{}': image src must not be empty",
                        layer.id
                    )));
                }
                if let Some(w) = width {
                    if !w.is_finite() || *w <= 0.0 {
                        return Err(SceneError::new(format!(
                            "layer '{}': image width must be > 0",
                            layer.id
                        )));
                    }
                }
                if let Some(h) = height {
                    if !h.is_finite() || *h <= 0.0 {
                        return Err(SceneError::new(format!(
                            "layer '{}': image height must be > 0",
                            layer.id
                        )));
                    }
                }
                if !radius.is_finite() || *radius < 0.0 {
                    return Err(SceneError::new(format!(
                        "layer '{}': image radius must be >= 0",
                        layer.id
                    )));
                }
            }
            Shape::Group { children } => {
                validate_layer_list(children, depth + 1, ctx)?;
            }
        }
        validate_effects(layer)?;
    }
    Ok(())
}

/// Maximum blur radius in pixels; matches the 64-tap shader kernel cap.
const MAX_EFFECT_RADIUS: f32 = 40.0;

fn validate_effect_track_range(
    layer: &Layer,
    track: &Track<f32>,
    name: &str,
    max: f32,
) -> Result<(), SceneError> {
    validate_track_f32(layer, name, track)?;
    match track {
        Track::Const(v) => {
            if !v.is_finite() || *v <= 0.0 || *v > max {
                return Err(SceneError::new(format!(
                    "layer '{}': {name} must satisfy 0 < value <= {max}, got {v}",
                    layer.id
                )));
            }
        }
        Track::Keyframes(kf) => {
            if kf.is_empty() {
                return Err(SceneError::new(format!(
                    "layer '{}': {name} keyframes must not be empty",
                    layer.id
                )));
            }
            for (idx, item) in kf.iter().enumerate() {
                if !item.v.is_finite() || item.v < 0.0 || item.v > max {
                    return Err(SceneError::new(format!(
                        "layer '{}': keyframe #{idx} {name} must satisfy 0 <= value <= {max}, got {}",
                        layer.id, item.v
                    )));
                }
            }
        }
    }
    Ok(())
}

/// Validates per-layer effects: at most 3 effects, at most one per kind, with bounded parameters.
fn validate_effects(layer: &Layer) -> Result<(), SceneError> {
    if layer.effects.len() > 3 {
        return Err(SceneError::new(format!(
            "layer '{}': at most 3 effects per layer (one blur, one glow, one drop_shadow), got {}",
            layer.id,
            layer.effects.len()
        )));
    }
    let mut kinds: HashSet<&'static str> = HashSet::new();
    for effect in &layer.effects {
        let kind: &'static str = match effect {
            Effect::Blur { radius } => {
                validate_effect_track_range(layer, radius, "blur radius", MAX_EFFECT_RADIUS)?;
                "blur"
            }
            Effect::Glow { radius, intensity, color } => {
                validate_effect_track_range(layer, radius, "glow radius", MAX_EFFECT_RADIUS)?;
                validate_effect_track_range(layer, intensity, "glow intensity", 5.0)?;
                validate_color(layer, "glow.color", color)?;
                "glow"
            }
            Effect::DropShadow { radius, offset, color } => {
                validate_effect_track_range(
                    layer,
                    radius,
                    "drop_shadow radius",
                    MAX_EFFECT_RADIUS,
                )?;
                validate_track_vec2(layer, "drop_shadow offset", offset)?;
                validate_color(layer, "drop_shadow.color", color)?;
                "drop_shadow"
            }
        };
        if !kinds.insert(kind) {
            return Err(SceneError::new(format!(
                "layer '{}': effect '{kind}' appears more than once. Only one instance per effect type is allowed",
                layer.id
            )));
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn validate_particle_params(
    layer: &Layer,
    rate: &f32,
    life: &f32,
    speed_min: &f32,
    speed_max: &f32,
    angle: &f32,
    spread: &f32,
    size_start: &f32,
    size_end: &f32,
    gravity: &[f32; 2],
    softness: &f32,
) -> Result<(), SceneError> {
    let check_finite = |name: &str, v: f32, cond: &dyn Fn(f32) -> bool, hint: &str| {
        if !v.is_finite() || !cond(v) {
            Err(SceneError::new(format!(
                "layer '{}': invalid particle {name} ({v}). {hint}",
                layer.id
            )))
        } else {
            Ok(())
        }
    };
    check_finite("rate", *rate, &|v| v > 0.0, "rate must be > 0 (particles per second), e.g. 60")?;
    check_finite("life", *life, &|v| v > 0.0, "life must be > 0 (seconds), e.g. 1.2")?;
    let alive = *rate * *life + 1.0;
    if !alive.is_finite() || alive > MAX_PARTICLES as f32 {
        return Err(SceneError::new(format!(
            "layer '{}': particle rate*life = {alive:.0} exceeds the limit of {MAX_PARTICLES} live particles. Lower rate or life",
            layer.id
        )));
    }
    check_finite("speed_min", *speed_min, &|v| v >= 0.0, "speed_min must be >= 0")?;
    check_finite("speed_max", *speed_max, &|v| v >= 0.0, "speed_max must be >= 0")?;
    if speed_min > speed_max {
        return Err(SceneError::new(format!(
            "layer '{}': particle speed_min ({speed_min}) > speed_max ({speed_max}). Swap them",
            layer.id
        )));
    }
    check_finite("angle", *angle, &|_| true, "angle must be a finite number (degrees)")?;
    check_finite("spread", *spread, &|v| v >= 0.0, "spread must be >= 0 (degrees)")?;
    check_finite("size_start", *size_start, &|v| v > 0.0, "size_start must be > 0 pixels")?;
    check_finite("size_end", *size_end, &|v| v > 0.0, "size_end must be > 0 pixels")?;
    if !gravity[0].is_finite() || !gravity[1].is_finite() {
        return Err(SceneError::new(format!(
            "layer '{}': particle gravity must be two finite numbers [x, y]",
            layer.id
        )));
    }
    check_finite("softness", *softness, &|v| (0.0..=4.0).contains(&v), "softness must be in 0..=4")?;
    Ok(())
}

fn validate_color(layer: &Layer, field: &str, color: &str) -> Result<(), SceneError> {
    parse_color_hex(color).map_err(|reason| {
        SceneError::new(format!("layer '{}': invalid {field}: {reason}", layer.id))
    })?;
    Ok(())
}

fn validate_easing(
    layer: &Layer,
    prop: &str,
    idx: usize,
    easing: Easing,
) -> Result<(), SceneError> {
    match easing {
        Easing::CubicBezier { x1, y1, x2, y2 } => {
            if !x1.is_finite() || !y1.is_finite() || !x2.is_finite() || !y2.is_finite() {
                return Err(SceneError::new(format!(
                    "layer '{}': keyframe #{idx} {prop} cubic_bezier control points must be finite",
                    layer.id
                )));
            }
            if !(0.0..=1.0).contains(&x1) || !(0.0..=1.0).contains(&x2) {
                return Err(SceneError::new(format!(
                    "layer '{}': keyframe #{idx} {prop} cubic_bezier x1 ({x1}) and x2 ({x2}) must be in 0.0..=1.0",
                    layer.id
                )));
            }
        }
        Easing::Spring { stiffness, damping } => {
            if !stiffness.is_finite() || stiffness <= 0.0 {
                return Err(SceneError::new(format!(
                    "layer '{}': keyframe #{idx} {prop} spring stiffness must be > 0, got {stiffness}",
                    layer.id
                )));
            }
            if !damping.is_finite() || damping < 0.0 {
                return Err(SceneError::new(format!(
                    "layer '{}': keyframe #{idx} {prop} spring damping must be >= 0, got {damping}",
                    layer.id
                )));
            }
        }
        _ => {}
    }
    Ok(())
}

fn validate_track_f32(layer: &Layer, prop: &str, track: &Track<f32>) -> Result<(), SceneError> {
    track.validate().map_err(|e| {
        SceneError::new(format!(
            "layer '{}': keyframe #{} {prop} is not sorted by `t`",
            layer.id, e.index
        ))
    })?;
    match track {
        Track::Const(v) => {
            if !v.is_finite() {
                return Err(SceneError::new(format!(
                    "layer '{}': constant {prop} must be a finite number",
                    layer.id
                )));
            }
        }
        Track::Keyframes(kf) => {
            for (idx, item) in kf.iter().enumerate() {
                if !item.v.is_finite() {
                    return Err(SceneError::new(format!(
                        "layer '{}': keyframe #{idx} {prop} value must be a finite number",
                        layer.id
                    )));
                }
                validate_easing(layer, prop, idx, item.easing)?;
            }
        }
    }
    Ok(())
}

fn validate_track_vec2(
    layer: &Layer,
    prop: &str,
    track: &Track<[f32; 2]>,
) -> Result<(), SceneError> {
    track.validate().map_err(|e| {
        SceneError::new(format!(
            "layer '{}': keyframe #{} {prop} is not sorted by `t`",
            layer.id, e.index
        ))
    })?;
    match track {
        Track::Const(v) => {
            if !v[0].is_finite() || !v[1].is_finite() {
                return Err(SceneError::new(format!(
                    "layer '{}': constant {prop} must be two finite numbers [x, y]",
                    layer.id
                )));
            }
        }
        Track::Keyframes(kf) => {
            for (idx, item) in kf.iter().enumerate() {
                if !item.v[0].is_finite() || !item.v[1].is_finite() {
                    return Err(SceneError::new(format!(
                        "layer '{}': keyframe #{idx} {prop} value must be two finite numbers [x, y]",
                        layer.id
                    )));
                }
                validate_easing(layer, prop, idx, item.easing)?;
            }
        }
    }
    Ok(())
}

fn validate_layer(layer: &Layer) -> Result<(), SceneError> {
    if let Some(s) = layer.start {
        if !s.is_finite() || s < 0.0 {
            return Err(SceneError::new(format!(
                "layer '{}': start must be >= 0 seconds, got {s}",
                layer.id
            )));
        }
    }
    if let Some(e) = layer.end {
        if !e.is_finite() || e <= 0.0 {
            return Err(SceneError::new(format!(
                "layer '{}': end must be > 0 seconds, got {e}",
                layer.id
            )));
        }
        if let Some(s) = layer.start {
            if e <= s {
                return Err(SceneError::new(format!(
                    "layer '{}': end ({e}) must be > start ({s})",
                    layer.id
                )));
            }
        }
    }
    validate_track_vec2(layer, "position", &layer.position)?;
    validate_track_f32(layer, "rotation", &layer.rotation)?;
    validate_track_f32(layer, "scale", &layer.scale)?;
    validate_track_f32(layer, "opacity", &layer.opacity)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_SCENE: &str = r##"{
        "width": 640, "height": 360, "fps": 30, "duration": 2.0,
        "background": "#10141f",
        "layers": [
            {
                "id": "box",
                "shape": { "type": "rect", "width": 120, "height": 60, "radius": 8, "fill": "#2d7ab3" },
                "position": [ { "t": 0, "v": [-150, 180] }, { "t": 1.0, "v": [320, 180], "easing": "spring" } ],
                "opacity": [ { "t": 0, "v": 0 }, { "t": 0.5, "v": 1 } ]
            }
        ]
    }"##;

    #[test]
    fn parses_valid_sample_scene() {
        let scene = parse_scene(SAMPLE_SCENE).unwrap();
        assert_eq!(scene.layers.len(), 1);
        assert_eq!(scene.frame_count(), 60);
    }

    #[test]
    fn unknown_shape_field_reports_field_and_layer() {
        let invalid = SAMPLE_SCENE.replace("\"radius\": 8,", "\"radius\": 8, \"extra\": 3,");
        let err = parse_scene(&invalid).unwrap_err();
        assert!(
            err.message.contains("'extra'") && err.message.contains("box"),
            "diagnostic should mention field and layer: {}",
            err.message
        );
    }

    #[test]
    fn type_error_includes_line_column_and_json_path() {
        let invalid = SAMPLE_SCENE.replace("\"width\": 640", "\"width\": \"six_hundred\"");
        let err = parse_scene(&invalid).unwrap_err();
        assert!(
            err.message.contains("line ")
                && err.message.contains("column ")
                && err.message.contains("width"),
            "diagnostic should include line, column, and path: {}",
            err.message
        );
    }

    #[test]
    fn invalid_color_reports_exact_field_name() {
        let invalid = SAMPLE_SCENE.replace("\"fill\": \"#2d7ab3\"", "\"fill\": \"red\"");
        let err = parse_scene(&invalid).unwrap_err();
        assert!(err.message.contains("box") && err.message.contains("fill"));
        let invalid_glow =
            SAMPLE_EFFECTS.replace("\"color\": \"#ffd166\"", "\"color\": \"yellow\"");
        let err_glow = parse_scene(&invalid_glow).unwrap_err();
        assert!(err_glow.message.contains("glow.color"));
    }

    const SAMPLE_EFFECTS: &str = r##"{
        "width": 640, "height": 360, "fps": 30, "duration": 2.0,
        "layers": [
            {
                "id": "title",
                "shape": { "type": "rect", "width": 200, "height": 80, "fill": "#ffd166" },
                "effects": [
                    { "type": "drop_shadow", "radius": 12, "offset": [8, 12], "color": "#000000" },
                    { "type": "glow", "radius": 16, "intensity": 0.9, "color": "#ffd166" }
                ],
                "position": [ { "t": 0, "v": [320, 180] } ]
            },
            {
                "id": "fog",
                "shape": { "type": "circle", "radius": 40, "fill": "#2d7ab3" },
                "effects": [ { "type": "blur", "radius": 20 } ]
            },
            {
                "id": "sparks",
                "shape": { "type": "particle", "rate": 80, "life": 2.0, "spread": 40, "seed": 5 }
            }
        ]
    }"##;

    #[test]
    fn parses_valid_effects_and_particles() {
        let scene = parse_scene(SAMPLE_EFFECTS).unwrap();
        assert_eq!(scene.layers[0].effects.len(), 2);
        assert_eq!(scene.layers[2].effects.len(), 0);
    }

    #[test]
    fn unknown_effect_field_reports_layer() {
        let invalid = SAMPLE_EFFECTS.replace(
            "\"type\": \"blur\", \"radius\": 20",
            "\"type\": \"blur\", \"radius\": 20, \"strength\": 3",
        );
        let err = parse_scene(&invalid).unwrap_err();
        assert!(err.message.contains("'strength'") && err.message.contains("fog"));
    }

    #[test]
    fn out_of_range_effect_radius_is_rejected() {
        let invalid = SAMPLE_EFFECTS.replace("\"radius\": 20", "\"radius\": 60");
        let err = parse_scene(&invalid).unwrap_err();
        assert!(err.message.contains("fog") && err.message.contains("radius"));
        let zero = SAMPLE_EFFECTS.replace("\"radius\": 20", "\"radius\": 0");
        assert!(parse_scene(&zero).is_err());
    }

    #[test]
    fn zero_glow_intensity_is_rejected() {
        let invalid = SAMPLE_EFFECTS.replace("\"intensity\": 0.9", "\"intensity\": 0");
        let err = parse_scene(&invalid).unwrap_err();
        assert!(err.message.contains("glow intensity"));
    }

    #[test]
    fn duplicate_effect_type_is_rejected() {
        let invalid = SAMPLE_EFFECTS.replace(
            "{ \"type\": \"blur\", \"radius\": 20 }",
            "{ \"type\": \"blur\", \"radius\": 20 }, { \"type\": \"blur\", \"radius\": 10 }",
        );
        let err = parse_scene(&invalid).unwrap_err();
        assert!(err.message.contains("more than once"));
    }

    #[test]
    fn particle_limit_exceeded_includes_hint() {
        let invalid =
            SAMPLE_EFFECTS.replace("\"rate\": 80, \"life\": 2.0", "\"rate\": 5000, \"life\": 10.0");
        let err = parse_scene(&invalid).unwrap_err();
        assert!(err.message.contains("sparks") && err.message.contains("Lower rate or life"));
    }

    #[test]
    fn inverted_particle_speed_range_is_rejected() {
        let invalid = SAMPLE_EFFECTS.replace(
            "\"rate\": 80, \"life\": 2.0",
            "\"rate\": 80, \"life\": 2.0, \"speed_min\": 200, \"speed_max\": 50",
        );
        let err = parse_scene(&invalid).unwrap_err();
        assert!(err.message.contains("speed_min"));
    }

    #[test]
    fn particle_without_params_uses_defaults() {
        let json = r##"{
            "width": 320, "height": 180, "fps": 30, "duration": 1.0,
            "layers": [ { "id": "p", "shape": { "type": "particle" } } ]
        }"##;
        let scene = parse_scene(json).unwrap();
        match &scene.layers[0].shape {
            Shape::Particle { rate, life, seed, .. } => {
                assert_eq!(*rate, 60.0);
                assert!((life - 1.2).abs() < 1e-6);
                assert_eq!(*seed, 1);
            }
            other => panic!("expected particle shape, got {other:?}"),
        }
    }

    #[test]
    fn parses_group_image_audio_advanced_text_and_tracked_effects() {
        let json = r##"{
            "width": 640, "height": 360, "fps": 30, "duration": 3.0,
            "audio": [
                { "src": "bgm.wav", "start": 0.2, "volume": 0.8, "fade_in": 0.5, "fade_out": 0.5 }
            ],
            "layers": [
                {
                    "id": "card_group",
                    "start": 0.5,
                    "end": 2.5,
                    "position": [320, 180],
                    "effects": [
                        { "type": "blur", "radius": [ { "t": 0.5, "v": 16 }, { "t": 1.0, "v": 0 } ] }
                    ],
                    "shape": {
                        "type": "group",
                        "children": [
                            { "id": "card_bg", "shape": { "type": "image", "src": "logo.png", "width": 120, "height": 80, "radius": 12 } },
                            { "id": "arabic", "shape": { "type": "text", "content": "مرحبا", "font": "a.ttf", "size": 32, "direction": "rtl", "letter_spacing": 1.5, "line_height": 1.3, "font_weight": 700, "fallback_fonts": ["b.ttf"] } }
                        ]
                    }
                }
            ]
        }"##;
        let scene = parse_scene(json).unwrap();
        assert_eq!(scene.audio.len(), 1);
        assert_eq!(scene.layers.len(), 1);
    }

    #[test]
    fn rejects_inverted_time_window_and_duplicate_group_id() {
        let bad_time = r##"{
            "width": 320, "height": 180, "fps": 30, "duration": 2.0,
            "layers": [ { "id": "x", "start": 1.5, "end": 1.0, "shape": { "type": "circle", "radius": 10, "fill": "#ffffff" } } ]
        }"##;
        assert!(parse_scene(bad_time).is_err());

        let dup_group = r##"{
            "width": 320, "height": 180, "fps": 30, "duration": 2.0,
            "layers": [
                { "id": "same", "shape": { "type": "group", "children": [
                    { "id": "same", "shape": { "type": "circle", "radius": 10, "fill": "#ffffff" } }
                ] } }
            ]
        }"##;
        assert!(parse_scene(dup_group).is_err());
    }

    #[test]
    fn validates_resource_limits_and_bezier_bounds_before_gpu() {
        let oversized = SAMPLE_SCENE.replace("\"width\": 640", "\"width\": 20000");
        assert!(parse_scene(&oversized).is_err());

        let invalid_bezier = SAMPLE_SCENE.replace(
            "\"easing\": \"spring\"",
            "\"easing\": { \"cubic_bezier\": { \"x1\": 1.5, \"y1\": 0.0, \"x2\": 0.5, \"y2\": 1.0 } }",
        );
        let err = parse_scene(&invalid_bezier).unwrap_err();
        assert!(err.message.contains("cubic_bezier"));

        let mut layers = Vec::new();
        for i in 0..=MAX_EFFECT_LAYERS {
            layers.push(format!(
                r##"{{ "id": "e{i}", "shape": {{ "type": "circle", "radius": 5, "fill": "#ffffff" }}, "effects": [ {{ "type": "blur", "radius": 2 }} ] }}"##
            ));
        }
        let too_many = format!(
            r##"{{ "width": 320, "height": 180, "fps": 30, "duration": 1.0, "layers": [{}] }}"##,
            layers.join(",")
        );
        let err_effects = parse_scene(&too_many).unwrap_err();
        assert!(err_effects.message.contains("effect layers"));
    }

    #[test]
    fn generated_json_schema_is_valid_and_contains_core_types() {
        let s = json_schema();
        let v: Value = serde_json::from_str(&s).expect("schema must be valid JSON");
        assert!(v.get("properties").and_then(|p| p.get("layers")).is_some());
        assert!(
            s.contains("drop_shadow")
                && s.contains("particle")
                && s.contains("group")
                && s.contains("AudioTrack")
        );
    }
}
