//! motion-render — renderer 2D vektor native berbasis **Vello 0.12** + **wgpu 30**
//! dan compute shader efek kustom (`effects.wgsl`).
//!
//! Arsitektur modular:
//! - [`frame`]: evaluasi CPU murni (`build_frame`, bounding box efek, pengkodean `vello::Scene`)
//! - [`effects`]: sumber daya compute shader efek (lazy-init, bobot Gaussian precomputed, region dispatch)
//! - [`renderer`]: [`SceneRenderer`] inti — dipakai bersama oleh offscreen & preview
//! - [`offscreen`]: [`OffscreenRenderer`] — readback RGBA8 ke RAM

pub mod effects;
pub mod frame;
pub mod offscreen;
pub mod renderer;

pub use frame::{
    build_frame, draw_count_at, rencana_efek, BuiltFrame, DrawKind, FrameItem, LayerDraw,
    PartikelDraw, RencanaEfek, RencanaGlow, RencanaShadow, RenderError, MAKS_LAPISAN_EFEK,
};
pub use offscreen::OffscreenRenderer;
pub use renderer::SceneRenderer;

#[cfg(test)]
mod tests {
    use super::*;
    use motion_text::TextEngine;

    fn font_contoh() -> String {
        concat!(
            std::env!("CARGO_MANIFEST_DIR"),
            "/../../examples/assets/DejaVuSans.ttf"
        )
        .to_string()
    }

