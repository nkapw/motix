//! JSON scene loader, validator, and JSON Schema generator.
//!
//! Produces single-line, agent-friendly diagnostics with `line:column`
//! locations, full JSON paths, affected layer/field names, and actionable
//! hints. Also exposes [`json_schema`] generated directly from `scene-core`
//! types via `schemars`.

use kurbo::BezPath;
use scene_core::easing::Easing;
use scene_core::particle::MAX_PARTICLES;
use scene_core::track::{ColorTrack, ScaleValue, Track};
use scene_core::{
    parse_color_hex, AudioTrack, ClipShape, Effect, Fill, GradientSpec, Layer, Scene, Shape,
    StrokeStyle, MAX_EFFECT_LAYERS, MAX_GROUP_DEPTH,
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

/// Loads the Studio <-> MCP spatial review queue sidecar for `scene_path`.
///
/// Returns an empty [`scene_core::review::ReviewQueue`] if the sidecar file does
/// not yet exist.
pub fn load_review_queue(
    scene_path: impl AsRef<Path>,
) -> Result<scene_core::review::ReviewQueue, SceneError> {
    let scene_str = scene_path.as_ref().to_string_lossy().into_owned();
    let queue_path = scene_core::review::pins_queue_path(&scene_path);
    if !queue_path.exists() {
        return Ok(scene_core::review::ReviewQueue {
            scene_path: scene_str,
            pins: Vec::new(),
        });
    }
    let raw = std::fs::read_to_string(&queue_path).map_err(|e| {
        SceneError::new(format!(
            "cannot read review queue '{}': {e}",
            queue_path.display()
        ))
    })?;
    let mut queue: scene_core::review::ReviewQueue =
        serde_json::from_str(&raw).map_err(|e| {
            SceneError::new(format!(
                "invalid review queue JSON '{}': {e}",
                queue_path.display()
            ))
        })?;
    if queue.scene_path.is_empty() {
        queue.scene_path = scene_str;
    }
    Ok(queue)
}

/// Persists the Studio <-> MCP spatial review queue sidecar alongside `scene_path`.
pub fn save_review_queue(
    scene_path: impl AsRef<Path>,
    queue: &scene_core::review::ReviewQueue,
) -> Result<std::path::PathBuf, SceneError> {
    let queue_path = scene_core::review::pins_queue_path(&scene_path);
    if let Some(parent) = queue_path.parent() {
        if !parent.as_os_str().is_empty() {
            let _ = std::fs::create_dir_all(parent);
        }
    }
    let json = serde_json::to_string_pretty(queue)
        .map_err(|e| SceneError::new(format!("failed to serialize review queue: {e}")))?;
    std::fs::write(&queue_path, json).map_err(|e| {
        SceneError::new(format!(
            "cannot write review queue '{}': {e}",
            queue_path.display()
        ))
    })?;
    Ok(queue_path)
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
            Shape::Text { font, fallback_fonts, spans, .. } => {
                resolve_path(base_dir, font);
                for fb in fallback_fonts {
                    resolve_path(base_dir, fb);
                }
                for span in spans {
                    if let Some(sf) = &mut span.font {
                        resolve_path(base_dir, sf);
                    }
                }
            }
            Shape::Image { src, .. }
            | Shape::Svg { src, .. }
            | Shape::Lottie { src, .. }
            | Shape::Video { src, .. } => {
                resolve_path(base_dir, src);
            }
            Shape::Group { children, mask, .. } => {
                resolve_layers_recursive(base_dir, children);
                if let Some(m) = mask {
                    resolve_layers_recursive(base_dir, std::slice::from_mut(m.as_mut()));
                }
            }
            _ => {}
        }
    }
}

