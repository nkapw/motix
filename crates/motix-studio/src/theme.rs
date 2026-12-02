//! Flat, minimal, Zed-inspired design tokens for Motix Studio (Dark & Light modes).
//!
//! Matches the audited FigCraft `Theme` variable collection 1:1:
//! - Neutral surfaces separated by 1px hairline strokes (no gradients or glow)
//! - Single muted blue accent for active/selected states, playhead, and primary actions
//! - Consistent small radii: `4px` general, `6px` modals/popovers, `0px` sharp bars
//! - Subtle shadow (`offset: [0, 4], blur: 12, alpha: 12%`) reserved strictly for modals & popovers

use egui::{
    Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Shadow, Stroke,
    TextStyle, Visuals,
};
use std::sync::Arc;

const STUDIO_FONT_BYTES: &[u8] = include_bytes!("../../../examples/assets/DejaVuSans.ttf");

/// Registers Motix Studio's bundled UI font (`DejaVuSans.ttf`) for both
/// `Proportional` and `Monospace` families.
///
/// Required because `egui 0.37` sets `default = []` (no embedded default fonts
/// unless `default_fonts` is enabled or custom fonts are registered).
pub fn install_studio_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    fonts.font_data.insert(
        "motix_sans".to_owned(),
        Arc::new(FontData::from_static(STUDIO_FONT_BYTES)),
    );
    fonts
        .families
        .entry(FontFamily::Proportional)
        .or_default()
        .insert(0, "motix_sans".to_owned());
    fonts
        .families
        .entry(FontFamily::Monospace)
        .or_default()
        .insert(0, "motix_sans".to_owned());
    ctx.set_fonts(fonts);
}

pub const RADIUS_DEFAULT: u8 = 4;
pub const RADIUS_MODAL: u8 = 6;
pub const STROKE_WIDTH: f32 = 1.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeMode {
    #[default]
    Dark,
    Light,
}

impl ThemeMode {
    pub fn toggle(self) -> Self {
        match self {
            Self::Dark => Self::Light,
            Self::Light => Self::Dark,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Dark => "Dark",
            Self::Light => "Light",
        }
    }
}

/// Complete semantic color palette matching the FigCraft `Theme` collection.
#[derive(Debug, Clone, Copy)]
pub struct ThemeTokens {
    pub bg_canvas: Color32,
    pub bg_app: Color32,
    pub bg_panel: Color32,
    pub bg_surface: Color32,
    pub bg_hover: Color32,
    pub bg_selected: Color32,

    pub border_default: Color32,
    pub border_strong: Color32,

    pub text_primary: Color32,
    pub text_secondary: Color32,
    pub text_muted: Color32,
    pub text_on_accent: Color32,

    pub accent_default: Color32,
    pub accent_subtle: Color32,

    pub status_error: Color32,
    pub status_success: Color32,
    pub status_warning: Color32,
}

impl ThemeTokens {
    pub const DARK: Self = Self {
        bg_canvas: Color32::from_rgb(0x0E, 0x0E, 0x0E),
        bg_app: Color32::from_rgb(0x14, 0x14, 0x14),
        bg_panel: Color32::from_rgb(0x1B, 0x1B, 0x1B),
        bg_surface: Color32::from_rgb(0x22, 0x22, 0x22),
        bg_hover: Color32::from_rgb(0x2A, 0x2A, 0x2A),
        bg_selected: Color32::from_rgb(0x30, 0x30, 0x30),

        border_default: Color32::from_rgb(0x2E, 0x2E, 0x2E),
        border_strong: Color32::from_rgb(0x3D, 0x3D, 0x3D),

        text_primary: Color32::from_rgb(0xE6, 0xE6, 0xE6),
        text_secondary: Color32::from_rgb(0xA0, 0xA0, 0xA0),
        text_muted: Color32::from_rgb(0x6E, 0x6E, 0x6E),
        text_on_accent: Color32::from_rgb(0x0E, 0x0E, 0x0E),

        accent_default: Color32::from_rgb(0x4C, 0x8D, 0xF6),
        accent_subtle: Color32::from_rgb(0x1F, 0x2F, 0x4A),

        status_error: Color32::from_rgb(0xE5, 0x53, 0x4B),
        status_success: Color32::from_rgb(0x4F, 0xA3, 0x6B),
        status_warning: Color32::from_rgb(0xD4, 0xA2, 0x3A),
    };

    pub const LIGHT: Self = Self {
        bg_canvas: Color32::from_rgb(0xED, 0xED, 0xED),
        bg_app: Color32::from_rgb(0xF7, 0xF7, 0xF7),
        bg_panel: Color32::from_rgb(0xFF, 0xFF, 0xFF),
        bg_surface: Color32::from_rgb(0xF0, 0xF0, 0xF0),
        bg_hover: Color32::from_rgb(0xE8, 0xE8, 0xE8),
        bg_selected: Color32::from_rgb(0xE2, 0xE2, 0xE2),

        border_default: Color32::from_rgb(0xE0, 0xE0, 0xE0),
        border_strong: Color32::from_rgb(0xCF, 0xCF, 0xCF),

        text_primary: Color32::from_rgb(0x1A, 0x1A, 0x1A),
        text_secondary: Color32::from_rgb(0x5C, 0x5C, 0x5C),
        text_muted: Color32::from_rgb(0x8A, 0x8A, 0x8A),
        text_on_accent: Color32::from_rgb(0xFF, 0xFF, 0xFF),

        accent_default: Color32::from_rgb(0x2F, 0x6F, 0xDE),
        accent_subtle: Color32::from_rgb(0xDC, 0xE8, 0xFB),

        status_error: Color32::from_rgb(0xC2, 0x35, 0x2D),
        status_success: Color32::from_rgb(0x2E, 0x7A, 0x47),
        status_warning: Color32::from_rgb(0x8A, 0x5F, 0x00),
    };

