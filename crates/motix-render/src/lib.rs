//! Native 2D vector renderer powered by **Vello 0.12**, **wgpu 30**, and
//! custom post-processing compute shaders (`effects.wgsl`).
//!
//! Architecture:
//! - [`frame`]: pure-CPU scene evaluation, effect bounding boxes, and `vello::Scene` encoding
//! - [`effects`]: lazily initialized compute resources with precomputed Gaussian weights
//! - [`renderer`]: core [`SceneRenderer`] shared by offscreen rendering and live preview
//! - [`offscreen`]: [`OffscreenRenderer`] with RGBA8 readback to host memory

pub mod audio;
pub mod effects;
pub mod frame;
pub mod hud;
pub mod lottie;
pub mod offscreen;
pub mod renderer;
pub mod storyboard;
pub mod svg;
pub mod video;

pub use frame::{
    build_frame, draw_count_at, inspect_frame, resolve_effect_plan, tight_aabb_layer,
    trim_bez_path, AssetCache, BuiltFrame, DrawKind, EffectPlan, FrameInspection, FrameItem,
    GlowPlan, ImageCache, LayerBoundsReport, LayerDraw, LayerOverlap, MotionBlurPlan, ParticleDraw,
    RenderError, ResolvedClip, ResolvedFill, ResolvedStroke, ResolvedTextBackground, ShadowPlan,
    MAX_EFFECT_LAYERS,
};
pub use offscreen::OffscreenRenderer;
pub use renderer::SceneRenderer;

#[cfg(test)]
mod tests {
    use super::*;
    use motix_text::TextEngine;

    fn sample_font() -> String {
        concat!(
            std::env!("CARGO_MANIFEST_DIR"),
            "/../../examples/assets/DejaVuSans.ttf"
        )
        .to_string()
    }

