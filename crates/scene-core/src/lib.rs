//! Deterministic scene graph and timeline primitives with no GPU dependencies.
//!
//! Rendering is modeled as a pure function `sample(scene, t)`. Types in this
//! crate double as the public JSON schema (`serde` + `JsonSchema`), while
//! `scene-json` provides parsing, semantic validation, and schema generation.

pub mod easing;
pub mod particle;
pub mod review;
pub mod track;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use track::{ColorTrack, ScaleValue, Track};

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
    /// Optional scene-level 2D camera (pan, zoom, rotate around canvas center).
    #[serde(default)]
    pub camera: Option<Camera2D>,
}

/// Scene-level 2D camera transform evaluated around the canvas center.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Camera2D {
    /// Camera pan offset `[x, y]` in pixels relative to canvas center (default: `[0, 0]`).
    #[serde(default)]
    pub position: Track<[f32; 2]>,
    /// Zoom factor (`> 0`; `1.0` = 100%, `2.0` = 2× zoom in; default: `1.0`).
    #[serde(default = "default_camera_zoom")]
    pub zoom: Track<f32>,
    /// Camera roll angle in degrees (default: `0.0`).
    #[serde(default)]
    pub rotation: Track<f32>,
}

fn default_camera_zoom() -> Track<f32> {
    Track::Const(1.0)
}

/// Layer property driven by audio amplitude or frequency-band energy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AudioReactiveTarget {
    Scale,
    ScaleX,
    ScaleY,
    Opacity,
    PositionX,
    PositionY,
    Rotation,
}

/// Audio feature extraction mode for [`AudioReactiveBinding`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AudioReactiveMode {
    /// Root-mean-square amplitude envelope in `0.0..=1.0` (default).
    #[default]
    Rms,
    /// Peak absolute amplitude in `0.0..=1.0`.
    Peak,
    /// Low-frequency FFT band energy (`20–250 Hz`).
    Bass,
    /// Mid-frequency FFT band energy (`250–2000 Hz`).
    Mid,
    /// High-frequency FFT band energy (`2000–12000 Hz`).
    Treble,
    /// Custom frequency range `[min_hz, max_hz]` via FFT.
    Band,
}

/// Deterministic audio-reactive modifier bound to a [`Layer`] property.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AudioReactiveBinding {
    /// Target layer property to modulate.
    pub target: AudioReactiveTarget,
    /// Feature extraction mode (`rms`, `peak`, `bass`, `mid`, `treble`, `band`).
    #[serde(default)]
    pub mode: AudioReactiveMode,
    /// Optional index into `scene.audio`; `None` analyzes the mixed master bus.
    #[serde(default)]
    pub track: Option<usize>,
    /// Lower frequency bound in Hz when `mode` is `band` (default: `20.0`).
    #[serde(default = "default_band_min_hz")]
    pub min_hz: f32,
    /// Upper frequency bound in Hz when `mode` is `band` (default: `250.0`).
    #[serde(default = "default_band_max_hz")]
    pub max_hz: f32,
    /// Multiplier applied to the extracted `[0.0..=1.0]` energy (default: `1.0`).
    #[serde(default = "default_audio_gain")]
    pub gain: f32,
    /// Additive offset applied after `gain` (default: `0.0`).
    #[serde(default)]
    pub offset: f32,
    /// Optional lower clamp on the resulting property value.
    #[serde(default)]
    pub min: Option<f32>,
    /// Optional upper clamp on the resulting property value.
    #[serde(default)]
    pub max: Option<f32>,
    /// Deterministic analysis window / smoothing duration in seconds (default: `0.05`).
    #[serde(default = "default_audio_smoothing")]
    pub smoothing: f64,
}

fn default_band_min_hz() -> f32 {
    20.0
}
fn default_band_max_hz() -> f32 {
    250.0
}
fn default_audio_gain() -> f32 {
    1.0
}
fn default_audio_smoothing() -> f64 {
    0.05
}

/// Preset transition effect applied automatically at a layer's `start` or `end`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TransitionKind {
    Fade,
    SlideLeft,
    SlideRight,
    SlideUp,
    SlideDown,
    ZoomIn,
    ZoomOut,
    WipeLeft,
    WipeRight,
    WipeUp,
    WipeDown,
}

