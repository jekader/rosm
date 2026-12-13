//! The committed example guest (ADR-031) runs through the host end to end.
//!
//! It is WAT rather than a `.wasm` binary on purpose: the test needs no
//! `wasm32` Rust target, and wasmi's `wat` feature parses it in-process.

#![cfg(feature = "wasm")]

use rosm_core::model::{DataSet, Node};
use rosm_core::plugin::Plugin;
use rosm_core::plugin::wasm::{Limits, WasmPlugin, load_dir};
use rosm_core::plugin::{MapModeEvent, MapModeEventKind, MapModeOp, Modifiers, PluginAction, PluginContext};
use rosm_core::validation::{Primitive, Severity};

const EXAMPLE: &str = include_str!("plugins/example.wat");
const SELECTION_INFO: &str = include_str!("plugins/selection-info.wat");
const SETTINGS_COMMANDS: &str = include_str!("plugins/settings-commands.wat");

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
fn example_guest_offers_a_buildings_map_mode_and_edits_on_press() {
    let plugin = WasmPlugin::from_bytes(EXAMPLE.as_bytes(), Limits::default()).expect("loads");
    let modes = plugin.map_modes();
    assert_eq!(modes.len(), 1);
    assert_eq!(modes[0].id, "buildings");
    assert_eq!(modes[0].name, "Buildings");
    assert_eq!(modes[0].icon, "buildings");
    assert_eq!(modes[0].shortcut.as_deref(), Some("B"));
    assert_eq!(modes[0].cursor, "crosshair");

    let data = DataSet::default();
    let context = PluginContext::new(&data);
    let event = |kind| MapModeEvent {
        mode: "buildings".to_owned(),
        kind,
        screen: (100.0, 50.0),
        position: Some((52.5, 13.4)),
        hover: None,
        buttons: 1,
        modifiers: Modifiers::default(),
        size: (800.0, 600.0),
        key: None,
        repeat: false,
    };
    let result = plugin.map_mode_event(&event(MapModeEventKind::Press), &context);
    assert!(result.consumed);
    assert_eq!(result.status.as_deref(), Some("added a WAT shed"));
    assert!(matches!(result.ops.as_slice(), [MapModeOp::AddWay { .. }]));

    // The host applies the ops through the editor as one undoable command.
    let mut editor = rosm_core::Editor::from_data(DataSet::default());
    let report = editor.apply_map_mode_ops(&result.ops).unwrap();
    assert_eq!(report.ways_added.len(), 1);
    let way = editor.data.way(report.ways_added[0]).unwrap();
    assert_eq!(way.tags.get("building"), Some("yes"));
    assert_eq!(way.nodes.len(), 3);
    assert_eq!(way.nodes[0], way.nodes[2], "closed");

    // Other kinds get the empty answer and Escape its own status.
    let drag = plugin.map_mode_event(&event(MapModeEventKind::Drag), &context);
    assert!(drag.ops.is_empty() && drag.consumed);
    let escape = plugin.map_mode_event(&event(MapModeEventKind::Escape), &context);
    assert_eq!(escape.status.as_deref(), Some("left the Buildings mode"));
}

#[test]
fn selection_info_guest_uses_the_selection_and_viewport_context() {
    let plugin =
        WasmPlugin::from_bytes(SELECTION_INFO.as_bytes(), Limits::default()).expect("loads");
    assert_eq!(plugin.id(), "selection-info");
    assert_eq!(plugin.name(), "Selection info");
    assert_eq!(
        plugin.description(),
        "Example guest: a text overlay when the selection or viewport is present."
    );

    let mut data = DataSet::default();
    data.insert_node(Node::new(7, 52.5, 13.4));

    // No selection and no viewport: nothing to paint.
    assert!(plugin.map_overlays(&data).is_empty());

    // A non-empty selection wins over the viewport branch.
    let selection = vec![rosm_core::plugin::SelectedPrimitive {
        primitive: rosm_core::Primitive::Node(7),
        tags: data.nodes[&7].tags.clone(),
    }];
    let context = rosm_core::plugin::PluginContext {
        data: &data,
        selection: selection.clone(),
        viewport: Some(rosm_core::model::Bounds {
            min_lat: 52.0,
            min_lon: 13.0,
            max_lat: 53.0,
            max_lon: 14.0,
        }),
        active_layer: None,
    };
    let overlays = plugin.map_overlays_with(&context);
    assert_eq!(
        overlays,
        vec![rosm_core::plugin::MapOverlay::Text {
            lat: 52.5,
            lon: 13.4,
            text: "Selection active".to_owned(),
            size: 12.0,
            color: [20, 110, 190, 255],
        }]
    );

    // Without a selection, the viewport object makes the other label appear.
    let context = rosm_core::plugin::PluginContext {
        data: &data,
        selection: Vec::new(),
        viewport: Some(rosm_core::model::Bounds {
            min_lat: 52.0,
            min_lon: 13.0,
            max_lat: 53.0,
            max_lon: 14.0,
        }),
        active_layer: None,
    };
    assert_eq!(
        plugin.map_overlays_with(&context),
        vec![rosm_core::plugin::MapOverlay::Text {
            lat: 52.5,
            lon: 13.4,
            text: "Viewport received".to_owned(),
            size: 12.0,
            color: [20, 140, 90, 255],
        }]
    );
}

#[test]
fn settings_commands_guest_round_trips() {
    let plugin =
        WasmPlugin::from_bytes(SETTINGS_COMMANDS.as_bytes(), Limits::default()).expect("loads");
    assert_eq!(plugin.id(), "settings-commands");
    assert_eq!(plugin.name(), "Settings commands");

    let data = DataSet::default();
    plugin.validate(&data);
    assert_eq!(
        plugin.plugin_settings().get("greeting").map(String::as_str),
        Some("Hello from WAT")
    );

    let commands = plugin.commands();
    assert_eq!(commands.len(), 1);
    assert_eq!(commands[0].id, "greet");
    assert_eq!(commands[0].title, "Greet");
    assert_eq!(commands[0].shortcut.as_deref(), Some("Ctrl+Alt+G"));

    let actions = plugin.run_command("greet", &PluginContext::new(&data));
    assert_eq!(
        actions,
        vec![
            PluginAction::Status("Greeted from WAT".to_owned()),
            PluginAction::Message("Hello from the WAT guest".to_owned()),
        ]
    );
    assert_eq!(
        plugin
            .plugin_settings()
            .get("last-command")
            .map(String::as_str),
        Some("greet")
    );
    let log = plugin.take_log();
    assert!(
        log.iter()
            .any(|line| line.plugin_id == "settings-commands" && line.message.contains("greet")),
        "{log:?}"
    );
}

#[test]
fn example_guest_is_discovered_by_the_directory_loader() {    let dir = std::env::temp_dir().join(format!(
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

