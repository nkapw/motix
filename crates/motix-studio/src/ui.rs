//! Immediate-mode UI layout for Motix Studio following the audited Zed-minimal flat design.

use crate::state::{
    format_pin_agent_prompt, pick_scene_file_native, shape_badge, shape_type_name, EncoderChoice,
    ExportFormatChoice, InspectorTab, LeftTab, StudioState, ViewMode,
};
use crate::theme::{ThemeTokens, RADIUS_DEFAULT, RADIUS_MODAL, STROKE_WIDTH};
use egui::{
    Align, Color32, CornerRadius, FontId, Frame, Layout, Margin, Pos2, Rect, RichText, Sense,
    Stroke, TextureId, Ui, Vec2,
};
use scene_core::review::{pins_queue_path, PinStatus};
use scene_core::{Effect, Layer, Shape};
use std::collections::HashSet;

/// Renders the entire Motix Studio interface for the current frame.
pub fn draw_studio_ui(
    ui: &mut Ui,
    state: &mut StudioState,
    canvas_tex: TextureId,
) {
    let t = ThemeTokens::for_mode(state.theme);

    draw_topbar(ui, state, &t);

    if state.view_mode != ViewMode::Storyboard {
        draw_bottom_timeline(ui, state, &t);
        draw_left_sidebar(ui, state, &t);
    }

    draw_right_sidebar(ui, state, &t);

    egui::CentralPanel::default()
        .frame(Frame::NONE.fill(t.bg_canvas))
        .show(ui, |ui| match state.view_mode {
            ViewMode::Preview | ViewMode::Inspect => {
                draw_center_viewport(ui, state, canvas_tex, &t);
            }
            ViewMode::Storyboard => {
                draw_storyboard_view(ui, state, &t);
            }
        });

    if state.export.open {
        draw_export_modal(ui.ctx(), state, &t);
    }
    if state.scene_picker_open {
        draw_scene_picker_modal(ui.ctx(), state, &t);
    }
}

fn draw_topbar(ui: &mut Ui, state: &mut StudioState, t: &ThemeTokens) {
    let frame = Frame::NONE
        .fill(t.bg_panel)
        .stroke(Stroke::new(STROKE_WIDTH, t.border_default))
        .inner_margin(Margin::symmetric(12, 8));

    egui::Panel::top("motix_topbar")
        .exact_size(44.0)
        .frame(frame)
        .show(ui, |ui| {
            ui.horizontal_centered(|ui| {
                // Brand badge
                Frame::NONE
                    .fill(t.bg_selected)
                    .corner_radius(CornerRadius::same(RADIUS_DEFAULT))
                    .inner_margin(Margin::symmetric(7, 3))
                    .show(ui, |ui| {
                        ui.label(RichText::new("M").color(t.text_primary).size(13.0));
                    });
                ui.label(RichText::new("Motix Studio").color(t.text_primary).size(13.0));
                ui.separator();
                let scene_btn = egui::Button::new(
                    RichText::new(format!("{} ▾", state.scene_path))
                        .color(t.text_primary)
                        .monospace()
                        .size(12.0),
                )
                .fill(if state.scene_picker_open {
                    t.bg_selected
                } else {
                    t.bg_surface
                })
                .stroke(Stroke::new(
                    STROKE_WIDTH,
                    if state.scene_picker_open {
                        t.border_strong
                    } else {
                        t.border_default
                    },
                ))
                .corner_radius(CornerRadius::same(RADIUS_DEFAULT));
                if ui
                    .add(scene_btn)
                    .on_hover_text("Switch scene or open another .json file")
                    .clicked()
                {
                    state.scene_picker_open = !state.scene_picker_open;
                    state.scene_picker_error = None;
                }

                // Hot-reload status pill
                let (dot_col, label_txt, label_col) = if state.reload_error.is_some() {
                    (t.status_error, "Reload Error", t.status_error)
                } else {
                    (t.text_secondary, "Hot Reload", t.text_secondary)
                };
                Frame::NONE
                    .fill(t.bg_surface)
                    .stroke(Stroke::new(STROKE_WIDTH, t.border_default))
                    .corner_radius(CornerRadius::same(RADIUS_DEFAULT))
                    .inner_margin(Margin::symmetric(8, 2))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 5.0;
                            ui.label(RichText::new("●").color(dot_col).size(9.0));
                            ui.label(RichText::new(label_txt).color(label_col).size(11.0));
                        });
                    });

                if let Some(toast) = state.active_toast() {
                    ui.label(RichText::new(toast).color(t.accent_default).size(11.0));
                }

                // Right-aligned controls + center switcher
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    // Primary Export CTA
                    let export_btn = egui::Button::new(
                        RichText::new("Export").color(t.text_on_accent).size(12.0),
                    )
                    .fill(t.accent_default)
                    .stroke(Stroke::NONE)
                    .corner_radius(CornerRadius::same(RADIUS_DEFAULT));
                    if ui.add(export_btn).clicked() {
                        state.export.open = true;
                    }

                    // Resolution / FPS telemetry pill
                    Frame::NONE
                        .fill(t.bg_surface)
                        .stroke(Stroke::new(STROKE_WIDTH, t.border_default))
                        .corner_radius(CornerRadius::same(RADIUS_DEFAULT))
                        .inner_margin(Margin::symmetric(8, 3))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(format!(
                                    "{}x{} · {}fps",
                                    state.scene.width, state.scene.height, state.scene.fps
                                ))
                                .color(t.text_secondary)
                                .monospace()
                                .size(12.0),
                            );
                        });

                    // Valid badge
                    let (val_txt, val_col) = if state.reload_error.is_some() {
                        ("Error", t.status_error)
                    } else {
                        ("Valid", t.status_success)
                    };
                    Frame::NONE
                        .fill(t.bg_surface)
                        .stroke(Stroke::new(STROKE_WIDTH, t.border_default))
                        .corner_radius(CornerRadius::same(RADIUS_DEFAULT))
                        .inner_margin(Margin::symmetric(8, 3))
                        .show(ui, |ui| {
                            ui.label(RichText::new(val_txt).color(val_col).size(11.0));
                        });

                    // Dark / Light mode toggle (uses the audited Theme tokens)
                    let theme_btn = egui::Button::new(
                        RichText::new(state.theme.label())
                            .color(t.text_secondary)
                            .size(11.0),
                    )
                    .fill(t.bg_surface)
                    .stroke(Stroke::new(STROKE_WIDTH, t.border_default))
                    .corner_radius(CornerRadius::same(RADIUS_DEFAULT));
                    if ui.add(theme_btn).on_hover_text("Toggle Dark / Light theme").clicked() {
                        state.theme = state.theme.toggle();
                    }

                    ui.add_space(12.0);

                    // Segmented View Mode Switcher
                    Frame::NONE
                        .fill(t.bg_app)
                        .stroke(Stroke::new(STROKE_WIDTH, t.border_default))
                        .corner_radius(CornerRadius::same(RADIUS_DEFAULT))
                        .inner_margin(Margin::same(2))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 2.0;
                                for (mode, label) in [
                                    (ViewMode::Storyboard, "Storyboard"),
                                    (ViewMode::Inspect, "Inspect"),
                                    (ViewMode::Preview, "Preview"),
                                ] {
                                    let active = state.view_mode == mode;
                                    let btn = egui::Button::new(
                                        RichText::new(label)
                                            .color(if active {
                                                t.text_primary
                                            } else {
                                                t.text_secondary
                                            })
                                            .size(12.0),
                                    )
                                    .fill(if active { t.bg_selected } else { Color32::TRANSPARENT })
                                    .stroke(if active {
                                        Stroke::new(STROKE_WIDTH, t.border_strong)
                                    } else {
                                        Stroke::NONE
                                    })
                                    .corner_radius(CornerRadius::same(RADIUS_DEFAULT));
                                    if ui.add(btn).clicked() {
                                        state.view_mode = mode;
                                        if mode == ViewMode::Inspect {
                                            state.show_bounds = true;
                                        }
                                    }
                                }
                            });
                        });
                });
            });
        });
}

