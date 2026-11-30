//! scene-core — graf scene + timeline deterministik, tanpa ketergantungan GPU.
//!
//! Prinsip utama ala Remotion: render adalah fungsi murni `sample(scene, t)`.
//! Tipe-tipe di sini juga tipe serialisasi JSON (derive `serde`), sehingga
//! `scene-json` tinggal membungkus parsing + pesan galat yang ramah agen.

pub mod easing;
pub mod particle;
pub mod track;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use track::Track;

/// Batas lapisan ber-efek per scene/frame (dipakai bersama oleh `scene-json`
/// untuk validasi dini dan `motion-render` untuk alokasi slot uniform dinamis).
pub const MAKS_LAPISAN_EFEK: usize = 32;

/// Kanvas output dan tempo waktu.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Scene {
    /// Lebar kanvas dalam piksel.
    pub width: u32,
    /// Tinggi kanvas dalam piksel.
    pub height: u32,
    /// Frame per detik (mis. 30 atau 60).
    pub fps: u32,
    /// Durasi total dalam detik.
    pub duration: f64,
    /// Warna latar, contoh: "#0b1220" atau "#rrggbbaa".
    #[serde(default = "default_background")]
    pub background: String,
    /// Lapisan-lapisan; digambar berurutan dari pertama (paling bawah) ke terakhir.
    #[serde(default)]
    pub layers: Vec<Layer>,
}

fn default_background() -> String {
    "#10141f".to_string()
}

/// Satu lapisan visual. Posisi lapisan adalah titik pusatnya dalam piksel kanvas.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Layer {
    /// Pengenal unik dalam scene; dipakai pesan galat dan debugging.
    pub id: String,
    /// Bentuk lapisan: rect / circle / text.
    pub shape: Shape,
    /// Jejak posisi pusat [x, y] terhadap waktu (default: [0, 0]).
    #[serde(default)]
    pub position: Track<[f32; 2]>,
    /// Jejak rotasi dalam derajat terhadap waktu (default: 0).
    #[serde(default)]
    pub rotation: Track<f32>,
    /// Jejak skala seragam terhadap waktu, 1.0 = ukuran asli (default: 1).
    #[serde(default)]
    pub scale: Track<f32>,
    /// Jejak keburaman 0.0-1.0 terhadap waktu (default: 1).
    #[serde(default)]
    pub opacity: Track<f32>,
    /// Efek pasca-proses per lapisan (fase 3): blur / glow / drop_shadow.
    /// Maksimal tiga item, satu per jenis; lapisan ber-efek dirender ke
    /// buffer terpisah lalu dikanvas ulang (lihat README Bagian Efek).
    #[serde(default)]
    pub effects: Vec<Effect>,
}

/// Efek pasca-proses per lapisan. Semua parameter statis (dianimasikan lewat
/// `opacity`/`scale` lapisan). Radius dalam piksel kanvas.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Effect {
    /// Kabutkan raster lapisan (Gaussian separable dua pass di compute shader).
    Blur {
        /// Radius kabut dalam piksel (0 < radius <= 40).
        radius: f32,
    },
    /// Cahaya berpendar di sekeliling raster lapisan (bloom aditif).
    Glow {
        /// Radius pendaran dalam piksel (0 < radius <= 40).
        radius: f32,
        /// Kekuatan pendaran 0-5 (default 0.8).
        #[serde(default = "default_intensitas_glow")]
        intensity: f32,
        /// Warna cahaya hex (default putih).
        #[serde(default = "default_fill")]
        color: String,
    },
    /// Bayangan di bawah raster lapisan, dari siluet yang di-blur lalu digeser.
    DropShadow {
        /// Radius kabut bayangan dalam piksel (0 < radius <= 40).
        radius: f32,
        /// Geseran bayangan [x, y] piksel (y positif = ke bawah).
        #[serde(default)]
        offset: [f32; 2],
        /// Warna bayangan hex; alpha di hex mengatur kepekatan (default hitam).
        #[serde(default = "default_warna_bayangan")]
        color: String,
    },
}

