//! Jejak (track) keyframe generik — satu properti dianimasikan terhadap waktu.
//!
//! Representasi JSON-nya:
//! ```json
//! "position": [ { "t": 0.0, "v": [-200, 300] },
//!               { "t": 1.2, "v": [520, 300], "easing": "spring" } ]
//! ```
//! Sampling antara dua keyframe memakai easing milik **keyframe tujuan**.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::fmt;

use crate::easing::Easing;

/// Satu keyframe: `t` detik, `v` nilai, easing menuju keyframe berikutnya.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Keyframe<T> {
    /// Waktu dalam detik dari awal scene.
    pub t: f64,
    /// Nilai properti pada saat `t`.
    pub v: T,
    /// Kurva yang dipakai **menuju keyframe ini** dari keyframe sebelumnya.
    #[serde(default)]
    pub easing: Easing,
}

/// Jejak properti: konstanta atau daftar keyframe.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema)]
#[serde(untagged)]
pub enum Track<T> {
    /// Nilai tetap sepanjang scene.
    Const(T),
    /// Daftar keyframe; di luar rentang pertama/terakhir nilainya dijepit.
    Keyframes(Vec<Keyframe<T>>),
}

impl<T> Default for Track<T> {
    fn default() -> Self {
        Track::Keyframes(Vec::new())
    }
}

/// Galat sampling: keyframe tidak terurut berdasarkan waktu.
#[derive(Debug, PartialEq)]
pub struct UnsortedError {
    pub layer: Option<String>,
    pub index: usize,
}

impl fmt::Display for UnsortedError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "keyframe #{} tidak terurut: field keyframe `t` harus menaik \
             (urutkan dari waktu paling kecil)",
            self.index
        )
    }
}

impl<T: Copy + PartialEq + Lerp> Track<T> {
    /// Sampling deterministik pada detik `t` dengan nilai konstanta cadangan.
    pub fn sample(&self, t: f64, konstanta: T) -> T {
        match self {
            Track::Const(v) => *v,
            Track::Keyframes(kf) => sample_keyframes(kf, t, konstanta),
        }
    }

    /// Validasi struktur agar galat terdeteksi sebelum render, bukan saat render.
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

/// Jejak kosong: tanpa keyframe — sampling memakai nilai cadangan
/// milik masing-masing properti (posisi [0,0], rotasi 0, skala 1, opasitas 1).
/// Dipakai sebagai `#[serde(default = "track::kosong")]` pada field Layer.
pub fn kosong<T>() -> Track<T> {
    Track::Keyframes(Vec::new())
}

fn sample_keyframes<T: Copy + PartialEq + Lerp>(kf: &[Keyframe<T>], t: f64, konstanta: T) -> T {
    if kf.is_empty() {
        return konstanta;
    }
    if t <= kf[0].t {
        return kf[0].v;
    }
    let terakhir = kf[kf.len() - 1];
    if t >= terakhir.t {
        return terakhir.v;
    }
    // Cari segmen [i, i+1] yang memuat t secara O(log N).
    let i = kf.partition_point(|k| k.t <= t).saturating_sub(1);
    let a = kf[i];
    let b = kf[i + 1];
    let rentang = b.t - a.t;
    if rentang <= 0.0 {
        return b.v;
    }
    if a.v == b.v {
        return b.v;
    }
    let p = b.easing.eval((t - a.t) / rentang);
    lerp(a.v, b.v, p)
}

/// Interpolasi generik untuk tipe yang dipakai scene: f32 dan [f32; 2].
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
        [a[0] + (b[0] - a[0]) * p as f32, a[1] + (b[1] - a[1]) * p as f32]
    }
}

fn lerp<T: Lerp>(a: T, b: T, p: f64) -> T {
    T::lerp(a, b, p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn konstanta_tidak_terpengaruh_waktu() {
        let tr = Track::Const(3.5f32);
        assert_eq!(tr.sample(0.0, 0.0), 3.5);
        assert_eq!(tr.sample(9.9, 0.0), 3.5);
    }

    #[test]
    fn di_luar_rentang_dijepit() {
        let tr = Track::Keyframes(vec![
            Keyframe { t: 0.5, v: 10.0, easing: Easing::Linear },
            Keyframe { t: 1.5, v: 20.0, easing: Easing::Linear },
        ]);
        assert_eq!(tr.sample(0.0, 0.0), 10.0);
        assert_eq!(tr.sample(2.0, 0.0), 20.0);
    }

    #[test]
    fn tengah_segmen_linear_setengah_jalan() {
        let tr = Track::Keyframes(vec![
            Keyframe { t: 0.0, v: [0.0, 0.0], easing: Easing::Linear },
            Keyframe { t: 2.0, v: [100.0, 200.0], easing: Easing::Linear },
        ]);
        let tengah = tr.sample(1.0, [0.0, 0.0]);
        assert!((tengah[0] - 50.0).abs() < 1e-4);
        assert!((tengah[1] - 100.0).abs() < 1e-4);
    }

    #[test]
    fn keyframe_tak_terurut_terdeteksi() {
        let tr = Track::Keyframes(vec![
            Keyframe { t: 0.0, v: 0.0, easing: Easing::Linear },
            Keyframe { t: 1.0, v: 0.5, easing: Easing::Linear },
            Keyframe { t: 0.5, v: 1.0, easing: Easing::Linear },
        ]);
        let err = tr.validate().unwrap_err();
        assert_eq!(err.index, 2, "indeks keyframe salah harus akurat");
    }

    #[test]
    fn keyframe_nan_ditolak() {
        let tr = Track::Keyframes(vec![
            Keyframe { t: 0.0, v: 0.0, easing: Easing::Linear },
            Keyframe { t: f64::NAN, v: 1.0, easing: Easing::Linear },
        ]);
        let err = tr.validate().unwrap_err();
        assert_eq!(err.index, 1);
    }
}