    #[test]
    fn rect_produces_single_run_layer() {
        let scene = scene_json::parse_scene(
            r##"{ "width": 320, "height": 180, "fps": 30, "duration": 1.0,
                 "layers": [ { "id": "b", "shape": { "type": "rect", "width": 40, "height": 20, "fill": "#223344" } } ] }"##,
        )
        .unwrap();
        let mut eng = TextEngine::new();
        let built = build_frame(&scene, 0.0, &mut eng).unwrap();
        assert_eq!(built.items.len(), 1);
        let FrameItem::Run { layers } = &built.items[0] else {
            panic!("expected FrameItem::Run");
        };
        assert_eq!(layers.len(), 1);
        assert!(matches!(layers[0].kind, DrawKind::Rect { .. }));
    }

    #[test]
    fn parley_text_emits_vector_glyphs_and_caches_font() {
        let json = format!(
            r#"{{ "width": 320, "height": 180, "fps": 30, "duration": 1.0,
                 "layers": [ {{ "id": "t", "shape": {{ "type": "text", "content": "Test", "font": "{}", "size": 32 }} }} ] }}"#,
            sample_font()
        );
        let scene = scene_json::parse_scene(&json).unwrap();
        let mut eng = TextEngine::new();
        assert_eq!(draw_count_at(&scene, 0.0, &mut eng).unwrap(), 4);
        assert_eq!(eng.cached_font_count(), 1);
        assert_eq!(draw_count_at(&scene, 0.5, &mut eng).unwrap(), 4);
        assert_eq!(eng.cached_font_count(), 1);
    }

    #[test]
    fn particles_emit_deterministic_soft_primitives() {
        let scene = scene_json::parse_scene(
            r##"{ "width": 320, "height": 180, "fps": 30, "duration": 1.0,
                 "layers": [ { "id": "p", "shape": { "type": "particle", "rate": 10, "life": 1.0, "seed": 3 } } ] }"##,
        )
        .unwrap();
        let mut eng = TextEngine::new();
        let b1 = build_frame(&scene, 0.55, &mut eng).unwrap();
        let b2 = build_frame(&scene, 0.55, &mut eng).unwrap();
        let FrameItem::Run { layers: l1 } = &b1.items[0] else { panic!() };
        let FrameItem::Run { layers: l2 } = &b2.items[0] else { panic!() };
        let DrawKind::Particles { items: p1 } = &l1[0].kind else { panic!() };
        let DrawKind::Particles { items: p2 } = &l2[0].kind else { panic!() };
        // Particles i=0 (age=0.55) .. i=5 (age=0.05) are alive with alpha > 0.
        assert_eq!(p1.len(), 6);
        assert_eq!(p1.len(), p2.len());
        for (a, b) in p1.iter().zip(p2.iter()) {
            assert_eq!(a.pos, b.pos);
            assert_eq!(a.radius, b.radius);
            assert_eq!(a.color, b.color);
            assert!(a.softness > 0.0);
        }
    }

    #[test]
    fn effects_split_runs_and_compute_tight_region() {
        let scene = scene_json::parse_scene(
            r##"{ "width": 1280, "height": 720, "fps": 30, "duration": 1.0,
                 "layers": [
                    { "id": "a", "shape": { "type": "rect", "width": 10, "height": 10, "fill": "#112233" }, "position": [100, 100] },
                    { "id": "b", "shape": { "type": "circle", "radius": 8, "fill": "#445566" },
                      "position": [640, 360],
                      "effects": [ { "type": "blur", "radius": 6 } ] },
                    { "id": "c", "shape": { "type": "rect", "width": 10, "height": 10, "fill": "#778899" }, "position": [200, 200] }
                 ] }"##,
        )
        .unwrap();
        let mut eng = TextEngine::new();
        let built = build_frame(&scene, 0.0, &mut eng).unwrap();
        assert_eq!(built.items.len(), 3, "expected Run | Effect | Run");
        assert!(matches!(built.items[0], FrameItem::Run { .. }));
        let FrameItem::Effect { region, .. } = &built.items[1] else {
            panic!("second item must be Effect");
        };
        let region_area = (region[2] - region[0]) * (region[3] - region[1]);
        assert!(region_area < 50 * 50, "effect region too wide: {region:?}");
        assert!(matches!(built.items[2], FrameItem::Run { .. }));
    }

    #[test]
    fn skips_zero_opacity_and_zero_scale_layers() {
        let scene = scene_json::parse_scene(
            r##"{ "width": 320, "height": 180, "fps": 30, "duration": 1.0,
                 "layers": [
                    { "id": "invisible", "shape": { "type": "circle", "radius": 20, "fill": "#ffffff" },
                      "opacity": 0, "effects": [ { "type": "blur", "radius": 10 } ] },
                    { "id": "zero_scale", "shape": { "type": "rect", "width": 40, "height": 40, "fill": "#ffffff" },
                      "scale": 0 }
                 ] }"##,
        )
        .unwrap();
        let mut eng = TextEngine::new();
        let built = build_frame(&scene, 0.0, &mut eng).unwrap();
        assert!(built.items.is_empty());
    }

    #[test]
    fn gaussian_weights_are_normalized_and_symmetric() {
        let (k, w) = effects::gaussian_weights(20.0);
        assert!(k > 0 && k <= 64);
        let mut total = w[0];
        for i in 1..=k as usize {
            assert!(w[i] > 0.0 && w[i] <= w[i - 1]);
            total += 2.0 * w[i];
        }
        assert!((total - 1.0).abs() < 1e-5, "weight sum must be 1.0, got {total}");
    }

    #[test]
    fn effect_plan_resolves_colors_and_alpha() {
        let scene = scene_json::parse_scene(
            r##"{ "width": 320, "height": 180, "fps": 30, "duration": 1.0,
                 "layers": [ { "id": "x", "shape": { "type": "circle", "radius": 8, "fill": "#445566" },
                   "position": [100, 100],
                   "effects": [
                     { "type": "glow", "radius": 12, "intensity": 2.0, "color": "#ff000080" },
                     { "type": "drop_shadow", "radius": 10, "offset": [6, -4], "color": "#112233cc" }
                   ] } ] }"##,
        )
        .unwrap();
        let mut eng = TextEngine::new();
        let built = build_frame(&scene, 0.0, &mut eng).unwrap();
        let FrameItem::Effect { plan, .. } = &built.items[0] else {
            panic!("first item must be Effect");
        };
        let g = plan.glow.expect("glow must be present");
        assert!((g.color[0] - 1.0).abs() < 1e-5 && g.color[1] < 1e-5);
        let alpha = 0x80 as f32 / 255.0;
        assert!((g.intensity - 2.0 * alpha).abs() < 1e-5);
        let s = plan.shadow.expect("shadow must be present");
        assert!((s.alpha - 0xcc as f32 / 255.0).abs() < 1e-5);
        assert_eq!(s.offset, [6.0, -4.0]);
        assert!(plan.blur.is_none());
    }

    fn try_renderer(w: u32, h: u32) -> Option<OffscreenRenderer> {
        OffscreenRenderer::new_blocking(w, h).ok()
    }

    fn pixel_at(rgba: &[u8], w: u32, x: u32, y: u32) -> [u8; 4] {
        let o = ((y * w + x) * 4) as usize;
        [rgba[o], rgba[o + 1], rgba[o + 2], rgba[o + 3]]
    }

    #[test]
    fn gpu_first_effect_layer_clears_background_without_smearing() {
        let Some(mut r) = try_renderer(64, 64) else {
            return;
        };
        let scene = scene_json::parse_scene(
            r##"{
                "width": 64, "height": 64, "fps": 30, "duration": 1.0,
                "background": "#204060",
                "layers": [
                    {
                        "id": "ball",
                        "shape": { "type": "circle", "radius": 8, "fill": "#ff0000" },
                        "position": [
                            { "t": 0.0, "v": [16, 32] },
                            { "t": 1.0, "v": [48, 32], "easing": "linear" }
                        ],
                        "effects": [ { "type": "blur", "radius": 3 } ]
                    }
                ]
            }"##,
        )
        .unwrap();

        let f0 = r.render_frame(&scene, 0.0).unwrap();
        let bg0 = pixel_at(&f0, 64, 56, 8);
        assert!(
            (bg0[0] as i32 - 0x20).abs() <= 1
                && (bg0[1] as i32 - 0x40).abs() <= 1
                && (bg0[2] as i32 - 0x60).abs() <= 1
                && bg0[3] == 255,
            "unexpected frame 0 background: {bg0:?}"
        );
        assert!(pixel_at(&f0, 64, 16, 32)[0] > 180);

        let f1 = r.render_frame(&scene, 1.0).unwrap();
        let prev_pos = pixel_at(&f1, 64, 16, 32);
        assert!(
            (prev_pos[0] as i32 - 0x20).abs() <= 2
                && (prev_pos[1] as i32 - 0x40).abs() <= 2
                && (prev_pos[2] as i32 - 0x60).abs() <= 2,
            "previous position smeared into frame 1: {prev_pos:?}"
        );
        assert!(pixel_at(&f1, 64, 48, 32)[0] > 180);
    }

    #[test]
    fn gpu_first_effect_layer_persists_across_subsequent_run() {
        let Some(mut r) = try_renderer(64, 64) else {
            return;
        };
        let scene = scene_json::parse_scene(
            r##"{
                "width": 64, "height": 64, "fps": 30, "duration": 1.0,
                "background": "#102030",
                "layers": [
                    {
                        "id": "initial_effect",
                        "shape": { "type": "circle", "radius": 8, "fill": "#ff0000" },
                        "position": [16, 32],
                        "effects": [ { "type": "blur", "radius": 2 } ]
                    },
                    {
                        "id": "second_run",
                        "shape": { "type": "rect", "width": 16, "height": 16, "fill": "#00ff00" },
                        "position": [48, 32]
                    }
                ]
            }"##,
        )
        .unwrap();

        let f = r.render_frame(&scene, 0.0).unwrap();
        let p_effect = pixel_at(&f, 64, 16, 32);
        let p_run = pixel_at(&f, 64, 48, 32);
        assert!(p_effect[0] > 180, "first effect layer overwritten by run: {p_effect:?}");
        assert!(p_run[1] > 200, "second run layer missing: {p_run:?}");
    }

    #[test]
    fn gpu_glow_renders_distinct_color_from_layer_fill() {
        let Some(mut r) = try_renderer(64, 64) else {
            return;
        };
        let scene = scene_json::parse_scene(
            r##"{
                "width": 64, "height": 64, "fps": 30, "duration": 1.0,
                "background": "#000000",
                "layers": [
                    {
                        "id": "red_with_blue_glow",
                        "shape": { "type": "circle", "radius": 10, "fill": "#ff0000" },
                        "position": [32, 32],
                        "effects": [
                            { "type": "glow", "radius": 12, "intensity": 2.0, "color": "#0000ff" }
                        ]
                    }
                ]
            }"##,
        )
        .unwrap();

        let f = r.render_frame(&scene, 0.0).unwrap();
        let halo = pixel_at(&f, 64, 32, 18);
        assert!(
            halo[2] > 30,
            "blue glow halo should appear around red circle, got {halo:?}"
        );
    }

    #[test]
    fn gpu_drop_shadow_near_canvas_edge_does_not_smear() {
        let Some(mut r) = try_renderer(64, 64) else {
            return;
        };
        let scene = scene_json::parse_scene(
            r##"{
                "width": 64, "height": 64, "fps": 30, "duration": 1.0,
                "background": "#ffffff",
                "layers": [
                    {
                        "id": "top_edge",
                        "shape": { "type": "rect", "width": 20, "height": 8, "fill": "#ff0000" },
                        "position": [32, 4],
                        "effects": [
                            { "type": "drop_shadow", "radius": 2, "offset": [0, 20], "color": "#000000" }
                        ]
                    }
                ]
            }"##,
        )
        .unwrap();

        let f = r.render_frame(&scene, 0.0).unwrap();
        let gap = pixel_at(&f, 64, 32, 12);
        assert!(
            gap[0] > 230 && gap[1] > 230 && gap[2] > 230,
            "gap between rect and shadow should remain white, got {gap:?}"
        );
        let shadow = pixel_at(&f, 64, 32, 24);
        assert!(
            shadow[0] < 80 && shadow[1] < 80 && shadow[2] < 80,
            "shadow at y=24 should be dark, got {shadow:?}"
        );
    }

    #[test]
    fn gpu_vello_renders_parley_text_crisply() {
        let Some(mut r) = try_renderer(128, 64) else {
            return;
        };
        let json = format!(
            r##"{{
                "width": 128, "height": 64, "fps": 30, "duration": 1.0,
                "background": "#000000",
                "layers": [
                    {{
                        "id": "text",
                        "shape": {{
                            "type": "text",
                            "content": "HI",
                            "font": "{}",
                            "size": 48,
                            "fill": "#ffffff",
                            "align": "center"
                        }},
                        "position": [64, 48]
                    }}
                ]
            }}"##,
            sample_font()
        );
        let scene = scene_json::parse_scene(&json).unwrap();
        let f = r.render_frame(&scene, 0.0).unwrap();
        let bright_pixels = f
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[0] > 200 && p[1] > 200 && p[2] > 200)
            .count();
        assert!(bright_pixels > 100, "expected visible text glyphs, bright={bright_pixels}");
    }

    #[test]
    fn hierarchical_group_time_window_and_tracked_effect() {
        let scene = scene_json::parse_scene(
            r##"{
                "width": 640, "height": 360, "fps": 30, "duration": 2.0,
                "layers": [
                    {
                        "id": "grp",
                        "start": 0.5,
                        "end": 1.5,
                        "position": [100, 50],
                        "opacity": 0.5,
                        "effects": [
                            { "type": "blur", "radius": [
                                { "t": 0.5, "v": 12, "easing": "linear" },
                                { "t": 1.0, "v": 0, "easing": "linear" }
                            ] }
                        ],
                        "shape": {
                            "type": "group",
                            "children": [
                                { "id": "child", "position": [20, 10], "opacity": 0.5,
                                  "shape": { "type": "circle", "radius": 10, "fill": "#ff0000" } }
                            ]
                        }
                    }
                ]
            }"##,
        )
        .unwrap();
        let mut eng = TextEngine::new();
        assert!(build_frame(&scene, 0.2, &mut eng).unwrap().items.is_empty());
        assert!(build_frame(&scene, 1.6, &mut eng).unwrap().items.is_empty());

        // At t=0.5, blur radius is 12 -> FrameItem::Effect.
        let f_effect = build_frame(&scene, 0.5, &mut eng).unwrap();
        assert_eq!(f_effect.items.len(), 1);
        assert!(matches!(f_effect.items[0], FrameItem::Effect { .. }));

        // At t=1.0, blur radius is 0 -> falls back to fast path FrameItem::Run
        // with composed child opacity (0.5 * 0.5 = 0.25).
        let f_run = build_frame(&scene, 1.0, &mut eng).unwrap();
        let FrameItem::Run { layers } = &f_run.items[0] else {
            panic!("blur radius 0 should take the fast Run path");
        };
        assert_eq!(layers.len(), 1);
        assert!((layers[0].opacity - 0.25).abs() < 1e-5);
    }

    #[test]
    fn gpu_vello_renders_png_image_inside_group() {
        let Some(mut r) = try_renderer(64, 64) else {
            return;
        };
        let path = std::env::temp_dir()
            .join(format!("motix-render-img-{}.png", std::process::id()));
        {
            let f = std::fs::File::create(&path).unwrap();
            let mut enc = png::Encoder::new(std::io::BufWriter::new(f), 4, 4);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            let mut w = enc.write_header().unwrap();
            let px: Vec<u8> = [0u8, 255, 0, 255].repeat(16);
            w.write_image_data(&px).unwrap();
        }
        let json = format!(
            r##"{{
                "width": 64, "height": 64, "fps": 30, "duration": 1.0,
                "background": "#000000",
                "layers": [
                    {{
                        "id": "img_group",
                        "position": [32, 32],
                        "shape": {{
                            "type": "group",
                            "children": [
                                {{
                                    "id": "img",
                                    "shape": {{
                                        "type": "image",
                                        "src": "{}",
                                        "width": 20,
                                        "height": 20,
                                        "radius": 4
                                    }}
                                }}
                            ]
                        }}
                    }}
                ]
            }}"##,
            path.to_string_lossy()
        );
        let scene = scene_json::parse_scene(&json).unwrap();
        let f = r.render_frame(&scene, 0.0).unwrap();
        let _ = std::fs::remove_file(&path);
        let center = pixel_at(&f, 64, 32, 32);
        assert!(
            center[1] > 200 && center[0] < 20,
            "green image should be visible at center: {center:?}"
        );
    }

    #[test]
    fn gpu_rejects_mismatched_scene_dimensions() {
        let Some(mut r) = try_renderer(64, 64) else {
            return;
        };
        let scene = scene_json::parse_scene(
            r##"{ "width": 128, "height": 64, "fps": 30, "duration": 1.0, "layers": [] }"##,
        )
        .unwrap();
        assert!(r.render_frame(&scene, 0.0).is_err());
    }

    #[test]
    fn trim_bez_path_slices_arc_length_accurately() {
        use peniko::kurbo::{BezPath, Shape as KurboShape};
        let line = BezPath::from_svg("M 0 0 L 100 0").unwrap();
        let half = trim_bez_path(&line, 0.0, 0.5);
        let bb_half = half.bounding_box();
        assert!((bb_half.x0 - 0.0).abs() < 1e-2);
        assert!((bb_half.x1 - 50.0).abs() < 1e-2);

        let mid = trim_bez_path(&line, 0.25, 0.75);
        let bb_mid = mid.bounding_box();
        assert!((bb_mid.x0 - 25.0).abs() < 1e-2);
        assert!((bb_mid.x1 - 75.0).abs() < 1e-2);

        let empty = trim_bez_path(&line, 0.8, 0.2);
        assert!(empty.elements().is_empty());
    }

    #[test]
    fn gpu_renders_path_stroke_and_trim() {
        let Some(mut r) = try_renderer(64, 64) else {
            return;
        };
        let scene = scene_json::parse_scene(
            r##"{
                "width": 64, "height": 64, "fps": 30, "duration": 1.0,
                "background": "#000000",
                "layers": [
                    {
                        "id": "line",
                        "position": [12, 32],
                        "shape": {
                            "type": "path",
                            "d": "M 0 0 L 40 0",
                            "stroke": { "color": "#00ff00", "width": 6, "line_cap": "butt" },
                            "trim_start": 0.0,
                            "trim_end": 0.5
                        }
                    }
                ]
            }"##,
        )
        .unwrap();
        let f = r.render_frame(&scene, 0.0).unwrap();
        let drawn = pixel_at(&f, 64, 22, 32);
        let untrimmed_part = pixel_at(&f, 64, 42, 32);
        assert!(drawn[1] > 200, "trimmed first half should be green: {drawn:?}");
        assert!(
            untrimmed_part[1] < 10,
            "second half past trim_end=0.5 should remain black: {untrimmed_part:?}"
        );
    }

    #[test]
    fn gpu_renders_linear_gradient_and_animated_color_track() {
        let Some(mut r) = try_renderer(64, 64) else {
            return;
        };
        let scene = scene_json::parse_scene(
            r##"{
                "width": 64, "height": 64, "fps": 30, "duration": 1.0,
                "background": "#000000",
                "layers": [
                    {
                        "id": "grad",
                        "position": [32, 16],
                        "shape": {
                            "type": "rect",
                            "width": 60,
                            "height": 20,
                            "fill": {
                                "type": "linear",
                                "start": [-30, 0],
                                "end": [30, 0],
                                "stops": [
                                    { "offset": 0.0, "color": "#ff0000" },
                                    { "offset": 1.0, "color": "#0000ff" }
                                ]
                            }
                        }
                    },
                    {
                        "id": "anim_color",
                        "position": [32, 48],
                        "shape": {
                            "type": "rect",
                            "width": 20,
                            "height": 16,
                            "fill": [
                                { "t": 0.0, "v": "#ff0000" },
                                { "t": 1.0, "v": "#00ff00", "easing": "linear" }
                            ]
                        }
                    }
                ]
            }"##,
        )
        .unwrap();
        let f = r.render_frame(&scene, 0.5).unwrap();
        let left = pixel_at(&f, 64, 6, 16);
        let right = pixel_at(&f, 64, 58, 16);
        assert!(left[0] > 200 && left[2] < 50, "left edge should be red: {left:?}");
        assert!(right[2] > 200 && right[0] < 50, "right edge should be blue: {right:?}");

        let anim = pixel_at(&f, 64, 32, 48);
        assert!(
            (anim[0] as i32 - 128).abs() <= 4 && (anim[1] as i32 - 128).abs() <= 4,
            "animated color midpoint should be ~50% red + 50% green, got {anim:?}"
        );
    }

    #[test]
    fn gpu_applies_custom_pivot_and_non_uniform_scale() {
        let Some(mut r) = try_renderer(64, 64) else {
            return;
        };
        // A 20x10 rect with pivot at left edge [-10, 0], placed at [32, 32], scaled [2.0, 1.0]
        // spans x in [32, 72] (so x=52 is inside, x=24 is outside!).
        let scene = scene_json::parse_scene(
            r##"{
                "width": 64, "height": 64, "fps": 30, "duration": 1.0,
                "background": "#000000",
                "layers": [
                    {
                        "id": "pivoted",
                        "position": [32, 32],
                        "pivot": [-10, 0],
                        "scale": [2.0, 1.0],
                        "shape": { "type": "rect", "width": 20, "height": 10, "fill": "#00ff00" }
                    }
                ]
            }"##,
        )
        .unwrap();
        let f = r.render_frame(&scene, 0.0).unwrap();
        let right_side = pixel_at(&f, 64, 52, 32);
        let left_side = pixel_at(&f, 64, 24, 32);
        assert!(right_side[1] > 200, "rect should extend right from pivot: {right_side:?}");
        assert!(left_side[1] < 10, "left of pivot should remain background: {left_side:?}");
    }

    #[test]
    fn gpu_clips_masks_group_and_blends_layers() {
        let Some(mut r) = try_renderer(64, 64) else {
            return;
        };
        // 1) Clip test: 60x60 red rect clipped to radius-12 circle at (32, 32).
        let clip_scene = scene_json::parse_scene(
            r##"{
                "width": 64, "height": 64, "fps": 30, "duration": 1.0,
                "background": "#000000",
                "layers": [
                    {
                        "id": "clipped",
                        "position": [32, 32],
                        "shape": {
                            "type": "group",
                            "clip": { "type": "circle", "radius": 12 },
                            "children": [
                                { "id": "big", "shape": { "type": "rect", "width": 60, "height": 60, "fill": "#ff0000" } }
                            ]
                        }
                    }
                ]
            }"##,
        )
        .unwrap();
        let fc = r.render_frame(&clip_scene, 0.0).unwrap();
        assert!(pixel_at(&fc, 64, 32, 32)[0] > 200, "inside clip must be red");
        assert!(pixel_at(&fc, 64, 10, 10)[0] < 10, "outside clip must be black");

        // 2) Luminance mask test: red rect masked by white rect on left half over green background.
        let mask_scene = scene_json::parse_scene(
            r##"{
                "width": 64, "height": 64, "fps": 30, "duration": 1.0,
                "background": "#00ff00",
                "layers": [
                    {
                        "id": "masked",
                        "position": [32, 32],
                        "shape": {
                            "type": "group",
                            "mask": {
                                "id": "left_white",
                                "position": [-16, 0],
                                "shape": { "type": "rect", "width": 32, "height": 64, "fill": "#ffffff" }
                            },
                            "children": [
                                { "id": "full_red", "shape": { "type": "rect", "width": 64, "height": 64, "fill": "#ff0000" } }
                            ]
                        }
                    }
                ]
            }"##,
        )
        .unwrap();
        let fm = r.render_frame(&mask_scene, 0.0).unwrap();
        let masked_in = pixel_at(&fm, 64, 16, 32);
        let masked_out = pixel_at(&fm, 64, 48, 32);
        assert!(
            masked_in[0] > 200 && masked_in[1] < 20,
            "white mask half should reveal red child: {masked_in:?}"
        );
        assert!(
            masked_out[1] > 200 && masked_out[0] < 20,
            "unmasked half should preserve green background: {masked_out:?}"
        );

        // 3) Blend mode test: additive `#800000` over `#008000` -> `#808000`;
        //    multiply `#00ffff` over `#ffff00` -> `#00ff00`.
        let blend_scene = scene_json::parse_scene(
            r##"{
                "width": 64, "height": 64, "fps": 30, "duration": 1.0,
                "background": "#000000",
                "layers": [
                    { "id": "bg_add", "position": [16, 32], "shape": { "type": "rect", "width": 24, "height": 24, "fill": "#008000" } },
                    { "id": "fg_add", "position": [16, 32], "blend_mode": "add", "shape": { "type": "rect", "width": 24, "height": 24, "fill": "#800000" } },
                    { "id": "bg_mul", "position": [48, 32], "shape": { "type": "rect", "width": 24, "height": 24, "fill": "#ffff00" } },
                    { "id": "fg_mul", "position": [48, 32], "blend_mode": "multiply", "shape": { "type": "rect", "width": 24, "height": 24, "fill": "#00ffff" } }
                ]
            }"##,
        )
        .unwrap();
        let fb = r.render_frame(&blend_scene, 0.0).unwrap();
        let add_px = pixel_at(&fb, 64, 16, 32);
        let mul_px = pixel_at(&fb, 64, 48, 32);
        assert!(
            (add_px[0] as i32 - 128).abs() <= 4 && (add_px[1] as i32 - 128).abs() <= 4,
            "add blend should sum R and G: {add_px:?}"
        );
        assert!(
            mul_px[0] < 10 && mul_px[1] > 230 && mul_px[2] < 10,
            "multiply(yellow, cyan) should be pure green: {mul_px:?}"
        );
    }

    #[test]
    fn gpu_renders_rich_text_spans_reveal_and_auto_background_pill() {
        let Some(mut r) = try_renderer(256, 96) else {
            return;
        };
        let json = format!(
            r##"{{
                "width": 256, "height": 96, "fps": 30, "duration": 1.0,
                "background": "#000000",
                "layers": [
                    {{
                        "id": "rich",
                        "position": [128, 60],
                        "shape": {{
                            "type": "text",
                            "font": "{}",
                            "size": 36,
                            "align": "center",
                            "spans": [
                                {{ "text": "RED ", "fill": "#ff0000" }},
                                {{ "text": "BLUE", "fill": "#0000ff" }}
                            ],
                            "reveal": [
                                {{ "t": 0.0, "v": 0.4 }},
                                {{ "t": 1.0, "v": 1.0, "easing": "linear" }}
                            ],
                            "reveal_mode": "char",
                            "background": {{
                                "fill": "#004400",
                                "padding": [24, 16],
                                "radius": 12
                            }}
                        }}
                    }}
                ]
            }}"##,
            sample_font()
        );
        let scene = scene_json::parse_scene(&json).unwrap();

        // At t=0.0 (reveal=0.4): "RED " is revealed, "BLUE" is hidden, green pill is visible.
        let f0 = r.render_frame(&scene, 0.0).unwrap();
        let red_0 = f0
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[0] > 180 && p[2] < 40)
            .count();
        let blue_0 = f0
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[2] > 180 && p[0] < 40)
            .count();
        let green_bg = f0
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[1] > 40 && p[1] < 90 && p[0] < 10 && p[2] < 10)
            .count();
        assert!(red_0 > 30, "expected red span glyphs at t=0, got {red_0}");
        assert_eq!(blue_0, 0, "blue span should be hidden at reveal=0.4, got {blue_0}");
        assert!(green_bg > 500, "expected green auto background pill pixels, got {green_bg}");

        // At t=1.0 (reveal=1.0): both RED and BLUE spans are visible.
        let f1 = r.render_frame(&scene, 1.0).unwrap();
        let blue_1 = f1
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[2] > 180 && p[0] < 40)
            .count();
        assert!(blue_1 > 30, "expected blue span glyphs at reveal=1.0, got {blue_1}");
    }

    #[test]
    fn auto_layout_row_and_column_positions_children_without_overlap() {
        let scene = scene_json::parse_scene(
            r##"{
                "width": 640, "height": 360, "fps": 30, "duration": 1.0,
                "layers": [
                    {
                        "id": "row_group",
                        "position": [320, 180],
                        "shape": {
                            "type": "group",
                            "layout": { "direction": "row", "gap": 20, "padding": [10, 10], "align": "center" },
                            "children": [
                                { "id": "c1", "shape": { "type": "rect", "width": 60, "height": 40, "fill": "#ff0000" } },
                                { "id": "c2", "shape": { "type": "rect", "width": 80, "height": 60, "fill": "#00ff00" } },
                                { "id": "c3", "shape": { "type": "rect", "width": 40, "height": 20, "fill": "#0000ff" } }
                            ]
                        }
                    }
                ]
            }"##,
        )
        .unwrap();
        let mut eng = TextEngine::new();
        let report = inspect_frame(&scene, 0.0, &mut eng).unwrap();
        assert_eq!(report.active_layers.len(), 3);
        assert!(report.overlaps.is_empty(), "auto-layout row children must not overlap");
        assert!(report.out_of_canvas_ids.is_empty());

        let b1 = report.active_layers[0].bounds;
        let b2 = report.active_layers[1].bounds;
        let b3 = report.active_layers[2].bounds;
        // Exact 20px gap between adjacent items.
        assert!((b2[0] - b1[2] - 20.0).abs() < 1e-2, "expected 20px gap between c1 and c2");
        assert!((b3[0] - b2[2] - 20.0).abs() < 1e-2, "expected 20px gap between c2 and c3");
        // All three vertically centered around y=180.
        for b in [b1, b2, b3] {
            assert!(((b[1] + b[3]) * 0.5 - 180.0).abs() < 1e-2);
        }
    }

    #[test]
    fn gpu_renders_svg_lottie_jpeg_webp_and_transparent_background() {
        let Some(mut r) = try_renderer(128, 64) else {
            return;
        };
        let pid = std::process::id();
        let svg_path = std::env::temp_dir().join(format!("motix-test-{pid}.svg"));
        let lottie_path = std::env::temp_dir().join(format!("motix-test-{pid}.lottie.json"));
        let jpg_path = std::env::temp_dir().join(format!("motix-test-{pid}.jpg"));
        let webp_path = std::env::temp_dir().join(format!("motix-test-{pid}.webp"));

        std::fs::write(
            &svg_path,
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32"><rect width="32" height="32" fill="#ff0000"/></svg>"##,
        )
        .unwrap();
        std::fs::write(
            &lottie_path,
            r##"{"v":"5.7.4","fr":30,"ip":0,"op":30,"w":32,"h":32,"layers":[{"ty":4,"ind":1,"ip":0,"op":30,"ks":{"p":{"a":0,"k":[16,16]},"s":{"a":0,"k":[100,100]},"r":{"a":0,"k":0},"o":{"a":0,"k":100},"a":{"a":0,"k":[0,0]}},"shapes":[{"ty":"rc","s":{"a":0,"k":[24,24]},"p":{"a":0,"k":[0,0]},"r":{"a":0,"k":0}},{"ty":"fl","c":{"a":0,"k":[0,1,0,1]},"o":{"a":0,"k":100}}]}]}"##,
        )
        .unwrap();
        let blue_img = image::RgbaImage::from_pixel(8, 8, image::Rgba([0, 0, 255, 255]));
        image::DynamicImage::ImageRgba8(blue_img.clone())
            .to_rgb8()
            .save_with_format(&jpg_path, image::ImageFormat::Jpeg)
            .unwrap();
        let yellow_img = image::RgbaImage::from_pixel(8, 8, image::Rgba([255, 255, 0, 255]));
        yellow_img
            .save_with_format(&webp_path, image::ImageFormat::WebP)
            .unwrap();

        let json = format!(
            r##"{{
                "width": 128, "height": 64, "fps": 30, "duration": 1.0,
                "background": "transparent",
                "layers": [
                    {{ "id": "svg_l", "position": [16, 32], "shape": {{ "type": "svg", "src": "{}", "width": 24, "height": 24 }} }},
                    {{ "id": "lot_l", "position": [48, 32], "shape": {{ "type": "lottie", "src": "{}", "width": 24, "height": 24 }} }},
                    {{ "id": "jpg_l", "position": [80, 32], "shape": {{ "type": "image", "src": "{}", "width": 24, "height": 24 }} }},
                    {{ "id": "wbp_l", "position": [112, 32], "shape": {{ "type": "image", "src": "{}", "width": 24, "height": 24 }} }}
                ]
            }}"##,
            svg_path.to_string_lossy(),
            lottie_path.to_string_lossy(),
            jpg_path.to_string_lossy(),
            webp_path.to_string_lossy(),
        );
        let scene = scene_json::parse_scene(&json).unwrap();
        let f = r.render_frame(&scene, 0.0).unwrap();

        let _ = std::fs::remove_file(&svg_path);
        let _ = std::fs::remove_file(&lottie_path);
        let _ = std::fs::remove_file(&jpg_path);
        let _ = std::fs::remove_file(&webp_path);

        // Background corner must be transparent (alpha == 0).
        assert_eq!(pixel_at(&f, 128, 2, 2)[3], 0, "transparent background must have alpha 0");
        // SVG = red, Lottie = green, JPEG = blue, WebP = yellow.
        let p_svg = pixel_at(&f, 128, 16, 32);
        let p_lot = pixel_at(&f, 128, 48, 32);
        let p_jpg = pixel_at(&f, 128, 80, 32);
        let p_wbp = pixel_at(&f, 128, 112, 32);
        assert!(p_svg[0] > 200 && p_svg[1] < 20, "SVG should be red: {p_svg:?}");
        assert!(p_lot[1] > 200 && p_lot[0] < 20, "Lottie should be green: {p_lot:?}");
        assert!(p_jpg[2] > 200 && p_jpg[0] < 30, "JPEG should be blue: {p_jpg:?}");
        assert!(p_wbp[0] > 200 && p_wbp[1] > 200 && p_wbp[2] < 30, "WebP should be yellow: {p_wbp:?}");
    }

    #[test]
    fn gpu_renders_camera_transitions_dual_glow_motion_blur_and_turbulence() {
        // Camera zooms 2x and pans +20px right; world rect at center (64,64) shifts left to x=24,
        // while `fixed: true` green badge at (110, 16) stays pinned at (110, 16).
        let json = r##"{
            "width": 128, "height": 128, "fps": 30, "duration": 2.0,
            "background": "#000000",
            "camera": { "position": [20, 0], "zoom": 2.0, "rotation": 0.0 },
            "layers": [
                {
                    "id": "world_box",
                    "position": [64, 64],
                    "transition_in": { "kind": "wipe_right", "duration": 1.0, "easing": "linear" },
                    "effects": [
                        { "type": "glow", "radius": 8, "intensity": 1.0, "color": "#00ffff", "color_outer": "#ff00ff" },
                        { "type": "motion_blur", "angle": 0, "distance": 10 }
                    ],
                    "shape": { "type": "rect", "width": 20, "height": 20, "fill": "#ffffff" }
                },
                {
                    "id": "fixed_hud",
                    "fixed": true,
                    "position": [110, 16],
                    "shape": { "type": "rect", "width": 12, "height": 12, "fill": "#00ff00" }
                },
                {
                    "id": "turb_particles",
                    "position": [64, 100],
                    "shape": { "type": "particle", "rate": 20, "life": 1.0, "turbulence": 18.0, "turbulence_freq": 2.0 }
                }
            ]
        }"##;
        let scene = scene_json::parse_scene(json).unwrap();
        // Pure-CPU verification (runs even in headless/no-GPU environments):
        let mut eng = TextEngine::new();
        let mid = build_frame(&scene, 0.5, &mut eng).unwrap();
        // Effect layer at t=0.5 has dual-color glow, motion blur, and wipe clip group.
        let FrameItem::Effect { layer: eff_layer, plan, .. } = &mid.items[0] else {
            panic!("expected Effect item");
        };
        assert!(plan.glow.as_ref().and_then(|g| g.color_outer).is_some());
        assert!(plan.motion_blur.is_some());
        assert!(matches!(eff_layer.kind, DrawKind::Group { clip: Some(_), .. }));

        // Inspect at t=1.0: world_box centered at x=24, fixed_hud pinned at x=110.
        let insp = inspect_frame(&scene, 1.0, &mut eng).unwrap();
        let wb = insp.active_layers.iter().find(|l| l.id == "world_box").unwrap();
        let fh = insp.active_layers.iter().find(|l| l.id == "fixed_hud").unwrap();
        assert!(((wb.bounds[0] + wb.bounds[2]) * 0.5 - 24.0).abs() < 1e-2);
        assert!(((fh.bounds[0] + fh.bounds[2]) * 0.5 - 110.0).abs() < 1e-2);

        // GPU verification when an adapter is present:
        let Some(mut r) = try_renderer(128, 128) else {
            return;
        };
        let f = r.render_frame(&scene, 1.0).unwrap();

        // Fixed HUD stays at (110, 16) regardless of camera pan/zoom.
        let hud = pixel_at(&f, 128, 110, 16);
        assert!(hud[1] > 200 && hud[0] < 20, "fixed HUD should stay green at (110,16): {hud:?}");

        // World box moved from (64,64) to x = 64 + (64 - 64 - 20)*2 = 24.
        let box_px = pixel_at(&f, 128, 24, 64);
        assert!(box_px[0] > 180 && box_px[1] > 180 && box_px[2] > 180, "world box should be bright at (24,64): {box_px:?}");
    }

    #[test]
    fn audio_reactive_drives_layer_scale_from_wav_deterministically() {
        // Generate a tiny 100 Hz mono 16-bit WAV file (0.5s silent, 0.5s full-scale 100Hz sine).
        let wav_path = std::env::temp_dir().join(format!("motix-reactive-{}.wav", std::process::id()));
        let sr = 48_000u32;
        let total = sr as usize; // 1.0 second
        let mut pcm = Vec::with_capacity(total * 2);
        for i in 0..total {
            let s = if i < total / 2 {
                0.0f32
            } else {
                (std::f32::consts::TAU * 100.0 * i as f32 / sr as f32).sin()
            };
            let q = (s * 32767.0).round() as i16;
            pcm.extend_from_slice(&q.to_le_bytes());
        }
        let data_bytes = pcm.len() as u32;
        let mut wav = Vec::with_capacity(44 + pcm.len());
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_bytes).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&sr.to_le_bytes());
        wav.extend_from_slice(&(sr * 2).to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_bytes.to_le_bytes());
        wav.extend_from_slice(&pcm);
        std::fs::write(&wav_path, &wav).unwrap();

        let json = format!(
            r##"{{
                "width": 320, "height": 180, "fps": 30, "duration": 1.0,
                "audio": [ {{ "src": "{}" }} ],
                "layers": [
                    {{
                        "id": "pulse",
                        "position": [160, 90],
                        "scale": 1.0,
                        "audio_reactive": [
                            {{ "target": "scale", "mode": "bass", "gain": 1.0, "smoothing": 0.03 }}
                        ],
                        "shape": {{ "type": "circle", "radius": 20, "fill": "#ffffff" }}
                    }}
                ]
            }}"##,
            wav_path.to_string_lossy()
        );
        let scene = scene_json::parse_scene(&json).unwrap();
        let mut eng = TextEngine::new();
        let mut assets = AssetCache::new();
        let f_quiet = crate::frame::build_frame_with_assets(&scene, 0.25, &mut eng, &mut assets).unwrap();
        let f_loud = crate::frame::build_frame_with_assets(&scene, 0.75, &mut eng, &mut assets).unwrap();
        let _ = std::fs::remove_file(&wav_path);

        let FrameItem::Run { layers: lq } = &f_quiet.items[0] else { panic!() };
        let FrameItem::Run { layers: ll } = &f_loud.items[0] else { panic!() };
        let bb_q = tight_aabb_layer(&lq[0]).unwrap();
        let bb_l = tight_aabb_layer(&ll[0]).unwrap();
        let w_q = bb_q[2] - bb_q[0];
        let w_l = bb_l[2] - bb_l[0];
        assert!((w_q - 40.0).abs() < 0.5, "quiet width should be ~40px, got {w_q}");
        assert!(w_l > 55.0, "loud bass should expand circle width > 55px, got {w_l}");
    }
}