fn default_intensitas_glow() -> f32 {
    0.8
}

fn default_warna_bayangan() -> String {
    "#000000".to_string()
}

/// Perataan horizontal teks terhadap titik jangkar lapisan.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TextAlign {
    /// Tepi kiri teks berada di x jangkar (default).
    #[default]
    Left,
    /// Teks dipusatkan pada x jangkar.
    Center,
    /// Tepi kanan teks berada di x jangkar.
    Right,
}

/// Bentuk primitif yang sudah didukung renderer.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Shape {
    /// Persegi panjang (opsional sudut membulat).
    Rect {
        width: f32,
        height: f32,
        #[serde(default)]
        radius: f32,
        fill: String,
    },
    /// Lingkaran.
    Circle { radius: f32, fill: String },
    /// Blok teks (fase 2). Jangkar: `position` = titik baseline baris pertama;
    /// `align` menentukan sisi mana teks diletakkan relatif terhadap x jangkar.
    /// Rotasi/skala/opasitas lapisan berlaku pada seluruh blok.
    Text {
        /// Isi teks; '\n' memulai baris baru. Tidak boleh kosong.
        content: String,
        /// Path file font .ttf/.otf (boleh relatif terhadap file scene JSON).
        font: String,
        /// Ukuran font (em) dalam piksel.
        size: f32,
        /// Warna teks hex (default putih).
        #[serde(default = "default_fill")]
        fill: String,
        /// Perataan terhadap jangkar (default "left").
        #[serde(default)]
        align: TextAlign,
        /// Batas lebar baris dalam piksel sebelum dibungkus; 0 = tanpa batas.
        #[serde(default)]
        max_width: f32,
    },
    /// Pelepas partikel deterministik (fase 3). Titik emisinya = `position`
    /// lapisan (ikut rotasi/skala/opasitas lapisan). Semua field punya nilai
    /// bawaan — `"shape": {"type": "particle"}` sah tanpa parameter tambahan.
    Particle {
        /// Partikel baru per detik (default 60).
        #[serde(default = "default_partikel_rate")]
        rate: f32,
        /// Umur tiap partikel dalam detik (default 1.2).
        #[serde(default = "default_partikel_life")]
        life: f32,
        /// Laju awal minimum piksel/detik (default 40).
        #[serde(default = "default_partikel_speed_min")]
        speed_min: f32,
        /// Laju awal maksimum piksel/detik (default 120).
        #[serde(default = "default_partikel_speed_max")]
        speed_max: f32,
        /// Arah dasar derajat layar; 0 = kanan, -90 = ke atas (default -90).
        #[serde(default = "default_partikel_angle")]
        angle: f32,
        /// Sebaran acak dua sisi di sekitar arah, derajat (default 30).
        #[serde(default = "default_partikel_spread")]
        spread: f32,
        /// Ukuran saat lahir, piksel (default 5).
        #[serde(default = "default_partikel_size_start")]
        size_start: f32,
        /// Ukuran saat mati, piksel (default 2).
        #[serde(default = "default_partikel_size_end")]
        size_end: f32,
        /// Percepatan konstan [x, y] piksel/detik² (default [0, 80] jatuh ringan).
        #[serde(default = "default_partikel_gravity")]
        gravity: [f32; 2],
        /// Warna saat lahir, hex (default "#ffd166").
        #[serde(default = "default_partikel_warna_awal")]
        color_start: String,
        /// Warna saat mati, hex (default "#ff5d5d").
        #[serde(default = "default_partikel_warna_akhir")]
        color_end: String,
        /// Kelembutan tepi 0-1 relatif ukuran; 0 = lingkaran tegas (default 0.5).
        #[serde(default = "default_partikel_softness")]
        softness: f32,
        /// Benih pola acak; scene lain dengan seed berbeda = pola berbeda (default 1).
        #[serde(default = "default_partikel_seed")]
        seed: u32,
    },
}