/// Transition preset configuration for `transition_in` / `transition_out`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Transition {
    /// Transition preset kind.
    pub kind: TransitionKind,
    /// Transition duration in seconds (`> 0`).
    pub duration: f64,
    /// Easing curve (default: `ease_out`).
    #[serde(default = "default_transition_easing")]
    pub easing: easing::Easing,
    /// Optional slide distance in pixels for `slide_*` presets (default: `120.0`).
    #[serde(default)]
    pub distance: Option<f32>,
}

fn default_transition_easing() -> easing::Easing {
    easing::Easing::EaseOut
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

/// Layer blending mode composited via Vello's layer stack.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BlendMode {
    /// Standard alpha-over compositing (default).
    #[default]
    Normal,
    /// Multiplies source and backdrop colors (darkening).
    Multiply,
    /// Inverse-multiplies source and backdrop colors (lightening).
    Screen,
    /// Combines multiply and screen depending on backdrop luminance.
    Overlay,
    /// Additive blending (`Plus` compositing).
    Add,
}

/// Stroke endpoint cap style.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LineCap {
    /// Flat cap ending exactly at the endpoint.
    Butt,
    /// Semicircular cap extending by half the stroke width (default).
    #[default]
    Round,
    /// Square cap extending by half the stroke width.
    Square,
}

/// Stroke corner join style.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LineJoin {
    /// Sharp mitered corner.
    Miter,
    /// Rounded corner (default).
    #[default]
    Round,
    /// Beveled corner.
    Bevel,
}

/// Stroke outline configuration for vector shapes (`rect`, `circle`, `path`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StrokeStyle {
    /// Stroke color (static hex string or animated color keyframes).
    pub color: ColorTrack,
    /// Stroke width in pixels (`> 0`, constant or keyframed; default: `2.0`).
    #[serde(default = "default_stroke_width")]
    pub width: Track<f32>,
    /// Line endpoint cap style: `butt`, `round` (default), or `square`.
    #[serde(default)]
    pub line_cap: LineCap,
    /// Corner join style: `miter`, `round` (default), or `bevel`.
    #[serde(default)]
    pub line_join: LineJoin,
    /// Optional alternating dash/gap lengths in pixels (e.g. `[12, 6]`).
    #[serde(default)]
    pub dash: Vec<f32>,
    /// Dash pattern phase offset in pixels (constant or keyframed; default: `0`).
    #[serde(default)]
    pub dash_offset: Track<f32>,
}

fn default_stroke_width() -> Track<f32> {
    Track::Const(2.0)
}

fn default_trim_end() -> Track<f32> {
    Track::Const(1.0)
}

/// A single color stop along a linear or radial gradient.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GradientStop {
    /// Normalized stop position in `0.0..=1.0`.
    pub offset: f32,
    /// Stop color (static hex string or animated color keyframes).
    pub color: ColorTrack,
}

/// Linear or radial gradient fill in layer-local coordinates.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum GradientSpec {
    /// Linear gradient transitioning from `start` to `end` in layer-local pixels.
    Linear {
        /// Start point `[x, y]` in layer-local pixels.
        start: [f32; 2],
        /// End point `[x, y]` in layer-local pixels.
        end: [f32; 2],
        /// Color stops (at least 2, offsets in `0.0..=1.0`).
        stops: Vec<GradientStop>,
    },
    /// Radial gradient expanding outward from `center` to `radius` in layer-local pixels.
    Radial {
        /// Center point `[x, y]` in layer-local pixels (default: `[0, 0]`).
        #[serde(default)]
        center: [f32; 2],
        /// Outer radius in layer-local pixels (`> 0`).
        radius: f32,
        /// Color stops (at least 2, offsets in `0.0..=1.0`).
        stops: Vec<GradientStop>,
    },
}

/// Fill brush for shapes and text: either a solid color (static or animated) or a gradient.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema)]
#[serde(untagged)]
pub enum Fill {
    /// Solid color (static hex string or animated color keyframes).
    Solid(ColorTrack),
    /// Linear or radial color gradient.
    Gradient(GradientSpec),
}

/// Container auto-layout direction for [`Shape::Group`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LayoutDirection {
    /// Arrange children horizontally left-to-right.
    Row,
    /// Arrange children vertically top-to-bottom.
    Column,
}

/// Cross-axis alignment for children inside an auto-layout [`Shape::Group`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LayoutAlign {
    /// Align children to the start edge (top for `row`, left for `column`).
    Start,
    /// Center children along the cross axis (default).
    #[default]
    Center,
    /// Align children to the end edge (bottom for `row`, right for `column`).
    End,
}

