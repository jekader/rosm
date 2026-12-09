//! Compiled-in extension points (ADR-017: traits now, WASM later).
//!
//! A plugin is a plain Rust value registered in [`Registry`] at compile time.
//! It can add validator findings and map overlays; the GUI paints the overlays
//! after the normal data layers. There is no dynamic loading, no ABI and no
//! WASM host in this slice, so a plugin is just a trait implementation the
//! application already links.
//!
//! The trait lives in `rosm-core` because both halves of the app use it: the
//! core runs a plugin's validator checks over [`DataSet`], and the GUI turns
//! its [`MapOverlay`] values into screen shapes. A future WASM host can keep
//! this trait as the host-facing interface and add a component adapter beside
//! it without changing plugins.

use crate::model::DataSet;
use crate::validation::ValidationError;

/// One thing a plugin wants drawn on the map, in geographic coordinates.
///
/// Sizes are in screen points, so an overlay stays legible at every zoom. The
/// GUI projects the coordinates with the active viewport and draws the shape;
/// the core never needs a window to produce these.
#[derive(Clone, Debug, PartialEq)]
pub enum MapOverlay {
    /// A filled disc centred on a node position.
    Marker {
        lat: f64,
        lon: f64,
        radius: f32,
        /// Straight RGBA; the GUI keeps the alpha.
        color: [u8; 4],
    },
    /// A polyline between geographic points.
    Line {
        points: Vec<(f64, f64)>,
        width: f32,
        color: [u8; 4],
    },
    /// A straight arrow whose head is drawn at `to` in screen space.
    Arrow {
        from: (f64, f64),
        to: (f64, f64),
        width: f32,
        color: [u8; 4],
    },
}

/// The interface every compiled-in plugin implements.
///
/// Keep implementations small and stateless: the registry owns the plugin
/// values, and the hooks receive the current data set by reference.
pub trait Plugin {
    /// Stable identifier written to the configuration file.
    fn id(&self) -> &'static str;
    /// Name shown in Preferences → Plugins.
    fn name(&self) -> &'static str;
    /// One sentence shown under the name in Preferences → Plugins.
    fn description(&self) -> &'static str;
    /// Whether a fresh configuration starts with this plugin enabled.
    fn default_enabled(&self) -> bool {
        false
    }
    /// Extra validator findings, using the same type as the built-in checks.
    fn validate(&self, _data: &DataSet) -> Vec<ValidationError> {
        Vec::new()
    }
    /// Extra map paint layers, drawn after the OSM data and the grid.
    fn map_overlays(&self, _data: &DataSet) -> Vec<MapOverlay> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Node, Tags};
    use crate::validation::{Primitive, Severity};

    struct DemoPlugin;

    impl Plugin for DemoPlugin {
        fn id(&self) -> &'static str {
            "demo"
        }

        fn name(&self) -> &'static str {
            "Demo"
        }

        fn description(&self) -> &'static str {
            "A test plugin"
        }

        fn default_enabled(&self) -> bool {
            true
        }

        fn validate(&self, data: &DataSet) -> Vec<ValidationError> {
            data.node_ids()
                .map(|id| ValidationError {
                    test: "Demo test",
                    message: format!("node {id}"),
                    description: None,
                    severity: Severity::Warning,
                    primitives: vec![Primitive::Node(id)],
                    fixes: Vec::new(),
                })
                .collect()
        }

        fn map_overlays(&self, data: &DataSet) -> Vec<MapOverlay> {
            data.nodes
                .values()
                .map(|node| MapOverlay::Marker {
                    lat: node.lat,
                    lon: node.lon,
                    radius: 5.0,
                    color: [255, 0, 0, 255],
                })
                .collect()
        }
    }

    #[test]
    fn default_hooks_are_empty_and_plugins_are_object_safe() {
        struct Bare;

        impl Plugin for Bare {
            fn id(&self) -> &'static str {
                "bare"
            }

            fn name(&self) -> &'static str {
                "Bare"
            }

            fn description(&self) -> &'static str {
                "No hooks"
            }
        }

        let mut data = DataSet::default();
        data.insert_node(Node::new(1, 52.0, 13.0));
        let plugins: Vec<Box<dyn Plugin>> = vec![Box::new(Bare), Box::new(DemoPlugin)];
        assert_eq!(plugins[0].default_enabled(), false);
        assert!(plugins[0].validate(&data).is_empty());
        assert!(plugins[0].map_overlays(&data).is_empty());
        assert!(plugins[1].default_enabled());
        assert_eq!(plugins[1].validate(&data).len(), 1);
        assert_eq!(plugins[1].map_overlays(&data).len(), 1);
    }

    #[test]
    fn hooks_receive_the_current_data_set() {
        let plugin = DemoPlugin;
        let mut data = DataSet::default();
        data.insert_node(Node {
            tags: {
                let mut tags = Tags::new();
                tags.put("fixme", "survey");
                tags
            },
            ..Node::new(7, 52.5, 13.4)
        });
        let errors = plugin.validate(&data);
        assert_eq!(errors[0].test, "Demo test");
        assert_eq!(errors[0].primitives, vec![Primitive::Node(7)]);
        assert_eq!(errors[0].severity, Severity::Warning);
        assert_eq!(
            plugin.map_overlays(&data),
            vec![MapOverlay::Marker {
                lat: 52.5,
                lon: 13.4,
                radius: 5.0,
                color: [255, 0, 0, 255],
            }]
        );
    }
}