fn default_partikel_rate() -> f32 {
    60.0
}
fn default_partikel_life() -> f32 {
    1.2
}
fn default_partikel_speed_min() -> f32 {
    40.0
}
fn default_partikel_speed_max() -> f32 {
    120.0
}
fn default_partikel_angle() -> f32 {
    -90.0
}
fn default_partikel_spread() -> f32 {
    30.0
}
fn default_partikel_size_start() -> f32 {
    5.0
}
fn default_partikel_size_end() -> f32 {
    2.0
}
fn default_partikel_gravity() -> [f32; 2] {
    [0.0, 80.0]
}
fn default_partikel_warna_awal() -> String {
    "#ffd166".to_string()
}
fn default_partikel_warna_akhir() -> String {
    "#ff5d5d".to_string()
}
fn default_partikel_softness() -> f32 {
    0.5
}
fn default_partikel_seed() -> u32 {
    1
}

fn default_fill() -> String {
    "#ffffff".to_string()
}

/// Warna RGBA linear 0.0-1.0, hasil parse hex.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Color(pub [f32; 4]);

impl Color {
    pub fn to_array(self) -> [f32; 4] {
        self.0
    }
}

/// Parse warna hex "#rgb", "#rrggbb", atau "#rrggbbaa".
/// Kembali `Err((string_asal, alasan))` agar pemanggil bisa membuat
/// pesan galat yang menyebut lokasi di JSON.
pub fn parse_color_hex(s: &str) -> Result<Color, String> {
    let hex = s
        .strip_prefix('#')
        .ok_or_else(|| format!("warna '{s}' harus diawali '#', contoh '#0b1220'"))?;
    let (r, g, b, a) = match hex.len() {
        3 => {
            let mut v = [0u8; 3];
            for (i, c) in hex.chars().enumerate() {
                let d = c
                    .to_digit(16)
                    .ok_or("bukan digit heksadesimal")? as u8;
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
        n => return Err(format!("panjang warna {n} tidak dikenal; pakai #rgb, #rrggbb, atau #rrggbbaa")),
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
                .map_err(|_| "pasangan digit heksadesimal tidak sah".to_string())
        })
        .collect()
}

/// Keadaan satu lapisan pada waktu t — hasil evaluasi deterministik.
#[derive(Debug, Clone, Copy)]
pub struct LayerState {
    /// Pusat lapisan dalam piksel kanvas.
    pub position: [f32; 2],
    /// Rotasi dalam radian.
    pub rotation: f32,
    /// Skala seragam.
    pub scale: f32,
    /// Keburaman 0.0-1.0.
    pub opacity: f32,
}

impl Layer {
    /// Evaluasi murni: keadaan lapisan pada detik `t`.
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
    /// Jumlah total frame (dibulatkan ke bawah) yang harus dirender.
    pub fn frame_count(&self) -> u32 {
        ((self.duration * self.fps as f64).floor() as u32).max(1)
    }

    /// Waktu detik untuk frame ke-i.
    pub fn time_of_frame(&self, frame: u32) -> f64 {
        frame as f64 / self.fps as f64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn warna_diparse_dengan_benar() {
        let c = parse_color_hex("#2d7ab3").unwrap();
        assert!((c.0[0] - 45.0 / 255.0).abs() < 1e-6);
        assert!((c.0[3] - 1.0).abs() < 1e-6);
        let pendek = parse_color_hex("#abc").unwrap();
        assert!((pendek.0[2] - 0xCC as f32 / 255.0).abs() < 1e-6);
        assert!(parse_color_hex("0b1220").is_err());
    }

    #[test]
    fn jumlah_frame_dihitung_deterministik() {
        let s = Scene {
            width: 1280,
            height: 720,
            fps: 30,
            duration: 2.0,
            background: default_background(),
            layers: vec![],
        };
        assert_eq!(s.frame_count(), 60);
        assert!((s.time_of_frame(30) - 1.0).abs() < 1e-9);
    }
}
