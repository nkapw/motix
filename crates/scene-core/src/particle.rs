//! Partikel deterministik — fungsi murni dari waktu `t`, tanpa state antar frame.
//!
//! Keputusan desain (lihat context.md §4): prinsip proyek adalah
//! `render(scene, t) -> RGBA` sebagai fungsi murni. Simulasi partikel berbasis
//! storage buffer (state GPU antar frame) melanggar prinsip itu dan tidak bisa
//! diuji di `cargo test`, jadi partikel dihitung **closed-form**: partikel ke-i
//! lahir di detik `i / rate`, dan seluruh keadaannya (posisi, ukuran, warna,
//! alpha) adalah rumus tertutup dari `t`. Angka acak per partikel datang dari
//! **hash integer deterministik** `(seed, indeks)` — bukan PRNG ber-state —
//! sehingga urutan evaluasi tidak berpengaruh dan hasilnya identik
//! byte-per-byte di mesin mana pun.

/// Batas jumlah partikel hidup (`rate * life + 1`); divalidasi scene-json.
pub const PARTIKEL_MAKS: u32 = 20_000;

/// Parameter partikel yang sudah diresolusi (warna sudah diparse dari hex).
#[derive(Debug, Clone)]
pub struct ParticleSpec {
    /// Partikel baru per detik.
    pub rate: f32,
    /// Umur partikel dalam detik.
    pub life: f32,
    /// Laju awal minimum (piksel/detik).
    pub speed_min: f32,
    /// Laju awal maksimum (piksel/detik).
    pub speed_max: f32,
    /// Arah dasar dalam derajat layar (0 = kanan, -90 = ke atas).
    pub angle_deg: f32,
    /// Sebaran acak di sekitar arah dasar (derajat, penuh dua sisi).
    pub spread_deg: f32,
    /// Ukuran saat lahir (piksel).
    pub size_start: f32,
    /// Ukuran saat mati (piksel).
    pub size_end: f32,
    /// Percepatan konstan [x, y] piksel/detik².
    pub gravity: [f32; 2],
    /// Warna RGBA saat lahir.
    pub color_start: [f32; 4],
    /// Warna RGBA saat mati.
    pub color_end: [f32; 4],
    /// Kelembutan tepi tambahan (piksel); 0 = lingkaran tegas.
    pub softness: f32,
    /// Benih hash — ganti untuk variasi pola berbeda.
    pub seed: u32,
}

/// Satu partikel hidup pada waktu `t` (posisi pusat, warna RGBA lurus).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Partikel {
    pub pos: [f32; 2],
    pub ukuran: f32,
    /// RGBA lurus (alpha sudah termasuk fade in/out dan alpha warna akhir).
    pub warna: [f32; 4],
    pub kelembutan: f32,
}

/// Hash 64-bit deterministik dua kata (murni operasi integer, lintas platform).
pub fn hash_pasangan(a: u64, b: u64) -> u64 {
    campur64(a ^ b.wrapping_add(0x9e37_79b9_7f4a_7c15))
}

/// SplitMix64 finalizer — bijaksana (well-mixed), operasi integer murni.
fn campur64(mut x: u64) -> u64 {
    x = x.wrapping_mul(0xff51_afd7_ed55_8ccd);
    x ^= x >> 33;
    x = x.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    x ^= x >> 33;
    x = x.wrapping_mul(0xff51_afd7_ed55_8ccd);
    x ^= x >> 33;
    x
}

/// 24 bit atas hash → f32 di [0, 1). Presisi cukup untuk variasi visual.
fn fraksi(h: u64) -> f32 {
    (h >> 40) as f32 / (1u64 << 24) as f32
}

/// Kumpulkan semua partikel hidup pada detik `t` dengan posisi emisi tetap —
/// murni, deterministik.
pub fn sampel_partikel(spec: &ParticleSpec, origin: [f32; 2], t: f64) -> Vec<Partikel> {
    sampel_partikel_jejak(spec, |_| origin, t)
}

