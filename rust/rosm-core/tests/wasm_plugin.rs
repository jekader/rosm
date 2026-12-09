//! The committed example guest (ADR-031) runs through the host end to end.
//!
//! It is WAT rather than a `.wasm` binary on purpose: the test needs no
//! `wasm32` Rust target, and wasmi's `wat` feature parses it in-process.

#![cfg(feature = "wasm")]

use rosm_core::model::{DataSet, Node};
use rosm_core::plugin::Plugin;
use rosm_core::plugin::wasm::{Limits, WasmPlugin, load_dir};
use rosm_core::validation::{Primitive, Severity};

const EXAMPLE: &str = include_str!("plugins/example.wat");

#[test]
fn example_guest_returns_the_documented_warning_and_overlay() {
    let plugin = WasmPlugin::from_bytes(EXAMPLE.as_bytes(), Limits::default()).expect("loads");
    assert_eq!(plugin.id(), "example");
    assert_eq!(plugin.name(), "Example plugin");
    assert_eq!(
        plugin.description(),
        "Tiny example guest returning one warning and one marker."
    );
    assert!(!plugin.default_enabled());

    let mut data = DataSet::default();
    data.insert_node(Node::new(7, 52.5, 13.4));

    let errors = plugin.validate(&data);
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].test, "WASM plugin: Example plugin");
    assert_eq!(errors[0].message, "Example plugin: add a name tag");
    assert_eq!(errors[0].severity, Severity::Warning);
    assert_eq!(errors[0].primitives, vec![Primitive::Node(7)]);

    let overlays = plugin.map_overlays(&data);
    assert_eq!(
        overlays,
        vec![rosm_core::plugin::MapOverlay::Marker {
            lat: 52.5,
            lon: 13.4,
            radius: 9.0,
            color: [232, 72, 64, 220],
        }]
    );
}

#[test]
fn example_guest_is_discovered_by_the_directory_loader() {
    let dir = std::env::temp_dir().join(format!(
        "rosm-example-plugin-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("example.wasm"), EXAMPLE).unwrap();
    let report = load_dir(&dir, Limits::default());
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(report.plugins.len(), 1);
    assert_eq!(report.plugins[0].id(), "example");
    let _ = std::fs::remove_dir_all(&dir);
}
