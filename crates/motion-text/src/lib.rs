//! motion-text — pemrosesan teks 100% pure Rust dan bebas `unsafe`, didukung
//! oleh **Parley** (shaping HarfRust, BiDi/RTL, Unicode line breaking UAX #14,
//! perataan, metrik baris) dan **Swash** (introspeksi font, validasi, serta
//! rasterisasi glyph outline/bitmap).
//!
//! Hasil layout berupa [`TextLayout`] berisi [`TextRun`] berposisi eksak
//! dalam koordinat teks-lokal (origin `(0, 0)` = **baseline baris pertama**
//! pada jangkar lapisan, `y` ke bawah) yang langsung dirender sebagai vektor
//! tajam oleh Vello di GPU pada skala/rotasi berapa pun.

#![forbid(unsafe_code)]

use parley::fontique::{
    Collection, CollectionOptions, FontInfoOverride, FontStyle, FontWeight as FontiqueWeight,
    FontWidth, SourceCache,
};
use parley::{
    Alignment, AlignmentOptions, BaseDirection, FontContext, FontFamily, FontFamilyName,
    FontWeight, Layout, LayoutContext, LineHeight, PositionedLayoutItem, StyleProperty,
};
use peniko::{Blob, FontData};
use scene_core::{TextAlign, TextDirection};
use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Arc;
use swash::scale::{Render, ScaleContext, Source};
use swash::FontRef;

/// Metrik vertikal font dalam piksel pada suatu ukuran em.
#[derive(Debug, Clone, Copy)]
pub struct TextMetrics {
    /// Tinggi ascender (px, positif ke atas dari baseline).
    pub ascent: f32,
    /// Descender (px, negatif di bawah baseline).
    pub descent: f32,
    /// Jarak antar baris tambahan font.
    pub line_gap: f32,
    /// Jarak baseline-ke-baseline: `(ascent - descent + line_gap)`.
    pub line_height: f32,
    /// Faktor font-unit → piksel.
    pub scale: f32,
}

/// Spesifikasi teks untuk layout — cermin field schema `"type": "text"`.
pub struct TextSpec<'a> {
    /// Path file font (sudah diresolusi terhadap file scene).
    pub font: &'a str,
    pub content: &'a str,
    /// Ukuran font dalam piksel (em size).
    pub size: f32,
    pub align: TextAlign,
    /// Batas lebar baris (px); 0 = tanpa pembungkusan.
    pub max_width: f32,
    /// Arah dasar penulisan (auto / ltr / rtl).
    pub direction: TextDirection,
    /// Jarak ekstra antar huruf dalam piksel (0 = bawaan).
    pub letter_spacing: f32,
    /// Pengali tinggi baris relatif terhadap metrik font (1.0 = bawaan).
    pub line_height: f32,
    /// Axis berat font variabel (`wght`, 100-900); opsional.
    pub font_weight: Option<f32>,
    /// Daftar path font cadangan berantai bila glyph tidak ada di font utama.
    pub fallback_fonts: &'a [String],
}

/// Satu glyph terposisi dalam koordinat teks-lokal (origin = baseline baris 0).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PositionedGlyph {
    pub id: u32,
    pub x: f32,
    pub y: f32,
}

/// Satu run glyph berfont & ukuran sama, siap diteruskan ke `vello::Scene::draw_glyphs`.
#[derive(Debug, Clone)]
pub struct TextRun {
    pub font: FontData,
    pub font_size: f32,
    pub normalized_coords: Vec<i16>,
    pub glyphs: Vec<PositionedGlyph>,
}

/// Hasil layout lengkap dari Parley: seluruh run glyph + kotak batas lokal.
#[derive(Debug, Clone)]
pub struct TextLayout {
    pub runs: Vec<TextRun>,
    /// Kotak batas `[min_x, min_y, max_x, max_y]` dalam koordinat teks-lokal
    /// relatif terhadap baseline baris pertama `(0, 0)`.
    pub bounds: [f32; 4],
    pub line_count: usize,
}