/// Kumpulkan semua partikel hidup pada detik `t` dengan posisi emisi dievaluasi
/// pada waktu lahir tiap partikel (`birth_t = i / rate`) — sehingga emitter
/// yang bergerak meninggalkan jejak (trail) alami tanpa kehilangan sifat
/// closed-form deterministik.
pub fn sampel_partikel_jejak<F>(spec: &ParticleSpec, origin_saat: F, t: f64) -> Vec<Partikel>
where
    F: Fn(f64) -> [f32; 2],
{
    let rate = (spec.rate.max(1e-6)) as f64;
    let life = spec.life as f64;
    // Partikel ke-i hidup saat lahir = i/rate memenuhi 0 <= t - lahir <= life.
    let i_awal = (((t - life) * rate).ceil().max(0.0)) as u64;
    let i_akhir = ((t * rate).floor().max(0.0)) as u64;
    let mut out = Vec::new();
    let seed = spec.seed as u64;
    for i in i_awal..=i_akhir {
        let birth_t = i as f64 / rate;
        let age = t - birth_t;
        if !(0.0..=life).contains(&age) {
            continue;
        }
        let origin = origin_saat(birth_t);
        let u = (age / life) as f32;
        // Tiga kata acak bebas per partikel dari benih yang berbeda.
        let r_sudut = fraksi(hash_pasangan(seed, i));
        let r_kec = fraksi(hash_pasangan(seed ^ 0x1234_5678_9abc_def0, i));
        let r_fase = fraksi(hash_pasangan(seed.wrapping_add(0x0abc_de12), i));
        let sudut = (spec.angle_deg + (r_sudut - 0.5) * 2.0 * spec.spread_deg).to_radians();
        let kec = spec.speed_min + (spec.speed_max - spec.speed_min) * r_kec;
        let (sin, cos) = sudut.sin_cos();
        let ag = age as f32;
        let pos = [
            origin[0] + cos * kec * ag + 0.5 * spec.gravity[0] * ag * ag,
            origin[1] + sin * kec * ag + 0.5 * spec.gravity[1] * ag * ag,
        ];
        let ukuran = spec.size_start + (spec.size_end - spec.size_start) * u;
        let alpha_anim = (4.0 * u * (1.0 - u)).clamp(0.0, 1.0) * (0.85 + 0.15 * r_fase);
        let warna = [
            lerp_f(spec.color_start[0], spec.color_end[0], u),
            lerp_f(spec.color_start[1], spec.color_end[1], u),
            lerp_f(spec.color_start[2], spec.color_end[2], u),
            lerp_f(spec.color_start[3], spec.color_end[3], u) * alpha_anim,
        ];
        out.push(Partikel {
            pos,
            ukuran,
            warna,
            kelembutan: spec.softness,
        });
    }
    out
}

