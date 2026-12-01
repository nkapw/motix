//! Pure-Rust, `#![forbid(unsafe_code)]` text shaping, layout, and font
//! introspection built on **Parley** (HarfRust shaping, BiDi/RTL, Unicode
//! UAX #14 line breaking) and **Swash** (font validation and glyph rasterization).
//!
//! Layout output is a [`TextLayout`] containing [`TextRun`] items positioned in
//! text-local coordinates where `(0, 0)` is the **first line's baseline** at the
//! layer anchor (`y` pointing downward).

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
use scene_core::{RevealMode, TextAlign, TextDirection};
use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Arc;
use swash::scale::{Render, ScaleContext, Source};
use swash::FontRef;

/// Vertical font metrics in pixels at a given em size.
#[derive(Debug, Clone, Copy)]
pub struct TextMetrics {
    /// Ascender height in pixels (positive above baseline).
    pub ascent: f32,
    /// Descender depth in pixels (negative below baseline).
    pub descent: f32,
    /// Additional inter-line leading in pixels.
    pub line_gap: f32,
    /// Baseline-to-baseline distance: `ascent - descent + line_gap`.
    pub line_height: f32,
    /// Conversion factor from font design units to pixels.
    pub scale: f32,
}

/// Inline style override for a single span inside [`TextSpec`].
pub struct TextSpanSpec<'a> {
    pub text: &'a str,
    /// Optional resolved font file path override.
    pub font: Option<&'a str>,
    /// Optional font size override in pixels.
    pub size: Option<f32>,
    /// Optional font weight axis override (`1..=1000`).
    pub font_weight: Option<f32>,
    /// Optional letter spacing override in pixels.
    pub letter_spacing: Option<f32>,
    /// Optional brush index (`>= 1`) mapping to a span-specific fill override.
    pub brush_index: Option<usize>,
}

/// Text layout specification mirroring the `"type": "text"` scene schema.
pub struct TextSpec<'a> {
    /// Resolved path to the primary `.ttf`/`.otf` font file.
    pub font: &'a str,
    pub content: &'a str,
    /// Optional rich text spans; when non-empty, `content` is ignored.
    pub spans: &'a [TextSpanSpec<'a>],
    /// Font em size in pixels.
    pub size: f32,
    pub align: TextAlign,
    /// Maximum line width in pixels before wrapping; `0` disables wrapping.
    pub max_width: f32,
    /// Base writing direction (`auto`, `ltr`, or `rtl`).
    pub direction: TextDirection,
    /// Extra spacing between characters in pixels (`0` = default).
    pub letter_spacing: f32,
    /// Line-height multiplier relative to font metrics (`1.0` = default).
    pub line_height: f32,
    /// Optional variable font weight axis (`wght`, `1..=1000`).
    pub font_weight: Option<f32>,
    /// Ordered fallback font paths consulted when glyphs are missing in `font`.
    pub fallback_fonts: &'a [String],
    /// Progressive reveal fraction in `0.0..=1.0` (`1.0` = fully visible).
    pub reveal: f32,
    /// Unit of progressive reveal (`char` or `word`).
    pub reveal_mode: RevealMode,
}

/// A positioned glyph in text-local coordinates (origin = baseline of line 0).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PositionedGlyph {
    pub id: u32,
    pub x: f32,
    pub y: f32,
}

/// A run of glyphs sharing the same font, size, and brush index, ready for `vello::Scene::draw_glyphs`.
#[derive(Debug, Clone)]
pub struct TextRun {
    pub font: FontData,
    pub font_size: f32,
    pub normalized_coords: Vec<i16>,
    /// `0` selects the block's default `fill`; `1..=N` selects a span-specific fill override.
    pub brush_index: usize,
    pub glyphs: Vec<PositionedGlyph>,
}

/// Complete Parley layout output: positioned glyph runs and local bounding box.
#[derive(Debug, Clone)]
pub struct TextLayout {
    pub runs: Vec<TextRun>,
    /// Bounding box `[min_x, min_y, max_x, max_y]` in text-local coordinates
    /// relative to the first line's baseline `(0, 0)`.
    pub bounds: [f32; 4],
    pub line_count: usize,
}