/// Bitmap cakupan 8-bit satu glyph hasil rasterisasi CPU `swash`.
#[derive(Debug, Clone)]
pub struct RasteredGlyph {
    pub width: u32,
    pub height: u32,
    /// Cakupan 0-255, baris atas dulu.
    pub pixels: Vec<u8>,
    /// Offset pen → tepi kiri bitmap (px).
    pub left: f32,
    /// Offset baseline → tepi atas bitmap (px; negatif = di atas baseline).
    pub top: f32,
}

/// Font TTF/OTF tervalidasi yang menyimpan data byte melalui [`peniko::FontData`]
/// (`Blob<u8>` immutable berhitung referensi) — **100% safe Rust, nol `unsafe`**.
#[derive(Clone)]
pub struct FontFace {
    data: FontData,
    units_per_em: f32,
    ascent: f32,
    descent: f32,
    leading: f32,
}

impl FontFace {
    /// Parse dan validasi font dari byte (indeks font 0) menggunakan `swash`.
    pub fn dari_bytes(bytes: Vec<u8>) -> Result<Arc<Self>, String> {
        let font_ref = FontRef::from_index(&bytes, 0).ok_or_else(|| {
            "font tidak sah. Pastikan file .ttf/.otf TrueType/OpenType dan tidak rusak".to_string()
        })?;
        let metrics = font_ref.metrics(&[]);
        if metrics.units_per_em == 0 {
            return Err("font tidak sah: units_per_em bernilai 0".to_string());
        }
        let data = FontData::new(Blob::new(Arc::new(bytes)), 0);
        Ok(Arc::new(Self {
            data,
            units_per_em: metrics.units_per_em as f32,
            ascent: metrics.ascent,
            // Konvensi swash: descent positif ke bawah; selaraskan ke konvensi negatif.
            descent: -metrics.descent.abs(),
            leading: metrics.leading,
        }))
    }

    /// Muat font dari file. Pesan galat ramah agen: sebut path + penyebab.
    pub fn dari_file(path: &str) -> Result<Arc<Self>, String> {
        let data = std::fs::read(path).map_err(|e| {
            format!(
                "tidak bisa membaca font '{path}': {e}. Gunakan file .ttf/.otf \
                 (path boleh relatif terhadap file scene JSON)"
            )
        })?;
        Self::dari_bytes(data).map_err(|e| format!("font '{path}': {e}"))
    }

    /// Akses [`peniko::FontData`] untuk diteruskan langsung ke Vello/Parley.
    pub fn font_data(&self) -> &FontData {
        &self.data
    }

    /// Metrik vertikal dalam piksel pada ukuran font tertentu.
    pub fn metrik(&self, size: f32) -> TextMetrics {
        let scale = size / self.units_per_em;
        let ascent = self.ascent * scale;
        let descent = self.descent * scale;
        let line_gap = self.leading * scale;
        TextMetrics {
            ascent,
            descent,
            line_gap,
            line_height: ascent - descent + line_gap,
            scale,
        }
    }

    /// Petakan karakter Unicode ke glyph ID menggunakan tabel cmap `swash`.
    pub fn glyph_id(&self, ch: char) -> Option<u16> {
        let font_ref = FontRef::from_index(self.data.data.as_ref(), self.data.index as usize)?;
        let gid = font_ref.charmap().map(ch);
        (gid != 0).then_some(gid)
    }
}

struct RegisteredFont {
    face: Arc<FontFace>,
    family: String,
}

/// Mesin teks per-renderer berbasis **Parley** + **Swash**.
///
/// Mengisolasi koleksi font (`system_fonts: false`, `shared: false`) agar
/// hasil shaping & layout 100% deterministik lintas OS dan tidak pernah bocor
/// ke font sistem yang berbeda antar mesin.
pub struct TextEngine {
    font_cx: FontContext,
    layout_cx: LayoutContext<[u8; 4]>,
    scale_cx: ScaleContext,
    fonts: HashMap<String, RegisteredFont>,
    next_family_id: u64,
}

impl Default for TextEngine {
    fn default() -> Self {
        Self::baru()
    }
}

