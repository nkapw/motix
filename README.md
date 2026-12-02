# Motix

Native, browserless GPU motion graphics renderer for *agentic video generation* —
a fast native alternative to Remotion built on **Rust + Vello 0.12 + Parley 0.13 + Swash 0.2 + wgpu 30**
(single codebase targeting Vulkan, Metal, DX12, and OpenGL; 100% pure Rust, `#![forbid(unsafe_code)]`).

**Status: Phase 0–5 complete (v1 + Phase 4 roadmap + Native Motix Studio GUI)**
- **Vector Primitives & Animation**: `rect`, `circle`, SVG `path` (`d`), `stroke` (`color`/`width`/`line_cap`/`line_join`/`dash`/`dash_offset`), animated `trim_start`/`trim_end`, linear & radial gradients, `ColorTrack`, custom `anchor`/`pivot`, non-uniform `scale: [sx, sy]`, `Group` `clip`/`mask`, and per-layer `blend_mode` (`normal`/`multiply`/`screen`/`overlay`/`add`)
- **Kinetic Typography (`Parley 0.13` + `Swash 0.2`)**: inline rich `spans`, zero-jitter typewriter `reveal` (`char`/`word`), auto-sized `background` pill boxes, `direction` (`auto`/`ltr`/`rtl`), `letter_spacing`, `line_height`, `font_weight`, and `fallback_fonts`
- **Media & Assets**: `image` (PNG/JPEG/WebP), vector `svg` (`usvg` -> Vello), pure-Rust `lottie` JSON -> Vello, `video` clips (`ffmpeg`/`ffprobe`), plus transparent alpha export (WebM VP9 & ProRes 4444 `.mov`) and `--start`/`--end` partial rendering
- **Effects, Particles, Camera & Audio-Reactive**: keyframe-animatable `blur`, dual-color `glow` (`color` + `color_outer`), `drop_shadow`, directional `motion_blur`; closed-form deterministic `particle` emitters with `turbulence`/`turbulence_freq`; scene-level 2D `camera` (`position`/`zoom`/`rotation`) + `layer.fixed` HUD pin + `transition_in`/`transition_out` presets (`fade`, `slide_*`, `zoom_*`, `wipe_*`); 48 kHz multi-track audio mixing + deterministic RMS/peak & radix-2 FFT `audio_reactive` layer bindings
- **Agentic Tooling, Live Preview & Motix Studio**: `motix validate`, `motix inspect` (pure-CPU bounds/overlap diagnostics), `motix storyboard` (labeled PNG contact sheet), `motix schema` (JSON Schema draft 2020-12), **`motix mcp`** (stdio JSON-RPC 2.0 MCP server), auto-layout `Group` (`row`/`column`/`gap`/`padding`/`align`), `motix preview` (hot-reload + frame-stepping + HUD), and **`motix studio`** (native flat-minimal Dark/Light Inspect & Agentic Review GUI built on `egui 0.37` + `wgpu 30`)

## Workspace Structure

```text
crates/
├── scene-core     # Scene graph (+ JsonSchema, Camera2D, Transitions, AudioReactive) + timeline + easing + particles
├── scene-json     # Official JSON Schema (`schemars`) + `serde_path_to_error` diagnostics + recursive validation
├── motix-text     # 100% pure-Rust `#![forbid(unsafe_code)]` text engine: Parley (BiDi/wrap/spans/reveal) + Swash
├── motix-render   # Vello 0.12 + wgpu 30 renderer, compute effects (`effects.wgsl`), SVG/Lottie/Video, Audio FFT, HUD
├── motix-encode   # Async `ffmpeg` pipeline (HW/SW H.264, transparent WebM/ProRes, WAV/ffmpeg audio mixer + AAC mux)
├── motix-studio   # Native Zed-minimal Inspect & Agentic Review GUI (egui 0.37 + egui-wgpu 0.37, `#![forbid(unsafe_code)]`)
└── motix-cli      # CLI binary `motix`: render | frame | storyboard | inspect | validate | preview | studio | schema | mcp
```

## Build & Quick Start

```bash
cargo build --release        # CLI binary: target/release/motix
cargo test --workspace       # Full unit & GPU test suite across all 6 crates
```

Quick examples:

```bash
# Validate, inspect layout/bounds (no GPU), or print JSON Schema:
cargo run -- validate   examples/phase-4e.json
cargo run -- inspect    examples/layout-4c.json 1.0
cargo run -- schema

# Render single PNG frame or multi-timestamp contact sheet for LLM visual checks:
cargo run -- frame      examples/phase-4e.json 1.5 frame.png
cargo run -- storyboard examples/phase-4e.json sheet.png --frames 6 --cols 3

# Render MP4 (HW with SW fallback), partial range, or transparent WebM/ProRes:
cargo run -- render     examples/hello.json hello.mp4 --encoder auto
cargo run -- render     examples/phase-4e.json clip.mp4 --start 0.5 --end 2.5
cargo run -- render     examples/media-4d.json overlay.webm --transparent

# Interactive realtime preview with hot-reload, frame-stepping, and HUD overlay:
# Controls: Space (play/pause) | ←/→ (±1f, Shift ±10f) | Home/End | H (HUD) | R (restart) | Esc
cargo run -- preview    examples/phase-4e.json

# Launch Motix Studio (Inspect, Timeline Scrubber, Storyboard QA, Agent Pins, Export Modal, Dark/Light):
cargo run -- studio     examples/phase-4e.json