fn lerp_f(a: f32, b: f32, p: f32) -> f32 {
    a + (b - a) * p
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec_baku() -> ParticleSpec {
        ParticleSpec {
            rate: 10.0,
            life: 1.0,
            speed_min: 40.0,
            speed_max: 120.0,
            angle_deg: -90.0,
            spread_deg: 30.0,
            size_start: 5.0,
            size_end: 2.0,
            gravity: [0.0, 80.0],
            color_start: [1.0, 0.8, 0.4, 1.0],
            color_end: [1.0, 0.3, 0.3, 1.0],
            softness: 0.5,
            seed: 7,
        }
    }

    #[test]
    fn hash_dan_fraksi_deterministik_dalam_rentang() {
        // Murni operasi integer: hasil wajib sama di panggilan mana pun.
        for i in 0..64u64 {
            let h = hash_pasangan(0xdead_beef, i);
            assert_eq!(h, hash_pasangan(0xdead_beef, i));
            let f = fraksi(h);
            assert!((0.0..1.0).contains(&f), "fraksi {f} di luar [0,1)");
        }
    }

    #[test]
    fn hasil_dua_panggilan_identik_bit_per_bit() {
        let spec = spec_baku();
        let a = sampel_partikel(&spec, [100.0, 200.0], 1.234);
        let b = sampel_partikel(&spec, [100.0, 200.0], 1.234);
        assert_eq!(a.len(), b.len());
        for (pa, pb) in a.iter().zip(b.iter()) {
            assert_eq!(pa.pos[0].to_bits(), pb.pos[0].to_bits());
            assert_eq!(pa.pos[1].to_bits(), pb.pos[1].to_bits());
            assert_eq!(pa.ukuran.to_bits(), pb.ukuran.to_bits());
            assert_eq!(pa.warna, pb.warna);
        }
    }

    #[test]
    fn jendela_partikel_mengikuti_rate_dan_life() {
        let spec = spec_baku(); // rate 10/s, life 1 s
        // t = 2.0: hidup i = 10..=20 -> 11 partikel.
        assert_eq!(sampel_partikel(&spec, [0.0, 0.0], 2.0).len(), 11);
        // t = 0.05: hanya i = 0.
        assert_eq!(sampel_partikel(&spec, [0.0, 0.0], 0.05).len(), 1);
        // Sebelum kehidupan pertama? t >= 0 selalu punya i = 0 (lahir di 0).
        // t = 0 → 1 partikel berumur 0 (alpha anim = 0).
        let d0 = sampel_partikel(&spec, [0.0, 0.0], 0.0);
        assert_eq!(d0.len(), 1);
        assert_eq!(d0[0].warna[3], 0.0);
    }

    #[test]
    fn kinematika_tanpa_sebaran_sesuai_rumus() {
        let mut spec = spec_baku();
        spec.spread_deg = 0.0; // arah persis -90° (ke atas layar, y ke bawah)
        spec.speed_min = 100.0;
        spec.speed_max = 100.0;
        spec.gravity = [0.0, 0.0];
        spec.rate = 2.0; // t=1.25: i=1 lahir 0.5 (age 0.75), i=2 lahir 1.0 (age 0.25)
        let p = &sampel_partikel(&spec, [500.0, 400.0], 1.25)[0]; // age = 0.75
        assert!((p.pos[0] - 500.0).abs() < 1e-4, "x: {}", p.pos[0]);
        // y = 400 + sin(-90°)*100*0.75 = 400 - 75
        assert!((p.pos[1] - 325.0).abs() < 1e-4, "y: {}", p.pos[1]);
        // Gravity 160 px/s², tanpa laju awal: y = 400 + 0.5*160*0.75²
        spec.speed_min = 0.0;
        spec.speed_max = 0.0;
        spec.gravity = [0.0, 160.0];
        let g = &sampel_partikel(&spec, [500.0, 400.0], 1.25)[0];
        let y_harapan = 400.0 + 0.5 * 160.0 * 0.75_f32 * 0.75;
        assert!((g.pos[1] - y_harapan).abs() < 1e-3, "y: {} vs {}", g.pos[1], y_harapan);
    }

    #[test]
    fn ukuran_dan_warna_terinterpolasi_sepanjang_umur() {
        let mut spec = spec_baku();
        spec.spread_deg = 0.0;
        spec.speed_min = 0.0;
        spec.speed_max = 0.0;
        spec.gravity = [0.0, 0.0];
        spec.rate = 1.0; // partikel 0 lahir di t=0
        // age = life = 1.0 → tepat mati? kondisi age <= life → masih ada, u = 1.
        let akhir = &sampel_partikel(&spec, [0.0, 0.0], 1.0)[0];
        assert!((akhir.ukuran - spec.size_end).abs() < 1e-6);
        assert!((akhir.warna[2] - spec.color_end[2]).abs() < 1e-6);
        // Setengah umur: ukuran di tengah, alpha anim mendekati maksimum.
        let tengah = &sampel_partikel(&spec, [0.0, 0.0], 0.5)[0];
        assert!((tengah.ukuran - 3.5).abs() < 1e-6, "ukuran: {}", tengah.ukuran);
        assert!(tengah.warna[3] > 0.9, "alpha tengah: {}", tengah.warna[3]);
    }

    #[test]
    fn seed_berbeda_memberi_pola_berbeda() {
        let mut a = spec_baku();
        let mut b = spec_baku();
        a.spread_deg = 90.0;
        b.spread_deg = 90.0;
        b.seed = 99;
        let pa = sampel_partikel(&a, [0.0, 0.0], 0.4);
        let pb = sampel_partikel(&b, [0.0, 0.0], 0.4);
        assert_eq!(pa.len(), pb.len());
        let beda = pa
            .iter()
            .zip(pb.iter())
            .filter(|(x, y)| (x.pos[0] - y.pos[0]).abs() > 1e-3)
            .count();
        assert!(beda > 0, "seed berbeda harus menggeser posisi");
    }

    #[test]
    fn emitter_bergerak_meninggalkan_jejak_berdasarkan_waktu_lahir() {
        let mut spec = spec_baku();
        spec.rate = 2.0; // lahir di t=0.0, 0.5, 1.0
        spec.life = 1.5;
        spec.speed_min = 0.0;
        spec.speed_max = 0.0;
        spec.gravity = [0.0, 0.0];
        // Emitter bergerak linear x = 100 * t.
        let hasil = sampel_partikel_jejak(&spec, |bt| [100.0 * bt as f32, 50.0], 1.0);
        assert_eq!(hasil.len(), 3);
        assert!((hasil[0].pos[0] - 0.0).abs() < 1e-4, "partikel t=0 harus tetap di x=0");
        assert!((hasil[1].pos[0] - 50.0).abs() < 1e-4, "partikel t=0.5 harus di x=50");
        assert!((hasil[2].pos[0] - 100.0).abs() < 1e-4, "partikel t=1.0 harus di x=100");
    }
}
