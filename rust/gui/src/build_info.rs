//! Version and dependency information baked in by `build.rs`.
//!
//! The version is the pushed release tag when the release workflow builds the
//! binary (`ROSM_VERSION`), otherwise `git describe`, otherwise the Cargo
//! version. egui and wgpu are read from `Cargo.lock`, so the About window never
//! drifts from the actual pins.

/// The ROSM build version, without a leading `v`.
pub const VERSION: &str = env!("ROSM_VERSION");
/// The pinned egui version.
pub const EGUI_VERSION: &str = env!("ROSM_EGUI_VERSION");
/// The pinned wgpu version.
pub const WGPU_VERSION: &str = env!("ROSM_WGPU_VERSION");
/// The JOSM project this editor is modelled on.
pub const JOSM_URL: &str = "https://josm.openstreetmap.de";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_build_stamp_is_populated() {
        assert!(!VERSION.is_empty());
        assert!(!VERSION.starts_with('v'), "the tag keeps its v only in git");
        for (name, version) in [("egui", EGUI_VERSION), ("wgpu", WGPU_VERSION)] {
            assert!(
                version.chars().next().is_some_and(|c| c.is_ascii_digit()),
                "{name} version {version:?} is not a version"
            );
        }
        assert!(JOSM_URL.starts_with("https://"));
    }
}
