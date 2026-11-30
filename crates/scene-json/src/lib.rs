//! scene-json — memuat scene dari JSON murni dengan pesan galat yang didesain
//! untuk konsumsi LLM/agen: lokasi `baris:kolom`, path JSON lengkap, penyebutan
//! field/lapisan, dan saran perbaikan, bukan stack trace.
//!
//! Juga menyediakan [`json_schema`] yang dihasilkan otomatis dari struct
//! `scene-core` lewat `schemars` sebagai kontrak mesin-terbaca untuk agen.

use scene_core::easing::Easing;
use scene_core::particle::PARTIKEL_MAKS;
use scene_core::track::Track;
use scene_core::{parse_color_hex, Effect, Layer, Scene, Shape, MAKS_LAPISAN_EFEK};
use serde_json::Value;
use std::path::Path;
use thiserror::Error;

/// Batas aman dimensi kanvas (hingga 8K UHD) untuk mencegah OOM akibat salah ketik agen.
pub const DIMENSI_MAKS: u32 = 7680;
/// Batas aman FPS.
pub const FPS_MAKS: u32 = 240;
/// Batas aman durasi scene dalam detik (1 jam).
pub const DURASI_MAKS: f64 = 3600.0;
/// Batas aman jumlah lapisan per scene.
pub const LAPISAN_MAKS: usize = 1024;
/// Batas aman ukuran font dalam piksel (agar muat di atlas 4096).
pub const UKURAN_FONT_MAKS: f32 = 2048.0;
/// Batas aman panjang string teks per lapisan (byte).
pub const TEKS_MAKS_BYTE: usize = 16_384;

#[derive(Debug, Error)]
#[error("{pesan}")]
pub struct SceneError {
    /// Pesan satu-dua kalimat: apa yang salah + di mana + saran perbaikan.
    pub pesan: String,
}

impl SceneError {
    fn baru(pesan: impl Into<String>) -> Self {
        Self { pesan: pesan.into() }
    }
}

/// Hasilkan JSON Schema resmi (draft 2020-12) langsung dari definisi tipe
/// [`Scene`] di `scene-core` (otomatis sinkron dengan kode, bukan ketik manual).
pub fn json_schema() -> String {
    let schema = schemars::schema_for!(Scene);
    serde_json::to_string_pretty(&schema).expect("serialisasi JSON Schema selalu sah")
}

/// Parse JSON string menjadi `Scene`.
///
/// Galat selalu satu baris dan menyertakan lokasi `baris:kolom` asli + path JSON
/// (lewat `serde_path_to_error`) + saran perbaikan.
pub fn parse_scene(json: &str) -> Result<Scene, SceneError> {
    let mut de = serde_json::Deserializer::from_str(json);
    let scene: Scene = serde_path_to_error::deserialize(&mut de).map_err(|e| {
        let inner = e.inner();
        let path = e.path().to_string();
        SceneError::baru(format!(
            "{}{}{}",
            lokasi_prefix(inner),
            path_prefix(&path),
            rapihkan_pesan(inner)
        ))
    })?;

    // Periksa kunci asing pada enum internally-tagged (`Shape`, `Effect`) yang
    // tidak dapat memakai `deny_unknown_fields` bawaan serde.
    let nilai: Value = serde_json::from_str(json)
        .map_err(|e| SceneError::baru(format!("JSON tidak sah: {e}")))?;
    validasi_kunci(&nilai)?;

    validasi_semantik(&scene)?;
    Ok(scene)
}

/// Parse scene dari file: setelah parse, path font pada lapisan teks
/// diresolusi terhadap direktori file scene, lalu tiap font diverifikasi
/// bisa diparse — jadi `motion validate` menangkap font rusak/hilang
/// sebelum GPU disentuh.
pub fn parse_scene_file(path: &str) -> Result<Scene, SceneError> {
    let json = std::fs::read_to_string(path)
        .map_err(|e| SceneError::baru(format!("tidak bisa membaca '{path}': {e}")))?;
    let mut scene = parse_scene(&json)?;
    let dasar = Path::new(path).parent().unwrap_or(Path::new("."));
    for lapisan in &mut scene.layers {
        if let Shape::Text { font, .. } = &mut lapisan.shape {
            if !Path::new(&font).is_absolute() {
                *font = dasar.join(&font).to_string_lossy().into_owned();
            }
        }
    }
    for lapisan in &scene.layers {
        if let Shape::Text { font, .. } = &lapisan.shape {
            motion_text::FontFace::dari_file(font).map_err(|e| {
                SceneError::baru(format!("lapisan '{}': {e}", lapisan.id))
            })?;
        }
    }
    Ok(scene)
}

