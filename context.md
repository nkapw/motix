# context.md — Konteks Persisten Proyek "agentic motion"

> **Untuk agent (LLM) yang melanjutkan kerja**: baca file ini DULU sebelum
> mengeksplorasi kode. Semua fakta penting (status, keputusan, lingkungan,
> jebakan API) terkumpul di sini agar Anda tidak mengulang pencarian dan
> tidak merusak keputusan yang sudah dibuat dengan alasan. Pasangan file
> ini: `TODO.md` (checklist progress + peta jalan).

## 1. Apa ini

Renderer motion graphics **native tanpa browser** — alternatif Remotion —
di atas **Rust + wgpu** (satu codebase → backend Vulkan/Metal/DX12/GL).
Pelanggan utamanya adalah **agen**: scene ditulis sebagai JSON, galat
satu baris berlokasi + saran, render adalah fungsi deterministik
`render(scene, t) -> RGBA` yang diumpankan ke pipa ffmpeg → MP4.

Repo skeleton: **repo ini** (`motion-native-skeleton/`). Dokumen arsitektur
lengkap: `sketsa-arsitektur-agentic-motion.pdf` (di induknya, folder
`download/`), diagram PNG, dan `CATATAN-FASE-2-TEKS.md`.

## 2. Status fase (per 2026-11-30)

| Fase | Isi | Status |
| --- | --- | --- |
| 0 | Kerangka + dokumen arsitektur (PDF + diagram) | ✅ selesai |
| 1 | 5 crate inti, track+easing, render headless → MP4, preview winit, verifikasi piksel multi-timestamp (22/22) + determinisme | ✅ selesai |
| 2 | **Teks + glyph atlas** (crate `motion-text`, schema `text`, instans 80B `kind`, atlas R8 shelf packing, contoh `teks.json`, font DejaVu disertakan) — determinisme byte-per-byte | ✅ selesai |
| 3-A | **Efek compute + partikel** (blur/glow/drop_shadow per lapisan via compute shader; partikel closed-form deterministik; contoh `efek.json`) — test 51/51, `efek-demo.mp4` 120 frame, verifikasi piksel 5/5, regresi MD5 3/3 identik | ✅ selesai |
| 3-A.1 | **Stabilisasi Tahap 1** — fix clear/LoadOp jalur efek, fix UV basi saat atlas repack (intra & antar lapisan), fix UB & urutan drop `FontFace`, fix glow (`g.a`) & zero-edge blur/shadow, fix `spring` overdamped & ujung kontinu, + uji regresi CPU & GPU, inisialisasi git + `.gitignore` | ✅ selesai |
| 3-A.2 | **Refactor Fondasi & Kontrak Agen (Tahap 2)** — `motion-render` modular, `SceneRenderer` terpadu, preview safe `Arc<Window>` + `effects` + Retina/resize, optimasi efek (bobot Gaussian precomputed + region bbox + lazy-init), emitter partikel bergerak (`birth_t`), `Mp4Writer` asinkron + `stderr` + `Drop`, PNG terkompresi, `serde_path_to_error` + `schemars` + `motion schema` | ✅ selesai |
| 3-B | **Integrasi Vello 0.12 + Parley 0.13 + Swash 0.2 + wgpu 30 (Tahap 3)** — `motion-text` (`#![forbid(unsafe_code)]`), `motion-render` via Vello + `effects.wgsl`, `wgpu 30` & `png 0.18` | ✅ selesai |
| 3-C | **Fase 3+ Lengkap (MCP + Scene Graph + Audio + Teks/Efek Lanjutan + HW Encoder)** — `motion mcp` (stdio JSON-RPC 2.0: `schema`/`validate`/`frame`/`render`), `start`/`end` + `Shape::Group` hierarkis + `Shape::Image` PNG, `Scene.audio` multi-track mixer 48 kHz stereo (WAV pure Rust + fallback ffmpeg) + mux AAC, teks lanjutan (`direction` RTL/LTR, `letter_spacing`, `line_height`, `font_weight`, `fallback_fonts`), parameter `Effect` ber-track (`Track`), dan `--encoder auto|hw|sw` — test **75/75** (7/7 GPU di Metal) | ✅ selesai |
| 4+ | Kandidat lanjutan: import SVG/Lottie (`vello_svg`/`velato`), partikel GPU turbulensi/kolisi, motion blur, zero-copy HW encoder | ⬜ opsional |

## 3. Peta kode (6 crate)

