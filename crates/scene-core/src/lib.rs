//! Deterministic scene graph and timeline primitives with no GPU dependencies.
//!
//! Rendering is modeled as a pure function `sample(scene, t)`. Types in this
//! crate double as the public JSON schema (`serde` + `JsonSchema`), while
//! `scene-json` provides parsing, semantic validation, and schema generation.

pub mod easing;
pub mod particle;
pub mod track;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use track::Track;

/// Maximum number of layers with active effects per scene/frame.
///
/// Shared by `scene-json` for upfront validation and `motix-render` for
/// dynamic uniform slot allocation.
pub const MAX_EFFECT_LAYERS: usize = 32;

/// Maximum nesting depth for [`Shape::Group`] to prevent excessive recursion.
pub const MAX_GROUP_DEPTH: usize = 16;

/// Output canvas configuration, timeline timing, visual layers, and optional audio tracks.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Scene {
    /// Canvas width in pixels.
    pub width: u32,
    /// Canvas height in pixels.
    pub height: u32,
    /// Frames per second (e.g. 30 or 60).
    pub fps: u32,
    /// Total duration in seconds.
    pub duration: f64,
    /// Background color in hex format (`#rgb`, `#rrggbb`, or `#rrggbbaa`).
    #[serde(default = "default_background")]
    pub background: String,
    /// Visual layers rendered in back-to-front z-order.
    #[serde(default)]
    pub layers: Vec<Layer>,
    /// Audio clips mixed at 48 kHz stereo and muxed as AAC during `motix render`.
    #[serde(default)]
    pub audio: Vec<AudioTrack>,
}

fn default_background() -> String {
    "#10141f".to_string()
}

/// An audio clip placed on the scene timeline for frame-exact 48 kHz stereo mixing.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AudioTrack {
    /// Audio file path (`.wav` decoded natively in pure Rust; other formats via `ffmpeg`).
    pub src: String,
    /// Playback start time on the video timeline in seconds (default: `0.0`).
    #[serde(default)]
    pub start: f64,
    /// Trim offset into the source audio file in seconds (default: `0.0`).
    #[serde(default)]
    pub trim_start: f64,
    /// Playback duration in seconds; `None` plays until EOF or end of scene.
    #[serde(default)]
    pub duration: Option<f64>,
    /// Linear volume gain (`0.0` = muted, `1.0` = unity, max `4.0`).
    #[serde(default = "default_volume")]
    pub volume: f32,
    /// Fade-in duration in seconds (default: `0.0`).
    #[serde(default)]
    pub fade_in: f64,
    /// Fade-out duration in seconds (default: `0.0`).
    #[serde(default)]
    pub fade_out: f64,
}

fn default_volume() -> f32 {
    1.0
}

/// A single visual layer.
///
/// `position` defines the layer center in canvas pixels (or parent-local
/// coordinates when nested inside [`Shape::Group`]).
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Layer {
    /// Unique identifier within the scene, used in error messages and diagnostics.
    pub id: String,
    /// Layer primitive or container: `rect`, `circle`, `text`, `particle`, `image`, or `group`.
    pub shape: Shape,
    /// Inclusive visibility start time in seconds; `None` means active from `t = 0`.
    #[serde(default)]
    pub start: Option<f64>,
    /// Exclusive visibility end time in seconds; `None` means active until scene end.
    #[serde(default)]
    pub end: Option<f64>,
    /// Center position `[x, y]` over time (default: `[0, 0]`).
    #[serde(default)]
    pub position: Track<[f32; 2]>,
    /// Rotation in degrees over time (default: `0`).
    #[serde(default)]
    pub rotation: Track<f32>,
    /// Uniform scale factor over time where `1.0` is original size (default: `1`).
    #[serde(default)]
    pub scale: Track<f32>,
    /// Opacity in `0.0..=1.0` over time (default: `1`).
    #[serde(default)]
    pub opacity: Track<f32>,
    /// Post-processing effects (`blur`, `glow`, `drop_shadow`) with animatable parameters.
    #[serde(default)]
    pub effects: Vec<Effect>,
}

/// Per-layer post-processing effect with constant or keyframe-animated parameters.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Effect {
    /// Two-pass separable Gaussian blur in a compute shader.
    Blur {
        /// Blur radius in pixels (`0 <= radius <= 40`; `0` disables blur at time `t`).
        radius: Track<f32>,
    },
    /// Additive bloom halo around the layer raster.
    Glow {
        /// Glow blur radius in pixels (`0 <= radius <= 40`).
        radius: Track<f32>,
        /// Glow intensity in `0.0..=5.0` (default: `0.8`).
        #[serde(default = "default_glow_intensity")]
        intensity: Track<f32>,
        /// Glow color in hex format (default: `#ffffff`).
        #[serde(default = "default_fill")]
        color: String,
    },
    /// Blurred and offset silhouette composited underneath the layer raster.
    DropShadow {
        /// Shadow blur radius in pixels (`0 <= radius <= 40`).
        radius: Track<f32>,
        /// Shadow offset `[x, y]` in pixels (positive `y` points downward).
        #[serde(default)]
        offset: Track<[f32; 2]>,
        /// Shadow color in hex format; hex alpha controls opacity (default: `#000000`).
        #[serde(default = "default_shadow_color")]
        color: String,
    },
}