/// 8-bit coverage bitmap for a single glyph rasterized on the CPU via `swash`.
#[derive(Debug, Clone)]
pub struct RasteredGlyph {
    pub width: u32,
    pub height: u32,
    /// Row-major coverage values (`0..=255`), top row first.
    pub pixels: Vec<u8>,
    /// Horizontal offset from pen origin to bitmap left edge (pixels).
    pub left: f32,
    /// Vertical offset from baseline to bitmap top edge (pixels; negative = above baseline).
    pub top: f32,
}

/// Validated TTF/OTF font backed by reference-counted [`peniko::FontData`].
#[derive(Clone)]
pub struct FontFace {
    data: FontData,
    units_per_em: f32,
    ascent: f32,
    descent: f32,
    leading: f32,
}

impl FontFace {
    /// Parses and validates font bytes (face index 0) using `swash`.
    pub fn from_bytes(bytes: Vec<u8>) -> Result<Arc<Self>, String> {
        let font_ref = FontRef::from_index(&bytes, 0).ok_or_else(|| {
            "invalid font data. Provide a valid TrueType/OpenType (.ttf/.otf) file".to_string()
        })?;
        let metrics = font_ref.metrics(&[]);
        if metrics.units_per_em == 0 {
            return Err("invalid font: units_per_em is 0".to_string());
        }
        let data = FontData::new(Blob::new(Arc::new(bytes)), 0);
        Ok(Arc::new(Self {
            data,
            units_per_em: metrics.units_per_em as f32,
            ascent: metrics.ascent,
            // Swash reports descent as positive downward; normalize to negative.
            descent: -metrics.descent.abs(),
            leading: metrics.leading,
        }))
    }

    /// Loads and validates a font file from disk.
    pub fn from_file(path: &str) -> Result<Arc<Self>, String> {
        let data = std::fs::read(path).map_err(|e| {
            format!(
                "cannot read font '{path}': {e}. Provide a valid .ttf/.otf file \
                 (relative paths resolve against the scene JSON file)"
            )
        })?;
        Self::from_bytes(data).map_err(|e| format!("font '{path}': {e}"))
    }

    /// Returns the underlying [`peniko::FontData`] for Vello/Parley.
    pub fn font_data(&self) -> &FontData {
        &self.data
    }

    /// Computes vertical font metrics in pixels at the given em size.
    pub fn metrics(&self, size: f32) -> TextMetrics {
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

    /// Maps a Unicode scalar value to a glyph ID via the font's `cmap` table.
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TextBrush {
    fill_index: usize,
    visible: bool,
}

impl Default for TextBrush {
    fn default() -> Self {
        Self { fill_index: 0, visible: true }
    }
}

/// Computes the UTF-8 byte cutoff into `text` for a progressive reveal fraction in `0.0..=1.0`.
pub fn reveal_byte_cutoff(text: &str, reveal: f32, mode: RevealMode) -> usize {
    let r = reveal.clamp(0.0, 1.0);
    if r >= 1.0 {
        return text.len();
    }
    if r <= 0.0 || text.is_empty() {
        return 0;
    }
    match mode {
        RevealMode::Char => {
            let total = text.chars().count();
            let visible = ((total as f32) * r).floor() as usize;
            if visible == 0 {
                return 0;
            }
            if visible >= total {
                return text.len();
            }
            text.char_indices()
                .nth(visible)
                .map_or(text.len(), |(idx, _)| idx)
        }
        RevealMode::Word => {
            let mut word_ends: Vec<usize> = Vec::new();
            let mut in_word = false;
            for (idx, ch) in text.char_indices() {
                if ch.is_whitespace() {
                    if in_word {
                        word_ends.push(idx);
                        in_word = false;
                    }
                } else {
                    in_word = true;
                }
            }
            if in_word {
                word_ends.push(text.len());
            }
            let total = word_ends.len();
            let visible = ((total as f32) * r).floor() as usize;
            if visible == 0 {
                0
            } else {
                word_ends[(visible - 1).min(total - 1)]
            }
        }
    }
}

/// Per-renderer text engine backed by **Parley** and **Swash**.
///
/// Uses an isolated Fontique collection (`system_fonts: false`, `shared: false`)
/// so shaping and layout are bit-deterministic across operating systems without
/// leaking host system fonts.
pub struct TextEngine {
    font_cx: FontContext,
    layout_cx: LayoutContext<TextBrush>,
    scale_cx: ScaleContext,
    fonts: HashMap<String, RegisteredFont>,
    next_family_id: u64,
}

impl Default for TextEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl TextEngine {
    /// Creates a new isolated text engine with no system fonts loaded.
    pub fn new() -> Self {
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

    /// Loads (or retrieves from cache) a font file and registers it under a
    /// unique synthetic family name in the isolated Parley collection.
    pub fn font(&mut self, path: &str) -> Result<Arc<FontFace>, String> {
        if let Some(reg) = self.fonts.get(path) {
            return Ok(reg.face.clone());
        }
        let face = FontFace::from_file(path)?;
        let family = format!("__motix_font_{}", self.next_family_id);
        self.next_family_id += 1;

        // Register each file with a unique synthetic family and NORMAL style attributes
        // so explicitly referenced Bold/Italic files are never conflated with Regular
        // files sharing the same internal family name.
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
                "font '{path}': failed to register font with Parley/Fontique"
            ));
        }

        self.fonts.insert(
            path.to_string(),
            RegisteredFont { face: face.clone(), family },
        );
        Ok(face)
    }