fn draw_left_sidebar(ui: &mut Ui, state: &mut StudioState, t: &ThemeTokens) {
    let frame = Frame::NONE
        .fill(t.bg_panel)
        .stroke(Stroke::new(STROKE_WIDTH, t.border_default))
        .inner_margin(Margin::same(10));

    egui::Panel::left("motix_left_sidebar")
        .exact_size(252.0)
        .resizable(false)
        .frame(frame)
        .show(ui, |ui| {
            // Tabs
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 14.0;
                for (tab, label) in [
                    (LeftTab::Layers, "Layers"),
                    (LeftTab::Assets, "Assets"),
                    (LeftTab::Audio, "Audio"),
                ] {
                    let active = state.left_tab == tab;
                    let resp = ui.selectable_label(
                        false,
                        RichText::new(label)
                            .color(if active { t.text_primary } else { t.text_secondary })
                            .size(12.0),
                    );
                    if active {
                        let r = resp.rect;
                        ui.painter().line_segment(
                            [Pos2::new(r.left(), r.bottom() + 2.0), Pos2::new(r.right(), r.bottom() + 2.0)],
                            Stroke::new(2.0, t.accent_default),
                        );
                    }
                    if resp.clicked() {
                        state.left_tab = tab;
                    }
                }
            });
            ui.add_space(6.0);
            ui.separator();
            ui.add_space(6.0);

            match state.left_tab {
                LeftTab::Layers => {
                    // Search filter
                    ui.add(
                        egui::TextEdit::singleline(&mut state.layer_filter)
                            .hint_text("Filter layers...")
                            .desired_width(f32::INFINITY),
                    );
                    ui.add_space(6.0);

                    let overlapping_ids: HashSet<String> = state
                        .inspection
                        .as_ref()
                        .map(|rep| {
                            rep.overlaps
                                .iter()
                                .flat_map(|ov| [ov.a.clone(), ov.b.clone()])
                                .collect()
                        })
                        .unwrap_or_default();

                    let filter = state.layer_filter.to_lowercase();
                    let layers_clone = state.scene.layers.clone();
                    let has_camera = state.scene.camera.is_some();

                    let list_height = (ui.available_height() - 124.0).max(120.0);
                    egui::ScrollArea::vertical()
                        .max_height(list_height)
                        .show(ui, |ui| {
                            if has_camera && (filter.is_empty() || "camera_2d".contains(&filter)) {
                                draw_tree_row(
                                    ui,
                                    "CM",
                                    "camera_2d",
                                    "cam",
                                    0,
                                    false,
                                    false,
                                    false,
                                    false,
                                    t,
                                );
                            }
                            for layer in &layers_clone {
                                draw_layer_tree_recursive(
                                    ui,
                                    layer,
                                    0,
                                    &filter,
                                    &overlapping_ids,
                                    &mut state.selected_layer_id,
                                    t,
                                );
                            }
                        });
                }
                LeftTab::Assets => {
                    ui.label(RichText::new("Scene Assets").color(t.text_secondary).size(11.0));
                    ui.add_space(4.0);
                    let mut count = 0usize;
                    for l in &state.scene.layers {
                        match &l.shape {
                            Shape::Image { src, .. }
                            | Shape::Svg { src, .. }
                            | Shape::Lottie { src, .. }
                            | Shape::Video { src, .. } => {
                                count += 1;
                                ui.label(
                                    RichText::new(format!("{} · {src}", l.id))
                                        .color(t.text_primary)
                                        .size(11.0),
                                );
                            }
                            Shape::Text { font, .. } => {
                                count += 1;
                                ui.label(
                                    RichText::new(format!("font · {font}"))
                                        .color(t.text_secondary)
                                        .size(11.0),
                                );
                            }
                            _ => {}
                        }
                    }
                    if count == 0 {
                        ui.label(
                            RichText::new("No external media assets.")
                                .color(t.text_secondary)
                                .size(11.0),
                        );
                    }
                }
                LeftTab::Audio => {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!("Audio Tracks ({})", state.scene.audio.len()))
                                .color(t.text_secondary)
                                .size(11.0),
                        );
                        if state.has_audio() {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let label = if state.audio_sync.muted {
                                    "Muted"
                                } else {
                                    "48kHz Sync"
                                };
                                let col = if state.audio_sync.muted {
                                    t.text_muted
                                } else {
                                    t.status_success
                                };
                                ui.label(RichText::new(label).color(col).size(11.0));
                            });
                        }
                    });
                    if let Some(err) = &state.audio_data.error {
                        ui.add_space(4.0);
                        ui.label(RichText::new(err).color(t.status_error).size(11.0));
                    }
                    ui.add_space(4.0);
                    if state.scene.audio.is_empty() {
                        ui.label(
                            RichText::new("No audio tracks in scene.")
                                .color(t.text_secondary)
                                .size(11.0),
                        );
                    } else {
                        for (idx, tr) in state.scene.audio.iter().enumerate() {
                            Frame::NONE
                                .fill(t.bg_surface)
                                .stroke(Stroke::new(STROKE_WIDTH, t.border_default))
                                .corner_radius(CornerRadius::same(RADIUS_DEFAULT))
                                .inner_margin(Margin::same(8))
                                .show(ui, |ui| {
                                    ui.label(
                                        RichText::new(format!("#{idx} {}", tr.src))
                                            .color(t.text_primary)
                                            .size(11.0),
                                    );
                                    ui.label(
                                        RichText::new(format!(
                                            "start {:.2}s · vol {:.2}",
                                            tr.start, tr.volume
                                        ))
                                        .color(t.text_secondary)
                                        .monospace()
                                        .size(12.0),
                                    );
                                });
                            ui.add_space(4.0);
                        }
                    }
                }
            }

            // Bottom Motix Inspect Diagnostics Card
            ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
                Frame::NONE
                    .fill(t.bg_surface)
                    .stroke(Stroke::new(STROKE_WIDTH, t.border_default))
                    .corner_radius(CornerRadius::same(RADIUS_DEFAULT))
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        let overlaps = state
                            .inspection
                            .as_ref()
                            .map(|r| r.overlaps.clone())
                            .unwrap_or_default();
                        let active_count = state
                            .inspection
                            .as_ref()
                            .map(|r| r.active_layers.len())
                            .unwrap_or(0);
                        let ooc_count = state
                            .inspection
                            .as_ref()
                            .map(|r| r.out_of_canvas_ids.len())
                            .unwrap_or(0);
                        let warn_count = overlaps.len() + ooc_count;

                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new("MOTIX INSPECT")
                                    .color(t.text_secondary)
                                    .size(11.0),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let (badge_txt, badge_col) = if warn_count > 0 {
                                    (format!("{warn_count} Warning"), t.status_warning)
                                } else {
                                    ("Clean".to_string(), t.status_success)
                                };
                                ui.label(RichText::new(badge_txt).color(badge_col).size(11.0));
                            });
                        });
                        ui.add_space(4.0);
                        if let Some(err) = &state.reload_error {
                            ui.label(RichText::new(err).color(t.status_error).size(11.0));
                        } else if let Some(first) = overlaps.first() {
                            ui.label(
                                RichText::new(format!(
                                    "{} overlaps {} ({:.0}px²)",
                                    first.a, first.b, first.area
                                ))
                                .color(t.text_primary)
                                .size(11.0),
                            );
                            if ui
                                .link(
                                    RichText::new(format!("Select {} →", first.a))
                                        .color(t.accent_default)
                                        .size(11.0),
                                )
                                .clicked()
                            {
                                state.selected_layer_id = Some(first.a.clone());
                            }
                        } else {
                            ui.label(
                                RichText::new("No overlaps or out-of-canvas bounds.")
                                    .color(t.text_secondary)
                                    .size(11.0),
                            );
                        }
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(format!(
                                "{active_count} active · {} total layers",
                                state.scene.layers.len()
                            ))
                            .color(t.text_secondary)
                            .monospace()
                            .size(12.0),
                        );
                    });
            });
        });
}

fn draw_layer_tree_recursive(
    ui: &mut Ui,
    layer: &Layer,
    depth: usize,
    filter: &str,
    overlapping: &HashSet<String>,
    selected: &mut Option<String>,
    t: &ThemeTokens,
) {
    let matches = filter.is_empty() || layer.id.to_lowercase().contains(filter);
    if matches {
        let is_sel = selected.as_deref() == Some(layer.id.as_str());
        let has_fx = !layer.effects.is_empty();
        let has_audio = !layer.audio_reactive.is_empty();
        let has_warn = overlapping.contains(&layer.id);
        let meta = if layer.fixed {
            "fixed"
        } else {
            shape_type_name(&layer.shape)
        };
        if draw_tree_row(
            ui,
            shape_badge(&layer.shape),
            &layer.id,
            meta,
            depth,
            is_sel,
            has_fx,
            has_audio,
            has_warn,
            t,
        ) {
            *selected = Some(layer.id.clone());
        }
    }
    if let Shape::Group { children, .. } = &layer.shape {
        for child in children {
            draw_layer_tree_recursive(ui, child, depth + 1, filter, overlapping, selected, t);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_tree_row(
    ui: &mut Ui,
    badge: &str,
    name: &str,
    meta: &str,
    depth: usize,
    selected: bool,
    has_fx: bool,
    has_audio: bool,
    has_warn: bool,
    t: &ThemeTokens,
) -> bool {
    let fill = if selected {
        t.bg_selected
    } else {
        Color32::TRANSPARENT
    };
    let stroke = if selected {
        Stroke::new(STROKE_WIDTH, t.border_default)
    } else {
        Stroke::NONE
    };
    let resp = Frame::NONE
        .fill(fill)
        .stroke(stroke)
        .corner_radius(CornerRadius::same(RADIUS_DEFAULT))
        .inner_margin(Margin {
            left: 6 + (depth as i8 * 14),
            right: 6,
            top: 4,
            bottom: 4,
        })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                Frame::NONE
                    .fill(t.bg_surface)
                    .stroke(Stroke::new(STROKE_WIDTH, t.border_default))
                    .corner_radius(CornerRadius::same(RADIUS_DEFAULT))
                    .inner_margin(Margin::symmetric(4, 1))
                    .show(ui, |ui| {
                        ui.label(RichText::new(badge).color(t.text_secondary).size(11.0));
                    });
                ui.label(
                    RichText::new(name)
                        .color(if selected { t.text_primary } else { t.text_secondary })
                        .size(12.0),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if has_warn {
                        ui.label(RichText::new("!").color(t.status_warning).size(11.0));
                    }
                    if has_audio {
                        ui.label(RichText::new("AR").color(t.text_secondary).size(11.0));
                    }
                    if has_fx {
                        ui.label(RichText::new("FX").color(t.text_secondary).size(11.0));
                    }
                    ui.label(RichText::new(meta).color(t.text_secondary).size(11.0));
                });
            });
        })
        .response
        .interact(Sense::click());
    resp.clicked()
}

