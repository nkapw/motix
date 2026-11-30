# TODO.md — Progress & Peta Jalan "agentic motion"

> Untuk agent: centang hanya setelah **verifikasi di bagian bawah file ini
> benar-benar dijalankan dan lolos**. Konteks lengkap: `context.md`.
> Jangan ganti keputusan desain (context.md §4) tanpa membaca alasannya.

## ✅ Fase 0 — Kerangka + dokumen arsitektur (selesai)

- [x] Keputusan stack: Rust + wgpu (pin `=25.0.2`), offscreen render, pipa ffmpeg.
- [x] `sketsa-arsitektur-agentic-motion.pdf` + diagram arsitektur PNG.

## ✅ Fase 1 — Inti renderer (selesai)

- [x] `scene-core`: Scene/Layer/Shape + Track + easing (linear, step, ease_in/out/in_out, spring preset+berparameter, cubic_bezier preset+berparameter) — deterministik tanpa GPU.
- [x] `scene-json`: parse + galat satu baris ramah agen (lokasi + saran), `deny_unknown_fields` + whitelist manual.
- [x] `motion-render`: OffscreenRenderer (render → readback RGBA), `build_instances` CPU murni, SDF rounded-rect + lingkaran, satu draw call instanced, kapasitas instans tumbuh otomatis.
- [x] `motion-encode`: pipa ffmpeg h264 yuv420p + faststart.
- [x] `motion-cli`: `render` | `frame` | `validate` | `preview` (winit 0.30 + surface unsafe handle).
- [x] Uji: easing, track, JSON, PNG — lulus; verifikasi piksel multi-timestamp **22/22** + determinisme.
- [x] Bukti: `hello-demo.mp4` (90 frame), `demo-kompleks.mp4` (120 frame).

## ✅ Fase 2 — Teks + glyph atlas (selesai, 2026-11-30)

- [x] Crate `motion-text`: muat TTF/OTF (`ttf-parser`), shaping (`rustybuzz`), rasterisasi outline (`ab-glyph-rasterizer`), atlas R8 shelf packing 256→…→4096 + repack terurut.
- [x] Cache raster `(font, gid, size_bits)` + slot atlas; atlas diunggah ke GPU hanya saat versi berubah.
- [x] Schema: `Shape::Text` (content, font, size, fill, align, max_width) + `TextAlign`; jangkar = baseline baris pertama.
- [x] Validasi: whitelist field teks, content/size/max_width/fill, `parse_scene_file` meresolusi path font relatif + verifikasi font sebelum GPU.
- [x] Renderer: instans 80B + `kind` (0 SDF / 1 glyph), transformasi lapisan glyph di CPU, satu draw call, shader sampling `textureSampleLevel`, blend premultiplied.
- [x] CLI `validate` melaporkan font terverifikasi; preview memakai mesin teks yang sama.
- [x] Contoh `examples/teks.json` + DejaVu Sans regular/bold + lisensi (`examples/assets/`).
- [x] Kualitas: `cargo check` 0 galat 0 peringatan; **test 34/34** (15 motion-text, 3 motion-render, 16 fase 1).
- [x] Render **teks-demo.mp4**: 120 frame 1280×720 @30fps dalam 1,6 s (lavapipe, lihat context.md §5).
- [x] Verifikasi piksel 3 timestamp (judul/garis/subjudul terdeteksi, animasi berjalan) + determinisme **byte-per-byte** (cmp identik).
- [x] Dokumen: README skeleton (skema teks + arsitektur fase 2) + `CATATAN-FASE-2-TEKS.md`.

## ✅ Fase 3-A — Efek compute + partikel (selesai, 2026-11-30)

- [x] Blur/glow/drop-shadow: compute shader separable Gaussian (H+V, `sigma = radius/2`,
      kernel ≤ 64 tap, clamp tepi), ping-pong antar tekstur scratch tetap
      (glow→b, blur utama→d, bayangan→e), compose compute (base over shadow,
      glow aditif), komposit render pass blend premultiplied.
- [x] Schema `effects` per lapisan (maks 3, satu per jenis) + validasi rentang
      (radius 0<r≤40, intensity 0<i≤5) dengan pesan ramah agen.
