# motion-native-skeleton

Kerangka renderer motion native (tanpa browser) untuk *agentic motion* —
alternatif Remotion yang berjalan langsung di atas GPU melalui **Rust + Vello 0.12 + Parley 0.13 + Swash 0.2 + wgpu 30**
(satu codebase → backend Vulkan / Metal / DX12 / OpenGL).

**Status: Seluruh jalur utama v1 selesai** —
- Renderer 2D vektor **Vello 0.12 + wgpu 30** + **Parley 0.13 + Swash 0.2** (pure Rust, nol `unsafe`)
- **Scene Graph**: `group` hierarkis, jendela waktu `start`/`end`, `image` (PNG), `rect`, `circle`, `text`, `particle`
- **Teks lanjutan**: `direction` (`auto`/`ltr`/`rtl`), `letter_spacing`, `line_height`, `font_weight` (variable axis), `fallback_fonts`
- **Efek ber-track**: `blur` / `glow` / `drop_shadow` dengan parameter `radius`/`intensity`/`offset` yang bisa dianimasikan lewat keyframe
- **Audio**: multi-track mixing 48 kHz stereo (WAV pure Rust + fallback `ffmpeg`) & mux AAC ke MP4
- **Encoder**: `--encoder auto|hw|sw` (`h264_videotoolbox` / `h264_nvenc` / `h264_vaapi` + fallback `libx264`)
- **Kontrak Agen**: `motion validate`, `motion schema` (JSON Schema draft 2020-12), dan **`motion mcp`** (server MCP stdio JSON-RPC 2.0)

## Struktur workspace

```
crates/
├── scene-core      # Graf scene (+ JsonSchema, Group, Image, AudioTrack, efek ber-track) + timeline + easing
├── scene-json      # Skema JSON resmi (`schemars`) + `serde_path_to_error` ramah agen + validasi rekursif
├── motion-text     # Teks 100% pure Rust & `#![forbid(unsafe_code)]`: Parley (BiDi/wrap/weight/fallback) + Swash
├── motion-render   # Renderer 2D vektor Vello 0.12 + wgpu 30 + compute shader efek (`effects.wgsl`)
├── motion-encode   # Pipa ffmpeg asinkron (HW/SW encoder + audio mixer WAV/ffmpeg + AAC mux + stderr + Drop)
└── motion-cli      # CLI: render | frame (PNG) | validate | preview | schema | mcp
```

## Build

```bash
cargo build --release        # CLI: target/release/motion
cargo test                   # 75 uji unit: easing, track, JSON/schema, teks Parley/Swash, partikel, Vello CPU & GPU, audio/encode, MCP/preview/PNG
```

Contoh cepat:

```bash
cargo run -- validate  examples/hello.json
cargo run -- render    examples/hello.json hello.mp4 --encoder auto
cargo run -- frame     examples/hello.json 1.0 frame.png
cargo run -- preview   examples/hello.json      # Space: jeda | R: ulang | Esc: keluar
cargo run -- schema                             # cetak JSON Schema resmi (draft 2020-12)
cargo run -- mcp                                # jalankan server MCP over stdio (JSON-RPC 2.0)

# Scene kompleks: melatih semua track (position/rotation/scale/opacity),
# semua easing (linear, step, ease_in/out/in_out, spring preset + berparameter,
# cubic_bezier preset + berparameter), konstanta, z-order, dan clamping.
cargo run -- render    examples/demo.json demo.mp4

# Fase 2 — teks: kartu judul dengan font DejaVu (ikut repo, berlisensi bebas),
# align center, pembungkusan max_width, spring pada garis bawah.
cargo run -- validate  examples/teks.json
cargo run -- render    examples/teks.json teks.mp4