fn draw_center_viewport(
    ui: &mut Ui,
    state: &mut StudioState,
    canvas_tex: TextureId,
    t: &ThemeTokens,
) {
    let full = ui.available_rect_before_wrap();

    // Top HUD strip inside viewport
    let hud_rect = Rect::from_min_size(full.min + Vec2::new(12.0, 10.0), Vec2::new(full.width() - 24.0, 28.0));
    ui.scope_builder(egui::UiBuilder::new().max_rect(hud_rect), |ui| {
        ui.horizontal_centered(|ui| {
            Frame::NONE
                .fill(t.bg_surface)
                .stroke(Stroke::new(STROKE_WIDTH, t.border_default))
                .corner_radius(CornerRadius::same(RADIUS_DEFAULT))
                .inner_margin(Margin::symmetric(8, 3))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(format!("Vello 0.12 · {:.1} ms/f", state.last_render_ms))
                            .color(t.text_secondary)
                            .monospace()
                            .size(12.0),
                    );
                });

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                // Cursor XY telemetry
                let xy_text = match state.cursor_canvas_xy {
                    Some([x, y]) => format!("XY {:.0}, {:.0}", x, y),
                    None => format!("{}x{}", state.scene.width, state.scene.height),
                };
                Frame::NONE
                    .fill(t.bg_surface)
                    .stroke(Stroke::new(STROKE_WIDTH, t.border_default))
                    .corner_radius(CornerRadius::same(RADIUS_DEFAULT))
                    .inner_margin(Margin::symmetric(8, 3))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(xy_text)
                                .color(t.text_secondary)
                                .monospace()
                                .size(12.0),
                        );
                    });

                // Pin Mode toggle
                let pin_btn = toggle_pill("Pin Mode", state.pin_mode, t);
                if ui.add(pin_btn).on_hover_text("Click canvas to drop an Agent Pin").clicked() {
                    state.pin_mode = !state.pin_mode;
                }

                // Safe Area toggle
                let safe_btn = toggle_pill("Safe Area", state.show_safe_area, t);
                if ui.add(safe_btn).clicked() {
                    state.show_safe_area = !state.show_safe_area;
                }

                // Bounds toggle
                let bounds_btn = toggle_pill(
                    if state.show_bounds { "Bounds ON" } else { "Bounds" },
                    state.show_bounds,
                    t,
                );
                if ui.add(bounds_btn).clicked() {
                    state.show_bounds = !state.show_bounds;
                }
            });
        });
    });

    // Compute aspect-preserving stage rect between top HUD and bottom transport bar
    let stage_area = Rect::from_min_max(
        Pos2::new(full.left() + 20.0, full.top() + 48.0),
        Pos2::new(full.right() - 20.0, full.bottom() - 68.0),
    );
    let sw = state.scene.width.max(1) as f32;
    let sh = state.scene.height.max(1) as f32;
    let scale = (stage_area.width() / sw).min(stage_area.height() / sh).max(0.05);
    let draw_size = Vec2::new(sw * scale, sh * scale);
    let stage_rect = Rect::from_center_size(stage_area.center(), draw_size);

    // Draw live GPU Vello texture zero-copy
    let stage_resp = ui.allocate_rect(stage_rect, Sense::click());
    let painter = ui.painter();
    painter.rect_filled(stage_rect, CornerRadius::same(RADIUS_DEFAULT), t.bg_app);
    painter.image(
        canvas_tex,
        stage_rect,
        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
        Color32::WHITE,
    );
    painter.rect_stroke(
        stage_rect,
        CornerRadius::same(RADIUS_DEFAULT),
        Stroke::new(STROKE_WIDTH, t.border_default),
        egui::StrokeKind::Outside,
    );

    // Track pointer canvas coordinates
    if let Some(hover_pos) = stage_resp.hover_pos() {
        let cx = ((hover_pos.x - stage_rect.left()) / scale).clamp(0.0, sw);
        let cy = ((hover_pos.y - stage_rect.top()) / scale).clamp(0.0, sh);
        state.cursor_canvas_xy = Some([cx, cy]);
    } else {
        state.cursor_canvas_xy = None;
    }

    // Click interaction: drop pin or pick layer under cursor
    if stage_resp.clicked() {
        if let Some(pos) = stage_resp.interact_pointer_pos() {
            let cx = ((pos.x - stage_rect.left()) / scale).clamp(0.0, sw);
            let cy = ((pos.y - stage_rect.top()) / scale).clamp(0.0, sh);
            let hit_layer = state.inspection.as_ref().and_then(|rep| {
                rep.active_layers
                    .iter()
                    .rev()
                    .find(|l| {
                        cx >= l.bounds[0]
                            && cx <= l.bounds[2]
                            && cy >= l.bounds[1]
                            && cy <= l.bounds[3]
                    })
                    .map(|l| l.id.clone())
            });
            if state.pin_mode {
                let target = hit_layer.or_else(|| state.selected_layer_id.clone());
                state.add_pin(cx, cy, target);
                state.inspector_tab = InspectorTab::Agent;
            } else if let Some(id) = hit_layer {
                state.selected_layer_id = Some(id);
            }
        }
    }

    // Safe area guide (90%)
    if state.show_safe_area {
        let inset = Vec2::new(stage_rect.width() * 0.05, stage_rect.height() * 0.05);
        let safe_rect = stage_rect.shrink2(inset);
        painter.rect_stroke(
            safe_rect,
            CornerRadius::ZERO,
            Stroke::new(STROKE_WIDTH, t.border_strong),
            egui::StrokeKind::Inside,
        );
    }

    // Inspect bounding boxes & overlap warnings
    if state.show_bounds {
        if let Some(rep) = &state.inspection {
            // Overlap warning zones
            for ov in &rep.overlaps {
                let r = canvas_to_screen(ov.intersection, stage_rect, scale);
                painter.rect_stroke(
                    r,
                    CornerRadius::same(RADIUS_DEFAULT),
                    Stroke::new(STROKE_WIDTH, t.status_warning),
                    egui::StrokeKind::Outside,
                );
            }
            // Selected layer bounding box + 4 handles + dimension label
            if let Some(sel_id) = &state.selected_layer_id {
                if let Some(lb) = rep.active_layers.iter().find(|l| &l.id == sel_id) {
                    let r = canvas_to_screen(lb.bounds, stage_rect, scale);
                    painter.rect_stroke(
                        r,
                        CornerRadius::ZERO,
                        Stroke::new(STROKE_WIDTH, t.accent_default),
                        egui::StrokeKind::Outside,
                    );
                    for corner in [r.left_top(), r.right_top(), r.left_bottom(), r.right_bottom()] {
                        let hr = Rect::from_center_size(corner, Vec2::splat(6.0));
                        painter.rect_filled(hr, CornerRadius::ZERO, t.bg_panel);
                        painter.rect_stroke(
                            hr,
                            CornerRadius::ZERO,
                            Stroke::new(STROKE_WIDTH, t.accent_default),
                            egui::StrokeKind::Inside,
                        );
                    }
                    // Dimension tag above box
                    let tag = format!("{} · {:.0}x{:.0}", lb.id, lb.width, lb.height);
                    let galley = painter.layout_no_wrap(
                        tag,
                        FontId::monospace(12.0),
                        t.text_on_accent,
                    );
                    let tag_size = galley.size() + Vec2::new(10.0, 4.0);
                    let tag_pos = Pos2::new(
                        (r.center().x - tag_size.x * 0.5).clamp(stage_rect.left(), stage_rect.right() - tag_size.x),
                        (r.top() - tag_size.y - 4.0).max(stage_rect.top() + 2.0),
                    );
                    let tag_rect = Rect::from_min_size(tag_pos, tag_size);
                    painter.rect_filled(
                        tag_rect,
                        CornerRadius::same(RADIUS_DEFAULT),
                        t.accent_default,
                    );
                    painter.galley(tag_pos + Vec2::new(5.0, 2.0), galley, t.text_on_accent);
                }
            }
        }
    }

    // Draw Spatial Agent Pins on canvas
    for pin in &state.pins {
        let p_screen = Pos2::new(
            stage_rect.left() + pin.canvas_x * scale,
            stage_rect.top() + pin.canvas_y * scale,
        );
        let fill = if pin.status == PinStatus::Resolved {
            t.status_success
        } else {
            t.text_primary
        };
        painter.circle_filled(p_screen, 10.0, fill);
        let num_galley = painter.layout_no_wrap(
            pin.id.to_string(),
            FontId::proportional(11.0),
            t.bg_panel,
        );
        painter.galley(
            p_screen - num_galley.size() * 0.5,
            num_galley,
            t.bg_panel,
        );
    }

    // Floating Playback Transport Bar centered at bottom
    let bar_w = 560.0_f32.min(full.width() - 32.0);
    let bar_rect = Rect::from_min_size(
        Pos2::new(full.center().x - bar_w * 0.5, full.bottom() - 54.0),
        Vec2::new(bar_w, 40.0),
    );
    ui.scope_builder(egui::UiBuilder::new().max_rect(bar_rect), |ui| {
        Frame::NONE
            .fill(t.bg_panel)
            .stroke(Stroke::new(STROKE_WIDTH, t.border_default))
            .corner_radius(CornerRadius::same(RADIUS_DEFAULT))
            .inner_margin(Margin::symmetric(12, 6))
            .show(ui, |ui| {
                ui.horizontal_centered(|ui| {
                    if ui.button("|<").clicked() {
                        state.pause();
                        state.seek(0.0);
                    }
                    if ui.button("-1f").clicked() {
                        state.step_frames(-1);
                    }
                    let play_label = if state.paused { "Play" } else { "Pause" };
                    let play_btn = egui::Button::new(
                        RichText::new(play_label).color(t.text_primary).size(12.0),
                    )
                    .fill(t.bg_selected)
                    .stroke(Stroke::new(STROKE_WIDTH, t.border_strong))
                    .corner_radius(CornerRadius::same(RADIUS_DEFAULT));
                    if ui.add(play_btn).clicked() {
                        state.toggle_playback();
                    }
                    if ui.button("+1f").clicked() {
                        state.step_frames(1);
                    }
                    if ui.button(">|").clicked() {
                        state.pause();
                        let dur = state.scene.duration;
                        state.seek(dur);
                    }

                    ui.separator();

                    let total_f = state.scene.frame_count().max(1);
                    let cur_f = ((state.time * state.scene.fps.max(1) as f64).floor() as u32)
                        .min(total_f - 1);
                    ui.label(
                        RichText::new(format!("{:05.2}s", state.time))
                            .color(t.text_primary)
                            .monospace()
                            .size(12.0),
                    );
                    ui.label(
                        RichText::new(format!("/ {:05.2}s", state.scene.duration))
                            .color(t.text_secondary)
                            .monospace()
                            .size(12.0),
                    );
                    Frame::NONE
                        .fill(t.bg_surface)
                        .corner_radius(CornerRadius::same(RADIUS_DEFAULT))
                        .inner_margin(Margin::symmetric(6, 2))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(format!("f{cur_f}/{total_f}"))
                                    .color(t.text_secondary)
                                    .monospace()
                                    .size(12.0),
                            );
                        });

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let next_speed = match state.speed {
                            s if s < 0.75 => 1.0,
                            s if s < 1.5 => 2.0,
                            _ => 0.5,
                        };
                        if ui
                            .button(
                                RichText::new(format!("{:.1}x", state.speed))
                                    .color(t.text_secondary)
                                    .monospace()
                                    .size(12.0),
                            )
                            .clicked()
                        {
                            state.set_speed(next_speed);
                        }
                        if ui
                            .button(
                                RichText::new(if state.looping { "Loop" } else { "Once" })
                                    .color(if state.looping {
                                        t.accent_default
                                    } else {
                                        t.text_secondary
                                    })
                                    .size(11.0),
                            )
                            .clicked()
                        {
                            state.looping = !state.looping;
                        }
                        if state.has_audio() {
                            let muted = state.audio_sync.muted;
                            if ui
                                .button(
                                    RichText::new(if muted { "Muted" } else { "Audio" })
                                        .color(if muted {
                                            t.text_muted
                                        } else {
                                            t.status_success
                                        })
                                        .size(11.0),
                                )
                                .on_hover_text("Toggle synchronized audio playback (M)")
                                .clicked()
                            {
                                state.toggle_mute();
                            }
                        }
                    });
                });
            });
    });
}