- [x] Partikel deterministik — **penyimpangan sadar dari rancangan awal**:
      bukan storage buffer GPU, melainkan **closed-form CPU** di `scene-core/particle.rs`
      (partikel ke-i lahir di `i/rate`; kinematika `p0+v·age+½g·age²`; hash integer
      SplitMix64 dari `(seed, i)`, bukan PRNG ber-state). Alasan: `render(scene,t)`
      tetap fungsi murni + parameter teruji `cargo test` + determinisme lintas mesin.
      Storage buffer kembali jadi kandidat bila butuh turbulensi/kolisi (lihat Fase 3+/efek lanjutan).
- [x] Partikel digambar sebagai lingkaran SDF ber-soft-edge (jalur kind 0 yang sama,
      kelembutan di `kind_pad.y` → varying `soft`) — tetap satu draw call per run.
- [x] Jalur cepat tanpa-efek dipertahankan persis: regresi MD5 **3/3 identik**
      (hello/demo/teks sebelum-vs-sesudah).
- [x] Contoh `examples/efek.json` (partikel + bola blur + judul glow+shadow +
      garis glow + subteks blur) dan `examples/uji-shadow.json` (uji bayangan
      berlatar terang).
- [x] Kualitas: `cargo check` 0 galat 0 warning; **test 51/51** (was 34; +6 partikel,
      +8 scene-json, +3 motion-render).
- [x] Render **efek-demo.mp4**: 120 frame 1280×720 @30fps (4,0 s) dalam 2 m 11 s
      (lavapipe; 5 lapisan ber-efek ≈ 11 dispatch compute/frame).
- [x] Verifikasi piksel **5/5 PASS** (`scripts/verifikasi_efek.py`): halo glow,
      piksel partikel, lebar transisi tepi blur 14 px, subteks blur, band bayangan.
      Bug komposisi bayangan (interior tergelapkan) tertangkap & diperbaiki di sini.
- [x] Determinisme **byte-per-byte** (cmp identik) pada jalur efek dan jalur cepat.
- [x] Dokumen: README (bagian fase 3-A + skema), `CATATAN-FASE-3A-EFEK.md`,
      context.md §2/§4/§6/§7/§8/§9 diperbarui.

## ✅ Tahap 1 — Stabilisasi & Perbaikan Bug Kritis (selesai, 2026-11-30)

- [x] **Fix clear/`LoadOp` jalur efek** (`motion-render`): cabang komposit `FrameItem::Efek` kini membersihkan kanvas dengan `scene.background` saat `pass_pertama == true` dan mereset `pass_pertama = false`, menghilangkan bug background hitam-transparan, smearing antar-frame, dan terhapusnya layer efek awal oleh `Run` berikutnya. Jalur `count == 0` juga dibulatkan konsisten dengan unorm GPU termasuk kanal alpha.
- [x] **Fix UV basi saat atlas membesar di tengah frame** (`motion-text` & `motion-render`): `kuadran_teks` memakai dua tahap (isi semua slot → bangun quad dari slot final), `perbesar_atlas` menggandakan dimensi tanpa duplikasi slot dan tanpa merusak state bila penuh, dan `build_instances` memantau `repack_count()` untuk memastikan UV antar-lapisan teks tetap konsisten.
- [x] **Fix UB & urutan drop `FontFace`** (`motion-text`): mengganti `Vec<u8>` + `transmute` dengan `Box::into_raw` (`*mut [u8]`) + `ManuallyDrop` + `Drop` eksplisit (drop `rb`/`face` sebelum membebaskan buffer), `Send + Sync` terverifikasi statis, dan accessor ber-lifetime `&'a Face<'a>` agar tidak bocor sebagai `'static`.
- [x] **Fix `glow` & smearing tepi `effects.wgsl`**: `cs_compose` memakai `g.a` (siluet alpha blur) alih-alih `g.rgb` agar warna glow bekerja untuk warna lapisan apa pun; `cs_blur` dan `drop_shadow` memperlakukan sampel di luar batas lapisan sebagai transparan `(0,0,0,0)` alih-alih `clamp` tepi.
- [x] **Fix `spring` overdamped & kontinuitas ujung** (`scene-core`): implementasi solusi analitik overdamped terasionalisasi (`zeta > 1`), horizon waktu menetap kontinu di sekitar `zeta = 1`, dan koreksi ujung mulus ke `1.0`.
- [x] **Uji regresi CPU + GPU** untuk seluruh 5 perbaikan (total **59/59** test lulus; 4 uji GPU terverifikasi di Metal + `cmp` determinisme `efek.json` identik byte-per-byte) + inisialisasi repositori `git` dan `.gitignore`.