    /// Shapes and lays out text via Parley, returning a [`TextLayout`] anchored
    /// at `(0, 0)` on the first line's baseline.
    pub fn layout_text(&mut self, spec: &TextSpec<'_>) -> Result<TextLayout, String> {
        let _face = self.font(spec.font)?;
        let mut base_families = Vec::with_capacity(1 + spec.fallback_fonts.len());
        base_families.push(
            self.fonts
                .get(spec.font)
                .expect("primary font was just registered")
                .family
                .clone(),
        );
        for fb in spec.fallback_fonts {
            let _ = self.font(fb)?;
            base_families.push(
                self.fonts
                    .get(fb)
                    .expect("fallback font was just registered")
                    .family
                    .clone(),
            );
        }

        // Pre-register any per-span override fonts and build the combined text string.
        let mut span_family_lists: Vec<Option<Vec<String>>> = Vec::with_capacity(spec.spans.len());
        let mut combined_owned = String::new();
        let mut span_ranges: Vec<std::ops::Range<usize>> = Vec::with_capacity(spec.spans.len());
        for span in spec.spans {
            let start = combined_owned.len();
            combined_owned.push_str(span.text);
            let end = combined_owned.len();
            span_ranges.push(start..end);
            if let Some(span_font) = span.font {
                let _ = self.font(span_font)?;
                let mut fams = Vec::with_capacity(1 + base_families.len());
                fams.push(
                    self.fonts
                        .get(span_font)
                        .expect("span font was just registered")
                        .family
                        .clone(),
                );
                fams.extend(base_families.iter().cloned());
                span_family_lists.push(Some(fams));
            } else {
                span_family_lists.push(None);
            }
        }

        let full_text: &str = if spec.spans.is_empty() {
            spec.content
        } else {
            &combined_owned
        };

        let base_family_names: Vec<FontFamilyName<'_>> = base_families
            .iter()
            .map(|n| FontFamilyName::named(n.as_str()))
            .collect();
        let span_family_name_vecs: Vec<Option<Vec<FontFamilyName<'_>>>> = span_family_lists
            .iter()
            .map(|opt| {
                opt.as_ref().map(|list| {
                    list.iter()
                        .map(|n| FontFamilyName::named(n.as_str()))
                        .collect()
                })
            })
            .collect();

        let mut builder = self
            .layout_cx
            .ranged_builder(&mut self.font_cx, full_text, 1.0, false);
        builder.set_base_direction(match spec.direction {
            TextDirection::Auto => BaseDirection::Auto,
            TextDirection::Ltr => BaseDirection::Ltr,
            TextDirection::Rtl => BaseDirection::Rtl,
        });
        builder.push_default(StyleProperty::FontFamily(FontFamily::List(Cow::Borrowed(
            &base_family_names,
        ))));
        builder.push_default(StyleProperty::FontSize(spec.size));
        builder.push_default(StyleProperty::LineHeight(LineHeight::MetricsRelative(
            spec.line_height.max(0.01),
        )));
        builder.push_default(StyleProperty::Brush(TextBrush {
            fill_index: 0,
            visible: true,
        }));
        if spec.letter_spacing != 0.0 {
            builder.push_default(StyleProperty::LetterSpacing(spec.letter_spacing));
        }
        if let Some(w) = spec.font_weight {
            builder.push_default(StyleProperty::FontWeight(FontWeight::new(w)));
        }

        // Apply per-span style overrides.
        for (idx, span) in spec.spans.iter().enumerate() {
            let range = span_ranges[idx].clone();
            if range.is_empty() {
                continue;
            }
            if let Some(fams) = &span_family_name_vecs[idx] {
                builder.push(
                    StyleProperty::FontFamily(FontFamily::List(Cow::Borrowed(fams))),
                    range.clone(),
                );
            }
            if let Some(sz) = span.size {
                builder.push(StyleProperty::FontSize(sz), range.clone());
            }
            if let Some(w) = span.font_weight {
                builder.push(StyleProperty::FontWeight(FontWeight::new(w)), range.clone());
            }
            if let Some(ls) = span.letter_spacing {
                builder.push(StyleProperty::LetterSpacing(ls), range.clone());
            }
            if let Some(bi) = span.brush_index {
                builder.push(
                    StyleProperty::Brush(TextBrush { fill_index: bi, visible: true }),
                    range,
                );
            }
        }

        // Apply progressive typewriter reveal by hiding the unrevealed tail while preserving
        // full-text line breaks and alignment (zero layout jitter).
        let cutoff = reveal_byte_cutoff(full_text, spec.reveal, spec.reveal_mode);
        if cutoff < full_text.len() {
            builder.push(
                StyleProperty::Brush(TextBrush { fill_index: 0, visible: false }),
                cutoff..full_text.len(),
            );
        }

        let mut layout: Layout<TextBrush> = builder.build(full_text);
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
                    let brush = gr.style().brush;
                    if !brush.visible {
                        continue;
                    }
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
                            brush_index: brush.fill_index,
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

    /// Rasterizes a single glyph on the CPU into an 8-bit coverage bitmap using `swash`.
    ///
    /// Returns `Ok(None)` for whitespace or glyphs with no outline ink.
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

    /// Returns the number of distinct font files currently cached by this engine.
    pub fn cached_font_count(&self) -> usize {
        self.fonts.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_font() -> String {
        concat!(
            std::env!("CARGO_MANIFEST_DIR"),
            "/../../examples/assets/DejaVuSans.ttf"
        )
        .to_string()
    }

    fn bold_font() -> String {
        concat!(
            std::env!("CARGO_MANIFEST_DIR"),
            "/../../examples/assets/DejaVuSans-Bold.ttf"
        )
        .to_string()
    }

    #[test]
    fn metrics_line_height_scales_proportionally() {
        let f = FontFace::from_file(&sample_font()).unwrap();
        let m = f.metrics(100.0);
        assert!(m.line_height >= m.ascent - m.descent);
        let m2 = f.metrics(50.0);
        assert!((m.line_height / m2.line_height - 2.0).abs() < 1e-4);
    }

    fn make_spec<'a>(
        font: &'a str,
        content: &'a str,
        size: f32,
        align: TextAlign,
        max_width: f32,
    ) -> TextSpec<'a> {
        TextSpec {
            font,
            content,
            spans: &[],
            size,
            align,
            max_width,
            direction: TextDirection::Auto,
            letter_spacing: 0.0,
            line_height: 1.0,
            font_weight: None,
            fallback_fonts: &[],
            reveal: 1.0,
            reveal_mode: RevealMode::Char,
        }
    }