```
crates/
├── scene-core    # tipe scene (+ JsonSchema) + Track + easing + particle.rs (jejak birth_t); TANPA GPU
├── scene-json    # serde_path_to_error + schemars json_schema() + validasi batas & semantik
├── motion-text   # Parley 0.13 (HarfRust/BiDi/UAX#14) + Swash 0.2 (#![forbid(unsafe_code)])
├── motion-render # Vello 0.12 + wgpu 30: frame.rs | effects.rs (lazy+bbox+precomputed) | renderer.rs | offscreen.rs
├── motion-encode # Mp4Writer asinkron (sync_channel + stderr capture + Drop + validasi dimensi genap)
└── motion-cli    # render | frame (png 0.18) | validate | preview (via SceneRenderer, Arc<Window>) | schema
examples/  hello.json, demo.json (fase 1) — teks.json (fase 2) —
           efek.json + uji-shadow.json + assets/DejaVu*.ttf (fase 2-3)
```

## 4. Keputusan desain — JANGAN diubah tanpa membaca alasannya

1. **Murni Rust, nol lib C, nol `unsafe` di seluruh workspace**: teks memakai
   `parley` (HarfRust + ICU4X) + `swash` dengan `#![forbid(unsafe_code)]` dan
   koleksi fontique terisolasi (`system_fonts: false`, `shared: false`) agar
   bebas kebocoran font sistem lintas OS.
2. **Ekosistem Linebender selaras (`vello 0.12` + `peniko 0.6` + `wgpu 30.0` + `png 0.18`)**:
   seluruh pipeline wgpu & Vello terpusat di `crates/motion-render/src/{renderer,effects,offscreen}.rs`;
   `motion-cli/src/preview.rs` hanya mengelola `Surface` (`Arc<Window>`, nol
   `unsafe`) dan memanggil `SceneRenderer::render_to_surface`.
3. **Vello merender seluruh primitif vektor & glyph langsung di GPU**:
   bentuk (`RoundedRect`, `Circle`), teks (`draw_glyphs` tajam di segala skala
   tanpa bitmap atlas pecah), dan partikel lunak (`Gradient::new_radial`)
   dikodekan ke `vello::Scene`. Membuka jalur langsung ke `Path`, `Stroke`,
   `Gradient`, `Image`, `vello_svg`, dan `velato` (Lottie).
4. **Registrasi font sintetis unik per file di `TextEngine`**: tiap file font
   didaftarkan dengan `FontInfoOverride` berfamily unik (`__motion_font_N`)
   dan atribut `NORMAL` agar file seperti `DejaVuSans-Bold.ttf` tidak pernah
   tertukar dengan `DejaVuSans.ttf` yang berbagi nama keluarga internal.
5. **Jangkar teks = baseline baris pertama**; `align` relatif x jangkar;
   `position` lapisan = titik itu. Perubahan semantik ini akan merusak
   scene yang sudah ada.
6. **Vello menulis straight (unpremultiplied) alpha** ke tekstur output
   `Rgba8Unorm` (`STORAGE_BINDING`): pass blur horizontal (`dir_k.w == 1`) dan
   `cs_compose` (saat tanpa blur utama) mem-premultiply RGB sebelum
   blur/komposisi, sementara `FrameItem::Run` pada jalur efek memakai
   `BlendState::ALPHA_BLENDING` — bebas *dark fringing*.
7. **Galat selalu satu baris ramah agen** (lokasi `baris:kolom` + path JSON +
   masalah + saran) via `serde_path_to_error` dan pola `SceneError::baru`.
8. **Kanvas y ke bawah**, warna hex `#rrggbb[aa]`.
9. **Partikel = closed-form CPU** (`scene-core/particle.rs`): partikel ke-i
   lahir di `i/rate`; posisi emitter dievaluasi pada `birth_t`
   (`sampel_partikel_jejak`) sehingga emitter bergerak meninggalkan trail alami;
   hash integer SplitMix64 dari `(seed, i)`.
10. **Efek = pasca-proses per lapisan**: lapisan ber-efek dirender Vello ke
    `efek.layer_view` transparan → rantai compute blur (H lalu V, bobot
    Gaussian precomputed CPU, terbatas pada region bounding-box) → `cs_compose`
    (base over shadow + glow aditif berdasar kanal alpha `g.a`) → komposit ke
    `canvas_tex` dengan `scissor_rect`.