fn verify_layer_assets(layers: &[Layer]) -> Result<(), SceneError> {
    for layer in layers {
        match &layer.shape {
            Shape::Text { font, fallback_fonts, spans, .. } => {
                motix_text::FontFace::from_file(font)
                    .map_err(|e| SceneError::new(format!("layer '{}': {e}", layer.id)))?;
                for fb in fallback_fonts {
                    motix_text::FontFace::from_file(fb).map_err(|e| {
                        SceneError::new(format!("layer '{}' fallback_fonts: {e}", layer.id))
                    })?;
                }
                for (idx, span) in spans.iter().enumerate() {
                    if let Some(sf) = &span.font {
                        motix_text::FontFace::from_file(sf).map_err(|e| {
                            SceneError::new(format!("layer '{}' spans[{idx}].font: {e}", layer.id))
                        })?;
                    }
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
            Shape::Svg { src, .. } => {
                if !Path::new(src).is_file() {
                    return Err(SceneError::new(format!(
                        "layer '{}': SVG file '{}' not found",
                        layer.id, src
                    )));
                }
            }
            Shape::Lottie { src, .. } => {
                if !Path::new(src).is_file() {
                    return Err(SceneError::new(format!(
                        "layer '{}': Lottie file '{}' not found",
                        layer.id, src
                    )));
                }
            }
            Shape::Video { src, .. } => {
                if !Path::new(src).is_file() {
                    return Err(SceneError::new(format!(
                        "layer '{}': video file '{}' not found",
                        layer.id, src
                    )));
                }
            }
            Shape::Group { children, mask, .. } => {
                verify_layer_assets(children)?;
                if let Some(m) = mask {
                    verify_layer_assets(std::slice::from_ref(m.as_ref()))?;
                }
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

fn validate_gradient_keys(layer_id: &str, fill: &Value) -> Result<(), SceneError> {
    const LINEAR_KEYS: [&str; 4] = ["type", "start", "end", "stops"];
    const RADIAL_KEYS: [&str; 4] = ["type", "center", "radius", "stops"];
    let Some(obj) = fill.as_object() else {
        return Ok(());
    };
    let allowed: &[&str] = match obj.get("type").and_then(Value::as_str) {
        Some("linear") => &LINEAR_KEYS,
        Some("radial") => &RADIAL_KEYS,
        _ => &[],
    };
    if !allowed.is_empty() {
        for key in obj.keys() {
            if !allowed.contains(&key.as_str()) {
                return Err(SceneError::new(format!(
                    "unknown field '{key}' in gradient fill of layer '{layer_id}'. \
                     Valid fields: {}",
                    allowed.join(", ")
                )));
            }
        }
    }
    Ok(())
}

fn validate_clip_keys(layer_id: &str, clip: &Value) -> Result<(), SceneError> {
    const CLIP_RECT_KEYS: [&str; 5] = ["type", "width", "height", "radius", "position"];
    const CLIP_CIRCLE_KEYS: [&str; 3] = ["type", "radius", "position"];
    const CLIP_PATH_KEYS: [&str; 3] = ["type", "d", "position"];
    let Some(obj) = clip.as_object() else {
        return Ok(());
    };
    let allowed: &[&str] = match obj.get("type").and_then(Value::as_str) {
        Some("rect") => &CLIP_RECT_KEYS,
        Some("circle") => &CLIP_CIRCLE_KEYS,
        Some("path") => &CLIP_PATH_KEYS,
        _ => &[],
    };
    if !allowed.is_empty() {
        for key in obj.keys() {
            if !allowed.contains(&key.as_str()) {
                return Err(SceneError::new(format!(
                    "unknown field '{key}' in clip shape of layer '{layer_id}'. \
                     Valid fields: {}",
                    allowed.join(", ")
                )));
            }
        }
    }
    Ok(())
}

fn validate_layer_list_keys(layers: &[Value]) -> Result<(), SceneError> {
    const RECT_KEYS: [&str; 8] = [
        "type",
        "width",
        "height",
        "radius",
        "fill",
        "stroke",
        "trim_start",
        "trim_end",
    ];
    const CIRCLE_KEYS: [&str; 6] = ["type", "radius", "fill", "stroke", "trim_start", "trim_end"];
    const PATH_KEYS: [&str; 6] = ["type", "d", "fill", "stroke", "trim_start", "trim_end"];
    const TEXT_KEYS: [&str; 16] = [
        "type",
        "content",
        "spans",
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
        "reveal",
        "reveal_mode",
        "background",
    ];
    const PARTICLE_KEYS: [&str; 16] = [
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
        "turbulence",
        "turbulence_freq",
    ];
    const IMAGE_KEYS: [&str; 5] = ["type", "src", "width", "height", "radius"];
    const SVG_KEYS: [&str; 4] = ["type", "src", "width", "height"];
    const LOTTIE_KEYS: [&str; 7] = [
        "type",
        "src",
        "width",
        "height",
        "speed",
        "loop_playback",
        "time_offset",
    ];
    const VIDEO_KEYS: [&str; 8] = [
        "type",
        "src",
        "width",
        "height",
        "radius",
        "trim_start",
        "speed",
        "loop_playback",
    ];
    const GROUP_KEYS: [&str; 5] = ["type", "children", "layout", "clip", "mask"];
    const KEYFRAME_KEYS: [&str; 3] = ["t", "v", "easing"];
    const BLUR_KEYS: [&str; 2] = ["type", "radius"];
    const GLOW_KEYS: [&str; 5] = ["type", "radius", "intensity", "color", "color_outer"];
    const SHADOW_KEYS: [&str; 4] = ["type", "radius", "offset", "color"];
    const MOTION_BLUR_KEYS: [&str; 3] = ["type", "angle", "distance"];

    for layer in layers {
        let layer_id = layer.get("id").and_then(Value::as_str).unwrap_or("?");
        if let Some(shape) = layer.get("shape") {
            let kind = shape.get("type").and_then(Value::as_str);
            let allowed: &[&str] = match kind {
                Some("rect") => &RECT_KEYS,
                Some("circle") => &CIRCLE_KEYS,
                Some("path") => &PATH_KEYS,
                Some("text") => &TEXT_KEYS,
                Some("particle") => &PARTICLE_KEYS,
                Some("image") => &IMAGE_KEYS,
                Some("svg") => &SVG_KEYS,
                Some("lottie") => &LOTTIE_KEYS,
                Some("video") => &VIDEO_KEYS,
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
            if let Some(fill) = shape.get("fill") {
                validate_gradient_keys(layer_id, fill)?;
            }
            if kind == Some("text") {
                if let Some(spans) = shape.get("spans").and_then(Value::as_array) {
                    for span in spans {
                        if let Some(fill) = span.get("fill") {
                            validate_gradient_keys(layer_id, fill)?;
                        }
                    }
                }
                if let Some(bg) = shape.get("background") {
                    if let Some(fill) = bg.get("fill") {
                        validate_gradient_keys(layer_id, fill)?;
                    }
                }
            }
            if kind == Some("group") {
                if let Some(children) = shape.get("children").and_then(Value::as_array) {
                    validate_layer_list_keys(children)?;
                }
                if let Some(clip) = shape.get("clip") {
                    validate_clip_keys(layer_id, clip)?;
                }
                if let Some(mask) = shape.get("mask") {
                    if mask.is_object() {
                        validate_layer_list_keys(std::slice::from_ref(mask))?;
                    }
                }
            }
        }
        if let Some(effects) = layer.get("effects").and_then(Value::as_array) {
            for effect in effects {
                let allowed: &[&str] = match effect.get("type").and_then(Value::as_str) {
                    Some("blur") => &BLUR_KEYS,
                    Some("glow") => &GLOW_KEYS,
                    Some("drop_shadow") => &SHADOW_KEYS,
                    Some("motion_blur") => &MOTION_BLUR_KEYS,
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
        for prop in ["position", "anchor", "pivot", "rotation", "scale", "opacity"] {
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
    audio_count: usize,
}

fn validate_easing_ctx(
    owner: &str,
    prop: &str,
    idx: usize,
    easing: Easing,
) -> Result<(), SceneError> {
    match easing {
        Easing::CubicBezier { x1, y1, x2, y2 } => {
            if !x1.is_finite() || !y1.is_finite() || !x2.is_finite() || !y2.is_finite() {
                return Err(SceneError::new(format!(
                    "{owner}: keyframe #{idx} {prop} cubic_bezier control points must be finite"
                )));
            }
            if !(0.0..=1.0).contains(&x1) || !(0.0..=1.0).contains(&x2) {
                return Err(SceneError::new(format!(
                    "{owner}: keyframe #{idx} {prop} cubic_bezier x1 ({x1}) and x2 ({x2}) must be in 0.0..=1.0"
                )));
            }
        }
        Easing::Spring { stiffness, damping } => {
            if !stiffness.is_finite() || stiffness <= 0.0 {
                return Err(SceneError::new(format!(
                    "{owner}: keyframe #{idx} {prop} spring stiffness must be > 0, got {stiffness}"
                )));
            }
            if !damping.is_finite() || damping < 0.0 {
                return Err(SceneError::new(format!(
                    "{owner}: keyframe #{idx} {prop} spring damping must be >= 0, got {damping}"
                )));
            }
        }
        _ => {}
    }
    Ok(())
}

fn validate_camera(cam: &scene_core::Camera2D) -> Result<(), SceneError> {
    cam.position
        .validate()
        .map_err(|e| SceneError::new(format!("scene.camera: keyframe #{} position is not sorted by `t`", e.index)))?;
    match &cam.position {
        Track::Const(v) => {
            if !v[0].is_finite() || !v[1].is_finite() {
                return Err(SceneError::new(
                    "scene.camera.position must be two finite numbers [x, y]",
                ));
            }
        }
        Track::Keyframes(kf) => {
            for (idx, item) in kf.iter().enumerate() {
                if !item.v[0].is_finite() || !item.v[1].is_finite() {
                    return Err(SceneError::new(format!(
                        "scene.camera.position keyframe #{idx} must be two finite numbers [x, y]"
                    )));
                }
                validate_easing_ctx("scene.camera", "position", idx, item.easing)?;
            }
        }
    }

    cam.zoom
        .validate()
        .map_err(|e| SceneError::new(format!("scene.camera: keyframe #{} zoom is not sorted by `t`", e.index)))?;
    match &cam.zoom {
        Track::Const(z) => {
            if !z.is_finite() || *z <= 0.0 {
                return Err(SceneError::new(format!(
                    "scene.camera.zoom must be > 0, got {z}"
                )));
            }
        }
        Track::Keyframes(kf) => {
            for (idx, item) in kf.iter().enumerate() {
                if !item.v.is_finite() || item.v <= 0.0 {
                    return Err(SceneError::new(format!(
                        "scene.camera.zoom keyframe #{idx} must be > 0, got {}",
                        item.v
                    )));
                }
                validate_easing_ctx("scene.camera", "zoom", idx, item.easing)?;
            }
        }
    }

    cam.rotation
        .validate()
        .map_err(|e| SceneError::new(format!("scene.camera: keyframe #{} rotation is not sorted by `t`", e.index)))?;
    match &cam.rotation {
        Track::Const(r) => {
            if !r.is_finite() {
                return Err(SceneError::new("scene.camera.rotation must be a finite number"));
            }
        }
        Track::Keyframes(kf) => {
            for (idx, item) in kf.iter().enumerate() {
                if !item.v.is_finite() {
                    return Err(SceneError::new(format!(
                        "scene.camera.rotation keyframe #{idx} must be a finite number"
                    )));
                }
                validate_easing_ctx("scene.camera", "rotation", idx, item.easing)?;
            }
        }
    }
    Ok(())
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

    if let Some(cam) = &scene.camera {
        validate_camera(cam)?;
    }

    let mut ctx = ValidationContext {
        seen_ids: HashSet::new(),
        total_layers: 0,
        effect_layer_count: 0,
        audio_count: scene.audio.len(),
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
        validate_layer(layer, ctx.audio_count)?;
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
            Shape::Rect {
                width,
                height,
                radius,
                fill,
                stroke,
                trim_start,
                trim_end,
            } => {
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
                validate_fill_and_stroke(layer, fill.as_ref(), stroke.as_ref())?;
                validate_trim(layer, trim_start, trim_end)?;
            }
            Shape::Circle { radius, fill, stroke, trim_start, trim_end } => {
                if !radius.is_finite() || *radius <= 0.0 {
                    return Err(SceneError::new(format!(
                        "layer '{}': circle radius must be a finite number > 0",
                        layer.id
                    )));
                }
                validate_fill_and_stroke(layer, fill.as_ref(), stroke.as_ref())?;
                validate_trim(layer, trim_start, trim_end)?;
            }
            Shape::Path { d, fill, stroke, trim_start, trim_end } => {
                validate_svg_path(layer, "d", d)?;
                validate_fill_and_stroke(layer, fill.as_ref(), stroke.as_ref())?;
                validate_trim(layer, trim_start, trim_end)?;
            }
            Shape::Text {
                content,
                spans,
                size,
                fill,
                max_width,
                letter_spacing,
                line_height,
                font_weight,
                reveal,
                background,
                ..
            } => {
                if spans.is_empty() {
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
                } else {
                    if !content.is_empty() {
                        return Err(SceneError::new(format!(
                            "layer '{}': specify either `content` or `spans`, not both",
                            layer.id
                        )));
                    }
                    let total_bytes: usize = spans.iter().map(|s| s.text.len()).sum();
                    if total_bytes > MAX_TEXT_BYTES {
                        return Err(SceneError::new(format!(
                            "layer '{}': combined spans text is too long ({total_bytes} bytes, maximum {MAX_TEXT_BYTES} bytes)",
                            layer.id
                        )));
                    }
                    let has_visible = spans.iter().any(|s| !s.text.trim().is_empty());
                    if !has_visible {
                        return Err(SceneError::new(format!(
                            "layer '{}': text spans must contain at least one non-whitespace character",
                            layer.id
                        )));
                    }
                    for (idx, span) in spans.iter().enumerate() {
                        if let Some(sz) = span.size {
                            if !sz.is_finite() || sz <= 0.0 || sz > MAX_FONT_SIZE {
                                return Err(SceneError::new(format!(
                                    "layer '{}': spans[{idx}].size must satisfy 0 < size <= {MAX_FONT_SIZE}, got {sz}",
                                    layer.id
                                )));
                            }
                        }
                        if let Some(w) = span.font_weight {
                            if !w.is_finite() || !(1.0..=1000.0).contains(&w) {
                                return Err(SceneError::new(format!(
                                    "layer '{}': spans[{idx}].font_weight must be in 1..=1000, got {w}",
                                    layer.id
                                )));
                            }
                        }
                        if let Some(ls) = span.letter_spacing {
                            if !ls.is_finite() {
                                return Err(SceneError::new(format!(
                                    "layer '{}': spans[{idx}].letter_spacing must be finite",
                                    layer.id
                                )));
                            }
                        }
                        if let Some(f) = &span.fill {
                            validate_fill(layer, &format!("spans[{idx}].fill"), f)?;
                        }
                    }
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
                validate_fill(layer, "fill", fill)?;
                validate_trim_track(layer, "reveal", reveal)?;
                if let Some(bg) = background {
                    validate_fill(layer, "background.fill", &bg.fill)?;
                    let [px, py] = bg.padding.to_xy();
                    if !px.is_finite() || !py.is_finite() || px < 0.0 || py < 0.0 {
                        return Err(SceneError::new(format!(
                            "layer '{}': background.padding must be finite and >= 0",
                            layer.id
                        )));
                    }
                    if !bg.radius.is_finite() || bg.radius < 0.0 {
                        return Err(SceneError::new(format!(
                            "layer '{}': background.radius must be >= 0, got {}",
                            layer.id, bg.radius
                        )));
                    }
                    if let Some(s) = &bg.stroke {
                        validate_stroke(layer, s)?;
                    }
                }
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
                turbulence,
                turbulence_freq,
                ..
            } => {
                validate_particle_params(
                    layer, rate, life, speed_min, speed_max, angle, spread, size_start, size_end,
                    gravity, softness, turbulence, turbulence_freq,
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
            Shape::Svg { src, width, height } => {
                if src.trim().is_empty() {
                    return Err(SceneError::new(format!(
                        "layer '{}': svg src must not be empty",
                        layer.id
                    )));
                }
                if let Some(w) = width {
                    if !w.is_finite() || *w <= 0.0 {
                        return Err(SceneError::new(format!(
                            "layer '{}': svg width must be > 0",
                            layer.id
                        )));
                    }
                }
                if let Some(h) = height {
                    if !h.is_finite() || *h <= 0.0 {
                        return Err(SceneError::new(format!(
                            "layer '{}': svg height must be > 0",
                            layer.id
                        )));
                    }
                }
            }
            Shape::Lottie { src, width, height, speed, time_offset, .. } => {
                if src.trim().is_empty() {
                    return Err(SceneError::new(format!(
                        "layer '{}': lottie src must not be empty",
                        layer.id
                    )));
                }
                if let Some(w) = width {
                    if !w.is_finite() || *w <= 0.0 {
                        return Err(SceneError::new(format!(
                            "layer '{}': lottie width must be > 0",
                            layer.id
                        )));
                    }
                }
                if let Some(h) = height {
                    if !h.is_finite() || *h <= 0.0 {
                        return Err(SceneError::new(format!(
                            "layer '{}': lottie height must be > 0",
                            layer.id
                        )));
                    }
                }
                if !speed.is_finite() || *speed <= 0.0 {
                    return Err(SceneError::new(format!(
                        "layer '{}': lottie speed must be > 0, got {speed}",
                        layer.id
                    )));
                }
                if !time_offset.is_finite() || *time_offset < 0.0 {
                    return Err(SceneError::new(format!(
                        "layer '{}': lottie time_offset must be >= 0, got {time_offset}",
                        layer.id
                    )));
                }
            }
            Shape::Video { src, width, height, radius, trim_start, speed, .. } => {
                if src.trim().is_empty() {
                    return Err(SceneError::new(format!(
                        "layer '{}': video src must not be empty",
                        layer.id
                    )));
                }
                if let Some(w) = width {
                    if !w.is_finite() || *w <= 0.0 {
                        return Err(SceneError::new(format!(
                            "layer '{}': video width must be > 0",
                            layer.id
                        )));
                    }
                }
                if let Some(h) = height {
                    if !h.is_finite() || *h <= 0.0 {
                        return Err(SceneError::new(format!(
                            "layer '{}': video height must be > 0",
                            layer.id
                        )));
                    }
                }
                if !radius.is_finite() || *radius < 0.0 {
                    return Err(SceneError::new(format!(
                        "layer '{}': video radius must be >= 0",
                        layer.id
                    )));
                }
                if !trim_start.is_finite() || *trim_start < 0.0 {
                    return Err(SceneError::new(format!(
                        "layer '{}': video trim_start must be >= 0",
                        layer.id
                    )));
                }
                if !speed.is_finite() || *speed <= 0.0 {
                    return Err(SceneError::new(format!(
                        "layer '{}': video speed must be > 0, got {speed}",
                        layer.id
                    )));
                }
            }
            Shape::Group { children, layout, clip, mask } => {
                if let Some(gl) = layout {
                    if !gl.gap.is_finite() || gl.gap < 0.0 {
                        return Err(SceneError::new(format!(
                            "layer '{}': group layout.gap must be finite and >= 0, got {}",
                            layer.id, gl.gap
                        )));
                    }
                    let [px, py] = gl.padding.to_xy();
                    if !px.is_finite() || !py.is_finite() || px < 0.0 || py < 0.0 {
                        return Err(SceneError::new(format!(
                            "layer '{}': group layout.padding must be finite and >= 0",
                            layer.id
                        )));
                    }
                }
                if let Some(c) = clip {
                    validate_clip(layer, c)?;
                }
                validate_layer_list(children, depth + 1, ctx)?;
                if let Some(m) = mask {
                    validate_layer_list(std::slice::from_ref(m.as_ref()), depth + 1, ctx)?;
                }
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

/// Validates per-layer effects: at most 4 effects, at most one per kind, with bounded parameters.
fn validate_effects(layer: &Layer) -> Result<(), SceneError> {
    if layer.effects.len() > 4 {
        return Err(SceneError::new(format!(
            "layer '{}': at most 4 effects per layer (blur, glow, drop_shadow, motion_blur), got {}",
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
            Effect::Glow { radius, intensity, color, color_outer } => {
                validate_effect_track_range(layer, radius, "glow radius", MAX_EFFECT_RADIUS)?;
                validate_effect_track_range(layer, intensity, "glow intensity", 5.0)?;
                validate_color_track(layer, "glow.color", color)?;
                if let Some(co) = color_outer {
                    validate_color_track(layer, "glow.color_outer", co)?;
                }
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
                validate_color_track(layer, "drop_shadow.color", color)?;
                "drop_shadow"
            }
            Effect::MotionBlur { angle, distance } => {
                validate_track_f32(layer, "motion_blur angle", angle)?;
                validate_effect_track_range(layer, distance, "motion_blur distance", 64.0)?;
                "motion_blur"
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
    turbulence: &f32,
    turbulence_freq: &f32,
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
    check_finite("turbulence", *turbulence, &|v| v >= 0.0, "turbulence must be >= 0 pixels")?;
    check_finite("turbulence_freq", *turbulence_freq, &|v| v > 0.0, "turbulence_freq must be > 0 Hz")?;
    Ok(())
}

fn validate_color(layer: &Layer, field: &str, color: &str) -> Result<(), SceneError> {
    parse_color_hex(color).map_err(|reason| {
        SceneError::new(format!("layer '{}': invalid {field}: {reason}", layer.id))
    })?;
    Ok(())
}

fn validate_color_track(layer: &Layer, field: &str, track: &ColorTrack) -> Result<(), SceneError> {
    track.validate().map_err(|e| {
        SceneError::new(format!(
            "layer '{}': keyframe #{} {field} is not sorted by `t`",
            layer.id, e.index
        ))
    })?;
    match track {
        Track::Const(c) => validate_color(layer, field, c)?,
        Track::Keyframes(kf) => {
            if kf.is_empty() {
                return Err(SceneError::new(format!(
                    "layer '{}': {field} keyframes must not be empty",
                    layer.id
                )));
            }
            for (idx, item) in kf.iter().enumerate() {
                validate_color(layer, &format!("{field} keyframe #{idx}"), &item.v)?;
                validate_easing(layer, field, idx, item.easing)?;
            }
        }
    }
    Ok(())
}

fn validate_fill(layer: &Layer, field: &str, fill: &Fill) -> Result<(), SceneError> {
    match fill {
        Fill::Solid(track) => validate_color_track(layer, field, track),
        Fill::Gradient(spec) => {
            let stops = match spec {
                GradientSpec::Linear { start, end, stops } => {
                    if !start[0].is_finite()
                        || !start[1].is_finite()
                        || !end[0].is_finite()
                        || !end[1].is_finite()
                    {
                        return Err(SceneError::new(format!(
                            "layer '{}': linear gradient start and end must be finite [x, y] points",
                            layer.id
                        )));
                    }
                    stops
                }
                GradientSpec::Radial { center, radius, stops } => {
                    if !center[0].is_finite() || !center[1].is_finite() {
                        return Err(SceneError::new(format!(
                            "layer '{}': radial gradient center must be finite [x, y]",
                            layer.id
                        )));
                    }
                    if !radius.is_finite() || *radius <= 0.0 {
                        return Err(SceneError::new(format!(
                            "layer '{}': radial gradient radius must be > 0, got {radius}",
                            layer.id
                        )));
                    }
                    stops
                }
            };
            if stops.len() < 2 {
                return Err(SceneError::new(format!(
                    "layer '{}': gradient fill must have at least 2 color stops, got {}",
                    layer.id,
                    stops.len()
                )));
            }
            for (idx, stop) in stops.iter().enumerate() {
                if !stop.offset.is_finite() || !(0.0..=1.0).contains(&stop.offset) {
                    return Err(SceneError::new(format!(
                        "layer '{}': gradient stop #{idx} offset must be in 0.0..=1.0, got {}",
                        layer.id, stop.offset
                    )));
                }
                validate_color_track(layer, &format!("fill.stops[{idx}].color"), &stop.color)?;
            }
            Ok(())
        }
    }
}

fn validate_stroke(layer: &Layer, stroke: &StrokeStyle) -> Result<(), SceneError> {
    validate_color_track(layer, "stroke.color", &stroke.color)?;
    validate_track_f32(layer, "stroke.width", &stroke.width)?;
    match &stroke.width {
        Track::Const(w) => {
            if !w.is_finite() || *w <= 0.0 {
                return Err(SceneError::new(format!(
                    "layer '{}': stroke.width must be > 0, got {w}",
                    layer.id
                )));
            }
        }
        Track::Keyframes(kf) => {
            for (idx, item) in kf.iter().enumerate() {
                if !item.v.is_finite() || item.v < 0.0 {
                    return Err(SceneError::new(format!(
                        "layer '{}': keyframe #{idx} stroke.width must be >= 0, got {}",
                        layer.id, item.v
                    )));
                }
            }
        }
    }
    if !stroke.dash.is_empty() {
        let mut sum = 0.0f32;
        for (idx, d) in stroke.dash.iter().enumerate() {
            if !d.is_finite() || *d < 0.0 {
                return Err(SceneError::new(format!(
                    "layer '{}': stroke.dash[{idx}] must be a finite number >= 0, got {d}",
                    layer.id
                )));
            }
            sum += *d;
        }
        if sum <= 0.0 {
            return Err(SceneError::new(format!(
                "layer '{}': stroke.dash values must have a positive sum",
                layer.id
            )));
        }
    }
    validate_track_f32(layer, "stroke.dash_offset", &stroke.dash_offset)?;
    Ok(())
}

fn validate_fill_and_stroke(
    layer: &Layer,
    fill: Option<&Fill>,
    stroke: Option<&StrokeStyle>,
) -> Result<(), SceneError> {
    if fill.is_none() && stroke.is_none() {
        return Err(SceneError::new(format!(
            "layer '{}': shape must specify at least `fill` or `stroke`",
            layer.id
        )));
    }
    if let Some(f) = fill {
        validate_fill(layer, "fill", f)?;
    }
    if let Some(s) = stroke {
        validate_stroke(layer, s)?;
    }
    Ok(())
}

fn validate_trim_track(layer: &Layer, name: &str, track: &Track<f32>) -> Result<(), SceneError> {
    validate_track_f32(layer, name, track)?;
    match track {
        Track::Const(v) => {
            if !(0.0..=1.0).contains(v) {
                return Err(SceneError::new(format!(
                    "layer '{}': {name} must be in 0.0..=1.0, got {v}",
                    layer.id
                )));
            }
        }
        Track::Keyframes(kf) => {
            for (idx, item) in kf.iter().enumerate() {
                if !(0.0..=1.0).contains(&item.v) {
                    return Err(SceneError::new(format!(
                        "layer '{}': keyframe #{idx} {name} must be in 0.0..=1.0, got {}",
                        layer.id, item.v
                    )));
                }
            }
        }
    }
    Ok(())
}

fn validate_trim(
    layer: &Layer,
    trim_start: &Track<f32>,
    trim_end: &Track<f32>,
) -> Result<(), SceneError> {
    validate_trim_track(layer, "trim_start", trim_start)?;
    validate_trim_track(layer, "trim_end", trim_end)?;
    Ok(())
}

fn validate_svg_path(layer: &Layer, field: &str, d: &str) -> Result<(), SceneError> {
    if d.trim().is_empty() {
        return Err(SceneError::new(format!(
            "layer '{}': path {field} must not be empty",
            layer.id
        )));
    }
    BezPath::from_svg(d).map_err(|e| {
        SceneError::new(format!(
            "layer '{}': invalid SVG path `{field}`: {e}",
            layer.id
        ))
    })?;
    Ok(())
}

fn validate_clip(layer: &Layer, clip: &ClipShape) -> Result<(), SceneError> {
    match clip {
        ClipShape::Rect { width, height, radius, position } => {
            if !width.is_finite() || !height.is_finite() || *width <= 0.0 || *height <= 0.0 {
                return Err(SceneError::new(format!(
                    "layer '{}': clip rect width and height must be finite numbers > 0",
                    layer.id
                )));
            }
            if !radius.is_finite() || *radius < 0.0 {
                return Err(SceneError::new(format!(
                    "layer '{}': clip rect radius must be >= 0, got {radius}",
                    layer.id
                )));
            }
            validate_track_vec2(layer, "clip.position", position)?;
        }
        ClipShape::Circle { radius, position } => {
            if !radius.is_finite() || *radius <= 0.0 {
                return Err(SceneError::new(format!(
                    "layer '{}': clip circle radius must be > 0, got {radius}",
                    layer.id
                )));
            }
            validate_track_vec2(layer, "clip.position", position)?;
        }
        ClipShape::Path { d, position } => {
            validate_svg_path(layer, "clip.d", d)?;
            validate_track_vec2(layer, "clip.position", position)?;
        }
    }
    Ok(())
}

fn validate_track_scale(
    layer: &Layer,
    prop: &str,
    track: &Track<ScaleValue>,
) -> Result<(), SceneError> {
    track.validate().map_err(|e| {
        SceneError::new(format!(
            "layer '{}': keyframe #{} {prop} is not sorted by `t`",
            layer.id, e.index
        ))
    })?;
    match track {
        Track::Const(v) => {
            let [sx, sy] = v.to_vec2();
            if !sx.is_finite() || !sy.is_finite() {
                return Err(SceneError::new(format!(
                    "layer '{}': constant {prop} must be finite",
                    layer.id
                )));
            }
        }
        Track::Keyframes(kf) => {
            for (idx, item) in kf.iter().enumerate() {
                let [sx, sy] = item.v.to_vec2();
                if !sx.is_finite() || !sy.is_finite() {
                    return Err(SceneError::new(format!(
                        "layer '{}': keyframe #{idx} {prop} value must be finite",
                        layer.id
                    )));
                }
                validate_easing(layer, prop, idx, item.easing)?;
            }
        }
    }
    Ok(())
}

fn validate_easing(
    layer: &Layer,
    prop: &str,
    idx: usize,
    easing: Easing,
) -> Result<(), SceneError> {
    validate_easing_ctx(&format!("layer '{}'", layer.id), prop, idx, easing)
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

fn validate_transition(
    layer: &Layer,
    field: &str,
    tr: &scene_core::Transition,
) -> Result<(), SceneError> {
    if !tr.duration.is_finite() || tr.duration <= 0.0 {
        return Err(SceneError::new(format!(
            "layer '{}': {field}.duration must be > 0 seconds, got {}",
            layer.id, tr.duration
        )));
    }
    validate_easing(layer, field, 0, tr.easing)?;
    if let Some(d) = tr.distance {
        if !d.is_finite() || d < 0.0 {
            return Err(SceneError::new(format!(
                "layer '{}': {field}.distance must be >= 0 pixels, got {d}",
                layer.id
            )));
        }
    }
    Ok(())
}

fn validate_layer(layer: &Layer, audio_count: usize) -> Result<(), SceneError> {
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
    if let Some(tr) = &layer.transition_in {
        validate_transition(layer, "transition_in", tr)?;
    }
    if let Some(tr) = &layer.transition_out {
        validate_transition(layer, "transition_out", tr)?;
    }
    for (idx, b) in layer.audio_reactive.iter().enumerate() {
        if let Some(ti) = b.track {
            if ti >= audio_count {
                return Err(SceneError::new(format!(
                    "layer '{}': audio_reactive[{idx}].track ({ti}) is out of range (scene has {audio_count} audio track(s))",
                    layer.id
                )));
            }
        }
        if !b.gain.is_finite() || !b.offset.is_finite() {
            return Err(SceneError::new(format!(
                "layer '{}': audio_reactive[{idx}] gain and offset must be finite",
                layer.id
            )));
        }
        if !b.smoothing.is_finite() || b.smoothing <= 0.0 {
            return Err(SceneError::new(format!(
                "layer '{}': audio_reactive[{idx}].smoothing must be > 0 seconds, got {}",
                layer.id, b.smoothing
            )));
        }
        if b.mode == scene_core::AudioReactiveMode::Band
            && (!b.min_hz.is_finite()
                || !b.max_hz.is_finite()
                || b.min_hz <= 0.0
                || b.max_hz <= b.min_hz)
        {
            return Err(SceneError::new(format!(
                "layer '{}': audio_reactive[{idx}] band requires 0 < min_hz ({}) < max_hz ({})",
                layer.id, b.min_hz, b.max_hz
            )));
        }
        if let (Some(mn), Some(mx)) = (b.min, b.max) {
            if !mn.is_finite() || !mx.is_finite() || mn > mx {
                return Err(SceneError::new(format!(
                    "layer '{}': audio_reactive[{idx}] min ({mn}) must be <= max ({mx})",
                    layer.id
                )));
            }
        }
    }
    validate_track_vec2(layer, "position", &layer.position)?;
    validate_track_vec2(layer, "anchor", &layer.anchor)?;
    validate_track_f32(layer, "rotation", &layer.rotation)?;
    validate_track_scale(layer, "scale", &layer.scale)?;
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
                && s.contains("StrokeStyle")
                && s.contains("GradientSpec")
                && s.contains("ClipShape")
                && s.contains("BlendMode")
                && s.contains("trim_start")
                && s.contains("TextSpan")
                && s.contains("RevealMode")
                && s.contains("TextBackground")
                && s.contains("GroupLayout")
        );
    }

    #[test]
    fn parses_phase_4b_rich_spans_reveal_and_text_background() {
        let json = r##"{
            "width": 640, "height": 360, "fps": 30, "duration": 2.0,
            "layers": [
                {
                    "id": "subtitle",
                    "position": [320, 280],
                    "shape": {
                        "type": "text",
                        "font": "a.ttf",
                        "size": 32,
                        "align": "center",
                        "max_width": 500,
                        "spans": [
                            { "text": "Motix " },
                            { "text": "Phase 4-B", "fill": "#38bdf8", "size": 40, "font": "b.ttf" },
                            { "text": " kinetic text", "font_weight": 700, "letter_spacing": 1.5 }
                        ],
                        "reveal": [{ "t": 0, "v": 0.0 }, { "t": 1.5, "v": 1.0 }],
                        "reveal_mode": "word",
                        "background": {
                            "fill": "#0f172acc",
                            "padding": [20, 12],
                            "radius": 16,
                            "stroke": { "color": "#38bdf8", "width": 2 }
                        }
                    }
                }
            ]
        }"##;
        let scene = parse_scene(json).unwrap();
        assert_eq!(scene.layers.len(), 1);
    }

    #[test]
    fn rejects_conflicting_content_and_spans_and_invalid_reveal_or_background() {
        let both = r##"{
            "width": 320, "height": 180, "fps": 30, "duration": 1.0,
            "layers": [ { "id": "t", "shape": {
                "type": "text", "font": "a.ttf", "size": 24,
                "content": "hi", "spans": [{ "text": "there" }]
            } } ]
        }"##;
        assert!(parse_scene(both).unwrap_err().message.contains("not both"));

        let bad_reveal = r##"{
            "width": 320, "height": 180, "fps": 30, "duration": 1.0,
            "layers": [ { "id": "t", "shape": {
                "type": "text", "font": "a.ttf", "size": 24, "content": "hi", "reveal": 1.5
            } } ]
        }"##;
        assert!(parse_scene(bad_reveal).unwrap_err().message.contains("reveal"));

        let bad_pad = r##"{
            "width": 320, "height": 180, "fps": 30, "duration": 1.0,
            "layers": [ { "id": "t", "shape": {
                "type": "text", "font": "a.ttf", "size": 24, "content": "hi",
                "background": { "fill": "#000000", "padding": -4 }
            } } ]
        }"##;
        assert!(parse_scene(bad_pad).unwrap_err().message.contains("padding"));
    }

    #[test]
    fn parses_phase_4a_strokes_paths_gradients_pivot_clip_mask_blend() {
        let json = r##"{
            "width": 640, "height": 360, "fps": 30, "duration": 2.0,
            "layers": [
                {
                    "id": "grad_rect",
                    "position": [160, 180],
                    "pivot": [-40, 0],
                    "scale": [1.5, 0.75],
                    "blend_mode": "screen",
                    "shape": {
                        "type": "rect",
                        "width": 120,
                        "height": 80,
                        "radius": 10,
                        "fill": {
                            "type": "linear",
                            "start": [-60, 0],
                            "end": [60, 0],
                            "stops": [
                                { "offset": 0.0, "color": "#ff0055" },
                                { "offset": 1.0, "color": [{ "t": 0, "v": "#00ccff" }, { "t": 2, "v": "#ffd166" }] }
                            ]
                        },
                        "stroke": {
                            "color": "#ffffff",
                            "width": 4,
                            "line_cap": "round",
                            "dash": [10, 6],
                            "dash_offset": [{ "t": 0, "v": 0 }, { "t": 2, "v": 32 }]
                        }
                    }
                },
                {
                    "id": "ring",
                    "position": [360, 180],
                    "shape": {
                        "type": "circle",
                        "radius": 50,
                        "stroke": { "color": "#00ffaa", "width": 8, "line_cap": "round" },
                        "trim_start": 0.0,
                        "trim_end": [{ "t": 0, "v": 0.1 }, { "t": 1.5, "v": 0.85 }]
                    }
                },
                {
                    "id": "arrow",
                    "position": [500, 180],
                    "shape": {
                        "type": "path",
                        "d": "M -40 20 Q 0 -40 40 20",
                        "stroke": { "color": "#ffd166", "width": 5, "line_cap": "square" },
                        "trim_end": 0.75
                    }
                },
                {
                    "id": "clipped_group",
                    "position": [320, 180],
                    "blend_mode": "overlay",
                    "shape": {
                        "type": "group",
                        "clip": { "type": "circle", "radius": 80, "position": [0, 0] },
                        "mask": {
                            "id": "soft_mask",
                            "shape": {
                                "type": "circle",
                                "radius": 80,
                                "fill": {
                                    "type": "radial",
                                    "center": [0, 0],
                                    "radius": 80,
                                    "stops": [
                                        { "offset": 0.0, "color": "#ffffff" },
                                        { "offset": 1.0, "color": "#000000" }
                                    ]
                                }
                            }
                        },
                        "children": [
                            { "id": "inner", "shape": { "type": "rect", "width": 200, "height": 200, "fill": "#4cc9f0" } }
                        ]
                    }
                }
            ]
        }"##;
        let scene = parse_scene(json).unwrap();
        assert_eq!(scene.layers.len(), 4);
    }

    #[test]
    fn rejects_invalid_svg_path_missing_fill_stroke_bad_gradient_and_trim() {
        let bad_svg = r##"{
            "width": 320, "height": 180, "fps": 30, "duration": 1.0,
            "layers": [ { "id": "p", "shape": { "type": "path", "d": "NOT_A_PATH", "stroke": { "color": "#fff" } } } ]
        }"##;
        assert!(parse_scene(bad_svg).unwrap_err().message.contains("invalid SVG path"));

        let no_paint = r##"{
            "width": 320, "height": 180, "fps": 30, "duration": 1.0,
            "layers": [ { "id": "r", "shape": { "type": "rect", "width": 40, "height": 40 } } ]
        }"##;
        assert!(parse_scene(no_paint).unwrap_err().message.contains("fill"));

        let one_stop = r##"{
            "width": 320, "height": 180, "fps": 30, "duration": 1.0,
            "layers": [ { "id": "g", "shape": {
                "type": "circle", "radius": 20,
                "fill": { "type": "radial", "radius": 20, "stops": [ { "offset": 0.0, "color": "#fff" } ] }
            } } ]
        }"##;
        assert!(parse_scene(one_stop).unwrap_err().message.contains("at least 2"));

        let bad_trim = r##"{
            "width": 320, "height": 180, "fps": 30, "duration": 1.0,
            "layers": [ { "id": "t", "shape": { "type": "circle", "radius": 20, "stroke": { "color": "#fff" }, "trim_end": 1.5 } } ]
        }"##;
        assert!(parse_scene(bad_trim).unwrap_err().message.contains("trim_end"));

        let bad_clip_key = r##"{
            "width": 320, "height": 180, "fps": 30, "duration": 1.0,
            "layers": [ { "id": "c", "shape": { "type": "group", "clip": { "type": "circle", "radius": 20, "bogus": 1 }, "children": [] } } ]
        }"##;
        assert!(parse_scene(bad_clip_key).unwrap_err().message.contains("'bogus'"));
    }

    #[test]
    fn parses_phase_4d_svg_lottie_video_and_transparent_background() {
        let json = r##"{
            "width": 640, "height": 360, "fps": 30, "duration": 2.0,
            "background": "transparent",
            "layers": [
                { "id": "logo", "shape": { "type": "svg", "src": "a.svg", "width": 120 } },
                { "id": "anim", "shape": { "type": "lottie", "src": "a.json", "speed": 1.5, "loop_playback": true, "time_offset": 0.2 } },
                { "id": "clip", "shape": { "type": "video", "src": "v.mp4", "width": 320, "height": 180, "radius": 8, "trim_start": 1.0, "speed": 1.0 } }
            ]
        }"##;
        let scene = parse_scene(json).unwrap();
        assert_eq!(scene.layers.len(), 3);

        let bad_speed = json.replace("\"speed\": 1.5", "\"speed\": 0");
        assert!(parse_scene(&bad_speed).unwrap_err().message.contains("speed"));
    }

    #[test]
    fn parses_phase_4e_camera_transitions_audio_reactive_and_v2_effects() {
        let json = r##"{
            "width": 640, "height": 360, "fps": 30, "duration": 3.0,
            "camera": {
                "position": [ { "t": 0.0, "v": [0, 0] }, { "t": 2.0, "v": [80, -20] } ],
                "zoom": [ { "t": 0.0, "v": 1.0 }, { "t": 2.0, "v": 1.3 } ],
                "rotation": 3.0
            },
            "audio": [
                { "src": "beat.wav", "start": 0.0, "volume": 1.0 }
            ],
            "layers": [
                {
                    "id": "hero",
                    "position": [320, 180],
                    "transition_in": { "kind": "wipe_right", "duration": 0.5, "easing": "ease_out" },
                    "transition_out": { "kind": "fade", "duration": 0.4 },
                    "audio_reactive": [
                        { "target": "scale", "mode": "bass", "track": 0, "gain": 0.4, "min": 0.8, "max": 1.8 }
                    ],
                    "effects": [
                        { "type": "glow", "radius": 14, "intensity": 1.0, "color": "#00f5d4", "color_outer": "#ff2e93" },
                        { "type": "motion_blur", "angle": 0, "distance": 16 }
                    ],
                    "shape": { "type": "rect", "width": 160, "height": 80, "fill": "#ffffff" }
                },
                {
                    "id": "hud",
                    "fixed": true,
                    "position": [60, 30],
                    "shape": { "type": "circle", "radius": 12, "fill": "#ffd166" }
                },
                {
                    "id": "swirl",
                    "position": [320, 180],
                    "shape": { "type": "particle", "rate": 40, "life": 1.0, "turbulence": 24.0, "turbulence_freq": 2.0 }
                }
            ]
        }"##;
        let scene = parse_scene(json).unwrap();
        assert!(scene.camera.is_some());
        assert_eq!(scene.layers.len(), 3);
        assert!(scene.layers[1].fixed);

        let bad_zoom = json.replace("\"v\": 1.3", "\"v\": 0.0");
        assert!(parse_scene(&bad_zoom).unwrap_err().message.contains("camera.zoom"));

        let bad_track = json.replace("\"track\": 0", "\"track\": 2");
        assert!(parse_scene(&bad_track).unwrap_err().message.contains("audio_reactive"));

        let bad_cam_bezier = json.replace(
            "\"v\": [80, -20]",
            "\"v\": [80, -20], \"easing\": { \"cubic_bezier\": { \"x1\": 1.5, \"y1\": 0.0, \"x2\": 0.5, \"y2\": 1.0 } }",
        );
        assert!(parse_scene(&bad_cam_bezier).unwrap_err().message.contains("scene.camera"));
    }
}
