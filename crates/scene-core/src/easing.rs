//! Pure, deterministic easing curves.
//!
//! Each curve maps normalized progress `p` in `0.0..=1.0` to an output factor
//! (underdamped springs may overshoot `1.0`). [`Easing::Spring`] uses a
//! closed-form damped harmonic oscillator solution to guarantee cross-platform
//! determinism without per-frame numerical integration.

use schemars::JsonSchema;
use serde::Serialize;

/// Explicit JSON Schema representation matching [`Easing`]'s custom deserializer
/// (either a preset string or a parameterized object).
#[derive(JsonSchema)]
#[allow(dead_code)]
#[serde(rename_all = "snake_case")]
enum EasingPresetSchema {
    Linear,
    Step,
    EaseIn,
    EaseOut,
    EaseInOut,
    Spring,
    CubicBezier,
}

#[derive(JsonSchema)]
#[allow(dead_code)]
struct SpringParamSchema {
    stiffness: f64,
    damping: f64,
}

#[derive(JsonSchema)]
#[allow(dead_code)]
struct CubicBezierParamSchema {
    x1: f64,
    y1: f64,
    x2: f64,
    y2: f64,
}

#[derive(JsonSchema)]
#[allow(dead_code)]
#[serde(untagged)]
enum EasingSchema {
    Preset(EasingPresetSchema),
    Spring { spring: SpringParamSchema },
    CubicBezier { cubic_bezier: CubicBezierParamSchema },
}

impl JsonSchema for Easing {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        std::borrow::Cow::Borrowed("Easing")
    }

    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        EasingSchema::json_schema(generator)
    }
}

/// Interpolation curve supported by the scene JSON schema.
///
/// Deserializes from either:
/// - A preset string: `"linear"`, `"step"`, `"ease_in"`, `"ease_out"`, `"ease_in_out"`,
///   `"spring"` (`stiffness: 100`, `damping: 12`), or `"cubic_bezier"` (`0.42, 0, 0.58, 1`).
/// - A parameterized object: `{"spring": {"stiffness": 100, "damping": 12}}` or
///   `{"cubic_bezier": {"x1": .., "y1": .., "x2": .., "y2": ..}}`.
#[derive(Debug, Clone, Copy, Default, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Easing {
    /// Constant velocity interpolation.
    Linear,
    /// Holds the start value and jumps to the end value at `p >= 1.0`.
    Step,
    /// Accelerating cubic Bezier preset `(0.42, 0, 1, 1)`.
    EaseIn,
    /// Decelerating cubic Bezier preset `(0, 0, 0.58, 1)`.
    #[default]
    EaseOut,
    /// Symmetric ease-in-out cubic Bezier preset `(0.42, 0, 0.58, 1)`.
    EaseInOut,
    /// Custom cubic Bezier curve with control points `(x1, y1, x2, y2)`.
    CubicBezier { x1: f64, y1: f64, x2: f64, y2: f64 },
    /// Analytical damped spring oscillator with configurable stiffness and damping.
    Spring { stiffness: f64, damping: f64 },
}

impl<'de> serde::Deserialize<'de> for Easing {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(serde::Deserialize)]
        #[serde(untagged)]
        enum Input {
            Name(String),
            Spring { spring: SpringParams },
            Bezier { cubic_bezier: BezierPoints },
        }
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct SpringParams {
            stiffness: f64,
            damping: f64,
        }
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct BezierPoints {
            x1: f64,
            y1: f64,
            x2: f64,
            y2: f64,
        }

        match Input::deserialize(d)? {
            Input::Name(name) => match name.as_str() {
                "linear" => Ok(Easing::Linear),
                "step" => Ok(Easing::Step),
                "ease_in" => Ok(Easing::EaseIn),
                "ease_out" => Ok(Easing::EaseOut),
                "ease_in_out" => Ok(Easing::EaseInOut),
                "spring" => Ok(Easing::Spring { stiffness: 100.0, damping: 12.0 }),
                "cubic_bezier" => {
                    Ok(Easing::CubicBezier { x1: 0.42, y1: 0.0, x2: 0.58, y2: 1.0 })
                }
                other => Err(serde::de::Error::custom(format!(
                    "unknown easing '{other}'; use one of linear, step, ease_in, ease_out, \
                     ease_in_out, spring, cubic_bezier, or an object \
                     {{\"spring\":{{\"stiffness\":..,\"damping\":..}}}} or \
                     {{\"cubic_bezier\":{{\"x1\":..,\"y1\":..,\"x2\":..,\"y2\":..}}}}"
                ))),
            },
            Input::Spring { spring } => Ok(Easing::Spring {
                stiffness: spring.stiffness,
                damping: spring.damping,
            }),
            Input::Bezier { cubic_bezier } => Ok(Easing::CubicBezier {
                x1: cubic_bezier.x1,
                y1: cubic_bezier.y1,
                x2: cubic_bezier.x2,
                y2: cubic_bezier.y2,
            }),
        }
    }
}