11. **Jalur cepat tanpa efek**: satu panggilan `vello.render_to_texture`
    langsung ke `canvas_view` (`base_color = bg`), `EfekResources` *lazy-init*
    (nol VRAM tambahan).
12. **Kontrak determinisme**: CPU (`scene-core`, `motion-text`, `build_frame`)
    deterministik bit-per-bit; GPU Vello bit-identik pada scene standar
    (`hello`/`demo`/`teks`/`uji-shadow`), toleransi `≤ 1 LSB` pada scene
    compute paralel berat akibat penjadwalan atomic GPU Vello.

## 5. Lingkungan sandbox (PENTING — hilang saat sandbox didaur ulang)

- **cargo tidak ada di PATH default**: `export PATH="$HOME/.cargo/bin:$PATH"`
  (rustc 1.100.1). ffmpeg tersedia di `/usr/bin/ffmpeg`.
- **Tidak ada GPU fisik, tidak ada root, tidak ada ICD Vulkan bawaan.**
  Renderer jalan lewat **lavapipe (Mesa software Vulkan) yang diekstrak
  lokal** — tapi `/tmp` HILANG antar sesi. Reproduksi (±1 menit):

  ```bash
  mkdir -p /tmp/vkdrv && cd /tmp/vkdrv
  apt-get download mesa-vulkan-drivers libdrm2          # tanpa root
  for f in *.deb; do dpkg-deb -x "$f" rootfs/; done
  printf '{\n  "ICD": {\n    "api_version": "1.4.305",\n    "library_path": "/tmp/vkdrv/rootfs/usr/lib/x86_64-linux-gnu/libvulkan_lvp.so"\n  },\n  "file_format_version": "1.0.0"\n}\n' > /tmp/vkdrv/icd/lvp_local.json 2>/dev/null || (mkdir -p /tmp/vkdrv/icd && printf '{\n  "ICD": {\n    "api_version": "1.4.305",\n    "library_path": "/tmp/vkdrv/rootfs/usr/lib/x86_64-linux-gnu/libvulkan_lvp.so"\n  },\n  "file_format_version": "1.0.0"\n}\n' > /tmp/vkdrv/icd/lvp_local.json)
  export VK_ICD_FILENAMES=/tmp/vkdrv/icd/lvp_local.json \
         VK_DRIVER_FILES=/tmp/vkdrv/icd/lvp_local.json \
         LD_LIBRARY_PATH=/tmp/vkdrv/rootfs/usr/lib/x86_64-linux-gnu
  ```

- **`target/` (±2,4 GB) adalah cache build lokal** — boleh dihapus, tidak
  pernah masuk zip (`zip -x "*/target/*"`).
- Font sistem contoh: `/usr/share/fonts/truetype/dejavu/` (asal salinan repo:
  `examples/assets/` + `LISENSI-DejaVu.txt`).

## 6. Cara verifikasi cepat (urutan wajib setelah ubah kode)

```bash
export PATH="$HOME/.cargo/bin:$PATH"   # + env Vulkan dari bagian 5
cd /home/z/my-project/download/motion-native-skeleton
cargo check --workspace --all-targets   # wajib 0 galat 0 peringatan
cargo test --workspace                  # wajib 75/75 (scene-core 22, scene-json 16,
                                        #   motion-text 11, motion-render 15 [8 CPU + 7 GPU],
                                        #   motion-encode 5, motion-cli 6)
cargo run -q --bin motion -- validate examples/efek.json   # font ikut diverifikasi, tanpa GPU
cargo run -q --bin motion -- schema > /dev/null            # verifikasi JSON Schema resmi
cargo run -q --bin motion -- frame examples/efek.json 2.0 /tmp/f.png
cargo run -q --bin motion -- render  examples/efek.json /home/z/my-project/download/efek-demo.mp4
```

Verifikasi piksel efek: `python3 -I /home/z/my-project/scripts/verifikasi_efek.py
<frame_efek.png> <frame_uji_shadow.png>` — frame uji shadow dari
`cargo run -q --bin motion -- frame examples/uji-shadow.json 0.25 /tmp/uji.png`.
Script verifikasi lama (teks): `scripts/verifikasi_teks.py`.
Determinisme: render frame sama dua kali lalu `cmp` — wajib identik
byte-per-byte (jalur efek DAN jalur cepat). Regresi scene lama: bandingkan
MD5 frame hello/demo/teks sebelum-sesudah perubahan renderer.