/// Simple auto-layout container configuration for [`Shape::Group`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GroupLayout {
    /// Main axis direction: `row` or `column`.
    pub direction: LayoutDirection,
    /// Spacing between adjacent children in pixels (default: `0`).
    #[serde(default)]
    pub gap: f32,
    /// Inner container padding: uniform `p` or `[px, py]` (default: `0`).
    #[serde(default = "default_layout_padding")]
    pub padding: PaddingValue,
    /// Cross-axis alignment: `start`, `center` (default), or `end`.
    #[serde(default)]
    pub align: LayoutAlign,
}

fn default_layout_padding() -> PaddingValue {
    PaddingValue::Uniform(0.0)
}

/// Vector clipping geometry for [`Shape::Group`] in group-local coordinates.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClipShape {
    /// Rounded rectangle clip region centered at `position` (default `[0, 0]`).
    Rect {
        width: f32,
        height: f32,
        #[serde(default)]
        radius: f32,
        #[serde(default)]
        position: Track<[f32; 2]>,
    },
    /// Circle clip region centered at `position` (default `[0, 0]`).
    Circle {
        radius: f32,
        #[serde(default)]
        position: Track<[f32; 2]>,
    },
    /// SVG path `d` clip region offset by `position` (default `[0, 0]`).
    Path {
        d: String,
        #[serde(default)]
        position: Track<[f32; 2]>,
    },
}

/// A single visual layer.
///
/// `position` defines the layer anchor location in canvas pixels (or parent-local
/// coordinates when nested inside [`Shape::Group`]).
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Layer {
    /// Unique identifier within the scene, used in error messages and diagnostics.
    pub id: String,
    /// Layer primitive or container: `rect`, `circle`, `path`, `text`, `particle`, `image`, or `group`.
    pub shape: Shape,
    /// Inclusive visibility start time in seconds; `None` means active from `t = 0`.
    #[serde(default)]
    pub start: Option<f64>,
    /// Exclusive visibility end time in seconds; `None` means active until scene end.
    #[serde(default)]
    pub end: Option<f64>,
    /// Position `[x, y]` over time (default: `[0, 0]`).
    #[serde(default)]
    pub position: Track<[f32; 2]>,
    /// Local anchor/pivot point `[x, y]` in layer-local pixels around which rotation and scale occur (default: `[0, 0]`).
    #[serde(default, alias = "pivot")]
    pub anchor: Track<[f32; 2]>,
    /// Rotation in degrees over time (default: `0`).
    #[serde(default)]
    pub rotation: Track<f32>,
    /// Uniform (`s`) or non-uniform (`[sx, sy]`) scale factor over time (default: `1`).
    #[serde(default)]
    pub scale: Track<ScaleValue>,
    /// Opacity in `0.0..=1.0` over time (default: `1`).
    #[serde(default)]
    pub opacity: Track<f32>,
    /// Layer blending mode: `normal` (default), `multiply`, `screen`, `overlay`, or `add`.
    #[serde(default)]
    pub blend_mode: BlendMode,
    /// If `true`, layer stays pinned to screen space and ignores `scene.camera` (default: `false`).
    #[serde(default)]
    pub fixed: bool,
    /// Optional automatic entrance transition starting at `start` (or `0.0`).
    #[serde(default)]
    pub transition_in: Option<Transition>,
    /// Optional automatic exit transition ending at `end` (or `scene.duration`).
    #[serde(default)]
    pub transition_out: Option<Transition>,
    /// Optional audio-reactive bindings driven by `scene.audio` amplitude or FFT bands.
    #[serde(default)]
    pub audio_reactive: Vec<AudioReactiveBinding>,
    /// Post-processing effects (`blur`, `glow`, `drop_shadow`, `motion_blur`) with animatable parameters.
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
    /// Additive bloom halo around the layer raster (supports optional dual-color outer halo).
    Glow {
        /// Glow blur radius in pixels (`0 <= radius <= 40`).
        radius: Track<f32>,
        /// Glow intensity in `0.0..=5.0` (default: `0.8`).
        #[serde(default = "default_glow_intensity")]
        intensity: Track<f32>,
        /// Inner glow color in hex format or color keyframes (default: `#ffffff`).
        #[serde(default = "default_color_track")]
        color: ColorTrack,
        /// Optional outer halo color for dual-color bloom gradient.
        #[serde(default)]
        color_outer: Option<ColorTrack>,
    },
    /// Blurred and offset silhouette composited underneath the layer raster.
    DropShadow {
        /// Shadow blur radius in pixels (`0 <= radius <= 40`).
        radius: Track<f32>,
        /// Shadow offset `[x, y]` in pixels (positive `y` points downward).
        #[serde(default)]
        offset: Track<[f32; 2]>,
        /// Shadow color in hex format or color keyframes; hex alpha controls opacity (default: `#000000`).
        #[serde(default = "default_shadow_color")]
        color: ColorTrack,
    },
    /// Directional motion blur along `angle` (degrees) with travel `distance` (pixels).
    MotionBlur {
        /// Blur direction in degrees (`0` = horizontal right, `90` = down; default: `0`).
        #[serde(default)]
        angle: Track<f32>,
        /// Blur travel distance in pixels (`0 <= distance <= 64`; default: `12`).
        #[serde(default = "default_motion_blur_distance")]
        distance: Track<f32>,
    },
}

