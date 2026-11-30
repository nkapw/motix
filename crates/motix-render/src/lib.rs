//! Native 2D vector renderer powered by **Vello 0.12**, **wgpu 30**, and
//! custom post-processing compute shaders (`effects.wgsl`).
//!
//! Architecture:
//! - [`frame`]: pure-CPU scene evaluation, effect bounding boxes, and `vello::Scene` encoding
//! - [`effects`]: lazily initialized compute resources with precomputed Gaussian weights
//! - [`renderer`]: core [`SceneRenderer`] shared by offscreen rendering and live preview
//! - [`offscreen`]: [`OffscreenRenderer`] with RGBA8 readback to host memory

pub mod effects;
pub mod frame;
pub mod offscreen;
pub mod renderer;

pub use frame::{
    build_frame, draw_count_at, resolve_effect_plan, BuiltFrame, DrawKind, EffectPlan, FrameItem,
    GlowPlan, LayerDraw, ParticleDraw, RenderError, ShadowPlan, MAX_EFFECT_LAYERS,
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
}