# Run MCP server over stdio (tools: schema, validate, inspect, frame, storyboard, render):
cargo run -- mcp
```

Included example scenes in `examples/`:
- `hello.json`, `demo.json`, `teks.json`, `efek.json`, `uji-shadow.json` — core shapes, easing, typography, effects, particles
- `vector-4a.json` — SVG `path`, `stroke`/`dash`/`trim`, gradients, custom `anchor`, non-uniform scale, `clip`/`mask`, `blend_mode`
- `typography-4b.json` — inline rich `spans`, `reveal` (`char`/`word`), auto-sized `background` pill
- `layout-4c.json` — `row`/`column` auto-layout container (`gap`, `padding`, `align`)
- `media-4d.json` — `svg`, `lottie`, and transparent canvas composition
- `phase-4e.json` — 2D `camera`, `fixed` HUD layer, `transition_in`/`transition_out`, dual-color `glow`, `motion_blur`, turbulent particles

Prerequisites: Rust 1.85+ (stable), `ffmpeg`/`ffprobe` on `PATH` for `render` and `video` layers, and a GPU driver (Vulkan/Metal/DX12/GL) for rendering and preview.

**Headless servers without a physical GPU**: use Mesa's software Vulkan driver (`lavapipe`) by installing `mesa-vulkan-drivers` and setting:
```bash
export VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/lvp_icd.json
```

## Scene JSON Highlights

```jsonc
{
  "width": 1280, "height": 720, "fps": 30, "duration": 4.0,
  "background": "#0b1020",            // or "transparent" for WebM/ProRes alpha export
  "camera": {
    "position": [ { "t": 0.0, "v": [-40, 0] }, { "t": 2.0, "v": [0, 0], "easing": "ease_in_out" } ],
    "zoom": [ { "t": 0.0, "v": 0.95 }, { "t": 2.0, "v": 1.15 } ],
    "rotation": 0
  },
  "audio": [
    { "src": "assets/track.wav", "start": 0.0, "volume": 1.0, "fade_in": 0.2 }
  ],
  "layers": [
    {
      "id": "hero",
      "start": 0.2, "end": 3.8,
      "position": [640, 360],
      "anchor": [0, 0],               // alias: "pivot"
      "scale": [1.0, 1.0],            // scalar `s` or non-uniform `[sx, sy]`
      "blend_mode": "normal",         // normal | multiply | screen | overlay | add
      "fixed": false,                 // true pins layer to screen space (ignores camera)
      "transition_in":  { "kind": "wipe_right", "duration": 0.6, "easing": "ease_out" },
      "transition_out": { "kind": "fade", "duration": 0.4 },
      "audio_reactive": [
        { "target": "scale", "mode": "bass", "gain": 0.35, "smoothing": 0.05 }
      ],
      "effects": [
        { "type": "glow", "radius": 18, "intensity": 1.0, "color": "#00f5d4", "color_outer": "#7b2cbf" },
        { "type": "motion_blur", "angle": 0, "distance": 12 }
      ],
      "shape": {
        "type": "rect", "width": 520, "height": 160, "radius": 20,
        "fill": "#16213e",
        "stroke": { "color": "#00f5d4", "width": 3 }
      }
    }
  ]
}
```

- `shape.type`: `rect`, `circle`, `path`, `text`, `particle`, `image`, `svg`, `lottie`, `video`, or `group`.
- `effects` (per layer, up to 4 — one per type): `blur`, `glow` (with optional `color_outer`), `drop_shadow`, `motion_blur`.
  Numeric and color parameters accept constants or keyframe tracks.
- `transition_in` / `transition_out`: `fade`, `slide_left`, `slide_right`, `slide_up`, `slide_down`, `zoom_in`, `zoom_out`, `wipe_left`, `wipe_right`, `wipe_up`, `wipe_down`.
- `audio_reactive`: drives `scale`, `scale_x`, `scale_y`, `opacity`, `position_x`, `position_y`, or `rotation` from `rms`, `peak`, `bass`, `mid`, `treble`, or custom `band` (`min_hz`..`max_hz`).
- **Text anchor**: `position` is the **first line's baseline**; `align` positions lines horizontally relative to anchor `x`.
- **Fonts**: `.ttf`/`.otf` (face index 0); relative paths resolve against the scene JSON file's directory. `motix validate` verifies font readability and parsing before touching the GPU. Bundled DejaVu Sans fonts live in `examples/assets/`.
- `easing`: `linear`, `step`, `ease_in`, `ease_out`, `ease_in_out`, `spring` (or `{"spring": {"stiffness": 100, "damping": 12}}`), or `{"cubic_bezier": {"x1": .., "y1": .., "x2": .., "y2": ..}}`.

## Architecture & Determinism Notes

- **100% pure Rust, zero C dependencies, `#![forbid(unsafe_code)]`** across the workspace.
- **Aligned Linebender stack**: `vello 0.12`, `parley 0.13`, `swash 0.2`, `peniko 0.6`, `kurbo 0.13`, `wgpu 30.0`, `png 0.18`. All `wgpu` pipelines live in `motix-render` (`SceneRenderer`), shared between `OffscreenRenderer` and `motix-cli/src/preview.rs`.
- **Agent-friendly diagnostics**: `scene-json` uses `serde_path_to_error` to emit single-line `line:column` + JSON path + actionable hint errors.
- **Determinism contract**: CPU simulation (`scene-core`, `motix-text`, `audio.rs`, `build_frame`) is bit-deterministic across platforms with zero inter-frame state; Vello GPU output is bit-identical on standard scenes and within `<= 1 LSB` (`1/255`) on heavy parallel compute scenes.