fn default_motion_blur_distance() -> Track<f32> {
    Track::Const(12.0)
}

fn default_glow_intensity() -> Track<f32> {
    Track::Const(0.8)
}

fn default_shadow_color() -> ColorTrack {
    Track::Const("#000000".to_string())
}

fn default_color_track() -> ColorTrack {
    Track::Const("#ffffff".to_string())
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

/// Unit of progressive text reveal for typewriter animations.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RevealMode {
    /// Reveal character by character (default).
    #[default]
    Char,
    /// Reveal word by word (whitespace-delimited tokens).
    Word,
}

/// Uniform (`p`) or `[horizontal, vertical]` (`[px, py]`) padding in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum PaddingValue {
    /// Same padding applied to all four sides.
    Uniform(f32),
    /// Independent `[horizontal, vertical]` padding in pixels.
    XY([f32; 2]),
}

impl PaddingValue {
    /// Converts this padding into `[horizontal, vertical]`.
    pub fn to_xy(self) -> [f32; 2] {
        match self {
            PaddingValue::Uniform(p) => [p, p],
            PaddingValue::XY(xy) => xy,
        }
    }
}

/// Automatic padded background box / pill rendered behind a [`Shape::Text`] block.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TextBackground {
    /// Background fill (solid hex color, animated color track, or gradient).
    pub fill: Fill,
    /// Padding around wrapped text bounds: uniform `p` or `[px, py]` (default: `[16, 8]`).
    #[serde(default = "default_text_bg_padding")]
    pub padding: PaddingValue,
    /// Corner radius in pixels (default: `8.0`).
    #[serde(default = "default_text_bg_radius")]
    pub radius: f32,
    /// Optional border stroke around the background pill.
    #[serde(default)]
    pub stroke: Option<StrokeStyle>,
}

fn default_text_bg_padding() -> PaddingValue {
    PaddingValue::XY([16.0, 8.0])
}

fn default_text_bg_radius() -> f32 {
    8.0
}

fn default_reveal() -> Track<f32> {
    Track::Const(1.0)
}

/// Inline styled text span within a [`Shape::Text`] block.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TextSpan {
    /// Text segment for this span.
    pub text: String,
    /// Optional fill override (hex color, animated color track, or gradient).
    #[serde(default)]
    pub fill: Option<Fill>,
    /// Optional font size override in pixels.
    #[serde(default)]
    pub size: Option<f32>,
    /// Optional variable font weight axis override (`1..=1000`).
    #[serde(default)]
    pub font_weight: Option<f32>,
    /// Optional font file path override (relative paths resolve against the scene file).
    #[serde(default)]
    pub font: Option<String>,
    /// Optional letter spacing override in pixels.
    #[serde(default)]
    pub letter_spacing: Option<f32>,
}

fn default_line_height() -> f32 {
    1.0
}