## ✅ Tahap 2 — Refactor Fondasi Renderer & Kontrak Agen (selesai, 2026-11-30)

- [x] **Modularisasi `motion-render` & `SceneRenderer` terpadu**: memecah monolith 1400+ baris menjadi `frame.rs`, `effects.rs`, `renderer.rs`, `offscreen.rs`. `SceneRenderer` dipakai bersama oleh `OffscreenRenderer` dan `preview.rs`.
- [x] **Refactor `motion-cli/src/preview.rs`**: menghapus ~350 baris duplikasi pipeline wgpu & `create_surface_unsafe` (kini 100% safe via `Arc<Window>`), mendukung penuh `effects`, memilih format surface non-sRGB agar warna identik offscreen, menangani HiDPI/Retina & `WindowEvent::Resized` dengan letterboxing rasio aspek, `SurfaceError::Lost/Outdated`, dan kontrol `Space`/`R`/`Esc`.
- [x] **Optimasi jalur efek**: bobot Gaussian diprekomputasi & dinormalisasi sekali di CPU (`BlurParams`, nol panggilan `exp()` di GPU), dispatch compute + scissor komposit dibatasi pada region bounding-box lapisan, `EfekResources` lazy-init (nol VRAM bila scene tanpa efek), menghapus tekstur `tex_c` redundan, dan skip lapisan `opacity == 0` / `scale == 0`.
- [x] **Partikel emitter bergerak (`birth_t`)**: `sampel_partikel_jejak` mengevaluasi posisi emitter pada waktu lahir tiap partikel sehingga emitter bergerak meninggalkan jejak (trail) alami.
- [x] **Upgrade `motion-encode` & PNG**: `Mp4Writer` kini memakai antrean thread asinkron (`sync_channel`), menangkap `stderr` `ffmpeg` untuk galat jelas, punya `Drop` cleanup (bebas zombie), dan memvalidasi dimensi genap sebelum spawn; `motion-cli/src/png.rs` beralih ke crate `png` terkompresi (~3,7 MB → ~191 KB untuk 720p).
- [x] **Kontrak agen (`scene-core` + `scene-json` + `motion schema`)**: memakai `serde_path_to_error` (lokasi `baris:kolom` asli + JSON path), `schemars` (`#[derive(JsonSchema)]` + subcommand `motion schema`), serta validasi lengkap (batas aman dimensi/FPS/durasi/lapisan/font/efek, `cubic_bezier` `x1/x2`, `is_finite()`, label warna akurat, indeks `Track::validate`, `deny_unknown_fields` pada parameter easing).
- [x] **Verifikasi**: `cargo check --workspace --all-targets` 0 galat 0 peringatan; **70/70** test lulus (termasuk 5/5 uji GPU di Metal); seluruh 5 `examples/*.json` lulus `motion validate`; `motion schema` valid; `motion frame examples/efek.json` terkompresi (191 KB) dan deterministik byte-per-byte (`cmp` identik).

## ✅ Tahap 3 — Integrasi Vello 0.12 + Parley 0.13 + Swash 0.2 + wgpu 30 (selesai, 2026-11-30)

- [x] **Migrasi `motion-text` ke `parley 0.13` + `swash 0.2`** (`#![forbid(unsafe_code)]`, menghapus `ttf-parser`, `rustybuzz`, `ab_glyph_rasterizer`, serta glyph atlas manual): shaping HarfRust, BiDi/RTL, Unicode line breaking UAX #14, koleksi `fontique` terisolasi (`system_fonts: false`) dengan nama keluarga sintetis unik per file font, serta introspeksi/rasterisasi `swash`.
- [x] **Migrasi `motion-render` ke `vello 0.12` + `peniko 0.6` + `wgpu 30.0`**: bentuk 2D (`RoundedRect`, `Circle`), teks vektor tajam (`draw_glyphs` di segala skala), dan partikel lunak (`Gradient::new_radial`) dirender native oleh Vello di GPU; shader SDF manual (`shaders.wgsl`) dihapus.
- [x] **Integrasi `effects.wgsl` dengan Vello**: `efek.layer` memakai `STORAGE_BINDING`, pass blur horizontal (`dir_k.w = 1`) & `cs_compose` mem-premultiply straight-alpha keluaran Vello, `FrameItem::Run` pada jalur efek memakai `ALPHA_BLENDING`, serta blit kanvas → surface pada `preview.rs` untuk `wgpu 30` (`queue.present`, `SurfaceColorSpace::Auto`).
- [x] **Upgrade `png` ke `0.18`** (selaras dengan `vello 0.12`).
- [x] **Verifikasi**: `cargo check --workspace --all-targets` 0 galat 0 peringatan (termasuk peringatan `block v0.1.6` hilang); **63/63** test lulus (**6/6 uji GPU Vello+Parley+Efek lolos di Apple Metal**); `hello`/`demo`/`teks`/`uji-shadow` bit-identik (`cmp`), `efek.json` `max_diff ≤ 1 LSB`.

