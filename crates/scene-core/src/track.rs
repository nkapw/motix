//! Generic keyframe tracks for time-varying properties.
//!
//! Between two keyframes, interpolation uses the easing defined on the
//! destination keyframe.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::fmt;

use crate::easing::Easing;

/// A single keyframe at timestamp `t` (seconds) with value `v`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Keyframe<T> {
    /// Timestamp in seconds from the start of the scene.
    pub t: f64,
    /// Property value at timestamp `t`.
    pub v: T,
    /// Easing curve applied when transitioning from the previous keyframe into this one.
    #[serde(default)]
    pub easing: Easing,
}

/// A property value represented as either a constant or a sequence of keyframes.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema)]
#[serde(untagged)]
pub enum Track<T> {
    /// Constant value across the entire scene.
    Const(T),
    /// Keyframe list; timestamps outside the first/last keyframe are clamped.
    Keyframes(Vec<Keyframe<T>>),
}

impl<T> Default for Track<T> {
    fn default() -> Self {
        Track::Keyframes(Vec::new())
    }
}

/// Error returned when a track contains non-finite or out-of-order keyframe timestamps.
#[derive(Debug, PartialEq)]
pub struct UnsortedError {
    pub layer: Option<String>,
    pub index: usize,
}

impl fmt::Display for UnsortedError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "keyframe #{} is out of order: keyframe timestamps `t` must be non-decreasing",
            self.index
        )
    }
}

impl<T> Track<T> {
    /// Validates that all keyframe timestamps are finite and non-decreasing.
    pub fn validate(&self) -> Result<(), UnsortedError> {
        if let Track::Keyframes(kf) = self {
            for (idx, item) in kf.iter().enumerate() {
                if !item.t.is_finite() {
                    return Err(UnsortedError { layer: None, index: idx });
                }
                if idx > 0 && item.t < kf[idx - 1].t {
                    return Err(UnsortedError { layer: None, index: idx });
                }
            }
        }
        Ok(())
    }
}

impl<T: Copy + PartialEq + Lerp> Track<T> {
    /// Evaluates the track deterministically at timestamp `t`, falling back to `default_value`
    /// if the keyframe list is empty.
    pub fn sample(&self, t: f64, default_value: T) -> T {
        match self {
            Track::Const(v) => *v,
            Track::Keyframes(kf) => sample_keyframes(kf, t, default_value),
        }
    }
}

/// Animated or constant hex color track (`"#rrggbb"` or keyframes of hex color strings).
pub type ColorTrack = Track<String>;

impl Track<String> {
    /// Evaluates a hex color track at timestamp `t`, linearly interpolating RGBA channels
    /// between adjacent keyframes using the destination keyframe's easing curve.
    pub fn sample_color(&self, t: f64, default_value: [f32; 4]) -> Result<[f32; 4], String> {
        match self {
            Track::Const(s) => Ok(crate::parse_color_hex(s)?.to_array()),
            Track::Keyframes(kf) => {
                if kf.is_empty() {
                    return Ok(default_value);
                }
                if t <= kf[0].t {
                    return Ok(crate::parse_color_hex(&kf[0].v)?.to_array());
                }
                let last = &kf[kf.len() - 1];
                if t >= last.t {
                    return Ok(crate::parse_color_hex(&last.v)?.to_array());
                }
                let i = kf.partition_point(|k| k.t <= t).saturating_sub(1);
                let a = &kf[i];
                let b = &kf[i + 1];
                let span = b.t - a.t;
                if span <= 0.0 || a.v == b.v {
                    return Ok(crate::parse_color_hex(&b.v)?.to_array());
                }
                let ca = crate::parse_color_hex(&a.v)?.to_array();
                let cb = crate::parse_color_hex(&b.v)?.to_array();
                let p = b.easing.eval((t - a.t) / span) as f32;
                Ok([
                    (ca[0] + (cb[0] - ca[0]) * p).clamp(0.0, 1.0),
                    (ca[1] + (cb[1] - ca[1]) * p).clamp(0.0, 1.0),
                    (ca[2] + (cb[2] - ca[2]) * p).clamp(0.0, 1.0),
                    (ca[3] + (cb[3] - ca[3]) * p).clamp(0.0, 1.0),
                ])
            }
        }
    }
}

/// Returns an empty keyframe track whose sampling falls back to the property default.
pub fn empty<T>() -> Track<T> {
    Track::Keyframes(Vec::new())
}

fn sample_keyframes<T: Copy + PartialEq + Lerp>(
    kf: &[Keyframe<T>],
    t: f64,
    default_value: T,
) -> T {
    if kf.is_empty() {
        return default_value;
    }
    if t <= kf[0].t {
        return kf[0].v;
    }
    let last = &kf[kf.len() - 1];
    if t >= last.t {
        return last.v;
    }
    // Locate segment [i, i + 1] containing t in O(log N).
    let i = kf.partition_point(|k| k.t <= t).saturating_sub(1);
    let a = &kf[i];
    let b = &kf[i + 1];
    let span = b.t - a.t;
    if span <= 0.0 {
        return b.v;
    }
    if a.v == b.v {
        return b.v;
    }
    let p = b.easing.eval((t - a.t) / span);
    lerp(a.v, b.v, p)
}

/// Linear interpolation trait for animated scene value types.
pub trait Lerp: Copy {
    fn lerp(a: Self, b: Self, p: f64) -> Self;
}