    pub fn for_mode(mode: ThemeMode) -> Self {
        match mode {
            ThemeMode::Dark => Self::DARK,
            ThemeMode::Light => Self::LIGHT,
        }
    }

    /// Subtle shadow reserved strictly for modals and floating popovers (`Y4, blur 12, 12%`).
    pub fn modal_shadow() -> Shadow {
        Shadow {
            offset: [0, 4],
            blur: 12,
            spread: 0,
            color: Color32::from_rgba_unmultiplied(0, 0, 0, 31),
        }
    }
}

/// Applies the Zed-minimal flat `ThemeTokens` and compact typography scale to an `egui::Context`.
pub fn apply_theme(ctx: &egui::Context, mode: ThemeMode) {
    let t = ThemeTokens::for_mode(mode);
    let mut visuals = match mode {
        ThemeMode::Dark => Visuals::dark(),
        ThemeMode::Light => Visuals::light(),
    };

    let cr = CornerRadius::same(RADIUS_DEFAULT);
    let border_def = Stroke::new(STROKE_WIDTH, t.border_default);
    let border_str = Stroke::new(STROKE_WIDTH, t.border_strong);

    visuals.panel_fill = t.bg_panel;
    visuals.window_fill = t.bg_panel;
    visuals.extreme_bg_color = t.bg_app;
    visuals.faint_bg_color = t.bg_surface;
    visuals.code_bg_color = t.bg_app;
    visuals.override_text_color = Some(t.text_primary);
    visuals.hyperlink_color = t.accent_default;
    visuals.warn_fg_color = t.status_warning;
    visuals.error_fg_color = t.status_error;

    visuals.window_corner_radius = CornerRadius::same(RADIUS_MODAL);
    visuals.window_stroke = border_str;
    visuals.window_shadow = ThemeTokens::modal_shadow();
    visuals.popup_shadow = ThemeTokens::modal_shadow();
    visuals.menu_corner_radius = CornerRadius::same(RADIUS_DEFAULT);

    visuals.selection.bg_fill = t.accent_subtle;
    visuals.selection.stroke = Stroke::new(STROKE_WIDTH, t.accent_default);

    visuals.widgets.noninteractive.bg_fill = t.bg_panel;
    visuals.widgets.noninteractive.weak_bg_fill = t.bg_surface;
    visuals.widgets.noninteractive.bg_stroke = border_def;
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, t.text_secondary);
    visuals.widgets.noninteractive.corner_radius = cr;

    visuals.widgets.inactive.bg_fill = t.bg_surface;
    visuals.widgets.inactive.weak_bg_fill = t.bg_surface;
    visuals.widgets.inactive.bg_stroke = border_def;
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, t.text_primary);
    visuals.widgets.inactive.corner_radius = cr;

    visuals.widgets.hovered.bg_fill = t.bg_hover;
    visuals.widgets.hovered.weak_bg_fill = t.bg_hover;
    visuals.widgets.hovered.bg_stroke = border_str;
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, t.text_primary);
    visuals.widgets.hovered.corner_radius = cr;
    visuals.widgets.hovered.expansion = 0.0;

    visuals.widgets.active.bg_fill = t.bg_selected;
    visuals.widgets.active.weak_bg_fill = t.bg_selected;
    visuals.widgets.active.bg_stroke = Stroke::new(STROKE_WIDTH, t.accent_default);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, t.text_primary);
    visuals.widgets.active.corner_radius = cr;
    visuals.widgets.active.expansion = 0.0;

    visuals.widgets.open.bg_fill = t.bg_selected;
    visuals.widgets.open.weak_bg_fill = t.bg_selected;
    visuals.widgets.open.bg_stroke = border_str;
    visuals.widgets.open.fg_stroke = Stroke::new(1.0, t.text_primary);
    visuals.widgets.open.corner_radius = cr;

    let egui_theme = match mode {
        ThemeMode::Dark => egui::Theme::Dark,
        ThemeMode::Light => egui::Theme::Light,
    };
    ctx.set_theme(egui_theme);
    ctx.set_visuals_of(egui_theme, visuals);

    // Compact studio typography: 11 / 12 / 13 / 16 proportional + 12 monospace.
    ctx.style_mut_of(egui_theme, |style| {
        style.text_styles.insert(
            TextStyle::Small,
            FontId::new(11.0, FontFamily::Proportional),
        );
        style.text_styles.insert(
            TextStyle::Body,
            FontId::new(12.0, FontFamily::Proportional),
        );
        style.text_styles.insert(
            TextStyle::Button,
            FontId::new(12.0, FontFamily::Proportional),
        );
        style.text_styles.insert(
            TextStyle::Heading,
            FontId::new(16.0, FontFamily::Proportional),
        );
        style.text_styles.insert(
            TextStyle::Monospace,
            FontId::new(12.0, FontFamily::Monospace),
        );
        style.spacing.item_spacing = egui::vec2(6.0, 6.0);
        style.spacing.button_padding = egui::vec2(8.0, 4.0);
        style.spacing.indent = 14.0;
    });
}
