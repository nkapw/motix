# Motix

Native, browserless GPU motion graphics renderer for *agentic video generation* —
a fast native alternative to Remotion built on **Rust + Vello 0.12 + Parley 0.13 + Swash 0.2 + wgpu 30**
(single codebase targeting Vulkan, Metal, DX12, and OpenGL).

**Status: v1 core pipeline complete**
- **2D Vector Renderer**: **Vello 0.12 + wgpu 30** + **Parley 0.13 + Swash 0.2** (pure Rust, zero `unsafe`)
- **Scene Graph**: hierarchical `group`, `[start, end)` visibility windows, `image` (PNG), `rect`, `circle`, `text`, `particle`
- **Advanced Text**: `direction` (`auto` / `ltr` / `rtl`), `letter_spacing`, `line_height`, `font_weight` (variable axis), `fallback_fonts`
- **Animated Effects**: `blur`, `glow`, and `drop_shadow` with keyframe-animatable `radius`, `intensity`, and `offset` tracks
- **Audio**: frame-exact 48 kHz stereo multi-track mixing (pure-Rust WAV + `ffmpeg` fallback) and AAC muxing into MP4
- **Video Encoding**: `--encoder auto|hw|sw` (`h264_videotoolbox` / `h264_nvenc` / `h264_vaapi` with automatic `libx264` fallback)
- **Agent Contract**: `motix validate`, `motix schema` (JSON Schema draft 2020-12), and **`motix mcp`** (stdio JSON-RPC 2.0 MCP server)

## Workspace Structure

```text
crates/
├── scene-core     # Scene graph (+ JsonSchema, Group, Image, AudioTrack, tracked effects) + timeline + easing
├── scene-json     # Official JSON Schema (`schemars`) + `serde_path_to_error` diagnostics + recursive validation
├── motix-text     # 100% pure-Rust `#![forbid(unsafe_code)]` text engine: Parley (BiDi/wrap/weight/fallback) + Swash
├── motix-render   # Vello 0.12 + wgpu 30 vector renderer + custom compute effect shaders (`effects.wgsl`)
├── motix-encode   # Async `ffmpeg` pipeline (HW/SW H.264 + WAV/ffmpeg audio mixer + AAC mux + stderr + Drop)
└── motix-cli      # CLI binary `motix`: render | frame (PNG) | validate | preview | schema | mcp
```

## Build & Quick Start

```bash
cargo build --release        # CLI binary: target/release/motix
cargo test --workspace       # Full unit & GPU test suite across all 6 crates
```

Quick examples:

```bash
cargo run -- validate  examples/hello.json
cargo run -- render    examples/hello.json hello.mp4 --encoder auto
cargo run -- frame     examples/hello.json 1.0 frame.png
cargo run -- preview   examples/hello.json      # Space: pause | R: restart | Esc: quit
cargo run -- schema                             # Print JSON Schema (draft 2020-12)
cargo run -- mcp                                # Run MCP server over stdio (JSON-RPC 2.0)

# Complex multi-track scene exercising all easing curves and clamping:
cargo run -- render    examples/demo.json demo.mp4

# Text scene with bundled DejaVu Sans fonts, alignment, and max_width wrapping:
cargo run -- validate  examples/teks.json
cargo run -- render    examples/teks.json teks.mp4

# Effects & particles scene (blur, glow, drop_shadow, deterministic particles):
cargo run -- validate  examples/efek.json
cargo run -- render    examples/efek.json efek.mp4
```

Prerequisites: Rust 1.85+ (stable), `ffmpeg` on `PATH` for `render`, and a GPU driver (Vulkan/Metal/DX12/GL) for `render` and `preview`.

**Headless servers without a physical GPU**: use Mesa's software Vulkan driver (`lavapipe`) by installing `mesa-vulkan-drivers` and setting:
```bash
export VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/lvp_icd.json
```

## Scene JSON Schema

```jsonc
{
  "width": 1280, "height": 720, "fps": 30, "duration": 3.0,
  "background": "#10141f",
  "layers": [
    {
      "id": "logo",                 // unique; referenced in diagnostics
      "shape": { "type": "rect", "width": 260, "height": 90,
                 "radius": 16, "fill": "#2d7ab3" },
      "position": [
        { "t": 0.0, "v": [-200, 360] },
        { "t": 1.2, "v": [640, 360], "easing": "spring" }
      ],
      "opacity": [ { "t": 0.0, "v": 0 }, { "t": 0.6, "v": 1 } ],
      "rotation": 0,                // constant or keyframe array
      "scale": 1
    },
    {
      "id": "title",
      "shape": {
        "type": "text",
        "content": "Hello Motix!",             // '\n' starts a new line
        "font": "assets/DejaVuSans-Bold.ttf",  // relative to the scene file
        "size": 96,                            // em size in pixels
        "fill": "#f5f7fa",                     // default: #ffffff
        "align": "center",                     // left (default) | center | right
        "max_width": 900                       // 0 = no wrapping (default)
      },
      "position": [ { "t": 0, "v": [640, 344] } ], // first-line baseline anchor
      "opacity": [ { "t": 0, "v": 0 }, { "t": 0.7, "v": 1 } ]
    }
  ]
}
```

- `shape.type`: `rect`, `circle`, `text`, `particle`, `image`, or `group`.
- `effects` (per layer, up to 3 — one per type): `blur`, `glow`, `drop_shadow`.
  Numeric parameters (`radius`, `intensity`, `offset`) accept either constants or keyframe tracks.
- **Text anchor**: `position` is the **first line's baseline**; `align` positions lines horizontally relative to anchor `x`.
- **Fonts**: `.ttf`/`.otf` (face index 0); relative paths resolve against the scene JSON file's directory. `motix validate` verifies font readability and parsing before touching the GPU. Bundled DejaVu Sans fonts live in `examples/assets/`.
- `easing`: `linear`, `step`, `ease_in`, `ease_out`, `ease_in_out`, `spring` (or `{"spring": {"stiffness": 100, "damping": 12}}`), or `{"cubic_bezier": {"x1": .., "y1": .., "x2": .., "y2": ..}}`.
- Every animatable property (`position`, `rotation`, `scale`, `opacity`) accepts either a constant or a list of `{ "t": seconds, "v": value, "easing": ... }` keyframes.

## Text Architecture (`Parley` + `Swash` + `Vello`)

100% pure Rust, `#![forbid(unsafe_code)]`, zero C libraries:

```text
content ──Parley (HarfRust + ICU4X)──> BiDi/RTL + Unicode UAX #14 line break + shaping
        ──Fontique (isolated)────────> explicit per-file registration (no OS font leakage)
        ──TextLayout (origin = line 0 baseline)──> TextRun (FontData + PositionedGlyph)
        ──Vello::Scene::draw_glyphs──> crisp GPU vector rasterization at any scale/rotation
        (Swash provides font validation, metrics, and CPU glyph rasterization)
```

## Effects & Particles

### Per-Layer Effects (`effects`)

```jsonc
"effects": [
  { "type": "blur",        "radius": 20 },                                          // 0 <= radius <= 40 px
  { "type": "glow",        "radius": 16, "intensity": 1.1, "color": "#ffd166" },    // intensity 0..=5
  { "type": "drop_shadow", "radius": 10, "offset": [10, 16], "color": "#000000d0" }
]
```

- Separable Gaussian blur (`sigma = radius / 2`, up to 64 taps per side), with normalized weights precomputed once on the CPU and out-of-region samples treated as transparent `(0, 0, 0, 0)`.
- `drop_shadow` composites underneath the base raster (base over shadow).
- `glow` adds bloom using the blurred silhouette alpha (`g.a`) so glow color renders accurately over any layer fill color.
- Layers without active effects take the fast single-pass Vello path; `EffectResources` is lazily allocated on first use.
- Up to 32 effect layers per scene/frame (validated upfront by `motix validate`).

### Particles (`"type": "particle"`)

All fields have defaults (`{"type": "particle"}` is valid):

```jsonc
{
  "type": "particle",
  "rate": 70, "life": 3.5,
  "speed_min": 30, "speed_max": 110,
  "angle": -90, "spread": 55,
  "size_start": 4.5, "size_end": 1.5,
  "gravity": [0, -30],
  "color_start": "#ffd166", "color_end": "#ff5d5d",
  "softness": 0.6,
  "seed": 11
}
```

- **Closed-form deterministic**: particle `i` is emitted at `birth_t = i / rate`, using closed-form kinematics (`p0 + v*age + 0.5*g*age^2`) and a stateless SplitMix64 integer hash of `(seed, i)`.
- Emitter `position` is evaluated at each particle's `birth_t`, producing natural trails for moving emitters.
- `rate * life + 1` is capped at 20,000 live particles.

## Agent-Friendly Diagnostics & JSON Schema

`scene-json` uses `serde_path_to_error` directly on the JSON source so errors report `line:column`, the full JSON path, and an actionable fix hint:

```text
ERROR: line 2 column 15: path `width`: invalid type: string ... Match the expected JSON value type ...
ERROR: layer 'logo': invalid fill: color 'red' must start with '#', e.g. '#0b1220'
ERROR: layer 'title': font 'assets/x.ttf': cannot read font ...
```

Use `motix validate` as a fast, GPU-free self-check before rendering, `motix schema` to retrieve the official JSON Schema, or `motix mcp` to connect AI agents directly over stdio JSON-RPC 2.0.

## Architecture & Determinism Notes

- Graphics stack aligned with **Linebender**: `vello 0.12`, `parley 0.13`, `swash 0.2`, `peniko 0.6`, `wgpu 30.0`, `png 0.18`. All `wgpu` pipelines live in `motix-render` (`SceneRenderer`), shared between `OffscreenRenderer` and `motix-cli/src/preview.rs`.
- **Determinism contract**: CPU simulation (`scene-core`, `motix-text`, `build_frame`) is bit-deterministic across platforms; Vello GPU output is bit-identical on standard scenes and within `<= 1 LSB` (`1/255`) on heavy parallel compute scenes.