## 7. Jebakan API yang sudah ditemukan (hemat waktu berikutnya)

- **Parley 0.13**: `StyleProperty::FontFamily(FontFamily::named(&family))`
  (bukan `FontStack`); `LineMetrics` memakai `block_min_coord`/`block_max_coord`
  dan `advance - hanging_advance` untuk lebar baris bersih; `NormalizedCoord`
  punya `.to_bits() -> i16` untuk diteruskan ke `vello::DrawGlyphs::normalized_coords`.
- **Fontique 0.13**: pakai `CollectionOptions { shared: false, system_fonts: false }`
  agar bebas kebocoran font OS, dan `FontInfoOverride` dengan `family_name`
  sintetis unik + `FontWidth::NORMAL`/`FontStyle::Normal`/`FontWeight::NORMAL`
  agar file Bold/Italic tidak tertukar dengan Regular yang berbagi nama family.
- **Vello 0.12**: `render_to_texture` menulis **straight (unpremultiplied) alpha**
  ke `Rgba8Unorm` yang WAJIB punya `TextureUsages::STORAGE_BINDING` — selalu
  premultiply sebelum blur/komposisi premultiplied (`dir_k.w = 1` pada pass H).
  Pakai `AaSupport::area_only()` agar inisialisasi shader lebih cepat.
- **wgpu 30**: `Instance::default()` (atau `Instance::new(desc)` by value);
  `DeviceDescriptor { ..Default::default() }`; `PipelineLayoutDescriptor`
  memakai `bind_group_layouts: &[Some(&bgl)]` & `immediate_size: 0`;
  `RenderPassColorAttachment` punya `depth_slice: None`; `RenderPassDescriptor`
  & `RenderPipelineDescriptor` punya `multiview_mask: None`;
  `SurfaceConfiguration` punya `color_space: SurfaceColorSpace::Auto`;
  `queue.present(frame)` menggantikan `frame.present()`; `surface.get_current_texture()`
  mengembalikan `CurrentSurfaceTexture`; `slice.get_mapped_range()` mengembalikan
  `Result`; `device.poll(PollType::wait_indefinitely())`.
- **png 0.18**: `Decoder::new` mensyaratkan `BufRead + Seek` (`BufReader::new(file)`),
  dan `reader.output_buffer_size()` mengembalikan `Option<usize>`.
- **Rust raw-string**: JSON berisi `"#223344"` memutus `r#"..."#` —
  pakai `r##"..."##` di test.
- **serde easing yang sah**: `linear`, `step`, `ease_in`, `ease_out`,
  `ease_in_out`, `spring` (atau `{"spring": {...}}`),
  `{"cubic_bezier": {...}}` — `ease_out_cubic` TIDAK sah.
- **wgpu dynamic offset**: bind group harus mengikat **slice seukuran
  slot** (`BufferBinding { size: Some(304 / 80) }`), bukan buffer penuh;
  stride kelipatan 256 byte (`BLUR_SLOT_STRIDE = 512`, `COMPOSE_SLOT_STRIDE = 256`).

## 8. Batas saat ini (jujur — belum ditangani)

Dari fase 2: RTL/bidi eksplisit, font variabel, COLR/emoji berwarna,
letter-spacing, subpixel positioning, wrap berbasis lebar tinta glyph.
Dari fase 3-A: parameter efek belum ber-track (statis; animasi via track
lapisan), partikel tanpa turbulensi/kolisi, blur isotropik satu radius,
tanpa motion blur, maksimal 32 lapisan ber-efek per frame (divalidasi dini di
`scene-json`). Preview jendela kini sudah mendukung `effects`, HiDPI/Retina,
dan resize dengan letterboxing. Semua item lanjutan masuk kandidat di `TODO.md`.

## 9. Artefak di `download/` (induk repo ini)

`efek-demo.mp4` + `efek-frame-t{0.5,2.0,3.8}.png` (bukti fase 3-A),
`teks-demo.mp4` + `teks-frame-t{0.5,2.0,3.5}.png` (bukti fase 2),
`hello-demo.mp4` + `demo-kompleks.mp4` (fase 1), `motion-native-skeleton.zip`
(repo ini, tanpa `target/`), `CATATAN-FASE-2-TEKS.md`,
`CATATAN-FASE-3A-EFEK.md`, `README.md` repo,
`sketsa-arsitektur-agentic-motion.pdf` + diagram PNG (fase 0),
`motion-native-skeleton/` (repo ini).