    #[test]
    fn rect_menghasilkan_satu_lapisan_run() {
        let scene = scene_json::parse_scene(
            r##"{ "width": 320, "height": 180, "fps": 30, "duration": 1.0,
                 "layers": [ { "id": "b", "shape": { "type": "rect", "width": 40, "height": 20, "fill": "#223344" } } ] }"##,
        )
        .unwrap();
        let mut eng = TextEngine::baru();
        let built = build_frame(&scene, 0.0, &mut eng).unwrap();
        assert_eq!(built.items.len(), 1);
        let FrameItem::Run { layers } = &built.items[0] else {
            panic!("harus FrameItem::Run");
        };
        assert_eq!(layers.len(), 1);
        assert!(matches!(layers[0].kind, DrawKind::Rect { .. }));
    }

    #[test]
    fn teks_parley_menghasilkan_run_glyph_vektor() {
        let json = format!(
            r#"{{ "width": 320, "height": 180, "fps": 30, "duration": 1.0,
                 "layers": [ {{ "id": "t", "shape": {{ "type": "text", "content": "Halo", "font": "{}", "size": 32 }} }} ] }}"#,
            font_contoh()
        );
        let scene = scene_json::parse_scene(&json).unwrap();
        let mut eng = TextEngine::baru();
        assert_eq!(draw_count_at(&scene, 0.0, &mut eng).unwrap(), 4);
        assert_eq!(eng.jumlah_font_tercache(), 1);
        // Frame kedua memakai font yang sudah tercache.
        assert_eq!(draw_count_at(&scene, 0.5, &mut eng).unwrap(), 4);
        assert_eq!(eng.jumlah_font_tercache(), 1);
    }

    #[test]
    fn partikel_menghasilkan_primitif_lunak_deterministik() {
        let scene = scene_json::parse_scene(
            r##"{ "width": 320, "height": 180, "fps": 30, "duration": 1.0,
                 "layers": [ { "id": "p", "shape": { "type": "particle", "rate": 10, "life": 1.0, "seed": 3 } } ] }"##,
        )
        .unwrap();
        let mut eng = TextEngine::baru();
        let b1 = build_frame(&scene, 0.55, &mut eng).unwrap();
        let b2 = build_frame(&scene, 0.55, &mut eng).unwrap();
        let FrameItem::Run { layers: l1 } = &b1.items[0] else { panic!() };
        let FrameItem::Run { layers: l2 } = &b2.items[0] else { panic!() };
        let DrawKind::Particles { items: p1 } = &l1[0].kind else { panic!() };
        let DrawKind::Particles { items: p2 } = &l2[0].kind else { panic!() };
        // Partikel i=0 (age=0.55) .. i=5 (age=0.05) semuanya aktif dengan alpha > 0.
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
    fn efek_mengelompokkan_item_run_dan_efek_dengan_region_ketat() {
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
        let mut eng = TextEngine::baru();
        let built = build_frame(&scene, 0.0, &mut eng).unwrap();
        assert_eq!(built.items.len(), 3, "Run | Efek | Run");
        assert!(matches!(built.items[0], FrameItem::Run { .. }));
        let FrameItem::Efek { region, .. } = &built.items[1] else {
            panic!("item kedua harus Efek");
        };
        let luas_region = (region[2] - region[0]) * (region[3] - region[1]);
        assert!(luas_region < 50 * 50, "region terlalu lebar: {region:?}");
        assert!(matches!(built.items[2], FrameItem::Run { .. }));
    }

    #[test]
    fn lapisan_opacity_atau_scale_nol_dilewati() {
        let scene = scene_json::parse_scene(
            r##"{ "width": 320, "height": 180, "fps": 30, "duration": 1.0,
                 "layers": [
                    { "id": "transparan", "shape": { "type": "circle", "radius": 20, "fill": "#ffffff" },
                      "opacity": 0, "effects": [ { "type": "blur", "radius": 10 } ] },
                    { "id": "skala_nol", "shape": { "type": "rect", "width": 40, "height": 40, "fill": "#ffffff" },
                      "scale": 0 }
                 ] }"##,
        )
        .unwrap();
        let mut eng = TextEngine::baru();
        let built = build_frame(&scene, 0.0, &mut eng).unwrap();
        assert!(built.items.is_empty());
    }

    #[test]
    fn bobot_gaussian_ternormalisasi_dan_simetris() {
        let (k, w) = effects::bobot_gaussian(20.0);
        assert!(k > 0 && k <= 64);
        let mut total = w[0];
        for i in 1..=k as usize {
            assert!(w[i] > 0.0 && w[i] <= w[i - 1]);
            total += 2.0 * w[i];
        }
        assert!((total - 1.0).abs() < 1e-5, "total bobot harus 1.0, dapat {total}");
    }

    #[test]
    fn rencana_efek_meresolusi_warna_dan_alpha() {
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
        let mut eng = TextEngine::baru();
        let built = build_frame(&scene, 0.0, &mut eng).unwrap();
        let FrameItem::Efek { rencana, .. } = &built.items[0] else {
            panic!("item pertama harus Efek");
        };
        let g = rencana.glow.expect("glow ada");
        assert!((g.warna[0] - 1.0).abs() < 1e-5 && g.warna[1] < 1e-5);
        let alpha = 0x80 as f32 / 255.0;
        assert!((g.intensitas - 2.0 * alpha).abs() < 1e-5, "intensitas × alpha");
        let s = rencana.shadow.expect("bayangan ada");
        assert!((s.alpha - 0xcc as f32 / 255.0).abs() < 1e-5);
        assert_eq!(s.offset, [6.0, -4.0]);
        assert!(rencana.blur.is_none());
    }

    fn coba_renderer(w: u32, h: u32) -> Option<OffscreenRenderer> {
        OffscreenRenderer::new_blocking(w, h).ok()
    }

    fn piksel(rgba: &[u8], w: u32, x: u32, y: u32) -> [u8; 4] {
        let o = ((y * w + x) * 4) as usize;
        [rgba[o], rgba[o + 1], rgba[o + 2], rgba[o + 3]]
    }

    #[test]
    fn gpu_efek_lapisan_pertama_clear_background_dan_tanpa_smear_antar_frame() {
        let Some(mut r) = coba_renderer(64, 64) else {
            return;
        };
        let scene = scene_json::parse_scene(
            r##"{
                "width": 64, "height": 64, "fps": 30, "duration": 1.0,
                "background": "#204060",
                "layers": [
                    {
                        "id": "bola",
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
        let bg0 = piksel(&f0, 64, 56, 8);
        assert!(
            (bg0[0] as i32 - 0x20).abs() <= 1
                && (bg0[1] as i32 - 0x40).abs() <= 1
                && (bg0[2] as i32 - 0x60).abs() <= 1
                && bg0[3] == 255,
            "background frame 0 salah: {bg0:?}"
        );
        assert!(piksel(&f0, 64, 16, 32)[0] > 180);

        let f1 = r.render_frame(&scene, 1.0).unwrap();
        let bekas = piksel(&f1, 64, 16, 32);
        assert!(
            (bekas[0] as i32 - 0x20).abs() <= 2
                && (bekas[1] as i32 - 0x40).abs() <= 2
                && (bekas[2] as i32 - 0x60).abs() <= 2,
            "posisi lama tersmear di frame 1: {bekas:?}"
        );
        assert!(piksel(&f1, 64, 48, 32)[0] > 180);
    }

    #[test]
    fn gpu_efek_lapisan_pertama_tidak_terhapus_run_berikutnya() {
        let Some(mut r) = coba_renderer(64, 64) else {
            return;
        };
        let scene = scene_json::parse_scene(
            r##"{
                "width": 64, "height": 64, "fps": 30, "duration": 1.0,
                "background": "#102030",
                "layers": [
                    {
                        "id": "efek_awal",
                        "shape": { "type": "circle", "radius": 8, "fill": "#ff0000" },
                        "position": [16, 32],
                        "effects": [ { "type": "blur", "radius": 2 } ]
                    },
                    {
                        "id": "run_kedua",
                        "shape": { "type": "rect", "width": 16, "height": 16, "fill": "#00ff00" },
                        "position": [48, 32]
                    }
                ]
            }"##,
        )
        .unwrap();

        let f = r.render_frame(&scene, 0.0).unwrap();
        let p_efek = piksel(&f, 64, 16, 32);
        let p_run = piksel(&f, 64, 48, 32);
        assert!(p_efek[0] > 180, "lapisan efek pertama terhapus oleh run berikutnya: {p_efek:?}");
        assert!(p_run[1] > 200, "lapisan run kedua tidak tergambar: {p_run:?}");
    }

    #[test]
    fn gpu_glow_bekerja_untuk_warna_berbeda_dari_lapisan() {
        let Some(mut r) = coba_renderer(64, 64) else {
            return;
        };
        let scene = scene_json::parse_scene(
            r##"{
                "width": 64, "height": 64, "fps": 30, "duration": 1.0,
                "background": "#000000",
                "layers": [
                    {
                        "id": "merah_glow_biru",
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
        let halo = piksel(&f, 64, 32, 18);
        assert!(
            halo[2] > 30,
            "halo glow biru pada lingkaran merah seharusnya tampak, dapat {halo:?}"
        );
    }

    #[test]
    fn gpu_drop_shadow_di_tepi_kanvas_tidak_smear() {
        let Some(mut r) = coba_renderer(64, 64) else {
            return;
        };
        let scene = scene_json::parse_scene(
            r##"{
                "width": 64, "height": 64, "fps": 30, "duration": 1.0,
                "background": "#ffffff",
                "layers": [
                    {
                        "id": "tepi_atas",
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
        let celah = piksel(&f, 64, 32, 12);
        assert!(
            celah[0] > 230 && celah[1] > 230 && celah[2] > 230,
            "celah antara kotak tepi dan bayangan seharusnya putih, dapat {celah:?}"
        );
        let bayangan = piksel(&f, 64, 32, 24);
        assert!(
            bayangan[0] < 80 && bayangan[1] < 80 && bayangan[2] < 80,
            "bayangan di y=24 seharusnya gelap, dapat {bayangan:?}"
        );
    }

    #[test]
    fn gpu_teks_parley_tergambar_tajam_oleh_vello() {
        let Some(mut r) = coba_renderer(128, 64) else {
            return;
        };
        let json = format!(
            r##"{{
                "width": 128, "height": 64, "fps": 30, "duration": 1.0,
                "background": "#000000",
                "layers": [
                    {{
                        "id": "teks",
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
            font_contoh()
        );
        let scene = scene_json::parse_scene(&json).unwrap();
        let f = r.render_frame(&scene, 0.0).unwrap();
        // Pastikan ada piksel putih terang dari glyph vektor yang dirender Vello.
        let piksel_terang = f.chunks_exact(4).filter(|p| p[0] > 200 && p[1] > 200 && p[2] > 200).count();
        assert!(piksel_terang > 100, "glyph teks Vello seharusnya tergambar, terang={piksel_terang}");
    }

    #[test]
    fn group_hierarkis_start_end_dan_efek_ber_track() {
        let scene = scene_json::parse_scene(
            r##"{
                "width": 640, "height": 360, "fps": 30, "duration": 2.0,
                "layers": [
                    {
                        "id": "grup",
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
                                { "id": "anak", "position": [20, 10], "opacity": 0.5,
                                  "shape": { "type": "circle", "radius": 10, "fill": "#ff0000" } }
                            ]
                        }
                    }
                ]
            }"##,
        )
        .unwrap();
        let mut eng = TextEngine::baru();
        // Di luar jendela [0.5, 1.5) → kosong.
        assert!(build_frame(&scene, 0.2, &mut eng).unwrap().items.is_empty());
        assert!(build_frame(&scene, 1.6, &mut eng).unwrap().items.is_empty());

        // Pada t=0.5: blur radius = 12 → FrameItem::Efek dengan Group.
        let f_efek = build_frame(&scene, 0.5, &mut eng).unwrap();
        assert_eq!(f_efek.items.len(), 1);
        assert!(matches!(f_efek.items[0], FrameItem::Efek { .. }));

        // Pada t=1.0: blur radius = 0 → otomatis jatuh ke jalur cepat FrameItem::Run
        // dengan transform & opacity anak terkomposisi (0.5 * 0.5 = 0.25).
        let f_run = build_frame(&scene, 1.0, &mut eng).unwrap();
        let FrameItem::Run { layers } = &f_run.items[0] else {
            panic!("saat radius blur 0 seharusnya memakai jalur cepat Run");
        };
        assert_eq!(layers.len(), 1);
        assert!((layers[0].opacity - 0.25).abs() < 1e-5);
    }

    #[test]
    fn gpu_image_png_dan_group_tergambar_oleh_vello() {
        let Some(mut r) = coba_renderer(64, 64) else {
            return;
        };
        // Buat PNG 4x4 hijau murni sementara.
        let path = std::env::temp_dir()
            .join(format!("motion-render-img-{}.png", std::process::id()));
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
                        "id": "grup_img",
                        "position": [32, 32],
                        "shape": {{
                            "type": "group",
                            "children": [
                                {{
                                    "id": "gambar",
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
        let tengah = piksel(&f, 64, 32, 32);
        assert!(tengah[1] > 200 && tengah[0] < 20, "gambar hijau harus tampak di tengah: {tengah:?}");
    }

    #[test]
    fn gpu_ukuran_scene_tidak_cocok_ditolak() {
        let Some(mut r) = coba_renderer(64, 64) else {
            return;
        };
        let scene = scene_json::parse_scene(
            r##"{ "width": 128, "height": 64, "fps": 30, "duration": 1.0, "layers": [] }"##,
        )
        .unwrap();
        assert!(r.render_frame(&scene, 0.0).is_err());
    }
}
