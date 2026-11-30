//! Kurva interpolasi (easing) — bagian terpenting untuk "rasa gerak".
//!
//! Semua fungsi murni: masukan `p` normalisasi 0.0-1.0, keluaran 0.0-1.0.
//! `Spring` memakai solusi bentuk-tertutup pegas teredam sehingga hasilnya
//! tetap deterministik lintas mesin (tanpa integrasi numerik per-frame).

use schemars::JsonSchema;
use serde::Serialize;

/// Skema JSON eksplisit untuk [`Easing`] agar mencerminkan dua bentuk yang
/// diterima deserializer kustom (preset string atau objek berparameter).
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

/// Kurva easing yang didukung skema JSON.
///
/// JSON menerima dua bentuk:
/// - String preset: "linear", "step", "ease_in", "ease_out", "ease_in_out",
///   "spring" (preset stiffness 100 / damping 12), "cubic_bezier" (preset 0.42,0,0.58,1).
/// - Objek berparameter: {"spring": {"stiffness": 100, "damping": 12}} atau
///   {"cubic_bezier": {"x1": .., "y1": .., "x2": .., "y2": ..}}.
#[derive(Debug, Clone, Copy, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Easing {
    /// Tanpa akselerasi — jarang terlihat bagus, bagus untuk debugging.
    Linear,
    /// Langsung lompat ke nilai akhir pada akhir segmen.
    Step,
    /// Preset ease-in (percepatan): kurva kubik bezier (0.42, 0, 1, 1).
    EaseIn,
    /// Preset ease-out (deselerasi): kurva kubik bezier (0, 0, 0.58, 1).
    EaseOut,
    /// Preset ease-in-out: kurva kubik bezier (0.42, 0, 0.58, 1).
    EaseInOut,
    /// Kurva kubik bezier khusus dengan titik kontrol (x1,y1,x2,y2).
    CubicBezier { x1: f64, y1: f64, x2: f64, y2: f64 },
    /// Pegas teredam seperti solusi `spring` React: bergetar sedikit lalu menetap.
    Spring { stiffness: f64, damping: f64 },
}