fn draw_right_sidebar(ui: &mut Ui, state: &mut StudioState, t: &ThemeTokens) {
    let frame = Frame::NONE
        .fill(t.bg_panel)
        .stroke(Stroke::new(STROKE_WIDTH, t.border_default))
        .inner_margin(Margin::same(12));

    egui::Panel::right("motix_right_sidebar")
        .exact_size(292.0)
        .resizable(false)
        .frame(frame)
        .show(ui, |ui| {
            if state.view_mode == ViewMode::Storyboard {
                draw_storyboard_qa_sidebar(ui, state, t);
                return;
            }

            // Tabs: Inspect | JSON | Agent
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 14.0;
                let agent_label = format!("Agent ({})", state.open_pin_count());
                for (tab, label) in [
                    (InspectorTab::Inspect, "Inspect".to_string()),
                    (InspectorTab::Json, "JSON".to_string()),
                    (InspectorTab::Agent, agent_label),
                ] {
                    let active = state.inspector_tab == tab;
                    let resp = ui.selectable_label(
                        false,
                        RichText::new(label)
                            .color(if active { t.text_primary } else { t.text_secondary })
                            .size(12.0),
                    );
                    if active {
                        let r = resp.rect;
                        ui.painter().line_segment(
                            [Pos2::new(r.left(), r.bottom() + 2.0), Pos2::new(r.right(), r.bottom() + 2.0)],
                            Stroke::new(2.0, t.accent_default),
                        );
                    }
                    if resp.clicked() {
                        state.inspector_tab = tab;
                    }
                }
            });
            ui.add_space(6.0);
            ui.separator();
            ui.add_space(8.0);

            let selected_layer = state
                .selected_layer_id
                .as_deref()
                .and_then(|id| state.find_layer(id))
                .cloned();

            match state.inspector_tab {
                InspectorTab::Inspect => {
                    draw_inspect_tab(ui, state, selected_layer.as_ref(), t);
                }
                InspectorTab::Json => {
                    draw_json_tab(ui, state, selected_layer.as_ref(), t);
                }
                InspectorTab::Agent => {
                    draw_agent_tab(ui, state, t);
                }
            }
        });
}

fn draw_inspect_tab(
    ui: &mut Ui,
    state: &mut StudioState,
    layer: Option<&Layer>,
    t: &ThemeTokens,
) {
    let scroll_h = (ui.available_height() - 124.0).max(160.0);
    egui::ScrollArea::vertical()
        .max_height(scroll_h)
        .show(ui, |ui| {
            let Some(layer) = layer else {
                ui.label(
                    RichText::new("Select a layer from the scene tree or click the canvas.")
                        .color(t.text_secondary)
                        .size(12.0),
                );
                return;
            };

            // Layer Header Card
            Frame::NONE
                .fill(t.bg_surface)
                .stroke(Stroke::new(STROKE_WIDTH, t.border_default))
                .corner_radius(CornerRadius::same(RADIUS_DEFAULT))
                .inner_margin(Margin::same(10))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&layer.id).color(t.text_primary).size(13.0));
                        Frame::NONE
                            .fill(t.bg_panel)
                            .stroke(Stroke::new(STROKE_WIDTH, t.border_default))
                            .corner_radius(CornerRadius::same(RADIUS_DEFAULT))
                            .inner_margin(Margin::symmetric(5, 1))
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new(shape_type_name(&layer.shape))
                                        .color(t.text_secondary)
                                        .size(11.0),
                                );
                            });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .link(
                                    RichText::new("Copy ID")
                                        .color(t.text_secondary)
                                        .size(11.0),
                                )
                                .clicked()
                            {
                                ui.ctx().copy_text(layer.id.clone());
                                state.set_toast(format!("Copied '{}'", layer.id));
                            }
                        });
                    });
                    let start = layer.start.unwrap_or(0.0);
                    let end = layer.end.unwrap_or(state.scene.duration);
                    ui.label(
                        RichText::new(format!("window [{start:.2}s -> {end:.2}s]"))
                            .color(t.text_secondary)
                            .monospace()
                            .size(12.0),
                    );
                });

            ui.add_space(10.0);
            ui.label(
                RichText::new("TRANSFORM & BOUNDS (READ-ONLY)")
                    .color(t.text_secondary)
                    .size(11.0),
            );
            ui.add_space(4.0);

            let pos = layer.position.sample(state.time, [0.0, 0.0]);
            let sc = layer
                .scale
                .sample(state.time, scene_core::track::ScaleValue::Uniform(1.0))
                .to_vec2();
            let rot = layer.rotation.sample(state.time, 0.0);
            let op = layer.opacity.sample(state.time, 1.0);
            let bounds = state
                .inspection
                .as_ref()
                .and_then(|r| r.active_layers.iter().find(|b| b.id == layer.id));
            let (bw, bh) = bounds.map(|b| (b.width, b.height)).unwrap_or((0.0, 0.0));

            draw_kv_grid(
                ui,
                &[
                    ("X", format!("{:.1}", pos[0])),
                    ("Y", format!("{:.1}", pos[1])),
                    ("W", format!("{bw:.1}")),
                    ("H", format!("{bh:.1}")),
                    ("Scale", format!("{:.2},{:.2}", sc[0], sc[1])),
                    ("Rot", format!("{rot:.1}°")),
                    ("Opacity", format!("{op:.2}")),
                    ("Fixed", if layer.fixed { "true".into() } else { "false".into() }),
                ],
                t,
            );

            // Transitions & Audio-Reactive
            if layer.transition_in.is_some()
                || layer.transition_out.is_some()
                || !layer.audio_reactive.is_empty()
            {
                ui.add_space(10.0);
                ui.label(
                    RichText::new("TRANSITIONS & AUDIO-REACTIVE")
                        .color(t.text_secondary)
                        .size(11.0),
                );
                ui.add_space(4.0);
                if let Some(ti) = &layer.transition_in {
                    draw_info_row(
                        ui,
                        "In",
                        &format!("{:?} · {:.2}s", ti.kind, ti.duration),
                        t,
                    );
                }
                if let Some(to) = &layer.transition_out {
                    draw_info_row(
                        ui,
                        "Out",
                        &format!("{:?} · {:.2}s", to.kind, to.duration),
                        t,
                    );
                }
                for ar in &layer.audio_reactive {
                    draw_info_row(
                        ui,
                        "Audio",
                        &format!("{:?} -> {:?} ({:+.2})", ar.mode, ar.target, ar.gain),
                        t,
                    );
                }
            }

            // Effects stack
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("EFFECTS STACK").color(t.text_secondary).size(11.0));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!("{} / 4 slots", layer.effects.len()))
                            .color(t.text_secondary)
                            .monospace()
                            .size(12.0),
                    );
                });
            });
            ui.add_space(4.0);
            if layer.effects.is_empty() {
                ui.label(RichText::new("No effects").color(t.text_secondary).size(11.0));
            } else {
                for fx in &layer.effects {
                    let (name, summary) = match fx {
                        Effect::Blur { radius } => (
                            "Blur",
                            format!("r:{:.1}", radius.sample(state.time, 0.0)),
                        ),
                        Effect::Glow { radius, intensity, .. } => (
                            "Glow",
                            format!(
                                "r:{:.1} · int:{:.1}",
                                radius.sample(state.time, 0.0),
                                intensity.sample(state.time, 1.0)
                            ),
                        ),
                        Effect::DropShadow { radius, offset, .. } => {
                            let off = offset.sample(state.time, [0.0, 0.0]);
                            (
                                "Drop Shadow",
                                format!("r:{:.1} · [{:.0},{:.0}]", radius.sample(state.time, 0.0), off[0], off[1]),
                            )
                        }
                        Effect::MotionBlur { angle, distance } => (
                            "Motion Blur",
                            format!(
                                "{:.0}° · {:.1}px",
                                angle.sample(state.time, 0.0),
                                distance.sample(state.time, 0.0)
                            ),
                        ),
                    };
                    draw_info_row(ui, name, &summary, t);
                }
            }
        });

    // Bottom Quick Revise via MCP dock
    ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
        Frame::NONE
            .fill(t.bg_surface)
            .stroke(Stroke::new(STROKE_WIDTH, t.border_default))
            .corner_radius(CornerRadius::same(RADIUS_DEFAULT))
            .inner_margin(Margin::same(10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let target_id = state
                    .selected_layer_id
                    .clone()
                    .unwrap_or_else(|| "scene".to_string());
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Quick Revise via MCP")
                            .color(t.text_primary)
                            .size(11.0),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!("@{target_id}"))
                                .color(t.text_secondary)
                                .size(11.0),
                        );
                    });
                });
                ui.add_space(4.0);
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut state.quick_prompt)
                        .hint_text("Ask agent to tweak layer...")
                        .desired_width(f32::INFINITY),
                );
                let submitted =
                    resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if submitted && !state.quick_prompt.trim().is_empty() {
                    let note = state.quick_prompt.trim().to_string();
                    let prompt = format!(
                        "In `{}` at t={:.2}s, update layer `{target_id}`: {note}",
                        state.scene_path, state.time
                    );
                    ui.ctx().copy_text(prompt);
                    state.queue_quick_pin(state.selected_layer_id.clone(), note);
                    state.quick_prompt.clear();
                    state.set_toast("Queued pin for MCP & copied prompt");
                }
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    for chip in ["Fix overlap", "Center layer", "+0.3s delay"] {
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new(chip).color(t.text_primary).size(11.0),
                                )
                                .fill(t.bg_panel)
                                .stroke(Stroke::new(STROKE_WIDTH, t.border_default))
                                .corner_radius(CornerRadius::same(RADIUS_DEFAULT)),
                            )
                            .clicked()
                        {
                            let prompt = format!(
                                "In `{}` at t={:.2}s, apply '{chip}' to layer `{target_id}`.",
                                state.scene_path, state.time
                            );
                            ui.ctx().copy_text(prompt);
                            state.queue_quick_pin(
                                state.selected_layer_id.clone(),
                                chip.to_string(),
                            );
                            state.set_toast(format!("Queued '{chip}' to MCP & copied"));
                        }
                    }
                });
            });
    });
}

