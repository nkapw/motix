#![forbid(unsafe_code)]
//! `motix-studio` — Native, flat-minimal Inspect & Agentic Review GUI for Motix.
//!
//! Built on **egui 0.37 + egui-wgpu 0.37 + wgpu 30 + winit 0.30** with zero `unsafe`
//! code, sharing `motix-render`'s [`motix_render::SceneRenderer`] zero-copy into the
//! live viewport. Scene JSON remains the single source of truth.

mod app;
pub mod audio_sync;
pub mod state;
pub mod theme;
mod ui;

use scene_core::Scene;

/// Studio runtime error.
#[derive(Debug)]
pub struct StudioError(pub String);

impl std::fmt::Display for StudioError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for StudioError {}

/// Launches the interactive **Motix Studio** desktop window for `scene_path`.
pub fn run(scene: Scene, scene_path: String) -> Result<(), StudioError> {
    app::run_studio(scene, scene_path)
}