impl TextEngine {
    pub fn baru() -> Self {
        let collection = Collection::new(CollectionOptions {
            shared: false,
            system_fonts: false,
        });
        Self {
            font_cx: FontContext {
                collection,
                source_cache: SourceCache::default(),
            },
            layout_cx: LayoutContext::new(),
            scale_cx: ScaleContext::new(),
            fonts: HashMap::new(),
            next_family_id: 0,
        }
    }

    /// Muat (atau ambil dari cache) font berdasarkan path dan daftarkan ke
    /// koleksi Parley dengan nama keluarga sintetis unik per file font.
    pub fn font(&mut self, path: &str) -> Result<Arc<FontFace>, String> {
        if let Some(reg) = self.fonts.get(path) {
            return Ok(reg.face.clone());
        }
        let face = FontFace::dari_file(path)?;
        let family = format!("__motion_font_{}", self.next_family_id);
        self.next_family_id += 1;

        // Daftarkan tiap file font dengan nama keluarga unik + atribut normal
        // agar file Bold/Italic yang ditunjuk eksplisit lewat path selalu dipilih
        // persis apa adanya (tidak tertukar dengan file Regular berfamily sama).
        let registered = self.font_cx.collection.register_fonts(
            face.font_data().data.clone(),
            Some(FontInfoOverride {
                family_name: Some(&family),
                width: Some(FontWidth::NORMAL),
                style: Some(FontStyle::Normal),
                weight: Some(FontiqueWeight::NORMAL),
                axes: None,
            }),
        );
        if registered.is_empty() {
            return Err(format!(
                "font '{path}': gagal mendaftarkan font ke Parley/Fontique"
            ));
        }

        self.fonts.insert(
            path.to_string(),
            RegisteredFont { face: face.clone(), family },
        );
        Ok(face)
    }

    /// Layout penuh via Parley (HarfRust shaping, BiDi/RTL, Unicode line breaking,
    /// alignment, letter-spacing, line-height, variable weight, fallback font) →
    /// [`TextLayout`] dengan origin `(0, 0)` pada baseline baris 0.
    pub fn layout_teks(&mut self, spec: &TextSpec<'_>) -> Result<TextLayout, String> {
        let _face = self.font(spec.font)?;
        let mut daftar_family = Vec::with_capacity(1 + spec.fallback_fonts.len());
        daftar_family.push(
            self.fonts
                .get(spec.font)
                .expect("font utama baru didaftarkan")
                .family
                .clone(),
        );
        for fb in spec.fallback_fonts {
            let _ = self.font(fb)?;
            daftar_family.push(
                self.fonts
                    .get(fb)
                    .expect("fallback font baru didaftarkan")
                    .family
                    .clone(),
            );
        }

        let family_names: Vec<FontFamilyName<'_>> = daftar_family
            .iter()
            .map(|n| FontFamilyName::named(n.as_str()))
            .collect();

        let mut builder = self
            .layout_cx
            .ranged_builder(&mut self.font_cx, spec.content, 1.0, false);
        builder.set_base_direction(match spec.direction {
            TextDirection::Auto => BaseDirection::Auto,
            TextDirection::Ltr => BaseDirection::Ltr,
            TextDirection::Rtl => BaseDirection::Rtl,
        });
        builder.push_default(StyleProperty::FontFamily(FontFamily::List(Cow::Borrowed(
            &family_names,
        ))));
        builder.push_default(StyleProperty::FontSize(spec.size));
        builder.push_default(StyleProperty::LineHeight(LineHeight::MetricsRelative(
            spec.line_height.max(0.01),
        )));
        if spec.letter_spacing != 0.0 {
            builder.push_default(StyleProperty::LetterSpacing(spec.letter_spacing));
        }
        if let Some(w) = spec.font_weight {
            builder.push_default(StyleProperty::FontWeight(FontWeight::new(w)));
        }

        let mut layout: Layout<[u8; 4]> = builder.build(spec.content);
        let max_advance = (spec.max_width > 0.0).then_some(spec.max_width);
        layout.break_all_lines(max_advance);
        layout.set_alignment(Alignment::Left, AlignmentOptions::default());

        let baseline0 = layout.first_baseline().unwrap_or(0.0);
        let mut runs = Vec::new();
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        let mut line_count = 0usize;

        for line in layout.lines() {
            line_count += 1;
            let lm = line.metrics();
            let line_w = (lm.advance - lm.hanging_advance).max(0.0);
            let off_x = match spec.align {
                TextAlign::Left => 0.0,
                TextAlign::Center => -line_w * 0.5,
                TextAlign::Right => -line_w,
            };
            min_x = min_x.min(off_x);
            max_x = max_x.max(off_x + line_w);
            min_y = min_y.min(lm.block_min_coord - baseline0);
            max_y = max_y.max(lm.block_max_coord - baseline0);

            for item in line.items() {
                if let PositionedLayoutItem::GlyphRun(gr) = item {
                    let run = gr.run();
                    let glyphs: Vec<PositionedGlyph> = gr
                        .positioned_glyphs()
                        .map(|g| PositionedGlyph {
                            id: g.id,
                            x: off_x + g.x,
                            y: g.y - baseline0,
                        })
                        .collect();
                    if !glyphs.is_empty() {
                        runs.push(TextRun {
                            font: run.font().clone(),
                            font_size: run.font_size(),
                            normalized_coords: run
                                .normalized_coords()
                                .iter()
                                .map(|c| c.to_bits())
                                .collect(),
                            glyphs,
                        });
                    }
                }
            }
        }

        let bounds = if min_x.is_finite() {
            [min_x, min_y, max_x, max_y]
        } else {
            [0.0; 4]
        };

        Ok(TextLayout { runs, bounds, line_count })
    }