impl Lerp for f32 {
    fn lerp(a: Self, b: Self, p: f64) -> Self {
        a + (b - a) * p as f32
    }
}

impl Lerp for [f32; 2] {
    fn lerp(a: Self, b: Self, p: f64) -> Self {
        [
            a[0] + (b[0] - a[0]) * p as f32,
            a[1] + (b[1] - a[1]) * p as f32,
        ]
    }
}

/// Uniform (`f32`) or non-uniform (`[sx, sy]`) scale value, backward-compatible with scalar scale.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum ScaleValue {
    /// Uniform scale applied equally to both X and Y axes.
    Uniform(f32),
    /// Independent `[sx, sy]` scale factors along X and Y axes.
    NonUniform([f32; 2]),
}

impl ScaleValue {
    /// Converts this scale value into `[sx, sy]`.
    pub fn to_vec2(self) -> [f32; 2] {
        match self {
            ScaleValue::Uniform(s) => [s, s],
            ScaleValue::NonUniform(v) => v,
        }
    }
}

impl Lerp for ScaleValue {
    fn lerp(a: Self, b: Self, p: f64) -> Self {
        let va = a.to_vec2();
        let vb = b.to_vec2();
        ScaleValue::NonUniform([
            va[0] + (vb[0] - va[0]) * p as f32,
            va[1] + (vb[1] - va[1]) * p as f32,
        ])
    }
}

fn lerp<T: Lerp>(a: T, b: T, p: f64) -> T {
    T::lerp(a, b, p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constant_track_ignores_time() {
        let tr = Track::Const(3.5f32);
        assert_eq!(tr.sample(0.0, 0.0), 3.5);
        assert_eq!(tr.sample(9.9, 0.0), 3.5);
    }

    #[test]
    fn out_of_range_timestamps_are_clamped() {
        let tr = Track::Keyframes(vec![
            Keyframe { t: 0.5, v: 10.0, easing: Easing::Linear },
            Keyframe { t: 1.5, v: 20.0, easing: Easing::Linear },
        ]);
        assert_eq!(tr.sample(0.0, 0.0), 10.0);
        assert_eq!(tr.sample(2.0, 0.0), 20.0);
    }

    #[test]
    fn linear_segment_midpoint_interpolates_halfway() {
        let tr = Track::Keyframes(vec![
            Keyframe { t: 0.0, v: [0.0, 0.0], easing: Easing::Linear },
            Keyframe { t: 2.0, v: [100.0, 200.0], easing: Easing::Linear },
        ]);
        let mid = tr.sample(1.0, [0.0, 0.0]);
        assert!((mid[0] - 50.0).abs() < 1e-4);
        assert!((mid[1] - 100.0).abs() < 1e-4);
    }

    #[test]
    fn detects_unsorted_keyframes() {
        let tr = Track::Keyframes(vec![
            Keyframe { t: 0.0, v: 0.0, easing: Easing::Linear },
            Keyframe { t: 1.0, v: 0.5, easing: Easing::Linear },
            Keyframe { t: 0.5, v: 1.0, easing: Easing::Linear },
        ]);
        let err = tr.validate().unwrap_err();
        assert_eq!(err.index, 2, "reported keyframe index must be accurate");
    }

    #[test]
    fn rejects_nan_keyframe_timestamp() {
        let tr = Track::Keyframes(vec![
            Keyframe { t: 0.0, v: 0.0, easing: Easing::Linear },
            Keyframe { t: f64::NAN, v: 1.0, easing: Easing::Linear },
        ]);
        let err = tr.validate().unwrap_err();
        assert_eq!(err.index, 1);
    }

    #[test]
    fn color_track_interpolates_rgba_channels() {
        let tr: ColorTrack = Track::Keyframes(vec![
            Keyframe { t: 0.0, v: "#ff0000".into(), easing: Easing::Linear },
            Keyframe { t: 1.0, v: "#0000ff80".into(), easing: Easing::Linear },
        ]);
        let mid = tr.sample_color(0.5, [0.0; 4]).unwrap();
        assert!((mid[0] - 0.5).abs() < 1e-3);
        assert!(mid[1].abs() < 1e-3);
        assert!((mid[2] - 0.5).abs() < 1e-3);
        let expected_a = (1.0 + 0x80 as f32 / 255.0) * 0.5;
        assert!((mid[3] - expected_a).abs() < 1e-3);
    }

    #[test]
    fn scale_value_supports_uniform_and_non_uniform_interpolation() {
        let scalar: Track<ScaleValue> = serde_json::from_str("2.0").unwrap();
        assert_eq!(scalar.sample(0.0, ScaleValue::Uniform(1.0)).to_vec2(), [2.0, 2.0]);

        let vec_scale: Track<ScaleValue> = serde_json::from_str("[2.0, 0.5]").unwrap();
        assert_eq!(vec_scale.sample(0.0, ScaleValue::Uniform(1.0)).to_vec2(), [2.0, 0.5]);

        let kf: Track<ScaleValue> = serde_json::from_str(
            r#"[{"t": 0.0, "v": 1.0}, {"t": 1.0, "v": [3.0, 0.5], "easing": "linear"}]"#,
        )
        .unwrap();
        let mid = kf.sample(0.5, ScaleValue::Uniform(1.0)).to_vec2();
        assert!((mid[0] - 2.0).abs() < 1e-5);
        assert!((mid[1] - 0.75).abs() < 1e-5);
    }
}