fn default_glow_intensity() -> Track<f32> {
    Track::Const(0.8)
}

fn default_shadow_color() -> String {
    "#000000".to_string()
}

/// Horizontal text alignment relative to the layer anchor point.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TextAlign {
    /// Left edge sits at anchor `x` (default).
    #[default]
    Left,
    /// Lines are centered around anchor `x`.
    Center,
    /// Right edge sits at anchor `x`.
    Right,
}

/// Base text writing direction for BiDi/RTL layout.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TextDirection {
    /// Detect direction automatically from strong characters (default).
    #[default]
    Auto,
    /// Left-to-right (Latin, etc.).
    Ltr,
    /// Right-to-left (Arabic, Hebrew, etc.).
    Rtl,
}

fn default_line_height() -> f32 {
    1.0
}

/// Visual primitive or hierarchical container supported by the renderer.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Shape {
    /// Axis-aligned rectangle with optional rounded corners.
    Rect {
        width: f32,
        height: f32,
        #[serde(default)]
        radius: f32,
        fill: String,
    },
    /// Filled circle.
    Circle { radius: f32, fill: String },
    /// Vector text block shaped by Parley and rendered by Vello.
    Text {
        /// Text content (`\n` starts a new line); must not be blank.
        content: String,
        /// Path to a `.ttf`/`.otf` font file (relative paths resolve against the scene file).
        font: String,
        /// Font em size in pixels.
        size: f32,
        /// Fill color in hex format (default: `#ffffff`).
        #[serde(default = "default_fill")]
        fill: String,
        /// Horizontal alignment relative to anchor `x` (default: `left`).
        #[serde(default)]
        align: TextAlign,
        /// Maximum line width in pixels before wrapping; `0` disables wrapping.
        #[serde(default)]
        max_width: f32,
        /// Base writing direction: `auto` (default), `ltr`, or `rtl`.
        #[serde(default)]
        direction: TextDirection,
        /// Extra horizontal spacing between characters in pixels (default: `0`).
        #[serde(default)]
        letter_spacing: f32,
        /// Line-height multiplier relative to font metrics (default: `1.0`).
        #[serde(default = "default_line_height")]
        line_height: f32,
        /// Variable font weight axis (`wght`, `1..=1000`); optional.
        #[serde(default)]
        font_weight: Option<f32>,
        /// Fallback font file paths tried in order when glyphs are missing in `font`.
        #[serde(default)]
        fallback_fonts: Vec<String>,
    },
    /// Deterministic closed-form CPU particle emitter.
    Particle {
        #[serde(default = "default_particle_rate")]
        rate: f32,
        #[serde(default = "default_particle_life")]
        life: f32,
        #[serde(default = "default_particle_speed_min")]
        speed_min: f32,
        #[serde(default = "default_particle_speed_max")]
        speed_max: f32,
        #[serde(default = "default_particle_angle")]
        angle: f32,
        #[serde(default = "default_particle_spread")]
        spread: f32,
        #[serde(default = "default_particle_size_start")]
        size_start: f32,
        #[serde(default = "default_particle_size_end")]
        size_end: f32,
        #[serde(default = "default_particle_gravity")]
        gravity: [f32; 2],
        #[serde(default = "default_particle_color_start")]
        color_start: String,
        #[serde(default = "default_particle_color_end")]
        color_end: String,
        #[serde(default = "default_particle_softness")]
        softness: f32,
        #[serde(default = "default_particle_seed")]
        seed: u32,
    },
    /// PNG raster image (relative paths resolve against the scene file).
    Image {
        /// Path to the PNG file.
        src: String,
        /// Target width in pixels (defaults to native image width).
        #[serde(default)]
        width: Option<f32>,
        /// Target height in pixels (defaults to native image height).
        #[serde(default)]
        height: Option<f32>,
        /// Corner radius for rounded clipping in pixels (default: `0`).
        #[serde(default)]
        radius: f32,
    },
    /// Hierarchical group whose children inherit affine transform and opacity.
    Group {
        /// Child layers rendered in local back-to-front z-order.
        #[serde(default)]
        children: Vec<Layer>,
    },
}

fn default_particle_rate() -> f32 {
    60.0
}
fn default_particle_life() -> f32 {
    1.2
}
fn default_particle_speed_min() -> f32 {
    40.0
}
fn default_particle_speed_max() -> f32 {
    120.0
}
fn default_particle_angle() -> f32 {
    -90.0
}
fn default_particle_spread() -> f32 {
    30.0
}
fn default_particle_size_start() -> f32 {
    5.0
}
fn default_particle_size_end() -> f32 {
    2.0
}
fn default_particle_gravity() -> [f32; 2] {
    [0.0, 80.0]
}
fn default_particle_color_start() -> String {
    "#ffd166".to_string()
}
fn default_particle_color_end() -> String {
    "#ff5d5d".to_string()
}
fn default_particle_softness() -> f32 {
    0.5
}
fn default_particle_seed() -> u32 {
    1
}