impl<'de> serde::Deserialize<'de> for Easing {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(serde::Deserialize)]
        #[serde(untagged)]
        enum Input {
            Nama(String),
            Pegas { spring: Parameter },
            Bezier { cubic_bezier: Titik },
        }
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Parameter { stiffness: f64, damping: f64 }
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Titik { x1: f64, y1: f64, x2: f64, y2: f64 }

        match Input::deserialize(d)? {
            Input::Nama(nama) => match nama.as_str() {
                "linear" => Ok(Easing::Linear),
                "step" => Ok(Easing::Step),
                "ease_in" => Ok(Easing::EaseIn),
                "ease_out" => Ok(Easing::EaseOut),
                "ease_in_out" => Ok(Easing::EaseInOut),
                "spring" => Ok(Easing::Spring { stiffness: 100.0, damping: 12.0 }),
                "cubic_bezier" => {
                    Ok(Easing::CubicBezier { x1: 0.42, y1: 0.0, x2: 0.58, y2: 1.0 })
                }
                lain => Err(serde::de::Error::custom(format!(
                    "easing '{lain}' tidak dikenal; pakai preset linear, step, ease_in, \
                     ease_out, ease_in_out, spring, cubic_bezier, atau objek \
                     {{\"spring\":{{\"stiffness\":..,\"damping\":..}}}} atau \
                     {{\"cubic_bezier\":{{\"x1\":..,\"y1\":..,\"x2\":..,\"y2\":..}}}}"
                ))),
            },
            Input::Pegas { spring } => Ok(Easing::Spring {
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

impl Default for Easing {
    fn default() -> Self {
        Easing::EaseOut
    }
}

impl Easing {
    /// Evaluasi kurva pada `p` (0.0-1.0), hasil dikembalikan apa adanya
    /// (spring boleh melebihi 1.0 — itu memang efek overshoot-nya).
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

/// Solusi bentuk-tertutup pegas teredam yang distandardisasi ke 0-1.
///
/// Mirip `react-spring`: posisi mulai 0 menuju 1, kecepatan awal 0.
/// `stiffness` (mis. 100) mengatur cepat-lambat, `damping` (mis. 14)
/// mengatur bergetar; di bawah ambang kritis (`zeta < 1`) ada overshoot,
/// pada `zeta == 1` kritis tanpa overshoot, dan pada `zeta > 1` overdamped
/// (transisi eksponensial halus yang bergantung pada `damping`).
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

    // Pilih horizon waktu menetap T secara kontinu di sekitar zeta = 1 agar
    // kurva selesai alami di p = 1.0 tanpa lompatan besar.
    let eval_at = |t: f64| -> f64 {
        const EPS: f64 = 1e-6;
        if zeta < 1.0 - EPS {
            // Kurang teredam (underdamped): osilasi menurun.
            let wd = w0 * (1.0 - zeta * zeta).sqrt();
            let env = (-zeta * w0 * t).exp();
            1.0 - env * ((wd * t).cos() + (zeta * w0 / wd) * (wd * t).sin())
        } else if zeta <= 1.0 + EPS {
            // Kritis teredam (critically damped): tercepat tanpa osilasi.
            1.0 - (-w0 * t).exp() * (1.0 + w0 * t)
        } else {
            // Lebih teredam (overdamped): dua akar negatif riil r1 (lambat) & r2 (cepat).
            // Bentuk terasionalisasi menghindari catastrophic cancellation pada zeta besar.
            let s = (zeta * zeta - 1.0).sqrt();
            let r1 = -w0 / (zeta + s);
            let r2 = -w0 * (zeta + s);
            let c1 = 0.5 * (1.0 + zeta / s);
            let c2 = 0.5 * (1.0 - zeta / s);
            1.0 - (c1 * (r1 * t).exp() + c2 * (r2 * t).exp())
        }
    };

    let horizon = if zeta < 1.0 - 1e-6 {
        6.0 / (zeta.max(0.25) * w0)
    } else if zeta <= 1.0 + 1e-6 {
        6.0 / w0
    } else {
        // 6*(2*zeta - 1)/w0: halus tanpa kuspa akar di zeta=1, dan secara
        // asimtotik mendekati 6/|r1| = 12*zeta/w0 untuk zeta besar.
        6.0 * (2.0 * zeta - 1.0) / w0
    };

    let raw = eval_at(p * horizon);
    let akhir = eval_at(horizon);
    // Koreksi sisa kecil di ujung segmen (p^4) agar kontinu mulus tepat ke 1.0
    // tanpa mengubah bentuk awal maupun menimbulkan overshoot pada zeta >= 1.
    raw + p.powi(4) * (1.0 - akhir)
}

/// Kubik bezier umum (persis seperti CSS `cubic-bezier()`).
/// Menyelesaikan parameter `u` dari `x` dengan pencarian biner (cukup untuk easing).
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
    fn linear_sederhana() {
        assert!((Easing::Linear.eval(0.0) - 0.0).abs() < 1e-9);
        assert!((Easing::Linear.eval(0.5) - 0.5).abs() < 1e-9);
        assert!((Easing::Linear.eval(1.0) - 1.0).abs() < 1e-9);
    }

    #[test]
    fn ujung_bezier_selalu_nol_satu() {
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
    fn spring_menghasilkan_overshoot_lalu_menetap() {
        let s = Easing::Spring { stiffness: 100.0, damping: 10.0 };
        assert!(s.eval(0.0).abs() < 1e-9);
        // Pegas kurang teredam harus overshoot di atas 1 di sekitar puncaknya.
        let mut melebihi_satu = false;
        for i in 1..100 {
            if s.eval(i as f64 / 100.0) > 1.0 {
                melebihi_satu = true;
                break;
            }
        }
        assert!(melebihi_satu, "spring kurang teredam seharusnya overshoot");
        // Pegas fisik tidak mendarat tepat di 1.0 di akhir segmen (masih
        // bergetar kecil) - cukup mendekati. Sampler keyframe menjepit
        // kembali ke nilai keyframe tepat pada batas segmen.
        let akhir = s.eval(1.0);
        assert!(
            (akhir - 1.0).abs() < 0.2,
            "spring seharusnya mendekati 1 di akhir segmen, dapat {akhir}"
        );
    }

    #[test]
    fn spring_kritis_tanpa_overshoot() {
        let s = Easing::Spring { stiffness: 100.0, damping: 1000.0 };
        let mut maks: f64 = 0.0;
        for i in 0..=100 {
            maks = maks.max(s.eval(i as f64 / 100.0));
        }
        assert!(maks <= 1.0 + 1e-9);
    }

    #[test]
    fn spring_overdamped_dipengaruhi_damping_dan_tanpa_overshoot() {
        // stiffness = 100 → ambang kritis damping = 2*sqrt(100) = 20.
        let kritis = Easing::Spring { stiffness: 100.0, damping: 20.0 };
        let sedang = Easing::Spring { stiffness: 100.0, damping: 40.0 };
        let berat = Easing::Spring { stiffness: 100.0, damping: 200.0 };
        for s in [kritis, sedang, berat] {
            assert!(s.eval(0.0).abs() < 1e-12);
            assert!((s.eval(1.0) - 1.0).abs() < 1e-12);
            let mut prev = 0.0;
            for i in 0..=100 {
                let v = s.eval(i as f64 / 100.0);
                assert!(v <= 1.0 + 1e-9, "overdamped tidak boleh overshoot: {v}");
                assert!(v >= prev - 1e-9, "overdamped harus monoton naik: {v} < {prev}");
                prev = v;
            }
        }
        // Damping berbeda pada rezim overdamped harus menghasilkan kurva berbeda
        // (bukan mengabaikan damping seperti bug lama).
        let v_kritis = kritis.eval(0.3);
        let v_sedang = sedang.eval(0.3);
        let v_berat = berat.eval(0.3);
        assert!(
            (v_sedang - v_kritis).abs() > 0.05,
            "overdamped seharusnya berbeda dari kritis: kritis={v_kritis}, sedang={v_sedang}"
        );
        assert!(
            (v_berat - v_sedang).abs() > 0.005,
            "damping lebih berat seharusnya berbeda: sedang={v_sedang}, berat={v_berat}"
        );
    }

    #[test]
    fn spring_kontinu_di_ambang_kritis_dan_mulus_di_ujung() {
        let kiri = Easing::Spring { stiffness: 100.0, damping: 19.99 };
        let tengah = Easing::Spring { stiffness: 100.0, damping: 20.0 };
        let kanan = Easing::Spring { stiffness: 100.0, damping: 20.01 };
        for i in 0..=100 {
            let p = i as f64 / 100.0;
            assert!(
                (kiri.eval(p) - tengah.eval(p)).abs() < 1e-2,
                "diskontinuitas kiri di p={p}"
            );
            assert!(
                (kanan.eval(p) - tengah.eval(p)).abs() < 1e-2,
                "diskontinuitas kanan di p={p}"
            );
        }
        // Ujung segmen kontinu ke 1.0 (tanpa lompatan diskontinu di p -> 1.0).
        for s in [
            Easing::Spring { stiffness: 100.0, damping: 12.0 },
            Easing::Spring { stiffness: 100.0, damping: 0.0 },
            Easing::Spring { stiffness: 100.0, damping: 20.0 },
            Easing::Spring { stiffness: 100.0, damping: 1000.0 },
        ] {
            assert!((s.eval(1.0) - 1.0).abs() < 1e-12);
            assert!(
                (s.eval(0.9999) - 1.0).abs() < 0.01,
                "spring {s:?} tidak kontinu di ujung: p=0.9999 -> {}",
                s.eval(0.9999)
            );
        }
    }

    #[test]
    fn easing_dari_json_string_dan_objek() {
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
        assert!(from_str::<Easing>("\"memantul\"").is_err());
    }
}