    #[test]
    fn layout_anchors_at_first_line_baseline() {
        let mut eng = TextEngine::new();
        let font = sample_font();
        let layout = eng
            .layout_text(&make_spec(&font, "Hey", 64.0, TextAlign::Left, 0.0))
            .unwrap();
        assert_eq!(layout.line_count, 1);
        let glyphs: Vec<_> = layout.runs.iter().flat_map(|r| r.glyphs.iter()).collect();
        assert_eq!(glyphs.len(), 3);
        for g in &glyphs {
            assert!(g.y.abs() < 1e-3, "line 0 baseline must be y=0, got {}", g.y);
        }
        assert!(layout.bounds[1] < 0.0);
        assert!(layout.bounds[2] > layout.bounds[0]);
    }

    #[test]
    fn max_width_wraps_into_multiple_lines() {
        let mut eng = TextEngine::new();
        let font = sample_font();
        let layout = eng
            .layout_text(&make_spec(&font, "one two three four", 40.0, TextAlign::Left, 140.0))
            .unwrap();
        assert!(
            layout.line_count >= 2,
            "expected >= 2 wrapped lines, got {}",
            layout.line_count
        );
    }

    #[test]
    fn center_and_right_alignment_offset_relative_to_anchor() {
        let mut eng = TextEngine::new();
        let font = sample_font();
        let left = eng
            .layout_text(&make_spec(&font, "Test", 32.0, TextAlign::Left, 0.0))
            .unwrap();
        let center = eng
            .layout_text(&make_spec(&font, "Test", 32.0, TextAlign::Center, 0.0))
            .unwrap();
        let right = eng
            .layout_text(&make_spec(&font, "Test", 32.0, TextAlign::Right, 0.0))
            .unwrap();

        let width = left.bounds[2] - left.bounds[0];
        assert!((center.bounds[0] + width * 0.5).abs() < 1e-3);
        assert!((center.bounds[2] - width * 0.5).abs() < 1e-3);
        assert!((right.bounds[0] + width).abs() < 1e-3);
        assert!(right.bounds[2].abs() < 1e-3);
    }