# Fase 3-A — efek: glow + drop shadow pada judul, blur pada bola/subteks,
# partikel percikan deterministik; 120 frame.
cargo run -- validate  examples/efek.json
cargo run -- render    examples/efek.json efek.mp4
```

Prasyarat: Rust 1.85+ (stable), ffmpeg di PATH untuk perintah `render`,
driver GPU (Vulkan/Metal/DX12/GL) untuk `render` dan `preview`.

**Server tanpa GPU?** Tetap bisa render headless lewat Vulkan software
(lavapipe/Mesa): pasang `mesa-vulkan-drivers`, lalu arahkan loader dengan
`export VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/lvp_icd.json`.
Teruji di sini: 90 frame 1280x720 dalam <1 detik, scene kompleks 120 frame
dalam <1,5 detik, scene teks 120 frame dalam 1,6 detik — deterministik
byte-per-byte antar render (cmp identik).

## Skema Scene JSON (v0)

```jsonc
{
  "width": 1280, "height": 720, "fps": 30, "duration": 3.0,
  "background": "#10141f",
  "layers": [
    {
      "id": "logo",                 // unik; dipakai pesan galat
      "shape": { "type": "rect", "width": 260, "height": 90,
                 "radius": 16, "fill": "#2d7ab3" },
      "position": [
        { "t": 0.0, "v": [-200, 360] },
        { "t": 1.2, "v": [640, 360], "easing": "spring" }   // easing menuju keyframe ini
      ],
      "opacity": [ { "t": 0.0, "v": 0 }, { "t": 0.6, "v": 1 } ],
      "rotation": 0,                // konstanta atau daftar keyframe
      "scale": 1
    },
    {
      "id": "judul",
      "shape": {
        "type": "text",
        "content": "Halo Dunia!",           // '\n' memulai baris baru
        "font": "assets/DejaVuSans-Bold.ttf", // relatif terhadap file scene
        "size": 96,                          // em size dalam piksel
        "fill": "#f5f7fa",                   // default putih
        "align": "center",                   // left (default) | center | right
        "max_width": 900                     // 0 = tanpa pembungkusan (default)
      },
      "position": [ { "t": 0, "v": [640, 344] } ],  // baseline baris pertama
      "opacity": [ { "t": 0, "v": 0 }, { "t": 0.7, "v": 1 } ]
    }
  ]
}
```

- `shape.type`: `rect` (`width`, `height`, `radius`, `fill`), `circle`
  (`radius`, `fill`), `text` (`content`, `font`, `size`, `fill`,
  `align`, `max_width`), atau `particle` (semua berparameter bawaan —
  lihat bagian fase 3-A).
- `effects` (per lapisan, maksimal 3 — satu per jenis): daftar efek
  pasca-proses; lihat bagian fase 3-A.
- **Jangkar teks**: `position` = titik **baseline baris pertama**; `align`
  menentukan sisi mana blok diletakkan relatif x jangkar. `rotation`,
  `scale`, `opacity` lapisan berlaku pada seluruh blok teks.
- **Pembungkusan**: dengan `max_width > 0`, baris dipecah greedy di glyph
  spasi terakhir sebelum luap; glyph tunggal yang lebih lebar dari
  `max_width` tetap digambar utuh.
- **Font**: TTF/OTF, indeks 0; path relatif diresolusi terhadap direktori
  file scene. `motion validate` memverifikasi font bisa diparse sebelum GPU.
  Font DejaVu Sans (regular + bold) ikut di `examples/assets/` berlisensi
  bebas (lihat `examples/assets/LISENSI-DejaVu.txt`).
- `easing`: `linear`, `step`, `ease_in`, `ease_out`, `ease_in_out`,
  `spring` (opsional `{"spring": {"stiffness": 100, "damping": 12}}`),
  atau `{"cubic_bezier": {"x1": .., "y1": .., "x2": .., "y2": ..}}`.
- Setiap properti (`position`, `rotation`, `scale`, `opacity`) boleh berupa
  angka/array konstanta ATAU daftar keyframe `{ "t": detik, "v": nilai }`.

## Arsitektur teks (`Parley` + `Swash` + `Vello`)

Alur per frame — **100% pure Rust, `#![forbid(unsafe_code)]`, tanpa lib C**:

```
content ──Parley (HarfRust + ICU4X)──> BiDi/RTL + Unicode UAX #14 line break + shaping
        ──Fontique (terisolasi)──────> registrasi font eksplisit per file (nol kebocoran font OS)
        ──TextLayout (origin = baseline baris 0)──> TextRun (FontData + PositionedGlyph)
        ──Vello::Scene::draw_glyphs──> rasterisasi vektor tajam di GPU pada skala/rotasi berapa pun
        (Swash tersedia untuk validasi/introspeksi font & rasterisasi CPU)
```

- **Bebas blur saat zoom**: karena Vello merender outline vektor glyph langsung
  di GPU (bukan bitmap glyph atlas beresolusi tetap), teks yang di-scale besar
  tetap tajam sempurna.
- **Siap fitur teks lanjutan**: Parley sudah menyediakan fondasi bawaan untuk
  BiDi/RTL, Unicode line breaking, variable font axes, letter/line spacing, dan
  rich text.
- **Determinisme**: koleksi font Fontique diisolasi (`system_fonts: false`,
  `shared: false`) sehingga hasil layout CPU 100% deterministik bit-per-bit
  lintas OS.

## Fase 3-A: efek & partikel (arsitektur singkat)

### Efek per lapisan (`effects`)

Tiga jenis efek, parameter statis (animasikan lewat `opacity`/`scale` lapisan):

```jsonc
"effects": [
  { "type": "blur",        "radius": 20 },                                // 0 < radius <= 40 px
  { "type": "glow",        "radius": 16, "intensity": 1.1, "color": "#ffd166" }, // intensity 0-5
  { "type": "drop_shadow", "radius": 10, "offset": [10, 16], "color": "#000000d0" }
]
```

Semantik komposisi per lapisan ber-efek (semua blur Gaussian separable,
`sigma = radius/2`, kernel ≤ 64 tap, sampel di luar batas lapisan dianggap
transparan agar objek tepi tidak ter-smear):

```
raster lapisan ──render pass terpisah (buffer transparan)──> R
R ──blur H+V──> mask glow ──┐
R ──blur H+V──> blur utama ─┼── compute compose: bayangan DI BAWAH raster,
R ──blur H+V──> mask shadow ┘   glow aditif DI ATAS, blur utama sebagai dasar
hasil ──render pass komposit (blend premultiplied)──> kanvas
```

- Bayangan = siluet blur dari raster asli, digeser `offset` (sampel luar
  batas = transparan), diwarnai — **base over shadow**: interior raster tidak
  pernah digelapkan.
- Glow = siluet alpha blur raster asli (`g.a`) × warna × intensitas (alpha hex
  mengskalakan intensitas), ditambahkan aditif (bloom); bekerja akurat untuk
  semua warna lapisan (termasuk lapisan gelap atau berbeda warna dari glow)
  tanpa menambah cakupan alpha.
- Blur utama menggantikan raster dasar pada compose; tanpa `blur`, dasar =
  raster tajam.
- Lapisan tanpa efek memakai jalur cepat lama (satu pass, satu draw call) —
  sumber daya GPU efek bersifat *lazy-init* (nol VRAM tambahan bila scene
  tanpa efek).
- Optimasi compute: bobot Gaussian diprekomputasi & dinormalisasi sekali di
  CPU (nol panggilan `exp()` di GPU), dispatch compute + scissor komposit
  dibatasi pada region bounding-box lapisan, dan lapisan `opacity == 0` atau
  `scale == 0` dilewati otomatis.
- Urutan item render mengikuti z-order; tiap lapisan ber-efek memecah pass
  (layer pass → compute → komposit). Maksimal 32 lapisan ber-efek per frame
  (divalidasi dini di `motion validate`).

### Partikel (`"type": "particle"`)

Semua field berbawaan — `{"type": "particle"}` sah tanpa parameter:

```jsonc
{
  "type": "particle",
  "rate": 70, "life": 3.5,          // partikel/detik, umur (detik)
  "speed_min": 30, "speed_max": 110, // laju awal px/s
  "angle": -90, "spread": 55,        // arah dasar (derajat layar), sebaran ±spread
  "size_start": 4.5, "size_end": 1.5,
  "gravity": [0, -30],               // percepatan px/s²
  "color_start": "#ffd166", "color_end": "#ff5d5d",
  "softness": 0.6,                   // 0 = lingkaran tegas (0-1)
  "seed": 11                         // benih pola
}
```

