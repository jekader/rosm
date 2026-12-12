//! Plugins that ship inside the binary and are installed into the plugin
//! directory on first use.
//!
//! The user plugin directory is the trusted location (ADR-031), so copying the
//! bundled module there means enabling it needs no download and no extra trust
//! prompt. The build command for the committed module is in
//! `plugins/buildings_tools/README.md`.

use std::path::{Path, PathBuf};

/// The bundled modules: file name and bytes.
pub const BUNDLED: &[(&str, &[u8])] =
    &[("buildings_tools.wasm", include_bytes!("../plugins/buildings_tools.wasm"))];

/// Writes every bundled module into `dir` when it is missing or differs from
/// the shipped bytes, and returns the paths it wrote.
///
/// A write goes through a temporary file and a rename, so a crash never leaves
/// a half-written module that the loader would report as corrupt. The
/// directory is created when needed.
pub fn install_into(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    std::fs::create_dir_all(dir)?;
    let mut written = Vec::new();
    for (name, bytes) in BUNDLED {
        let path = dir.join(name);
        if std::fs::read(&path).is_ok_and(|existing| existing == *bytes) {
            continue;
        }
        let temporary = dir.join(format!(".{name}.tmp"));
        std::fs::write(&temporary, bytes)?;
        std::fs::rename(&temporary, &path)?;
        written.push(path);
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rosm_core::plugin::Plugin;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rosm-bundled-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn the_bundled_module_is_installed_once_and_restored_when_changed() {
        let dir = scratch("install");
        let first = install_into(&dir).unwrap();
        assert_eq!(first.len(), BUNDLED.len());
        assert_eq!(
            std::fs::read(dir.join("buildings_tools.wasm")).unwrap(),
            BUNDLED[0].1
        );
        // A second run leaves an identical file alone.
        assert!(install_into(&dir).unwrap().is_empty());
        // A changed or truncated file is replaced by the shipped bytes.
        std::fs::write(dir.join("buildings_tools.wasm"), b"broken").unwrap();
        assert_eq!(install_into(&dir).unwrap().len(), 1);
        assert_eq!(
            std::fs::read(dir.join("buildings_tools.wasm")).unwrap(),
            BUNDLED[0].1
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_bundled_module_is_a_loadable_v2_plugin() {
        let plugin = rosm_core::plugin::wasm::WasmPlugin::from_bytes(
            BUNDLED[0].1,
            rosm_core::plugin::wasm::Limits::default(),
        )
        .expect("the bundled module loads");
        assert_eq!(plugin.id(), "buildings-tools");
        assert_eq!(plugin.name(), "Buildings tools");
        assert_eq!(plugin.abi_version(), 2);
        let modes = plugin.map_modes();
        assert_eq!(modes.len(), 1);
        assert_eq!(modes[0].id, "buildings");
        assert_eq!(modes[0].name, "Buildings");
        assert_eq!(modes[0].icon, "buildings");
        assert_eq!(modes[0].shortcut.as_deref(), Some("B"));
        assert_eq!(modes[0].cursor, "crosshair");
        assert!(plugin.plugin_problems().is_empty(), "{:?}", plugin.plugin_problems());
        assert!(BUNDLED[0].1.len() < 512 * 1024);
    }
}