fn draw_json_tab(
    ui: &mut Ui,
    state: &mut StudioState,
    layer: Option<&Layer>,
    t: &ThemeTokens,
) {
    let json_text = match layer {
        Some(l) => serde_json::to_string_pretty(l).unwrap_or_default(),
        None => serde_json::to_string_pretty(&state.scene).unwrap_or_default(),
    };
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(if layer.is_some() {
                "Selected Layer JSON (Read-Only)"
            } else {
                "Full Scene JSON (Read-Only)"
            })
            .color(t.text_secondary)
            .size(11.0),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui.button("Copy JSON").clicked() {
                ui.ctx().copy_text(json_text.clone());
                state.set_toast("Copied JSON to clipboard");
            }
        });
    });
    ui.add_space(6.0);
    egui::ScrollArea::both().show(ui, |ui| {
        ui.add(
            egui::TextEdit::multiline(&mut json_text.as_str())
                .font(FontId::monospace(12.0))
                .desired_width(f32::INFINITY),
        );
    });
}

fn draw_agent_tab(ui: &mut Ui, state: &mut StudioState, t: &ThemeTokens) {
    let qpath = pins_queue_path(&state.scene_path);
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(format!(
                "MCP Queue ({} open / {})",
                state.open_pin_count(),
                state.pins.len()
            ))
            .color(t.text_secondary)
            .size(11.0),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui
                .button(if state.pin_mode { "Cancel Pin" } else { "+ Drop Pin" })
                .clicked()
            {
                state.pin_mode = !state.pin_mode;
            }
        });
    });
    ui.label(
        RichText::new(format!("{} · auto-synced", qpath.display()))
            .color(t.text_muted)
            .monospace()
            .size(11.0),
    );
    ui.add_space(6.0);
    if state.pins.is_empty() {
        ui.label(
            RichText::new(
                "Click '+ Drop Pin' then click anywhere on the canvas to write spatial feedback to the MCP queue (polled via `pins_list` / `pins_resolve`).",
            )
            .color(t.text_secondary)
            .size(11.0),
        );
        return;
    }

    let mut remove_idx: Option<usize> = None;
    let mut jump_t: Option<f64> = None;
    let mut copied_msg: Option<String> = None;
    let mut changed = false;
    let scene_path = state.scene_path.clone();
    let inspection = state.inspection.clone();

    egui::ScrollArea::vertical().show(ui, |ui| {
        for (idx, pin) in state.pins.iter_mut().enumerate() {
            let is_resolved = pin.status == PinStatus::Resolved;
            Frame::NONE
                .fill(t.bg_surface)
                .stroke(Stroke::new(
                    STROKE_WIDTH,
                    if is_resolved {
                        t.border_default
                    } else {
                        t.border_strong
                    },
                ))
                .corner_radius(CornerRadius::same(RADIUS_MODAL))
                .inner_margin(Margin::same(10))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!("Pin #{}", pin.id))
                                .color(t.text_primary)
                                .size(12.0),
                        );
                        ui.label(
                            RichText::new(format!(
                                "t={:.2}s · @{}",
                                pin.t,
                                pin.layer_id.as_deref().unwrap_or("canvas")
                            ))
                            .color(t.text_secondary)
                            .monospace()
                            .size(11.0),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let (st_txt, st_col) = if is_resolved {
                                ("Resolved", t.status_success)
                            } else {
                                ("Open", t.accent_default)
                            };
                            ui.label(RichText::new(st_txt).color(st_col).size(11.0));
                        });
                    });
                    ui.add_space(4.0);
                    let note_resp = ui.add(
                        egui::TextEdit::multiline(&mut pin.note)
                            .hint_text("Describe revision for agent...")
                            .desired_rows(2)
                            .desired_width(f32::INFINITY),
                    );
                    if note_resp.changed() {
                        changed = true;
                    }
                    if let Some(res) = &pin.resolution {
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(format!("Resolution: {res}"))
                                .color(t.status_success)
                                .size(11.0),
                        );
                    }
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if ui.button("Jump").clicked() {
                            jump_t = Some(pin.t);
                        }
                        if ui
                            .button(if is_resolved { "Reopen" } else { "Resolve" })
                            .clicked()
                        {
                            pin.status = if is_resolved {
                                PinStatus::Open
                            } else {
                                PinStatus::Resolved
                            };
                            changed = true;
                        }
                        if ui.button("Del").clicked() {
                            remove_idx = Some(idx);
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let btn = egui::Button::new(
                                RichText::new("Copy Prompt")
                                    .color(t.text_on_accent)
                                    .size(11.0),
                            )
                            .fill(t.accent_default)
                            .stroke(Stroke::NONE)
                            .corner_radius(CornerRadius::same(RADIUS_DEFAULT));
                            if ui.add(btn).clicked() {
                                let txt =
                                    format_pin_agent_prompt(pin, &scene_path, inspection.as_ref());
                                ui.ctx().copy_text(txt);
                                copied_msg = Some(format!("Copied Pin #{} MCP prompt", pin.id));
                            }
                        });
                    });
                });
            ui.add_space(6.0);
        }
    });

    if let Some(i) = remove_idx {
        state.pins.remove(i);
        changed = true;
    }
    if changed {
        state.save_pins_queue();
    }
    if let Some(jt) = jump_t {
        state.pause();
        state.seek(jt);
    }
    if let Some(msg) = copied_msg {
        state.set_toast(msg);
    }
}