impl Easing {
    /// Evaluates the easing curve at normalized progress `p` in `0.0..=1.0`.
    ///
    /// Underdamped springs may return values greater than `1.0`.
    pub fn eval(&self, p: f64) -> f64 {
        let p = p.clamp(0.0, 1.0);
        match *self {
            Easing::Linear => p,
            Easing::Step => {
                if p >= 1.0 {
                    1.0
                } else {
                    0.0
                }
            }
            Easing::EaseIn => cubic_bezier(0.42, 0.0, 1.0, 1.0, p),
            Easing::EaseOut => cubic_bezier(0.0, 0.0, 0.58, 1.0, p),
            Easing::EaseInOut => cubic_bezier(0.42, 0.0, 0.58, 1.0, p),
            Easing::CubicBezier { x1, y1, x2, y2 } => cubic_bezier(x1, y1, x2, y2, p),
            Easing::Spring { stiffness, damping } => spring(stiffness, damping, p),
        }
    }
}

/// Closed-form damped spring normalized to `[0, 1]` over a continuous settling horizon.
///
/// Starts at `0` with zero initial velocity and settles toward `1`:
/// - `zeta < 1` (underdamped): oscillates with overshoot.
/// - `zeta == 1` (critically damped): fastest convergence without overshoot.
/// - `zeta > 1` (overdamped): monotonic exponential convergence using a
///   rationalized root form to avoid catastrophic cancellation at high damping.
pub fn spring(stiffness: f64, damping: f64, p: f64) -> f64 {
    let p = p.clamp(0.0, 1.0);
    if p <= 0.0 {
        return 0.0;
    }
    if p >= 1.0 {
        return 1.0;
    }
    let stiffness = stiffness.max(1.0);
    let damping = damping.max(0.0);
    let w0 = stiffness.sqrt();
    let zeta = damping / (2.0 * w0);

    let eval_at = |t: f64| -> f64 {
        const EPS: f64 = 1e-6;
        if zeta < 1.0 - EPS {
            let wd = w0 * (1.0 - zeta * zeta).sqrt();
            let env = (-zeta * w0 * t).exp();
            1.0 - env * ((wd * t).cos() + (zeta * w0 / wd) * (wd * t).sin())
        } else if zeta <= 1.0 + EPS {
            1.0 - (-w0 * t).exp() * (1.0 + w0 * t)
        } else {
            let s = (zeta * zeta - 1.0).sqrt();
            let r1 = -w0 / (zeta + s);
            let r2 = -w0 * (zeta + s);
            let c1 = 0.5 * (1.0 + zeta / s);
            let c2 = 0.5 * (1.0 - zeta / s);
            1.0 - (c1 * (r1 * t).exp() + c2 * (r2 * t).exp())
        }
    };

    // Settling horizon is continuous across zeta = 1 and asymptotically tracks
    // 6 / |r1| = 12 * zeta / w0 for large overdamped zeta.
    let horizon = if zeta < 1.0 - 1e-6 {
        6.0 / (zeta.max(0.25) * w0)
    } else if zeta <= 1.0 + 1e-6 {
        6.0 / w0
    } else {
        6.0 * (2.0 * zeta - 1.0) / w0
    };

    let raw = eval_at(p * horizon);
    let end_val = eval_at(horizon);
    // Smooth residual correction (p^4) ensures continuity at p = 1.0 without
    // altering the initial curve or introducing overshoot for zeta >= 1.
    raw + p.powi(4) * (1.0 - end_val)
}

