# Motix Studio — UI/UX Design Reference

Source of truth for the **Motix Studio** desktop UI/UX (flat, minimal, Zed-inspired theme).

## Files
- `motix-studio-ui.figcraft` — Editable FigCraft design file containing 3 `1440×900` screens with 100% variable-bound colors (`Theme` collection: `Dark` and `Light` modes):
  1. `01-motix-studio-workspace.png` / `01-motix-studio-workspace-light.png` — Main Workspace (Scene Hierarchy, Live GPU Stage + Inspect Overlays + Spatial Agent Pin-to-MCP, Read-Only Inspector, Timeline Scrubber)
  2. `02-motix-studio-storyboard.png` — Storyboard 3×2 Contact Sheet & Visual QA sidebar
  3. `03-motix-studio-export-and-system.png` — Quick Export Modal & Design System Spec

## Theme Tokens (`Theme` Variables ↔ `crates/motix-studio/src/theme.rs`)

| Token | Dark | Light | Role |
| --- | --- | --- | --- |
| `bg/canvas` | `#0E0E0E` | `#EDEDED` | Page & viewport canvas |
| `bg/app` | `#141414` | `#F7F7F7` | Window base, inputs, stage frame |
| `bg/panel` | `#1B1B1B` | `#FFFFFF` | Topbar, sidebars, timeline, modals |
| `bg/surface` | `#222222` | `#F0F0F0` | Cards, badges, inactive buttons |
| `bg/hover` | `#2A2A2A` | `#E8E8E8` | Hover & subtle lane highlight |
| `bg/selected` | `#303030` | `#E2E2E2` | Active tab / selected tree row |
| `border/default` | `#2E2E2E` | `#E0E0E0` | 1px hairline border |
| `border/strong` | `#3D3D3D` | `#CFCFCF` | Active / modal 1px border |
| `text/primary` | `#E6E6E6` | `#1A1A1A` | Primary ink |
| `text/secondary` | `#A0A0A0` | `#5C5C5C` | Secondary ink & metadata (WCAG AA) |
| `text/muted` | `#6E6E6E` | `#8A8A8A` | Decorative waveform / sparks |
| `text/on-accent` | `#0E0E0E` | `#FFFFFF` | Text on `accent/default` (WCAG AA) |
| `accent/default` | `#4C8DF6` | `#2F6FDE` | Active focus, playhead, primary CTA |
| `accent/subtle` | `#1F2F4A` | `#DCE8FB` | Active toggle / selected card tint |
| `status/error` | `#E5534B` | `#C2352D` | Error state |
| `status/success` | `#4FA36B` | `#2E7A47` | Valid / clean state |
| `status/warning` | `#D4A23A` | `#8A5F00` | Overlap / warning state |

## Design Invariants
- **Read-Only Studio**: Scene JSON + MCP remain the single source of truth.
- **Flat Chrome**: Zero gradients, zero glow shadows; `1px` borders + surface tone separation. Subtle shadow (`Y:4, blur:12, 12%`) reserved strictly for modals and popovers.
- **Radii**: `4px` general, `6px` modals/popovers/windows, `0px` sharp bars/handles, pill only for avatar/comment pins.
- **Typography**: `Inter` (`11/12/13/16`, `Regular`/`Medium`) + monospace `12px` tabular numbers (`tnum`) for coordinates, timecodes, and CLI commands.