fn draw_bottom_timeline(ui: &mut Ui, state: &mut StudioState, t: &ThemeTokens) {
    let frame = Frame::NONE
        .fill(t.bg_panel)
        .stroke(Stroke::new(STROKE_WIDTH, t.border_default))
        .inner_margin(Margin::ZERO);

    egui::Panel::bottom("motix_timeline")
        .exact_size(196.0)
        .resizable(false)
        .frame(frame)
        .show(ui, |ui| {
            let full = ui.available_rect_before_wrap();
            let label_w = 252.0_f32.min(full.width() * 0.3);
            let ruler_h = 28.0;
            let lanes_x = full.left() + label_w;
            let lanes_w = (full.width() - label_w).max(120.0);
            let duration = state.scene.duration.max(0.01);

            // Ruler ticks & scrub interaction across lanes (allocate before borrowing painter)
            let scrub_rect = Rect::from_min_max(
                Pos2::new(lanes_x, full.top()),
                Pos2::new(full.right(), full.bottom()),
            );
            let scrub_resp = ui.allocate_rect(scrub_rect, Sense::click_and_drag());
            if scrub_resp.clicked() || scrub_resp.dragged() {
                if let Some(p) = scrub_resp.interact_pointer_pos() {
                    let frac = ((p.x - lanes_x - 12.0) / (lanes_w - 24.0).max(1.0)).clamp(0.0, 1.0);
                    state.pause();
                    state.seek(frac as f64 * duration);
                }
            }

            let painter = ui.painter();

            // Ruler header background
            let ruler_full = Rect::from_min_size(full.min, Vec2::new(full.width(), ruler_h));
            painter.rect_filled(ruler_full, CornerRadius::ZERO, t.bg_panel);
            painter.line_segment(
                [Pos2::new(full.left(), full.top() + ruler_h), Pos2::new(full.right(), full.top() + ruler_h)],
                Stroke::new(STROKE_WIDTH, t.border_default),
            );
            painter.line_segment(
                [Pos2::new(lanes_x, full.top()), Pos2::new(lanes_x, full.bottom())],
                Stroke::new(STROKE_WIDTH, t.border_default),
            );

            // Header left label
            painter.text(
                Pos2::new(full.left() + 12.0, full.top() + ruler_h * 0.5),
                egui::Align2::LEFT_CENTER,
                "TIMELINE SCRUBBER",
                FontId::proportional(11.0),
                t.text_secondary,
            );
            painter.text(
                Pos2::new(lanes_x - 10.0, full.top() + ruler_h * 0.5),
                egui::Align2::RIGHT_CENTER,
                format!("{:.2}s · {}f", state.scene.duration, state.scene.frame_count()),
                FontId::monospace(12.0),
                t.text_secondary,
            );

            let usable_x0 = lanes_x + 12.0;
            let usable_w = (lanes_w - 24.0).max(1.0);
            let ticks = 8usize;
            for i in 0..=ticks {
                let frac = i as f32 / ticks as f32;
                let x = usable_x0 + frac * usable_w;
                let ts = frac as f64 * duration;
                painter.line_segment(
                    [Pos2::new(x, full.top() + ruler_h), Pos2::new(x, full.bottom())],
                    Stroke::new(STROKE_WIDTH, t.border_default),
                );
                painter.text(
                    Pos2::new(x, full.top() + ruler_h * 0.5),
                    egui::Align2::CENTER_CENTER,
                    format!("{ts:.1}s"),
                    FontId::monospace(12.0),
                    t.text_secondary,
                );
            }

            // Track rows (up to 5 visible rows)
            let row_h = 30.0;
            let mut y = full.top() + ruler_h;
            let mut row_idx = 0usize;
            let max_rows = 5usize;

            for layer in &state.scene.layers {
                if row_idx >= max_rows {
                    break;
                }
                let is_sel = state.selected_layer_id.as_deref() == Some(layer.id.as_str());
                let label_rect = Rect::from_min_size(Pos2::new(full.left(), y), Vec2::new(label_w, row_h));
                let lane_rect = Rect::from_min_size(Pos2::new(lanes_x, y), Vec2::new(lanes_w, row_h));

                if is_sel {
                    painter.rect_filled(label_rect, CornerRadius::ZERO, t.bg_selected);
                    painter.rect_filled(lane_rect, CornerRadius::ZERO, t.bg_hover);
                } else {
                    painter.rect_filled(lane_rect, CornerRadius::ZERO, t.bg_app);
                }
                painter.line_segment(
                    [Pos2::new(full.left(), y + row_h), Pos2::new(full.right(), y + row_h)],
                    Stroke::new(STROKE_WIDTH, t.border_default),
                );
                painter.text(
                    Pos2::new(full.left() + 12.0, y + row_h * 0.5),
                    egui::Align2::LEFT_CENTER,
                    &layer.id,
                    FontId::proportional(11.0),
                    if is_sel { t.text_primary } else { t.text_secondary },
                );

                // Layer bar [start, end)
                let ls = layer.start.unwrap_or(0.0).clamp(0.0, duration);
                let le = layer.end.unwrap_or(duration).clamp(ls, duration);
                let bx0 = usable_x0 + (ls / duration) as f32 * usable_w;
                let bx1 = usable_x0 + (le / duration) as f32 * usable_w;
                let bar_rect = Rect::from_min_max(
                    Pos2::new(bx0, y + 5.0),
                    Pos2::new(bx1.max(bx0 + 6.0), y + row_h - 5.0),
                );
                let (bar_fill, bar_stroke) = if is_sel {
                    (t.accent_subtle, t.accent_default)
                } else {
                    (t.bg_surface, t.border_strong)
                };
                painter.rect_filled(bar_rect, CornerRadius::same(RADIUS_DEFAULT), bar_fill);
                painter.rect_stroke(
                    bar_rect,
                    CornerRadius::same(RADIUS_DEFAULT),
                    Stroke::new(STROKE_WIDTH, bar_stroke),
                    egui::StrokeKind::Inside,
                );
                if bar_rect.width() > 64.0 {
                    painter.text(
                        Pos2::new(bar_rect.left() + 8.0, bar_rect.center().y),
                        egui::Align2::LEFT_CENTER,
                        format!("{} ({:.1}s–{:.1}s)", layer.id, ls, le),
                        FontId::proportional(11.0),
                        if is_sel { t.text_primary } else { t.text_secondary },
                    );
                }

                y += row_h;
                row_idx += 1;
            }

            // Audio track real waveform lane if present
            if let Some(audio_clip) = state.scene.audio.first() {
                if row_idx < max_rows {
                    let lane_rect =
                        Rect::from_min_size(Pos2::new(lanes_x, y), Vec2::new(lanes_w, row_h));
                    painter.rect_filled(lane_rect, CornerRadius::ZERO, t.bg_panel);
                    let audio_label = if state.scene.audio.len() > 1 {
                        format!("Audio · {} (+{})", audio_clip.src, state.scene.audio.len() - 1)
                    } else {
                        format!("Audio · {}", audio_clip.src)
                    };
                    painter.text(
                        Pos2::new(full.left() + 12.0, y + row_h * 0.5),
                        egui::Align2::LEFT_CENTER,
                        audio_label,
                        FontId::proportional(11.0),
                        t.text_secondary,
                    );
                    let peaks = &state.audio_data.waveform_peaks;
                    let bars = peaks.len();
                    if bars > 0 {
                        let play_frac = (state.time / duration).clamp(0.0, 1.0) as f32;
                        let step = usable_w / bars as f32;
                        for (i, &amp) in peaks.iter().enumerate() {
                            let h = if amp > 1e-4 {
                                (2.0 + amp * (row_h - 8.0)).min(row_h - 4.0)
                            } else {
                                1.5
                            };
                            let cx = usable_x0 + (i as f32 + 0.5) * step;
                            let bar_frac = (i as f32 + 0.5) / bars as f32;
                            let bar_col = if bar_frac <= play_frac {
                                t.text_secondary
                            } else {
                                t.text_muted
                            };
                            let br = Rect::from_center_size(
                                Pos2::new(cx, y + row_h * 0.5),
                                Vec2::new((step * 0.55).clamp(1.5, 4.0), h),
                            );
                            painter.rect_filled(br, CornerRadius::ZERO, bar_col);
                        }
                    } else if state.audio_data.error.is_some() {
                        painter.text(
                            Pos2::new(usable_x0, y + row_h * 0.5),
                            egui::Align2::LEFT_CENTER,
                            "Audio decode unavailable",
                            FontId::proportional(11.0),
                            t.status_warning,
                        );
                    }
                }
            }

            // Global vertical playhead line + cap
            let ph_x = usable_x0 + (state.time / duration).clamp(0.0, 1.0) as f32 * usable_w;
            painter.line_segment(
                [Pos2::new(ph_x, full.top()), Pos2::new(ph_x, full.bottom())],
                Stroke::new(1.5, t.accent_default),
            );
            let cap_galley = painter.layout_no_wrap(
                format!("{:.2}s", state.time),
                FontId::monospace(12.0),
                t.text_on_accent,
            );
            let cap_size = cap_galley.size() + Vec2::new(10.0, 4.0);
            let cap_rect = Rect::from_center_size(
                Pos2::new(ph_x.clamp(lanes_x + cap_size.x * 0.5, full.right() - cap_size.x * 0.5), full.top() + ruler_h * 0.5),
                cap_size,
            );
            painter.rect_filled(cap_rect, CornerRadius::same(RADIUS_DEFAULT), t.accent_default);
            painter.galley(cap_rect.min + Vec2::new(5.0, 2.0), cap_galley, t.text_on_accent);
        });
}

fn draw_storyboard_view(ui: &mut Ui, state: &mut StudioState, t: &ThemeTokens) {
    let cols = state.storyboard_cols.clamp(1, 6);
    let rows = (state.storyboard_frames as u32).div_ceil(cols).max(1);

    // Sub-header bar
    Frame::NONE
        .fill(t.bg_panel)
        .stroke(Stroke::new(STROKE_WIDTH, t.border_default))
        .inner_margin(Margin::symmetric(16, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new("Contact Sheet").color(t.text_primary).size(13.0));
                ui.label(
                    RichText::new(format!(
                        "{} frames · {cols}x{rows} · 0.00s -> {:.2}s",
                        state.storyboard_frames, state.scene.duration
                    ))
                    .color(t.text_secondary)
                    .monospace()
                    .size(12.0),
                );
                ui.separator();
                ui.label(RichText::new("Frames").color(t.text_secondary).size(11.0));
                for count in [4usize, 6, 8, 9, 12] {
                    let active = state.storyboard_frames == count;
                    let btn = egui::Button::new(
                        RichText::new(count.to_string())
                            .color(if active { t.text_primary } else { t.text_secondary })
                            .monospace()
                            .size(11.0),
                    )
                    .fill(if active { t.bg_selected } else { t.bg_surface })
                    .stroke(Stroke::new(
                        STROKE_WIDTH,
                        if active { t.border_strong } else { t.border_default },
                    ))
                    .corner_radius(CornerRadius::same(RADIUS_DEFAULT));
                    if ui.add(btn).clicked() && !active {
                        state.storyboard_frames = count;
                        state.storyboard_dirty = true;
                    }
                }
                ui.separator();
                ui.label(RichText::new("Cols").color(t.text_secondary).size(11.0));
                for c in [2u32, 3, 4] {
                    let active = state.storyboard_cols == c;
                    let btn = egui::Button::new(
                        RichText::new(c.to_string())
                            .color(if active { t.text_primary } else { t.text_secondary })
                            .monospace()
                            .size(11.0),
                    )
                    .fill(if active { t.bg_selected } else { t.bg_surface })
                    .stroke(Stroke::new(
                        STROKE_WIDTH,
                        if active { t.border_strong } else { t.border_default },
                    ))
                    .corner_radius(CornerRadius::same(RADIUS_DEFAULT));
                    if ui.add(btn).clicked() {
                        state.storyboard_cols = c;
                    }
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let export_btn = egui::Button::new(
                        RichText::new(if state.storyboard_export.is_running() {
                            "Exporting..."
                        } else {
                            "Export PNG"
                        })
                        .color(t.text_on_accent)
                        .size(11.0),
                    )
                    .fill(t.accent_default)
                    .stroke(Stroke::NONE)
                    .corner_radius(CornerRadius::same(RADIUS_DEFAULT));
                    if ui
                        .add_enabled(!state.storyboard_export.is_running(), export_btn)
                        .clicked()
                    {
                        state.storyboard_export.start_export(
                            state.scene.clone(),
                            state.storyboard_frames,
                            state.storyboard_cols,
                            state.storyboard_thumb_w,
                        );
                    }
                    if ui.button("Regenerate").clicked() {
                        state.storyboard_dirty = true;
                    }
                });
            });
        });

    let mut jump_to: Option<f64> = None;

    egui::ScrollArea::vertical().show(ui, |ui| {
        ui.add_space(16.0);
        let cols_usize = cols as usize;
        let avail_w = (ui.available_width() - 48.0).max(300.0);
        let spacing = 16.0;
        let card_w = ((avail_w - spacing * (cols_usize.saturating_sub(1) as f32)) / cols_usize as f32)
            .max(160.0);
        let thumb_h = card_w * (state.scene.height.max(1) as f32 / state.scene.width.max(1) as f32);

        egui::Grid::new("motix_storyboard_grid")
            .num_columns(cols_usize)
            .spacing(Vec2::splat(spacing))
            .show(ui, |ui| {
                for (i, entry) in state.storyboard.iter().enumerate() {
                    let resp = Frame::NONE
                        .fill(t.bg_panel)
                        .stroke(Stroke::new(STROKE_WIDTH, t.border_default))
                        .corner_radius(CornerRadius::same(RADIUS_DEFAULT))
                        .inner_margin(Margin::same(8))
                        .show(ui, |ui| {
                            ui.set_width(card_w);
                            ui.image(egui::load::SizedTexture::new(
                                entry.texture.id(),
                                Vec2::new(card_w, thumb_h),
                            ));
                            ui.add_space(6.0);
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(format!("t = {:.2}s · f{}", entry.t, entry.frame_idx))
                                        .color(t.text_primary)
                                        .monospace()
                                        .size(12.0),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if entry.overlap_count > 0 {
                                        ui.label(
                                            RichText::new(format!("{} Overlap", entry.overlap_count))
                                                .color(t.status_warning)
                                                .size(11.0),
                                        );
                                    } else {
                                        ui.label(
                                            RichText::new("Clean")
                                                .color(t.status_success)
                                                .size(11.0),
                                        );
                                    }
                                });
                            });
                            ui.label(
                                RichText::new(format!("{} active layers", entry.active_count))
                                    .color(t.text_secondary)
                                    .size(11.0),
                            );
                        })
                        .response
                        .interact(Sense::click());
                    if resp.clicked() {
                        jump_to = Some(entry.t);
                    }
                    if (i + 1) % cols_usize == 0 {
                        ui.end_row();
                    }
                }
            });

        ui.add_space(16.0);
        // Bottom CLI command bar
        let cli = format!(
            "motix storyboard {} {} --frames {} --cols {} --width {}",
            state.scene_path,
            state.storyboard_export.out_path,
            state.storyboard_frames,
            state.storyboard_cols,
            state.storyboard_thumb_w,
        );
        Frame::NONE
            .fill(t.bg_panel)
            .stroke(Stroke::new(STROKE_WIDTH, t.border_default))
            .corner_radius(CornerRadius::same(RADIUS_DEFAULT))
            .inner_margin(Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("$ {cli}")).color(t.text_secondary).monospace().size(12.0));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button("Copy CLI").clicked() {
                            ui.ctx().copy_text(cli);
                            state.set_toast("Copied storyboard CLI command");
                        }
                    });
                });
            });
    });

    if let Some(jt) = jump_to {
        state.pause();
        state.seek(jt);
        state.view_mode = ViewMode::Inspect;
        state.show_bounds = true;
    }
}