fn default_fill() -> String {
    "#ffffff".to_string()
}

/// Normalized RGBA color with channels in `0.0..=1.0`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Color(pub [f32; 4]);

impl Color {
    pub fn to_array(self) -> [f32; 4] {
        self.0
    }
}

/// Parse a hex color string in `#rgb`, `#rrggbb`, or `#rrggbbaa` format.
pub fn parse_color_hex(s: &str) -> Result<Color, String> {
    let hex = s
        .strip_prefix('#')
        .ok_or_else(|| format!("color '{s}' must start with '#', e.g. '#0b1220'"))?;
    let (r, g, b, a) = match hex.len() {
        3 => {
            let mut v = [0u8; 3];
            for (i, c) in hex.chars().enumerate() {
                let d = c.to_digit(16).ok_or("invalid hexadecimal digit")? as u8;
                v[i] = d * 17;
            }
            (v[0], v[1], v[2], 255u8)
        }
        6 => {
            let b = decode_hex_bytes(hex)?;
            (b[0], b[1], b[2], 255)
        }
        8 => {
            let b = decode_hex_bytes(hex)?;
            (b[0], b[1], b[2], b[3])
        }
        n => {
            return Err(format!(
                "unsupported color length {n}; use #rgb, #rrggbb, or #rrggbbaa"
            ))
        }
    };
    Ok(Color([
        r as f32 / 255.0,
        g as f32 / 255.0,
        b as f32 / 255.0,
        a as f32 / 255.0,
    ]))
}

fn decode_hex_bytes(hex: &str) -> Result<Vec<u8>, String> {
    (0..hex.len())
        .step_by(2)
        .map(|i| {
            u8::from_str_radix(&hex[i..i + 2], 16)
                .map_err(|_| "invalid hexadecimal byte pair".to_string())
        })
        .collect()
}

/// Evaluated layer transform and opacity at a specific timestamp `t`.
#[derive(Debug, Clone, Copy)]
pub struct LayerState {
    /// Layer center in canvas pixels.
    pub position: [f32; 2],
    /// Rotation in radians.
    pub rotation: f32,
    /// Uniform scale factor.
    pub scale: f32,
    /// Clamped opacity in `0.0..=1.0`.
    pub opacity: f32,
}

impl Layer {
    /// Returns `true` if the layer is visible at time `t` within `[start, end)`.
    pub fn is_active_at(&self, t: f64) -> bool {
        if let Some(s) = self.start {
            if t < s {
                return false;
            }
        }
        if let Some(e) = self.end {
            if t >= e {
                return false;
            }
        }
        true
    }

    /// Evaluates the layer's transform and opacity at timestamp `t`.
    pub fn sample(&self, t: f64) -> LayerState {
        LayerState {
            position: self.position.sample(t, [0.0, 0.0]),
            rotation: self.rotation.sample(t, 0.0).to_radians(),
            scale: self.scale.sample(t, 1.0),
            opacity: self.opacity.sample(t, 1.0).clamp(0.0, 1.0),
        }
    }
}

impl Scene {
    /// Total number of frames to render (`floor(duration * fps).max(1)`).
    pub fn frame_count(&self) -> u32 {
        ((self.duration * self.fps as f64).floor() as u32).max(1)
    }

    /// Timestamp in seconds for the given zero-based frame index.
    pub fn time_of_frame(&self, frame: u32) -> f64 {
        frame as f64 / self.fps as f64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hex_colors() {
        let c = parse_color_hex("#2d7ab3").unwrap();
        assert!((c.0[0] - 45.0 / 255.0).abs() < 1e-6);
        assert!((c.0[3] - 1.0).abs() < 1e-6);
        let short = parse_color_hex("#abc").unwrap();
        assert!((short.0[2] - 0xCC as f32 / 255.0).abs() < 1e-6);
        assert!(parse_color_hex("0b1220").is_err());
    }

    #[test]
    fn computes_frame_count_deterministically() {
        let s = Scene {
            width: 1280,
            height: 720,
            fps: 30,
            duration: 2.0,
            background: default_background(),
            layers: vec![],
            audio: vec![],
        };
        assert_eq!(s.frame_count(), 60);
        assert!((s.time_of_frame(30) - 1.0).abs() < 1e-9);
    }

    #[test]
    fn layer_visibility_window_respects_start_and_end() {
        let l = Layer {
            id: "a".into(),
            shape: Shape::Circle { radius: 5.0, fill: "#ffffff".into() },
            start: Some(0.5),
            end: Some(1.5),
            position: Track::default(),
            rotation: Track::default(),
            scale: Track::default(),
            opacity: Track::default(),
            effects: vec![],
        };
        assert!(!l.is_active_at(0.49));
        assert!(l.is_active_at(0.5));
        assert!(l.is_active_at(1.0));
        assert!(!l.is_active_at(1.5));
    }
}