    /// Rasterisasi satu glyph di CPU menggunakan `swash` (cakupan 8-bit).
    /// Mengembalikan `None` untuk glyph tanpa tinta (mis. spasi).
    pub fn raster_glyph(
        &mut self,
        path: &str,
        gid: u16,
        size: f32,
    ) -> Result<Option<RasteredGlyph>, String> {
        let face = self.font(path)?;
        let font_data = face.font_data();
        let Some(font_ref) = FontRef::from_index(font_data.data.as_ref(), font_data.index as usize)
        else {
            return Ok(None);
        };
        let mut scaler = self
            .scale_cx
            .builder(font_ref)
            .size(size)
            .hint(false)
            .build();
        let Some(image) = Render::new(&[Source::Outline]).render(&mut scaler, gid) else {
            return Ok(None);
        };
        if image.placement.width == 0 || image.placement.height == 0 {
            return Ok(None);
        }
        Ok(Some(RasteredGlyph {
            width: image.placement.width,
            height: image.placement.height,
            pixels: image.data,
            left: image.placement.left as f32,
            top: -(image.placement.top as f32),
        }))
    }

    /// Jumlah font unik yang sudah dimuat ke cache engine ini.
    pub fn jumlah_font_tercache(&self) -> usize {
        self.fonts.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn font_contoh() -> String {
        concat!(
            std::env!("CARGO_MANIFEST_DIR"),
            "/../../examples/assets/DejaVuSans.ttf"
        )
        .to_string()
    }

    fn font_bold() -> String {
        concat!(
            std::env!("CARGO_MANIFEST_DIR"),
            "/../../examples/assets/DejaVuSans-Bold.ttf"
        )
        .to_string()
    }

    #[test]
    fn metrik_line_height_konsisten() {
        let f = FontFace::dari_file(&font_contoh()).unwrap();
        let m = f.metrik(100.0);
        assert!(m.line_height >= m.ascent - m.descent);
        let m2 = f.metrik(50.0);
        assert!((m.line_height / m2.line_height - 2.0).abs() < 1e-4, "proporsional");
    }

    fn spec<'a>(font: &'a str, content: &'a str, size: f32, align: TextAlign, max_width: f32) -> TextSpec<'a> {
        TextSpec {
            font,
            content,
            size,
            align,
            max_width,
            direction: TextDirection::Auto,
            letter_spacing: 0.0,
            line_height: 1.0,
            font_weight: None,
            fallback_fonts: &[],
        }
    }

    #[test]
    fn layout_teks_utuh_dan_jangkar_di_baseline_baris_pertama() {
        let mut eng = TextEngine::baru();
        let font = font_contoh();
        let layout = eng
            .layout_teks(&spec(&font, "Hai", 64.0, TextAlign::Left, 0.0))
            .unwrap();
        assert_eq!(layout.line_count, 1);
        let glyphs: Vec<_> = layout.runs.iter().flat_map(|r| r.glyphs.iter()).collect();
        assert_eq!(glyphs.len(), 3, "H-a-i = 3 glyph");
        for g in &glyphs {
            assert!(g.y.abs() < 1e-3, "baseline baris 0 harus y=0, dapat {}", g.y);
        }
        assert!(layout.bounds[1] < 0.0);
        assert!(layout.bounds[2] > layout.bounds[0]);
    }

    #[test]
    fn pembungkusan_max_width_memecah_baris() {
        let mut eng = TextEngine::baru();
        let font = font_contoh();
        let layout = eng
            .layout_teks(&spec(&font, "satu dua tiga empat", 40.0, TextAlign::Left, 140.0))
            .unwrap();
        assert!(
            layout.line_count >= 2,
            "harus terpecah >= 2 baris, dapat {}",
            layout.line_count
        );
    }

    #[test]
    fn align_center_dan_right_relatif_terhadap_jangkar_x_nol() {
        let mut eng = TextEngine::baru();
        let font = font_contoh();
        let kiri = eng
            .layout_teks(&spec(&font, "Test", 32.0, TextAlign::Left, 0.0))
            .unwrap();
        let tengah = eng
            .layout_teks(&spec(&font, "Test", 32.0, TextAlign::Center, 0.0))
            .unwrap();
        let kanan = eng
            .layout_teks(&spec(&font, "Test", 32.0, TextAlign::Right, 0.0))
            .unwrap();

        let lebar = kiri.bounds[2] - kiri.bounds[0];
        assert!((tengah.bounds[0] + lebar * 0.5).abs() < 1e-3);
        assert!((tengah.bounds[2] - lebar * 0.5).abs() < 1e-3);
        assert!((kanan.bounds[0] + lebar).abs() < 1e-3);
        assert!(kanan.bounds[2].abs() < 1e-3);
    }

    #[test]
    fn baris_kedua_turun_sebesar_line_height() {
        let mut eng = TextEngine::baru();
        let font = font_contoh();
        let layout = eng
            .layout_teks(&spec(&font, "satu\ndua", 32.0, TextAlign::Left, 0.0))
            .unwrap();
        assert_eq!(layout.line_count, 2);
        let y_vals: Vec<f32> = layout
            .runs
            .iter()
            .flat_map(|r| r.glyphs.iter().map(|g| g.y))
            .collect();
        assert!(y_vals.iter().any(|&y| y.abs() < 1e-3));
        assert!(y_vals.iter().any(|&y| y > 25.0));
    }

    #[test]
    fn regular_dan_bold_berkeluarga_sama_tetap_dibedakan() {
        let mut eng = TextEngine::baru();
        let reg = font_contoh();
        let bold = font_bold();
        let l_reg = eng
            .layout_teks(&spec(&reg, "Halo", 48.0, TextAlign::Left, 0.0))
            .unwrap();
        let l_bold = eng
            .layout_teks(&spec(&bold, "Halo", 48.0, TextAlign::Left, 0.0))
            .unwrap();
        assert_ne!(
            l_reg.runs[0].font.data.as_ref().len(),
            l_bold.runs[0].font.data.as_ref().len()
        );
        assert!(l_bold.bounds[2] > l_reg.bounds[2]);
    }

    #[test]
    fn letter_spacing_line_height_rtl_dan_fallback_bekerja() {
        let mut eng = TextEngine::baru();
        let font = font_contoh();
        let fb = vec![font_bold()];

        let rapat = eng
            .layout_teks(&spec(&font, "ABCD", 40.0, TextAlign::Left, 0.0))
            .unwrap();
        let renggang = eng
            .layout_teks(&TextSpec {
                letter_spacing: 10.0,
                fallback_fonts: &fb,
                ..spec(&font, "ABCD", 40.0, TextAlign::Left, 0.0)
            })
            .unwrap();
        assert!(
            renggang.bounds[2] > rapat.bounds[2] + 20.0,
            "letter_spacing harus memperlebar teks: {} vs {}",
            renggang.bounds[2],
            rapat.bounds[2]
        );

        let lh_1 = eng
            .layout_teks(&spec(&font, "a\nb", 32.0, TextAlign::Left, 0.0))
            .unwrap();
        let lh_2 = eng
            .layout_teks(&TextSpec {
                line_height: 2.0,
                ..spec(&font, "a\nb", 32.0, TextAlign::Left, 0.0)
            })
            .unwrap();
        assert!(
            lh_2.bounds[3] > lh_1.bounds[3] + 20.0,
            "line_height 2.0 harus menambah tinggi blok baris"
        );

        // RTL eksplisit + font_weight tetap menghasilkan layout valid.
        let rtl = eng
            .layout_teks(&TextSpec {
                direction: TextDirection::Rtl,
                font_weight: Some(700.0),
                ..spec(&font, "مرحبا 123", 36.0, TextAlign::Right, 0.0)
            })
            .unwrap();
        assert_eq!(rtl.line_count, 1);
        assert!(!rtl.runs.is_empty());
    }

    #[test]
    fn layout_deterministik_antar_engine() {
        let buat = |eng: &mut TextEngine| {
            let font = font_contoh();
            eng.layout_teks(&spec(&font, "Halo Dunia! 123", 48.0, TextAlign::Center, 400.0))
                .unwrap()
        };
        let mut e1 = TextEngine::baru();
        let mut e2 = TextEngine::baru();
        let l1 = buat(&mut e1);
        let l2 = buat(&mut e2);
        assert_eq!(l1.bounds, l2.bounds);
        assert_eq!(l1.runs.len(), l2.runs.len());
        for (r1, r2) in l1.runs.iter().zip(l2.runs.iter()) {
            assert_eq!(r1.glyphs, r2.glyphs);
        }
    }

    #[test]
    fn swash_raster_glyph_a_dan_spasi() {
        let mut eng = TextEngine::baru();
        let font = font_contoh();
        let face = eng.font(&font).unwrap();
        let gid_a = face.glyph_id('A').expect("glyph A ada");
        let bmp = eng
            .raster_glyph(&font, gid_a, 48.0)
            .unwrap()
            .expect("A punya outline");
        assert!(bmp.width > 0 && bmp.height > 0);
        assert!(bmp.pixels.iter().any(|&p| p == 255));
        assert!(bmp.top < 0.0);

        let gid_spasi = face.glyph_id(' ').expect("glyph spasi ada");
        assert!(eng.raster_glyph(&font, gid_spasi, 48.0).unwrap().is_none());
    }

    #[test]
    fn font_face_aman_lintas_thread_dan_jalur_galat() {
        assert!(FontFace::dari_bytes(vec![0u8; 32]).is_err());
        let f = FontFace::dari_file(&font_contoh()).unwrap();
        let f2 = f.clone();
        let handle = std::thread::spawn(move || {
            let m = f2.metrik(48.0);
            assert!(m.line_height > 0.0);
            assert!(f2.glyph_id('A').is_some());
        });
        handle.join().unwrap();
        assert!(f.metrik(32.0).line_height > 0.0);
    }

    #[test]
    fn font_hilang_pesan_jelas() {
        let mut eng = TextEngine::baru();
        let err = match eng.font("tidak-ada/font.ttf") {
            Err(e) => e,
            Ok(_) => panic!("font palsu tidak seharusnya termuat"),
        };
        assert!(err.contains("tidak-ada/font.ttf"), "pesan sebut path: {err}");
    }
}