fn draw_storyboard_qa_sidebar(ui: &mut Ui, state: &mut StudioState, t: &ThemeTokens) {
    ui.label(RichText::new("VISUAL QA & VALIDATION").color(t.text_secondary).size(11.0));
    ui.add_space(8.0);

    Frame::NONE
        .fill(t.bg_surface)
        .stroke(Stroke::new(STROKE_WIDTH, t.border_default))
        .corner_radius(CornerRadius::same(RADIUS_DEFAULT))
        .inner_margin(Margin::same(10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new("Contact Sheet Export").color(t.text_primary).size(12.0));
            ui.add_space(6.0);
            ui.label(RichText::new("Output PNG path").color(t.text_secondary).size(11.0));
            ui.add(
                egui::TextEdit::singleline(&mut state.storyboard_export.out_path)
                    .desired_width(f32::INFINITY),
            );
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Thumb Width").color(t.text_secondary).size(11.0));
                for w in [320u32, 480, 640] {
                    let active = state.storyboard_thumb_w == w;
                    let btn = egui::Button::new(
                        RichText::new(format!("{w}px"))
                            .color(if active { t.text_primary } else { t.text_secondary })
                            .monospace()
                            .size(11.0),
                    )
                    .fill(if active { t.bg_selected } else { t.bg_panel })
                    .stroke(Stroke::new(
                        STROKE_WIDTH,
                        if active { t.border_strong } else { t.border_default },
                    ))
                    .corner_radius(CornerRadius::same(RADIUS_DEFAULT));
                    if ui.add(btn).clicked() {
                        state.storyboard_thumb_w = w;
                    }
                }
            });
            ui.add_space(8.0);
            let export_btn = egui::Button::new(
                RichText::new(if state.storyboard_export.is_running() {
                    "Exporting PNG..."
                } else {
                    "Export Contact Sheet PNG"
                })
                .color(t.text_on_accent)
                .size(12.0),
            )
            .fill(t.accent_default)
            .stroke(Stroke::NONE)
            .corner_radius(CornerRadius::same(RADIUS_DEFAULT));
            if ui
                .add_enabled(!state.storyboard_export.is_running(), export_btn)
                .clicked()
            {
                state.storyboard_export.start_export(
                    state.scene.clone(),
                    state.storyboard_frames,
                    state.storyboard_cols,
                    state.storyboard_thumb_w,
                );
            }
            if let Some(msg) = &state.storyboard_export.status_msg {
                ui.add_space(6.0);
                ui.label(
                    RichText::new(msg)
                        .color(if state.storyboard_export.is_error {
                            t.status_error
                        } else {
                            t.status_success
                        })
                        .size(11.0),
                );
            }
        });

    ui.add_space(10.0);
    Frame::NONE
        .fill(t.bg_surface)
        .stroke(Stroke::new(STROKE_WIDTH, t.border_default))
        .corner_radius(CornerRadius::same(RADIUS_DEFAULT))
        .inner_margin(Margin::same(10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new("Determinism Contract").color(t.text_primary).size(12.0));
            ui.add_space(4.0);
            draw_info_row(ui, "CPU Eval", "Bit-Exact", t);
            draw_info_row(ui, "GPU Vello", "<= 1 LSB", t);
            draw_info_row(ui, "Safety", "#![forbid(unsafe)]", t);
        });

    ui.add_space(10.0);
    let total_overlaps: usize = state.storyboard.iter().map(|e| e.overlap_count).sum();
    Frame::NONE
        .fill(t.bg_surface)
        .stroke(Stroke::new(STROKE_WIDTH, t.border_default))
        .corner_radius(CornerRadius::same(RADIUS_DEFAULT))
        .inner_margin(Margin::same(10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new("motix inspect").color(t.text_primary).size(12.0));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if total_overlaps > 0 {
                        ui.label(
                            RichText::new(format!("{total_overlaps} overlaps"))
                                .color(t.status_warning)
                                .size(11.0),
                        );
                    } else {
                        ui.label(RichText::new("PASSED").color(t.status_success).size(11.0));
                    }
                });
            });
            ui.add_space(4.0);
            ui.label(
                RichText::new("Click any storyboard frame card to inspect bounds and drop an Agent Pin.")
                    .color(t.text_secondary)
                    .size(11.0),
            );
        });
}

fn draw_scene_picker_modal(ctx: &egui::Context, state: &mut StudioState, t: &ThemeTokens) {
    let mut open = state.scene_picker_open;
    let mut selected_path: Option<String> = None;

    egui::Window::new("Open Scene (.json)")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
        .fixed_size(Vec2::new(520.0, 420.0))
        .frame(
            Frame::NONE
                .fill(t.bg_panel)
                .stroke(Stroke::new(STROKE_WIDTH, t.border_strong))
                .corner_radius(CornerRadius::same(RADIUS_MODAL))
                .shadow(ThemeTokens::modal_shadow())
                .inner_margin(Margin::same(20)),
        )
        .show(ctx, |ui| {
            ui.label(
                RichText::new("SCENE FILE PATH")
                    .color(t.text_secondary)
                    .size(11.0),
            );
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let edit = ui.add(
                    egui::TextEdit::singleline(&mut state.scene_picker_path)
                        .hint_text("examples/phase-4e.json")
                        .desired_width(310.0),
                );
                if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    let trimmed = state.scene_picker_path.trim().to_string();
                    if !trimmed.is_empty() {
                        selected_path = Some(trimmed);
                    }
                }
                if ui.button("Browse...").clicked() {
                    if let Some(picked) = pick_scene_file_native() {
                        state.scene_picker_path = picked.clone();
                        selected_path = Some(picked);
                    }
                }
                let open_btn = egui::Button::new(
                    RichText::new("Open").color(t.text_on_accent).size(12.0),
                )
                .fill(t.accent_default)
                .stroke(Stroke::NONE)
                .corner_radius(CornerRadius::same(RADIUS_DEFAULT));
                if ui.add(open_btn).clicked() {
                    let trimmed = state.scene_picker_path.trim().to_string();
                    if !trimmed.is_empty() {
                        selected_path = Some(trimmed);
                    }
                }
            });

            if let Some(err) = &state.scene_picker_error {
                ui.add_space(6.0);
                ui.label(RichText::new(err).color(t.status_error).size(11.0));
            }

            ui.add_space(12.0);
            egui::ScrollArea::vertical()
                .max_height(280.0)
                .show(ui, |ui| {
                    if !state.recent_scenes.is_empty() {
                        ui.label(
                            RichText::new("RECENT SCENES")
                                .color(t.text_secondary)
                                .size(11.0),
                        );
                        ui.add_space(4.0);
                        for path in &state.recent_scenes {
                            let is_current = path == &state.scene_path;
                            let resp = Frame::NONE
                                .fill(if is_current {
                                    t.bg_selected
                                } else {
                                    t.bg_surface
                                })
                                .stroke(Stroke::new(
                                    STROKE_WIDTH,
                                    if is_current {
                                        t.border_strong
                                    } else {
                                        t.border_default
                                    },
                                ))
                                .corner_radius(CornerRadius::same(RADIUS_DEFAULT))
                                .inner_margin(Margin::symmetric(10, 6))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new(path)
                                                .color(t.text_primary)
                                                .monospace()
                                                .size(12.0),
                                        );
                                        if is_current {
                                            ui.with_layout(
                                                Layout::right_to_left(Align::Center),
                                                |ui| {
                                                    ui.label(
                                                        RichText::new("Active")
                                                            .color(t.accent_default)
                                                            .size(11.0),
                                                    );
                                                },
                                            );
                                        }
                                    });
                                })
                                .response
                                .interact(Sense::click());
                            if resp.clicked() && !is_current {
                                selected_path = Some(path.clone());
                            }
                            ui.add_space(4.0);
                        }
                    }

                    if !state.nearby_scenes.is_empty() {
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new("NEARBY .JSON SCENES")
                                .color(t.text_secondary)
                                .size(11.0),
                        );
                        ui.add_space(4.0);
                        for path in &state.nearby_scenes {
                            let is_current = path == &state.scene_path;
                            let resp = Frame::NONE
                                .fill(if is_current {
                                    t.bg_selected
                                } else {
                                    t.bg_app
                                })
                                .stroke(Stroke::new(STROKE_WIDTH, t.border_default))
                                .corner_radius(CornerRadius::same(RADIUS_DEFAULT))
                                .inner_margin(Margin::symmetric(10, 5))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.label(
                                        RichText::new(path)
                                            .color(if is_current {
                                                t.text_primary
                                            } else {
                                                t.text_secondary
                                            })
                                            .monospace()
                                            .size(12.0),
                                    );
                                })
                                .response
                                .interact(Sense::click());
                            if resp.clicked() && !is_current {
                                selected_path = Some(path.clone());
                            }
                            ui.add_space(4.0);
                        }
                    }
                });
        });

    if let Some(p) = selected_path {
        state.pending_scene_switch = Some(p);
    }
    if !open {
        state.scene_picker_open = false;
    }
}