/// Visual primitive or hierarchical container supported by the renderer.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Shape {
    /// Axis-aligned rectangle with optional rounded corners, fill, stroke, and path trim.
    Rect {
        width: f32,
        height: f32,
        #[serde(default)]
        radius: f32,
        /// Optional solid/animated color or gradient fill.
        #[serde(default)]
        fill: Option<Fill>,
        /// Optional outline stroke style.
        #[serde(default)]
        stroke: Option<StrokeStyle>,
        /// Normalized stroke trim start in `0.0..=1.0` (default: `0.0`).
        #[serde(default)]
        trim_start: Track<f32>,
        /// Normalized stroke trim end in `0.0..=1.0` (default: `1.0`).
        #[serde(default = "default_trim_end")]
        trim_end: Track<f32>,
    },
    /// Circle with optional fill, stroke, and path trim (ideal for progress rings).
    Circle {
        radius: f32,
        /// Optional solid/animated color or gradient fill.
        #[serde(default)]
        fill: Option<Fill>,
        /// Optional outline stroke style.
        #[serde(default)]
        stroke: Option<StrokeStyle>,
        /// Normalized stroke trim start in `0.0..=1.0` (default: `0.0`).
        #[serde(default)]
        trim_start: Track<f32>,
        /// Normalized stroke trim end in `0.0..=1.0` (default: `1.0`).
        #[serde(default = "default_trim_end")]
        trim_end: Track<f32>,
    },
    /// Arbitrary vector path defined by SVG path data `d`, supporting fill, stroke, and path trim.
    Path {
        /// SVG path data string (e.g. `"M 0 0 L 120 0 L 60 100 Z"`).
        d: String,
        /// Optional solid/animated color or gradient fill.
        #[serde(default)]
        fill: Option<Fill>,
        /// Optional outline stroke style.
        #[serde(default)]
        stroke: Option<StrokeStyle>,
        /// Normalized stroke trim start in `0.0..=1.0` (default: `0.0`).
        #[serde(default)]
        trim_start: Track<f32>,
        /// Normalized stroke trim end in `0.0..=1.0` (default: `1.0`).
        #[serde(default = "default_trim_end")]
        trim_end: Track<f32>,
    },
    /// Vector text block shaped by Parley and rendered by Vello.
    Text {
        /// Plain text content (`\n` starts a new line); omit when using `spans`.
        #[serde(default)]
        content: String,
        /// Inline styled text spans (alternative to `content`).
        #[serde(default)]
        spans: Vec<TextSpan>,
        /// Path to a `.ttf`/`.otf` font file (relative paths resolve against the scene file).
        font: String,
        /// Font em size in pixels.
        size: f32,
        /// Fill color (hex string, color keyframes, or gradient; default: `#ffffff`).
        #[serde(default = "default_fill")]
        fill: Fill,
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
        /// Progressive text reveal fraction in `0.0..=1.0` for typewriter animation (default: `1.0`).
        #[serde(default = "default_reveal")]
        reveal: Track<f32>,
        /// Unit of progressive reveal: `char` (default) or `word`.
        #[serde(default)]
        reveal_mode: RevealMode,
        /// Optional automatic padded background box / pill matching wrapped text bounds.
        #[serde(default)]
        background: Option<TextBackground>,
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
        /// Closed-form curl/turbulence displacement amplitude in pixels (default: `0`).
        #[serde(default)]
        turbulence: f32,
        /// Turbulence oscillation frequency in Hz (default: `1.5`).
        #[serde(default = "default_particle_turbulence_freq")]
        turbulence_freq: f32,
    },
    /// Raster image (`PNG`, `JPEG`, or `WebP`; relative paths resolve against the scene file).
    Image {
        /// Path to the image file (`.png`, `.jpg`/`.jpeg`, `.webp`).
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
    /// Vector SVG graphic imported via `usvg` and rendered natively on the GPU via Vello.
    Svg {
        /// Path to the `.svg` file (relative paths resolve against the scene file).
        src: String,
        /// Target width in pixels (defaults to intrinsic SVG width).
        #[serde(default)]
        width: Option<f32>,
        /// Target height in pixels (defaults to intrinsic SVG height).
        #[serde(default)]
        height: Option<f32>,
    },
    /// Lottie JSON vector animation rendered natively on the GPU via Vello.
    Lottie {
        /// Path to the Lottie `.json` file (relative paths resolve against the scene file).
        src: String,
        /// Target width in pixels (defaults to Lottie composition width).
        #[serde(default)]
        width: Option<f32>,
        /// Target height in pixels (defaults to Lottie composition height).
        #[serde(default)]
        height: Option<f32>,
        /// Playback speed multiplier (`> 0`, default: `1.0`).
        #[serde(default = "default_playback_speed")]
        speed: f32,
        /// Whether playback loops when `t` exceeds the Lottie duration (default: `true`).
        #[serde(default = "default_true")]
        loop_playback: bool,
        /// Start offset into the Lottie animation in seconds (default: `0.0`).
        #[serde(default)]
        time_offset: f64,
    },
    /// Video clip decoded frame-accurately via `ffmpeg` and composited as a GPU image.
    Video {
        /// Path to the video file (`.mp4`, `.mov`, `.webm`, etc.; relative paths resolve against the scene file).
        src: String,
        /// Target width in pixels (defaults to native video width).
        #[serde(default)]
        width: Option<f32>,
        /// Target height in pixels (defaults to native video height).
        #[serde(default)]
        height: Option<f32>,
        /// Corner radius for rounded clipping in pixels (default: `0`).
        #[serde(default)]
        radius: f32,
        /// Trim offset into the source video in seconds (default: `0.0`).
        #[serde(default)]
        trim_start: f64,
        /// Playback speed multiplier (`> 0`, default: `1.0`).
        #[serde(default = "default_playback_speed")]
        speed: f32,
        /// Whether playback loops when reaching the end of the source video (default: `false`).
        #[serde(default)]
        loop_playback: bool,
    },
    /// Hierarchical group whose children inherit affine transform and opacity,
    /// with optional auto-layout (`layout`), vector clipping (`clip`), and luminance masking (`mask`).
    Group {
        /// Child layers rendered in local back-to-front z-order.
        #[serde(default)]
        children: Vec<Layer>,
        /// Optional automatic `row`/`column` layout for children.
        #[serde(default)]
        layout: Option<GroupLayout>,
        /// Optional vector clip shape in group-local coordinates.
        #[serde(default)]
        clip: Option<ClipShape>,
        /// Optional luminance mask layer in group-local coordinates.
        #[serde(default)]
        mask: Option<Box<Layer>>,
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
fn default_particle_turbulence_freq() -> f32 {
    1.5
}

fn default_fill() -> Fill {
    Fill::Solid(Track::Const("#ffffff".to_string()))
}

fn default_playback_speed() -> f32 {
    1.0
}

fn default_true() -> bool {
    true
}

/// Normalized RGBA color with channels in `0.0..=1.0`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Color(pub [f32; 4]);

impl Color {
    pub fn to_array(self) -> [f32; 4] {
        self.0
    }
}

/// Parse a hex color string in `#rgb`, `#rrggbb`, or `#rrggbbaa` format (or `"transparent"`).
pub fn parse_color_hex(s: &str) -> Result<Color, String> {
    if s.eq_ignore_ascii_case("transparent") {
        return Ok(Color([0.0, 0.0, 0.0, 0.0]));
    }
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
    /// Layer position in canvas (or parent-local) pixels.
    pub position: [f32; 2],
    /// Local anchor/pivot point in layer-local pixels.
    pub anchor: [f32; 2],
    /// Rotation in radians.
    pub rotation: f32,
    /// Non-uniform `[sx, sy]` scale factor.
    pub scale: [f32; 2],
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
            anchor: self.anchor.sample(t, [0.0, 0.0]),
            rotation: self.rotation.sample(t, 0.0).to_radians(),
            scale: self.scale.sample(t, ScaleValue::Uniform(1.0)).to_vec2(),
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
            camera: None,
        };
        assert_eq!(s.frame_count(), 60);
        assert!((s.time_of_frame(30) - 1.0).abs() < 1e-9);
    }

    #[test]
    fn layer_visibility_window_respects_start_and_end() {
        let l = Layer {
            id: "a".into(),
            shape: Shape::Circle {
                radius: 5.0,
                fill: Some(Fill::Solid(Track::Const("#ffffff".into()))),
                stroke: None,
                trim_start: Track::default(),
                trim_end: default_trim_end(),
            },
            start: Some(0.5),
            end: Some(1.5),
            position: Track::default(),
            anchor: Track::default(),
            rotation: Track::default(),
            scale: Track::default(),
            opacity: Track::default(),
            blend_mode: BlendMode::default(),
            fixed: false,
            transition_in: None,
            transition_out: None,
            audio_reactive: vec![],
            effects: vec![],
        };
        assert!(!l.is_active_at(0.49));
        assert!(l.is_active_at(0.5));
        assert!(l.is_active_at(1.0));
        assert!(!l.is_active_at(1.5));
    }
}