/// Evaluates a CSS-style cubic Bezier curve via binary search on parameter `u`.
pub fn cubic_bezier(x1: f64, y1: f64, x2: f64, y2: f64, x: f64) -> f64 {
    if x <= 0.0 {
        return 0.0;
    }
    if x >= 1.0 {
        return 1.0;
    }
    let at_u = |u: f64| -> (f64, f64) {
        let one_u = 1.0 - u;
        let bx = 3.0 * one_u * one_u * u * x1 + 3.0 * one_u * u * u * x2 + u * u * u;
        let by = 3.0 * one_u * one_u * u * y1 + 3.0 * one_u * u * u * y2 + u * u * u;
        (bx, by)
    };
    let (mut lo, mut hi) = (0.0f64, 1.0f64);
    for _ in 0..32 {
        let mid = (lo + hi) / 2.0;
        let (bx, _) = at_u(mid);
        if bx < x {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    at_u((lo + hi) / 2.0).1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linear_identity() {
        assert!((Easing::Linear.eval(0.0) - 0.0).abs() < 1e-9);
        assert!((Easing::Linear.eval(0.5) - 0.5).abs() < 1e-9);
        assert!((Easing::Linear.eval(1.0) - 1.0).abs() < 1e-9);
    }

    #[test]
    fn bezier_endpoints_are_exact() {
        for e in [
            Easing::EaseIn,
            Easing::EaseOut,
            Easing::EaseInOut,
            Easing::CubicBezier { x1: 0.2, y1: 0.9, x2: 0.1, y2: 1.0 },
        ] {
            assert!(e.eval(0.0).abs() < 1e-9);
            assert!((e.eval(1.0) - 1.0).abs() < 1e-9);
        }
    }

    #[test]
    fn underdamped_spring_overshoots_and_settles() {
        let s = Easing::Spring { stiffness: 100.0, damping: 10.0 };
        assert!(s.eval(0.0).abs() < 1e-9);
        let overshoots = (1..100).any(|i| s.eval(i as f64 / 100.0) > 1.0);
        assert!(overshoots, "underdamped spring should overshoot 1.0");
        let end_val = s.eval(1.0);
        assert!(
            (end_val - 1.0).abs() < 0.2,
            "spring should settle near 1.0, got {end_val}"
        );
    }

    #[test]
    fn heavily_damped_spring_does_not_overshoot() {
        let s = Easing::Spring { stiffness: 100.0, damping: 1000.0 };
        let max_val = (0..=100)
            .map(|i| s.eval(i as f64 / 100.0))
            .fold(0.0f64, f64::max);
        assert!(max_val <= 1.0 + 1e-9);
    }

    #[test]
    fn overdamped_spring_depends_on_damping_and_is_monotonic() {
        // For stiffness = 100, critical damping is 2 * sqrt(100) = 20.
        let critical = Easing::Spring { stiffness: 100.0, damping: 20.0 };
        let medium = Easing::Spring { stiffness: 100.0, damping: 40.0 };
        let heavy = Easing::Spring { stiffness: 100.0, damping: 200.0 };
        for s in [critical, medium, heavy] {
            assert!(s.eval(0.0).abs() < 1e-12);
            assert!((s.eval(1.0) - 1.0).abs() < 1e-12);
            let mut prev = 0.0;
            for i in 0..=100 {
                let v = s.eval(i as f64 / 100.0);
                assert!(v <= 1.0 + 1e-9, "overdamped spring must not overshoot: {v}");
                assert!(v >= prev - 1e-9, "overdamped spring must be monotonic: {v} < {prev}");
                prev = v;
            }
        }
        let v_critical = critical.eval(0.3);
        let v_medium = medium.eval(0.3);
        let v_heavy = heavy.eval(0.3);
        assert!(
            (v_medium - v_critical).abs() > 0.05,
            "overdamped curve should differ from critical: critical={v_critical}, medium={v_medium}"
        );
        assert!(
            (v_heavy - v_medium).abs() > 0.005,
            "heavier damping should differ: medium={v_medium}, heavy={v_heavy}"
        );
    }

    #[test]
    fn spring_is_continuous_at_critical_threshold_and_endpoint() {
        let left = Easing::Spring { stiffness: 100.0, damping: 19.99 };
        let mid = Easing::Spring { stiffness: 100.0, damping: 20.0 };
        let right = Easing::Spring { stiffness: 100.0, damping: 20.01 };
        for i in 0..=100 {
            let p = i as f64 / 100.0;
            assert!(
                (left.eval(p) - mid.eval(p)).abs() < 1e-2,
                "left discontinuity at p={p}"
            );
            assert!(
                (right.eval(p) - mid.eval(p)).abs() < 1e-2,
                "right discontinuity at p={p}"
            );
        }
        for s in [
            Easing::Spring { stiffness: 100.0, damping: 12.0 },
            Easing::Spring { stiffness: 100.0, damping: 0.0 },
            Easing::Spring { stiffness: 100.0, damping: 20.0 },
            Easing::Spring { stiffness: 100.0, damping: 1000.0 },
        ] {
            assert!((s.eval(1.0) - 1.0).abs() < 1e-12);
            assert!(
                (s.eval(0.9999) - 1.0).abs() < 0.01,
                "spring {s:?} discontinuous at endpoint: p=0.9999 -> {}",
                s.eval(0.9999)
            );
        }
    }

    #[test]
    fn deserializes_easing_from_preset_and_object() {
        use serde_json::from_str;
        let preset: Easing = from_str("\"spring\"").unwrap();
        assert_eq!(preset, Easing::Spring { stiffness: 100.0, damping: 12.0 });
        let param: Easing =
            from_str("{\"spring\": {\"stiffness\": 80, \"damping\": 9}}").unwrap();
        assert_eq!(param, Easing::Spring { stiffness: 80.0, damping: 9.0 });
        let bezier: Easing = from_str(
            "{\"cubic_bezier\": {\"x1\": 0.2, \"y1\": 0.9, \"x2\": 0.1, \"y2\": 1.0}}",
        )
        .unwrap();
        assert_eq!(
            bezier,
            Easing::CubicBezier { x1: 0.2, y1: 0.9, x2: 0.1, y2: 1.0 }
        );
        assert!(from_str::<Easing>("\"bounce\"").is_err());
    }
}
