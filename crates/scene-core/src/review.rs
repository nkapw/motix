//! Shared spatial review pin types for the Motix Studio <-> MCP Feedback Queue.
//!
//! Motix Studio remains strictly read-only with respect to scene JSON files:
//! spatial review pins are persisted in a deterministic sidecar file
//! (`<stem>.motix-pins.json` alongside the scene) so coding agents can poll and
//! resolve feedback directly via `motix mcp` (`pins_list`, `pins_resolve`).

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Lifecycle state of a spatial review pin.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PinStatus {
    /// Active feedback awaiting agent revision.
    #[default]
    Open,
    /// Addressed and marked resolved by an agent or reviewer.
    Resolved,
}

/// Spatial review pin dropped onto the preview canvas in Motix Studio.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReviewPin {
    pub id: usize,
    pub t: f64,
    pub canvas_x: f32,
    pub canvas_y: f32,
    #[serde(default)]
    pub layer_id: Option<String>,
    /// Optional `[x0, y0, x1, y1]` layer bounds snapshot at the time the pin was placed.
    #[serde(default)]
    pub bounds: Option<[f32; 4]>,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub status: PinStatus,
    #[serde(default)]
    pub resolution: Option<String>,
}

/// Persistent sidecar review queue for a single Motix scene.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ReviewQueue {
    pub scene_path: String,
    #[serde(default)]
    pub pins: Vec<ReviewPin>,
}

/// Returns the deterministic sidecar review queue path for a scene file.
///
/// For example, `examples/phase-4e.json` -> `examples/phase-4e.motix-pins.json`.
pub fn pins_queue_path(scene_path: impl AsRef<Path>) -> PathBuf {
    let p = scene_path.as_ref();
    let stem = p
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("scene");
    let file_name = format!("{stem}.motix-pins.json");
    match p.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(file_name),
        _ => PathBuf::from(file_name),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pins_queue_path_places_sidecar_next_to_scene() {
        assert_eq!(
            pins_queue_path("examples/phase-4e.json"),
            PathBuf::from("examples/phase-4e.motix-pins.json")
        );
        assert_eq!(
            pins_queue_path("demo.json"),
            PathBuf::from("demo.motix-pins.json")
        );
    }
}