fn draw_export_modal(ctx: &egui::Context, state: &mut StudioState, t: &ThemeTokens) {
    state.export.poll_job();
    let mut open = state.export.open;
    egui::Window::new("Export Scene")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
        .fixed_size(Vec2::new(540.0, 420.0))
        .frame(
            Frame::NONE
                .fill(t.bg_panel)
                .stroke(Stroke::new(STROKE_WIDTH, t.border_strong))
                .corner_radius(CornerRadius::same(RADIUS_MODAL))
                .shadow(ThemeTokens::modal_shadow())
                .inner_margin(Margin::same(20)),
        )
        .show(ctx, |ui| {
            ui.label(
                RichText::new(format!(
                    "{} · {}x{} · {} fps",
                    state.scene_path, state.scene.width, state.scene.height, state.scene.fps
                ))
                .color(t.text_secondary)
                .monospace()
                .size(12.0),
            );
            ui.add_space(10.0);
            ui.label(RichText::new("OUTPUT FORMAT").color(t.text_secondary).size(11.0));
            ui.add_space(4.0);

            egui::Grid::new("export_fmt_grid")
                .num_columns(2)
                .spacing(Vec2::splat(8.0))
                .show(ui, |ui| {
                    for (idx, fmt) in [
                        ExportFormatChoice::Mp4,
                        ExportFormatChoice::WebmAlpha,
                        ExportFormatChoice::ProResAlpha,
                        ExportFormatChoice::PngFrame,
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        let active = state.export.format == fmt;
                        let resp = Frame::NONE
                            .fill(if active { t.accent_subtle } else { t.bg_surface })
                            .stroke(Stroke::new(
                                STROKE_WIDTH,
                                if active { t.accent_default } else { t.border_default },
                            ))
                            .corner_radius(CornerRadius::same(RADIUS_DEFAULT))
                            .inner_margin(Margin::same(10))
                            .show(ui, |ui| {
                                ui.set_width(240.0);
                                ui.label(RichText::new(fmt.label()).color(t.text_primary).size(12.0));
                                ui.label(RichText::new(fmt.subtitle()).color(t.text_secondary).size(11.0));
                            })
                            .response
                            .interact(Sense::click());
                        if resp.clicked() {
                            state.export.format = fmt;
                            state.export.sync_extension();
                        }
                        if idx % 2 == 1 {
                            ui.end_row();
                        }
                    }
                });

            ui.add_space(10.0);
            ui.label(RichText::new("ENCODER (--encoder)").color(t.text_secondary).size(11.0));
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                for enc in [EncoderChoice::Auto, EncoderChoice::Hardware, EncoderChoice::Software] {
                    let active = state.export.encoder == enc;
                    let btn = egui::Button::new(
                        RichText::new(enc.label())
                            .color(if active { t.text_primary } else { t.text_secondary })
                            .size(11.0),
                    )
                    .fill(if active { t.bg_selected } else { t.bg_surface })
                    .stroke(Stroke::new(
                        STROKE_WIDTH,
                        if active { t.border_strong } else { t.border_default },
                    ))
                    .corner_radius(CornerRadius::same(RADIUS_DEFAULT));
                    if ui.add(btn).clicked() {
                        state.export.encoder = enc;
                    }
                }
            });

            if state.export.format != ExportFormatChoice::PngFrame {
                ui.add_space(10.0);
                let dur = state.scene.duration.max(0.1);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Start (s)").color(t.text_secondary).size(11.0));
                    ui.add(egui::Slider::new(&mut state.export.start_t, 0.0..=(dur - 0.05).max(0.0)));
                });
                ui.horizontal(|ui| {
                    ui.label(RichText::new("End (s)  ").color(t.text_secondary).size(11.0));
                    ui.add(egui::Slider::new(
                        &mut state.export.end_t,
                        (state.export.start_t + 0.05).min(dur)..=dur,
                    ));
                });
            }

            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Output").color(t.text_secondary).size(11.0));
                ui.add(
                    egui::TextEdit::singleline(&mut state.export.out_path)
                        .desired_width(f32::INFINITY),
                );
            });

            ui.add_space(8.0);
            let cli = state
                .export
                .build_cli_command(&state.scene_path, state.time, state.scene.duration);
            Frame::NONE
                .fill(t.bg_app)
                .stroke(Stroke::new(STROKE_WIDTH, t.border_default))
                .corner_radius(CornerRadius::same(RADIUS_DEFAULT))
                .inner_margin(Margin::same(8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new(format!("$ {cli}"))
                            .color(t.text_secondary)
                            .monospace()
                            .size(12.0),
                    );
                });

            if let Some(msg) = &state.export.status_msg {
                ui.add_space(6.0);
                ui.label(
                    RichText::new(msg)
                        .color(if state.export.is_error {
                            t.status_error
                        } else {
                            t.status_success
                        })
                        .size(11.0),
                );
            }

            ui.add_space(12.0);
            ui.horizontal(|ui| {
                if ui.button("Copy CLI").clicked() {
                    ui.ctx().copy_text(cli);
                    state.set_toast("Copied render CLI command");
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let render_btn = egui::Button::new(
                        RichText::new(if state.export.is_running() {
                            "Rendering..."
                        } else {
                            "Render"
                        })
                        .color(t.text_on_accent)
                        .size(12.0),
                    )
                    .fill(t.accent_default)
                    .stroke(Stroke::NONE)
                    .corner_radius(CornerRadius::same(RADIUS_DEFAULT));
                    if ui
                        .add_enabled(!state.export.is_running(), render_btn)
                        .clicked()
                    {
                        state
                            .export
                            .start_export(state.scene.clone(), state.time);
                    }
                    if ui.button("Close").clicked() {
                        state.export.open = false;
                    }
                });
            });
        });
    if !open {
        state.export.open = false;
    }
}

fn toggle_pill(label: &str, active: bool, t: &ThemeTokens) -> egui::Button<'static> {
    egui::Button::new(
        RichText::new(label.to_string())
            .color(if active { t.text_primary } else { t.text_secondary })
            .size(11.0),
    )
    .fill(if active { t.accent_subtle } else { t.bg_surface })
    .stroke(Stroke::new(
        STROKE_WIDTH,
        if active { t.accent_default } else { t.border_default },
    ))
    .corner_radius(CornerRadius::same(RADIUS_DEFAULT))
}

fn draw_kv_grid(ui: &mut Ui, pairs: &[(&str, String)], t: &ThemeTokens) {
    egui::Grid::new("kv_transform_grid")
        .num_columns(2)
        .spacing(Vec2::splat(6.0))
        .show(ui, |ui| {
            for (i, (k, v)) in pairs.iter().enumerate() {
                Frame::NONE
                    .fill(t.bg_app)
                    .stroke(Stroke::new(STROKE_WIDTH, t.border_default))
                    .corner_radius(CornerRadius::same(RADIUS_DEFAULT))
                    .inner_margin(Margin::symmetric(8, 5))
                    .show(ui, |ui| {
                        ui.set_width(114.0);
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(*k).color(t.text_secondary).size(11.0));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.label(
                                    RichText::new(v)
                                        .color(t.text_primary)
                                        .monospace()
                                        .size(12.0),
                                );
                            });
                        });
                    });
                if i % 2 == 1 {
                    ui.end_row();
                }
            }
        });
}

fn draw_info_row(ui: &mut Ui, label: &str, val: &str, t: &ThemeTokens) {
    Frame::NONE
        .fill(t.bg_surface)
        .stroke(Stroke::new(STROKE_WIDTH, t.border_default))
        .corner_radius(CornerRadius::same(RADIUS_DEFAULT))
        .inner_margin(Margin::symmetric(8, 5))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new(label).color(t.text_secondary).size(11.0));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(val)
                            .color(t.text_primary)
                            .monospace()
                            .size(12.0),
                    );
                });
            });
        });
    ui.add_space(4.0);
}

fn canvas_to_screen(bounds: [f32; 4], stage: Rect, scale: f32) -> Rect {
    Rect::from_min_max(
        Pos2::new(stage.left() + bounds[0] * scale, stage.top() + bounds[1] * scale),
        Pos2::new(stage.left() + bounds[2] * scale, stage.top() + bounds[3] * scale),
    )
}
