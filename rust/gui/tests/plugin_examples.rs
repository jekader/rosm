//! The committed example guest artifacts load and run through the real host.
//!
//! `plugins/examples/*` are separate workspaces (they build for
//! `wasm32-unknown-unknown`), so this test reads their committed `.wasm`
//! artifacts from disk instead of depending on them as crates. It is the check
//! that a fresh checkout's examples still match the ABI.

use std::path::PathBuf;

use rosm_core::model::{DataSet, Node, Tags};
use rosm_core::plugin::wasm::{Limits, WasmPlugin};
use rosm_core::plugin::{
    MapModeEvent, MapModeEventKind, MapModeOp, Modifiers, Plugin, PluginContext,
};

fn load(name: &str, file: &str) -> WasmPlugin {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("plugins/examples")
        .join(name)
        .join(file);
    let bytes = std::fs::read(&path).unwrap_or_else(|error| {
        panic!(
            "{}: {error} (run plugins/examples/build-examples.sh)",
            path.display()
        )
    });
    WasmPlugin::from_bytes(&bytes, Limits::default())
        .unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

#[test]
fn hello_overlay_artifact_is_a_loadable_v1_plugin() {
    let plugin = load("hello_overlay", "hello_overlay.wasm");
    assert_eq!(plugin.abi_version(), 1);
    assert_eq!(plugin.id(), "hello-overlay");
    assert_eq!(plugin.name(), "Hello overlay");
    assert!(plugin.map_modes().is_empty());
    assert!(
        plugin.plugin_problems().is_empty(),
        "{:?}",
        plugin.plugin_problems()
    );

    let mut data = DataSet::default();
    let mut tags = Tags::new();
    tags.put("fixme", "check the bench");
    let mut node = Node::new(7, 52.5, 13.4);
    node.tags = tags;
    data.insert_node(node);

    let findings = plugin.validate(&data);
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert!(findings[0].message.contains("fixme on node 7"));
    let overlays = plugin.map_overlays(&data);
    assert!(
        overlays
            .iter()
            .any(|overlay| matches!(overlay, rosm_core::plugin::MapOverlay::Marker { .. })),
        "{overlays:?}"
    );
    assert!(
        overlays.iter().any(|overlay| matches!(
            overlay,
            rosm_core::plugin::MapOverlay::Text { text, .. } if text.contains("hello_overlay")
        )),
        "{overlays:?}"
    );
}

#[test]
fn mark_benches_artifact_is_a_loadable_v2_plugin() {
    let plugin = load("mark_benches", "mark_benches.wasm");
    assert_eq!(plugin.abi_version(), 2);
    assert_eq!(plugin.id(), "mark-benches");
    assert_eq!(plugin.name(), "Mark benches");
    let modes = plugin.map_modes();
    assert_eq!(modes.len(), 1);
    assert_eq!(modes[0].id, "benches");
    assert_eq!(modes[0].shortcut.as_deref(), Some("K"));
    assert!(
        plugin.plugin_problems().is_empty(),
        "{:?}",
        plugin.plugin_problems()
    );

    let data = DataSet::default();
    let context = PluginContext::new(&data);
    let event = MapModeEvent {
        mode: "benches".to_owned(),
        kind: MapModeEventKind::Press,
        screen: (100.0, 50.0),
        position: Some((52.5, 13.4)),
        hover: None,
        buttons: 1,
        modifiers: Modifiers::default(),
        size: (800.0, 600.0),
        key: None,
        repeat: false,
    };
    let result = plugin.map_mode_event(&event, &context);
    assert!(result.consumed);
    assert_eq!(result.status.as_deref(), Some("Added a bench"));
    assert!(matches!(
        result.ops.as_slice(),
        [MapModeOp::AddNode { tags, .. }] if tags.get("amenity") == Some("bench")
    ));

    // The host applies the ops through the editor as one undoable command.
    let mut editor = rosm_core::Editor::from_data(DataSet::default());
    let report = editor.apply_map_mode_ops(&result.ops).unwrap();
    assert_eq!(report.nodes_added.len(), 1);
    let node = editor.data.node(report.nodes_added[0]).unwrap();
    assert_eq!(node.tags.get("amenity"), Some("bench"));
}