## ✅ Tahap 4 — Fitur Fase 3+ Lengkap (selesai, 2026-11-30)

### E. Kontrak agen & MCP Server
- [x] JSON Schema resmi (dari struct serde via `schemars`) + `motion schema`.
- [x] MCP server over stdio JSON-RPC 2.0 (`motion mcp`): mengekspos tools `schema`, `validate`, `frame`, dan `render` + uji unit & integrasi stdio.

### Scene Graph (Vello-native)
- [x] Jendela waktu `start`/`end` per lapisan (`Layer::aktif_pada`).
- [x] `Shape::Group` hierarkis (pewarisan komposisi affine `position`/`rotation`/`scale` + `opacity`, mendukung efek pada grup maupun anak, batas kedalaman 16).
- [x] `Shape::Image` PNG tercache (`ImageCache` + `vello::Scene::draw_image` + opsional `radius` clip sudut membulat).

### C. Audio
- [x] Schema `Scene.audio` (`AudioTrack`: `src`, `start`, `trim_start`, `duration`, `volume`, `fade_in`, `fade_out`).
- [x] Dekoder WAV pure Rust (PCM 16-bit & Float 32-bit, resampling linear 48 kHz stereo) + fallback `ffmpeg` untuk format lain + mixer multi-track frame-exact (`motion-encode::audio`).
- [x] Mux audio AAC 192 kbps ke MP4 pada `Mp4Writer` dengan pembersihan WAV sementara di `finish`/`Drop`.

### B. Teks lanjutan (Parley + Swash)
- [x] `direction` (`auto` | `ltr` | `rtl`) eksplisit via `BaseDirection`.
- [x] `letter_spacing` & `line_height` eksplisit di schema & Parley.
- [x] `font_weight` (axis variabel `wght` 1–1000) & `fallback_fonts` berantai (`FontFamily::List`).
- [x] *(Subpixel positioning diselesaikan oleh rasterisasi vektor GPU Vello).*

### A2 & D. Efek Ber-Track & Encoder Hardware
- [x] Parameter `Effect` (`radius`, `intensity`, `offset`) mendukung `Track` animasi keyframe (otomatis jatuh ke jalur cepat `Run` bila seluruh efek bernilai 0 pada waktu `t`).
- [x] Flag `--encoder auto|hw|sw` pada `motion render` & MCP `render` (`h264_videotoolbox` / `h264_nvenc` / `h264_vaapi` dengan fallback otomatis ke `libx264`).
- [x] **Verifikasi**: `cargo check --workspace --all-targets` 0 galat 0 peringatan; **75/75** test lulus (termasuk **7/7 uji GPU di Metal**); `motion mcp` stdio JSON-RPC terverifikasi.

## ⬜ Kandidat Lanjutan (Opsional / v2)
- [ ] Import SVG (`vello_svg`) & Lottie (`velato`).
- [ ] Partikel GPU dengan turbulensi/kolisi, motion blur, glow dua-warna, bevel.
- [ ] Encoder hardware zero-copy (DMA/IOSurface tanpa readback CPU) bila profiling menunjukkan kebutuhan.

## Verifikasi standar (jalankan sebelum mencentang apa pun)

```bash
export PATH="$HOME/.cargo/bin:$PATH"          # + env Vulkan lavapipe: context.md §5
cd /home/z/my-project/download/motion-native-skeleton
cargo check --workspace --all-targets && cargo test --workspace
cargo run -q --bin motion -- validate examples/<scene>.json
cargo run -q --bin motion -- render  examples/<scene>.json /home/z/my-project/download/<out>.mp4
# verifikasi piksel + determinisme: context.md §6
```

Setelah selesai satu item: update status di file ini + `context.md` §2,
lalu **re-zip** `motion-native-skeleton.zip` dengan `-x "*/target/*"`.