    #[test]
    fn second_line_advances_downward_by_line_height() {
        let mut eng = TextEngine::new();
        let font = sample_font();
        let layout = eng
            .layout_text(&make_spec(&font, "one\ntwo", 32.0, TextAlign::Left, 0.0))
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
    fn regular_and_bold_with_same_internal_family_remain_distinct() {
        let mut eng = TextEngine::new();
        let reg = sample_font();
        let bold = bold_font();
        let l_reg = eng
            .layout_text(&make_spec(&reg, "Hello", 48.0, TextAlign::Left, 0.0))
            .unwrap();
        let l_bold = eng
            .layout_text(&make_spec(&bold, "Hello", 48.0, TextAlign::Left, 0.0))
            .unwrap();
        assert_ne!(
            l_reg.runs[0].font.data.as_ref().len(),
            l_bold.runs[0].font.data.as_ref().len()
        );
        assert!(l_bold.bounds[2] > l_reg.bounds[2]);
    }

    #[test]
    fn supports_letter_spacing_line_height_rtl_and_fallback_fonts() {
        let mut eng = TextEngine::new();
        let font = sample_font();
        let fb = vec![bold_font()];

        let tight = eng
            .layout_text(&make_spec(&font, "ABCD", 40.0, TextAlign::Left, 0.0))
            .unwrap();
        let wide = eng
            .layout_text(&TextSpec {
                letter_spacing: 10.0,
                fallback_fonts: &fb,
                ..make_spec(&font, "ABCD", 40.0, TextAlign::Left, 0.0)
            })
            .unwrap();
        assert!(
            wide.bounds[2] > tight.bounds[2] + 20.0,
            "letter_spacing should widen text: {} vs {}",
            wide.bounds[2],
            tight.bounds[2]
        );

        let lh_1 = eng
            .layout_text(&make_spec(&font, "a\nb", 32.0, TextAlign::Left, 0.0))
            .unwrap();
        let lh_2 = eng
            .layout_text(&TextSpec {
                line_height: 2.0,
                ..make_spec(&font, "a\nb", 32.0, TextAlign::Left, 0.0)
            })
            .unwrap();
        assert!(
            lh_2.bounds[3] > lh_1.bounds[3] + 20.0,
            "line_height 2.0 should increase block height"
        );

        let rtl = eng
            .layout_text(&TextSpec {
                direction: TextDirection::Rtl,
                font_weight: Some(700.0),
                ..make_spec(&font, "مرحبا 123", 36.0, TextAlign::Right, 0.0)
            })
            .unwrap();
        assert_eq!(rtl.line_count, 1);
        assert!(!rtl.runs.is_empty());
    }

    #[test]
    fn layout_is_deterministic_across_engines() {
        let run = |eng: &mut TextEngine| {
            let font = sample_font();
            eng.layout_text(&make_spec(&font, "Hello World! 123", 48.0, TextAlign::Center, 400.0))
                .unwrap()
        };
        let mut e1 = TextEngine::new();
        let mut e2 = TextEngine::new();
        let l1 = run(&mut e1);
        let l2 = run(&mut e2);
        assert_eq!(l1.bounds, l2.bounds);
        assert_eq!(l1.runs.len(), l2.runs.len());
        for (r1, r2) in l1.runs.iter().zip(l2.runs.iter()) {
            assert_eq!(r1.glyphs, r2.glyphs);
        }
    }

    #[test]
    fn swash_rasterizes_glyph_and_skips_whitespace() {
        let mut eng = TextEngine::new();
        let font = sample_font();
        let face = eng.font(&font).unwrap();
        let gid_a = face.glyph_id('A').expect("glyph 'A' must exist");
        let bmp = eng
            .raster_glyph(&font, gid_a, 48.0)
            .unwrap()
            .expect("'A' must have an outline");
        assert!(bmp.width > 0 && bmp.height > 0);
        assert!(bmp.pixels.contains(&255));
        assert!(bmp.top < 0.0);

        let gid_space = face.glyph_id(' ').expect("space glyph must exist");
        assert!(eng.raster_glyph(&font, gid_space, 48.0).unwrap().is_none());
    }

    #[test]
    fn font_face_is_thread_safe_and_rejects_corrupt_bytes() {
        assert!(FontFace::from_bytes(vec![0u8; 32]).is_err());
        let f = FontFace::from_file(&sample_font()).unwrap();
        let f2 = f.clone();
        let handle = std::thread::spawn(move || {
            let m = f2.metrics(48.0);
            assert!(m.line_height > 0.0);
            assert!(f2.glyph_id('A').is_some());
        });
        handle.join().unwrap();
        assert!(f.metrics(32.0).line_height > 0.0);
    }

    #[test]
    fn missing_font_reports_file_path() {
        let mut eng = TextEngine::new();
        let err = match eng.font("nonexistent/font.ttf") {
            Err(e) => e,
            Ok(_) => panic!("missing font should fail to load"),
        };
        assert!(
            err.contains("nonexistent/font.ttf"),
            "error should include path: {err}"
        );
    }

    #[test]
    fn rich_text_spans_apply_per_span_size_font_and_brush_index() {
        let mut eng = TextEngine::new();
        let reg = sample_font();
        let bold = bold_font();
        let spans = [
            TextSpanSpec {
                text: "Hello ",
                font: None,
                size: None,
                font_weight: None,
                letter_spacing: None,
                brush_index: None,
            },
            TextSpanSpec {
                text: "World",
                font: Some(&bold),
                size: Some(64.0),
                font_weight: None,
                letter_spacing: None,
                brush_index: Some(1),
            },
        ];
        let layout = eng
            .layout_text(&TextSpec {
                spans: &spans,
                ..make_spec(&reg, "", 32.0, TextAlign::Left, 0.0)
            })
            .unwrap();
        assert!(layout.runs.len() >= 2, "expected separate runs for distinct span styles");
        assert!(layout.runs.iter().any(|r| r.brush_index == 0 && (r.font_size - 32.0).abs() < 0.1));
        assert!(layout.runs.iter().any(|r| r.brush_index == 1 && (r.font_size - 64.0).abs() < 0.1));
    }

    #[test]
    fn reveal_hides_tail_without_shifting_bounds_in_char_and_word_modes() {
        assert_eq!(reveal_byte_cutoff("one two three", 0.0, RevealMode::Word), 0);
        assert_eq!(reveal_byte_cutoff("one two three", 0.4, RevealMode::Word), 3);
        assert_eq!(reveal_byte_cutoff("one two three", 0.7, RevealMode::Word), 7);
        assert_eq!(reveal_byte_cutoff("one two three", 1.0, RevealMode::Word), 13);

        let mut eng = TextEngine::new();
        let font = sample_font();
        let full = eng
            .layout_text(&make_spec(&font, "ABCDEFGH", 40.0, TextAlign::Center, 0.0))
            .unwrap();
        let half = eng
            .layout_text(&TextSpec {
                reveal: 0.5,
                reveal_mode: RevealMode::Char,
                ..make_spec(&font, "ABCDEFGH", 40.0, TextAlign::Center, 0.0)
            })
            .unwrap();
        let full_glyphs: usize = full.runs.iter().map(|r| r.glyphs.len()).sum();
        let half_glyphs: usize = half.runs.iter().map(|r| r.glyphs.len()).sum();
        assert_eq!(full_glyphs, 8);
        assert_eq!(half_glyphs, 4);
        // Bounds must stay identical for jitter-free centered typewriter reveal.
        assert_eq!(full.bounds, half.bounds);
    }
}