/// Parse dari `serde_json::Value` (untuk agen yang membangun JSON secara programatik).
pub fn dari_value(nilai: &Value) -> Result<Scene, SceneError> {
    validasi_kunci(nilai)?;
    let scene: Scene = serde_path_to_error::deserialize(nilai).map_err(|e| {
        let inner = e.inner();
        let path = e.path().to_string();
        SceneError::baru(format!(
            "{}{}{}",
            lokasi_prefix(inner),
            path_prefix(&path),
            rapihkan_pesan(inner)
        ))
    })?;

    validasi_semantik(&scene)?;
    Ok(scene)
}

/// Enum internally-tagged (`Shape`, `Effect`) tidak mendukung `deny_unknown_fields`
/// serde, jadi kunci asing diperiksa secara eksplisit dari `Value`.
fn validasi_kunci(nilai: &Value) -> Result<(), SceneError> {
    const KUNCI_SHAPE: [&str; 5] = ["type", "width", "height", "radius", "fill"];
    const KUNCI_SHAPE_TEKS: [&str; 7] =
        ["type", "content", "font", "size", "fill", "align", "max_width"];
    const KUNCI_SHAPE_PARTIKEL: [&str; 14] = [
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
    const KUNCI_KEYFRAME: [&str; 3] = ["t", "v", "easing"];
    const KUNCI_EFEK_BLUR: [&str; 2] = ["type", "radius"];
    const KUNCI_EFEK_GLOW: [&str; 4] = ["type", "radius", "intensity", "color"];
    const KUNCI_EFEK_BAYANGAN: [&str; 4] = ["type", "radius", "offset", "color"];

    for lapisan in nilai
        .get("layers")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let id_lapisan = lapisan.get("id").and_then(Value::as_str).unwrap_or("?");
        if let Some(shape) = lapisan.get("shape") {
            let kunci_sah: &[&str] = match shape.get("type").and_then(Value::as_str) {
                Some("rect") => &KUNCI_SHAPE,
                Some("circle") => &["type", "radius", "fill"],
                Some("text") => &KUNCI_SHAPE_TEKS,
                Some("particle") => &KUNCI_SHAPE_PARTIKEL,
                _ => &[],
            };
            if !kunci_sah.is_empty() {
                if let Some(obj) = shape.as_object() {
                    for kunci in obj.keys() {
                        if !kunci_sah.contains(&kunci.as_str()) {
                            return Err(SceneError::baru(format!(
                                "field '{kunci}' tidak dikenal pada shape lapisan '{id_lapisan}'. \
                                 Field sah: {}",
                                kunci_sah.join(", ")
                            )));
                        }
                    }
                }
            }
        }
        if let Some(effects) = lapisan.get("effects").and_then(Value::as_array) {
            for efek in effects {
                let kunci_sah: &[&str] = match efek.get("type").and_then(Value::as_str) {
                    Some("blur") => &KUNCI_EFEK_BLUR,
                    Some("glow") => &KUNCI_EFEK_GLOW,
                    Some("drop_shadow") => &KUNCI_EFEK_BAYANGAN,
                    _ => &[],
                };
                if !kunci_sah.is_empty() {
                    if let Some(obj) = efek.as_object() {
                        for kunci in obj.keys() {
                            if !kunci_sah.contains(&kunci.as_str()) {
                                return Err(SceneError::baru(format!(
                                    "field '{kunci}' tidak dikenal pada efek lapisan '{id_lapisan}'. \
                                     Field sah: {}",
                                    kunci_sah.join(", ")
                                )));
                            }
                        }
                    }
                }
            }
        }
        for properti in ["position", "rotation", "scale", "opacity"] {
            if let Some(kf) = lapisan.get(properti).and_then(Value::as_array) {
                for item in kf {
                    if let Some(obj) = item.as_object() {
                        for kunci in obj.keys() {
                            if !KUNCI_KEYFRAME.contains(&kunci.as_str()) {
                                return Err(SceneError::baru(format!(
                                    "field '{kunci}' tidak dikenal pada keyframe {properti} \
                                     lapisan '{id_lapisan}'. Field sah: t, v, easing"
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

fn lokasi_prefix(e: &serde_json::Error) -> String {
    if e.line() > 0 {
        format!("baris {} kolom {}: ", e.line(), e.column())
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

/// Terjemahkan pesan serde yang berbahasa Inggris-teknis menjadi
/// pesan ringkas Indonesia + saran. Agen hanya butuh kalimat pertama.
fn rapihkan_pesan(e: &serde_json::Error) -> String {
    let mentah = e.to_string();
    let bersih = mentah
        .lines()
        .next()
        .unwrap_or(&mentah)
        .split(" at line")
        .next()
        .unwrap_or(&mentah)
        .to_string();
    if bersih.contains("unknown field") {
        format!("{bersih}. Periksa ejaan nama field; jalankan `motion schema` untuk melihat skema lengkap")
    } else if bersih.contains("missing field") {
        format!("{bersih}. Tambahkan field wajib tersebut pada lapisan/scene yang disebut")
    } else if bersih.contains("invalid type") {
        format!("{bersih}. Sesuaikan tipe nilai (angka tanpa kutip, string dengan kutip)")
    } else if bersih.contains("expected") || bersih.contains("EOF") || bersih.contains("trailing") {
        format!("JSON tidak sah: {bersih}. Periksa koma/kurung di sekitar lokasi yang disebut")
    } else {
        bersih
    }
}

/// Validasi yang tidak bisa dinyatakan oleh tipe: warna hex, rentang nilai,
/// batas sumber daya, dan konsistensi durasi/track.
fn validasi_semantik(scene: &Scene) -> Result<(), SceneError> {
    if scene.width == 0 || scene.height == 0 {
        return Err(SceneError::baru(
            "scene.width/height tidak boleh 0. Tetapkan ukuran kanvas dalam piksel, mis. 1280x720",
        ));
    }
    if scene.width > DIMENSI_MAKS || scene.height > DIMENSI_MAKS {
        return Err(SceneError::baru(format!(
            "scene.width/height ({}x{}) melebihi batas maksimum {DIMENSI_MAKS}x{DIMENSI_MAKS} piksel",
            scene.width, scene.height
        )));
    }
    if scene.fps == 0 || scene.fps > FPS_MAKS {
        return Err(SceneError::baru(format!(
            "scene.fps harus dalam 1..={FPS_MAKS}, dapat {}. Gunakan 30 atau 60",
            scene.fps
        )));
    }
    if !scene.duration.is_finite() || scene.duration <= 0.0 || scene.duration > DURASI_MAKS {
        return Err(SceneError::baru(format!(
            "scene.duration harus 0 < duration <= {DURASI_MAKS} detik, dapat {}",
            scene.duration
        )));
    }
    if scene.layers.len() > LAPISAN_MAKS {
        return Err(SceneError::baru(format!(
            "jumlah lapisan ({}) melebihi batas {LAPISAN_MAKS} per scene",
            scene.layers.len()
        )));
    }
    parse_color_hex(&scene.background)
        .map_err(|alasan| SceneError::baru(format!("scene.background tidak sah: {alasan}")))?;

    let mut id_pernah = std::collections::HashSet::new();
    let mut jumlah_lapisan_efek = 0usize;
    for lapisan in &scene.layers {
        validasi_lapisan(lapisan)?;
        if !id_pernah.insert(&lapisan.id) {
            return Err(SceneError::baru(format!(
                "id lapisan '{}' duplikat. Gunakan id unik agar pesan galat bisa menunjuk lapisan yang tepat",
                lapisan.id
            )));
        }
        if !lapisan.effects.is_empty() {
            jumlah_lapisan_efek += 1;
        }
        match &lapisan.shape {
            Shape::Rect { width, height, radius, fill } => {
                if !width.is_finite() || !height.is_finite() || *width <= 0.0 || *height <= 0.0 {
                    return Err(SceneError::baru(format!(
                        "lapisan '{}': rect width/height harus angka berhingga > 0",
                        lapisan.id
                    )));
                }
                if !radius.is_finite() || *radius < 0.0 {
                    return Err(SceneError::baru(format!(
                        "lapisan '{}': rect radius harus >= 0, dapat {radius}",
                        lapisan.id
                    )));
                }
                validasi_warna(lapisan, "fill", fill)?;
            }
            Shape::Circle { radius, fill } => {
                if !radius.is_finite() || *radius <= 0.0 {
                    return Err(SceneError::baru(format!(
                        "lapisan '{}': circle radius harus angka berhingga > 0",
                        lapisan.id
                    )));
                }
                validasi_warna(lapisan, "fill", fill)?;
            }
            Shape::Text { content, size, fill, max_width, .. } => {
                if content.trim().is_empty() {
                    return Err(SceneError::baru(format!(
                        "lapisan '{}': content teks tidak boleh kosong. Isi teks yang ingin ditampilkan, mis. \"Halo Dunia\"",
                        lapisan.id
                    )));
                }
                if content.len() > TEKS_MAKS_BYTE {
                    return Err(SceneError::baru(format!(
                        "lapisan '{}': content teks terlalu panjang ({} byte, maksimum {TEKS_MAKS_BYTE} byte)",
                        lapisan.id,
                        content.len()
                    )));
                }
                if !size.is_finite() || *size <= 0.0 || *size > UKURAN_FONT_MAKS {
                    return Err(SceneError::baru(format!(
                        "lapisan '{}': size font harus 0 < size <= {UKURAN_FONT_MAKS} piksel, dapat {size}",
                        lapisan.id
                    )));
                }
                if !max_width.is_finite() || *max_width < 0.0 {
                    return Err(SceneError::baru(format!(
                        "lapisan '{}': max_width harus >= 0 (0 = tanpa pembungkusan)",
                        lapisan.id
                    )));
                }
                validasi_warna(lapisan, "fill", fill)?;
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
                validasi_parameter_partikel(
                    lapisan, rate, life, speed_min, speed_max, angle, spread, size_start, size_end,
                    gravity, softness,
                )?;
                validasi_warna(lapisan, "color_start", color_start)?;
                validasi_warna(lapisan, "color_end", color_end)?;
            }
        }
        validasi_efek(lapisan)?;
    }

    if jumlah_lapisan_efek > MAKS_LAPISAN_EFEK {
        return Err(SceneError::baru(format!(
            "scene punya {jumlah_lapisan_efek} lapisan ber-efek, melebihi batas {MAKS_LAPISAN_EFEK}. Kurangi jumlah lapisan dengan field effects"
        )));
    }
    Ok(())
}

/// Rentang sah radius efek (piksel). Kernel blur dibatasi 64 tap di shader,
/// jadi radius di atas 40 hanya akan terpotong — lebih baik ditolak agar
/// hasil render sesuai harapan agen.
const RADIUS_EFEK_MAKS: f32 = 40.0;

fn validasi_radius_efek(lapisan: &Layer, radius: f32, nama: &str) -> Result<(), SceneError> {
    if !radius.is_finite() || radius <= 0.0 || radius > RADIUS_EFEK_MAKS {
        return Err(SceneError::baru(format!(
            "lapisan '{}': efek {nama} radius harus 0 < radius <= {RADIUS_EFEK_MAKS} piksel, dapat {radius}",
            lapisan.id
        )));
    }
    Ok(())
}

/// Efek per lapisan: maksimal tiga, satu per jenis, rentang parameter masuk akal.
fn validasi_efek(lapisan: &Layer) -> Result<(), SceneError> {
    if lapisan.effects.len() > 3 {
        return Err(SceneError::baru(format!(
            "lapisan '{}': maksimal 3 efek per lapisan (satu blur, satu glow, satu drop_shadow), dapat {}",
            lapisan.id,
            lapisan.effects.len()
        )));
    }
    let mut jenis: std::collections::HashSet<&'static str> = std::collections::HashSet::new();
    for efek in &lapisan.effects {
        let tipe: &'static str = match efek {
            Effect::Blur { radius } => {
                validasi_radius_efek(lapisan, *radius, "blur")?;
                "blur"
            }
            Effect::Glow { radius, intensity, color } => {
                validasi_radius_efek(lapisan, *radius, "glow")?;
                if !intensity.is_finite() || *intensity <= 0.0 || *intensity > 5.0 {
                    return Err(SceneError::baru(format!(
                        "lapisan '{}': glow intensity harus 0 < intensity <= 5, dapat {intensity}",
                        lapisan.id
                    )));
                }
                validasi_warna(lapisan, "glow.color", color)?;
                "glow"
            }
            Effect::DropShadow { radius, offset, color } => {
                validasi_radius_efek(lapisan, *radius, "drop_shadow")?;
                if !offset[0].is_finite() || !offset[1].is_finite() {
                    return Err(SceneError::baru(format!(
                        "lapisan '{}': drop_shadow offset harus dua angka berhingga [x, y], dapat {:?}",
                        lapisan.id, offset
                    )));
                }
                validasi_warna(lapisan, "drop_shadow.color", color)?;
                "drop_shadow"
            }
        };
        if !jenis.insert(tipe) {
            return Err(SceneError::baru(format!(
                "lapisan '{}': efek '{tipe}' muncul lebih dari sekali. Satu jenis hanya boleh satu — gabungkan parameternya",
                lapisan.id
            )));
        }
    }
    Ok(())
}

/// Partikel: batasi jumlah hidup (`rate * life`) dan rentang angka agar
/// kesalahan ketik agen tidak menghasilkan jutaan instans atau NaN.
#[allow(clippy::too_many_arguments)]
fn validasi_parameter_partikel(
    lapisan: &Layer,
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
    let cek_finite = |nama: &str, v: f32, syarat: &dyn Fn(f32) -> bool, saran: &str| {
        if !v.is_finite() || !syarat(v) {
            Err(SceneError::baru(format!(
                "lapisan '{}': partikel {nama} tidak sah ({v}). {saran}",
                lapisan.id
            )))
        } else {
            Ok(())
        }
    };
    cek_finite("rate", *rate, &|v| v > 0.0, "rate harus > 0 (partikel per detik), mis. 60")?;
    cek_finite("life", *life, &|v| v > 0.0, "life harus > 0 (detik), mis. 1.2")?;
    let hidup = *rate * *life + 1.0;
    if !hidup.is_finite() || hidup > PARTIKEL_MAKS as f32 {
        return Err(SceneError::baru(format!(
            "lapisan '{}': partikel rate*life = {hidup:.0} melebihi batas {PARTIKEL_MAKS} partikel hidup. Turunkan rate atau life",
            lapisan.id
        )));
    }
    cek_finite("speed_min", *speed_min, &|v| v >= 0.0, "speed_min harus >= 0")?;
    cek_finite("speed_max", *speed_max, &|v| v >= 0.0, "speed_max harus >= 0")?;
    if speed_min > speed_max {
        return Err(SceneError::baru(format!(
            "lapisan '{}': partikel speed_min ({speed_min}) > speed_max ({speed_max}). Tukar keduanya",
            lapisan.id
        )));
    }
    cek_finite("angle", *angle, &|_| true, "angle harus angka berhingga (derajat)")?;
    cek_finite("spread", *spread, &|v| v >= 0.0, "spread harus >= 0 (derajat)")?;
    cek_finite("size_start", *size_start, &|v| v > 0.0, "size_start harus > 0 piksel")?;
    cek_finite("size_end", *size_end, &|v| v > 0.0, "size_end harus > 0 piksel")?;
    if !gravity[0].is_finite() || !gravity[1].is_finite() {
        return Err(SceneError::baru(format!(
            "lapisan '{}': partikel gravity harus dua angka berhingga [x, y]",
            lapisan.id
        )));
    }
    cek_finite("softness", *softness, &|v| (0.0..=4.0).contains(&v), "softness harus 0-4")?;
    Ok(())
}

fn validasi_warna(lapisan: &Layer, field: &str, warna: &str) -> Result<(), SceneError> {
    parse_color_hex(warna).map_err(|alasan| {
        SceneError::baru(format!("lapisan '{}': {field} tidak sah: {alasan}", lapisan.id))
    })?;
    Ok(())
}

fn validasi_easing(lapisan: &Layer, properti: &str, idx: usize, easing: Easing) -> Result<(), SceneError> {
    match easing {
        Easing::CubicBezier { x1, y1, x2, y2 } => {
            if !x1.is_finite() || !y1.is_finite() || !x2.is_finite() || !y2.is_finite() {
                return Err(SceneError::baru(format!(
                    "lapisan '{}': keyframe #{idx} {properti} cubic_bezier harus angka berhingga",
                    lapisan.id
                )));
            }
            if !(0.0..=1.0).contains(&x1) || !(0.0..=1.0).contains(&x2) {
                return Err(SceneError::baru(format!(
                    "lapisan '{}': keyframe #{idx} {properti} cubic_bezier x1 ({x1}) dan x2 ({x2}) harus dalam 0.0..=1.0",
                    lapisan.id
                )));
            }
        }
        Easing::Spring { stiffness, damping } => {
            if !stiffness.is_finite() || stiffness <= 0.0 {
                return Err(SceneError::baru(format!(
                    "lapisan '{}': keyframe #{idx} {properti} spring stiffness harus > 0, dapat {stiffness}",
                    lapisan.id
                )));
            }
            if !damping.is_finite() || damping < 0.0 {
                return Err(SceneError::baru(format!(
                    "lapisan '{}': keyframe #{idx} {properti} spring damping harus >= 0, dapat {damping}",
                    lapisan.id
                )));
            }
        }
        _ => {}
    }
    Ok(())
}

fn validasi_track_f32(lapisan: &Layer, properti: &str, track: &Track<f32>) -> Result<(), SceneError> {
    track.validate().map_err(|e| {
        SceneError::baru(format!(
            "lapisan '{}': keyframe #{} {properti} tidak terurut berdasarkan `t`",
            lapisan.id, e.index
        ))
    })?;
    match track {
        Track::Const(v) => {
            if !v.is_finite() {
                return Err(SceneError::baru(format!(
                    "lapisan '{}': konstanta {properti} harus angka berhingga",
                    lapisan.id
                )));
            }
        }
        Track::Keyframes(kf) => {
            for (idx, item) in kf.iter().enumerate() {
                if !item.v.is_finite() {
                    return Err(SceneError::baru(format!(
                        "lapisan '{}': keyframe #{idx} {properti} nilai harus angka berhingga",
                        lapisan.id
                    )));
                }
                validasi_easing(lapisan, properti, idx, item.easing)?;
            }
        }
    }
    Ok(())
}

fn validasi_track_vec2(
    lapisan: &Layer,
    properti: &str,
    track: &Track<[f32; 2]>,
) -> Result<(), SceneError> {
    track.validate().map_err(|e| {
        SceneError::baru(format!(
            "lapisan '{}': keyframe #{} {properti} tidak terurut berdasarkan `t`",
            lapisan.id, e.index
        ))
    })?;
    match track {
        Track::Const(v) => {
            if !v[0].is_finite() || !v[1].is_finite() {
                return Err(SceneError::baru(format!(
                    "lapisan '{}': konstanta {properti} harus dua angka berhingga [x, y]",
                    lapisan.id
                )));
            }
        }
        Track::Keyframes(kf) => {
            for (idx, item) in kf.iter().enumerate() {
                if !item.v[0].is_finite() || !item.v[1].is_finite() {
                    return Err(SceneError::baru(format!(
                        "lapisan '{}': keyframe #{idx} {properti} nilai harus dua angka berhingga [x, y]",
                        lapisan.id
                    )));
                }
                validasi_easing(lapisan, properti, idx, item.easing)?;
            }
        }
    }
    Ok(())
}

fn validasi_lapisan(lapisan: &Layer) -> Result<(), SceneError> {
    validasi_track_vec2(lapisan, "position", &lapisan.position)?;
    validasi_track_f32(lapisan, "rotation", &lapisan.rotation)?;
    validasi_track_f32(lapisan, "scale", &lapisan.scale)?;
    validasi_track_f32(lapisan, "opacity", &lapisan.opacity)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONTOH: &str = r##"{
        "width": 640, "height": 360, "fps": 30, "duration": 2.0,
        "background": "#10141f",
        "layers": [
            {
                "id": "kotak",
                "shape": { "type": "rect", "width": 120, "height": 60, "radius": 8, "fill": "#2d7ab3" },
                "position": [ { "t": 0, "v": [-150, 180] }, { "t": 1.0, "v": [320, 180], "easing": "spring" } ],
                "opacity": [ { "t": 0, "v": 0 }, { "t": 0.5, "v": 1 } ]
            }
        ]
    }"##;

    #[test]
    fn contoh_scene_sah() {
        let scene = parse_scene(CONTOH).unwrap();
        assert_eq!(scene.layers.len(), 1);
        assert_eq!(scene.frame_count(), 60);
    }

    #[test]
    fn field_tidak_kenal_menghasilkan_pesan_berlokasi() {
        let rusak = CONTOH.replace("\"radius\": 8,", "\"radius\": 8, \"warna\": 3,");
        let err = parse_scene(&rusak).unwrap_err();
        assert!(
            err.pesan.contains("'warna'") && err.pesan.contains("kotak"),
            "pesan harus menyebut field dan lapisan: {}",
            err.pesan
        );
    }

    #[test]
    fn galat_tipe_menyertakan_baris_kolom_dan_path_json() {
        let rusak = CONTOH.replace("\"width\": 640", "\"width\": \"enam_ratus\"");
        let err = parse_scene(&rusak).unwrap_err();
        assert!(
            err.pesan.contains("baris ") && err.pesan.contains("kolom ") && err.pesan.contains("width"),
            "pesan harus menyertakan baris, kolom, dan path: {}",
            err.pesan
        );
    }

    #[test]
    fn warna_tidak_sah_terdeteksi_dengan_nama_field_akurat() {
        let rusak = CONTOH.replace("\"fill\": \"#2d7ab3\"", "\"fill\": \"merah\"");
        let err = parse_scene(&rusak).unwrap_err();
        assert!(
            err.pesan.contains("kotak") && err.pesan.contains("fill"),
            "pesan harus menyebut id lapisan & field: {}",
            err.pesan
        );
        let rusak_glow = CONTOH_EFEK.replace("\"color\": \"#ffd166\"", "\"color\": \"kuning\"");
        let err_glow = parse_scene(&rusak_glow).unwrap_err();
        assert!(
            err_glow.pesan.contains("glow.color"),
            "pesan harus menyebut glow.color, bukan fill: {}",
            err_glow.pesan
        );
    }

    const CONTOH_EFEK: &str = r##"{
        "width": 640, "height": 360, "fps": 30, "duration": 2.0,
        "layers": [
            {
                "id": "judul",
                "shape": { "type": "rect", "width": 200, "height": 80, "fill": "#ffd166" },
                "effects": [
                    { "type": "drop_shadow", "radius": 12, "offset": [8, 12], "color": "#000000" },
                    { "type": "glow", "radius": 16, "intensity": 0.9, "color": "#ffd166" }
                ],
                "position": [ { "t": 0, "v": [320, 180] } ]
            },
            {
                "id": "kabut",
                "shape": { "type": "circle", "radius": 40, "fill": "#2d7ab3" },
                "effects": [ { "type": "blur", "radius": 20 } ]
            },
            {
                "id": "percik",
                "shape": { "type": "particle", "rate": 80, "life": 2.0, "spread": 40, "seed": 5 }
            }
        ]
    }"##;

    #[test]
    fn scene_efek_dan_partikel_sah() {
        let scene = parse_scene(CONTOH_EFEK).unwrap();
        assert_eq!(scene.layers[0].effects.len(), 2);
        assert_eq!(scene.layers[2].effects.len(), 0);
    }

    #[test]
    fn field_asing_pada_efek_terdeteksi_dengan_lapisan() {
        let rusak = CONTOH_EFEK.replace(
            "\"type\": \"blur\", \"radius\": 20",
            "\"type\": \"blur\", \"radius\": 20, \"kekuatan\": 3",
        );
        let err = parse_scene(&rusak).unwrap_err();
        assert!(
            err.pesan.contains("'kekuatan'") && err.pesan.contains("kabut"),
            "pesan: {}",
            err.pesan
        );
    }

    #[test]
    fn radius_efek_di_luar_rentang_ditolak() {
        let rusak = CONTOH_EFEK.replace("\"radius\": 20", "\"radius\": 60");
        let err = parse_scene(&rusak).unwrap_err();
        assert!(err.pesan.contains("kabut") && err.pesan.contains("radius"), "pesan: {}", err.pesan);
        let nol = CONTOH_EFEK.replace("\"radius\": 20", "\"radius\": 0");
        assert!(parse_scene(&nol).is_err());
    }

    #[test]
    fn glow_intensity_nol_ditolak() {
        let rusak = CONTOH_EFEK.replace("\"intensity\": 0.9", "\"intensity\": 0");
        let err = parse_scene(&rusak).unwrap_err();
        assert!(err.pesan.contains("glow intensity"), "pesan: {}", err.pesan);
    }

    #[test]
    fn jenis_efek_duplikat_ditolak() {
        let rusak = CONTOH_EFEK.replace(
            "{ \"type\": \"blur\", \"radius\": 20 }",
            "{ \"type\": \"blur\", \"radius\": 20 }, { \"type\": \"blur\", \"radius\": 10 }",
        );
        let err = parse_scene(&rusak).unwrap_err();
        assert!(err.pesan.contains("lebih dari sekali"), "pesan: {}", err.pesan);
    }

    #[test]
    fn partikel_melebihi_batas_ditolak_dengan_saran() {
        let rusak = CONTOH_EFEK.replace("\"rate\": 80, \"life\": 2.0", "\"rate\": 5000, \"life\": 10.0");
        let err = parse_scene(&rusak).unwrap_err();
        assert!(
            err.pesan.contains("percik") && err.pesan.contains("Turunkan rate atau life"),
            "pesan: {}",
            err.pesan
        );
    }

    #[test]
    fn partikel_speed_terbalik_ditolak() {
        let rusak = CONTOH_EFEK.replace(
            "\"rate\": 80, \"life\": 2.0",
            "\"rate\": 80, \"life\": 2.0, \"speed_min\": 200, \"speed_max\": 50",
        );
        let err = parse_scene(&rusak).unwrap_err();
        assert!(err.pesan.contains("speed_min"), "pesan: {}", err.pesan);
    }

    #[test]
    fn partikel_tanpa_parameter_memakai_bawaan() {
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
            lain => panic!("shape bukan particle: {lain:?}"),
        }
    }

    #[test]
    fn batas_sumber_daya_dan_bezier_divalidasi_sebelum_gpu() {
        // Dimensi melampaui 8K ditolak.
        let raksasa = CONTOH.replace("\"width\": 640", "\"width\": 20000");
        assert!(parse_scene(&raksasa).is_err());

        // Cubic bezier x1 di luar [0, 1] ditolak.
        let bezier_rusak = CONTOH.replace(
            "\"easing\": \"spring\"",
            "\"easing\": { \"cubic_bezier\": { \"x1\": 1.5, \"y1\": 0.0, \"x2\": 0.5, \"y2\": 1.0 } }",
        );
        let err = parse_scene(&bezier_rusak).unwrap_err();
        assert!(err.pesan.contains("cubic_bezier"), "pesan: {}", err.pesan);

        // Lebih dari MAKS_LAPISAN_EFEK (32) lapisan ber-efek ditolak saat validate.
        let mut layers = Vec::new();
        for i in 0..=MAKS_LAPISAN_EFEK {
            layers.push(format!(
                r##"{{ "id": "e{i}", "shape": {{ "type": "circle", "radius": 5, "fill": "#ffffff" }}, "effects": [ {{ "type": "blur", "radius": 2 }} ] }}"##
            ));
        }
        let terlalu_banyak = format!(
            r##"{{ "width": 320, "height": 180, "fps": 30, "duration": 1.0, "layers": [{}] }}"##,
            layers.join(",")
        );
        let err_efek = parse_scene(&terlalu_banyak).unwrap_err();
        assert!(err_efek.pesan.contains("lapisan ber-efek"), "pesan: {}", err_efek.pesan);
    }

    #[test]
    fn json_schema_resmi_valid_dan_memuat_tipe_inti() {
        let s = json_schema();
        let v: Value = serde_json::from_str(&s).expect("schema harus JSON sah");
        assert!(v.get("properties").and_then(|p| p.get("layers")).is_some());
        assert!(s.contains("drop_shadow") && s.contains("particle") && s.contains("cubic_bezier"));
    }
}