- **Deterministik closed-form**: partikel ke-i lahir di `i/rate`; posisi =
  kinematika tertutup (`p0 + v·age + ½g·age²`), ukuran/warna interpolasi
  linear sepanjang umur, alpha melengkung `4u(1-u)` (fade in-out). Tanpa
  state antar frame → `render(scene, t)` tetap fungsi murni, identik
  byte-per-byte di mesin mana pun (hash integer SplitMix dari `(seed, i)`).
- Digambar oleh Vello sebagai lingkaran vektor (`kurbo::Circle`) dengan
  gradien radial lembut (`peniko::Gradient::new_radial`) bila `softness > 0`.
- `rate × life + 1` dibatasi 20.000 partikel hidup (divalidasi).
- `position` lapisan = titik emisi (dievaluasi pada waktu lahir tiap partikel
  `birth_t = i/rate` sehingga emitter yang bergerak meninggalkan jejak/trail
  alami); `scale` lapisan menskalakan ukuran partikel; `opacity` lapisan
  mengalikan alpha. Rotasi lapisan tidak memutar arah partikel (arah
  ditentukan `angle`/`spread`).

### Verifikasi efek

`examples/uji-shadow.json` (latar terang) + script `verifikasi_efek.py`
(di luar repo) mengukur kuantitatif: halo glow, jumlah piksel partikel,
lebar transisi tepi blur, kehadiran band bayangan. Determinisme: render
frame yang sama dua kali → `cmp` identik.

## Pesan galat ramah agen & JSON Schema

`scene-json` memakai `serde_path_to_error` langsung pada string JSON sehingga
galat menyertakan lokasi `baris:kolom` asli + path JSON + saran perbaikan,
contoh:

```
GALAT: baris 2 kolom 15: path `width`: invalid type: string ... Sesuaikan tipe nilai ...
GALAT: lapisan 'logo': fill tidak sah: warna 'merah' harus diawali '#', contoh '#0b1220'
GALAT: lapisan 'judul': font 'assets/x.ttf': tidak bisa membaca font ... Gunakan file .ttf/.otf
```

Perintah `motion validate` bisa dipakai agen sebagai self-check murah (tanpa
GPU) sebelum merender — termasuk verifikasi font teks dan batas aman sumber
daya. Perintah `motion schema` mencetak JSON Schema resmi (draft 2020-12) yang
dihasilkan otomatis dari struct `scene-core` lewat `schemars`.

## Catatan versi & peta jalan

- Ekosistem grafis selaras dengan **Linebender**: `vello 0.12`, `parley 0.13`,
  `swash 0.2`, `peniko 0.6`, `wgpu 30.0`, `png 0.18`. Seluruh pipeline wgpu
  terpusat di `motion-render` (`SceneRenderer`), sehingga
  `motion-cli/src/preview.rs` hanya mengelola `winit` + `Surface` (100% safe
  Rust via `Arc<Window>`) dan mendukung penuh `effects`, HiDPI/Retina, serta
  resize jendela dengan letterboxing rasio aspek.
- **Kontrak determinisme**: simulasi CPU (`scene-core`, `motion-text`,
  `build_frame`) deterministik bit-per-bit; render GPU Vello identik
  bit-per-bit pada scene standar (`hello`/`demo`/`teks`/`uji-shadow`) dan
  bertoleransi `≤ 1 LSB` (`1/255`) pada scene compute paralel kompleks akibat
  penjadwalan atomic GPU.
- Belum ada (urutan peta jalan): MCP server, audio mixing (`symphonia` + mux
  AAC), scene graph (`group` hierarkis, `start`/`end`, `image`, SVG/Lottie via
  `vello_svg`/`velato`), encoder hardware via flag `ffmpeg`, parameter efek
  ber-track, dan ekspos properti teks lanjutan (`letter_spacing`, `line_height`,
  `direction`, `font_weight`).
- Baca `docs` di PDF "Sketsa Arsitektur" untuk alasan desain tiap lapisan.
