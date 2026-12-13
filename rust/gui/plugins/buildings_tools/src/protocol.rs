//! The map-mode event and answer JSON (ABI v2, plus the v2.1/v2.2 fields).
//!
//! Only the fields this plugin reads are declared; serde ignores the rest, so
//! an additive host field never breaks the guest.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// What a map-mode event is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EventKind {
    Press,
    Drag,
    Release,
    Move,
    DoubleClick,
    Escape,
    #[default]
    Unknown,
}

impl EventKind {
    pub fn parse(text: &str) -> Self {
        match text {
            "press" => Self::Press,
            "drag" => Self::Drag,
            "release" => Self::Release,
            "move" => Self::Move,
            "doubleclick" => Self::DoubleClick,
            "escape" => Self::Escape,
            _ => Self::Unknown,
        }
    }
}

/// The host's own hit test under the pointer (ABI v2.2).
#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Hover {
    Node {
        id: i64,
        lat: f64,
        lon: f64,
    },
    Way {
        id: i64,
        segment: usize,
        lat: f64,
        lon: f64,
    },
}

impl Hover {
    /// The point the host wants the gesture to use for this target.
    pub fn position(self) -> (f64, f64) {
        match self {
            Self::Node { lat, lon, .. } | Self::Way { lat, lon, .. } => (lat, lon),
        }
    }
}

/// One pointer event.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct Event {
    #[serde(default)]
    pub kind: String,
    /// Geographic position under the pointer; `null` for an Escape.
    #[serde(default)]
    pub lat: Option<f64>,
    #[serde(default)]
    pub lon: Option<f64>,
    /// Screen position, used to tell a click from a short drag.
    #[serde(default)]
    pub screen: [f32; 2],
    /// The node or way segment under the pointer (ABI v2.2).
    #[serde(default)]
    pub hover: Option<Hover>,
    /// The selected primitives' geometry (ABI v2.1).
    #[serde(default)]
    pub selection_geometry: Geometry,
}

impl Event {
    pub fn kind(&self) -> EventKind {
        EventKind::parse(&self.kind)
    }

    pub fn position(&self) -> Option<(f64, f64)> {
        match (self.lat, self.lon) {
            (Some(lat), Some(lon)) if lat.is_finite() && lon.is_finite() => Some((lat, lon)),
            _ => None,
        }
    }
}

/// Coordinates of the selected primitives.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct Geometry {
    #[serde(default)]
    pub nodes: Vec<NodeGeometry>,
    #[serde(default)]
    pub ways: Vec<WayGeometry>,
    #[serde(default)]
    pub truncated: bool,
}

#[derive(Clone, Debug, Deserialize)]
pub struct NodeGeometry {
    pub id: i64,
    pub lat: f64,
    pub lon: f64,
}

#[derive(Clone, Debug, Deserialize)]
pub struct WayGeometry {
    pub id: i64,
    #[serde(default)]
    pub nodes: Vec<NodeGeometry>,
}

/// One geographic point in an edit op.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct PointJson {
    pub lat: f64,
    pub lon: f64,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// One node entry of an `add_way` op: an id, a new point, or a node an
/// `insert_node` op of the same answer created.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum WayNode {
    Id(i64),
    Point(PointJson),
    Ref {
        #[serde(rename = "ref")]
        reference: String,
    },
}

/// One edit the host applies as part of the event's single undoable command.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    /// ABI v2.2: insert a node into a way segment and name it for `AddWay`.
    InsertNode {
        way: i64,
        lat: f64,
        lon: f64,
        #[serde(rename = "as", skip_serializing_if = "Option::is_none")]
        as_ref: Option<String>,
    },
    AddWay {
        nodes: Vec<WayNode>,
        tags: BTreeMap<String, String>,
        /// ABI v2.1: select the way the host creates.
        #[serde(skip_serializing_if = "is_false")]
        select: bool,
    },
    ClearSelection,
}

/// One circle of a preview.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct PreviewCircle {
    pub center: [f64; 2],
    pub radius_m: f64,
}

/// The temporary overlay a map mode draws while a gesture is in progress
/// (ABI v2.2). Empty fields are omitted; an absent preview clears it.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Preview {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub polylines: Vec<Vec<[f64; 2]>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub nodes: Vec<[f64; 2]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub circle: Option<PreviewCircle>,
}

impl Preview {
    /// One dashed polyline (already closed by the caller when needed).
    pub fn polyline(points: &[(f64, f64)]) -> Self {
        Self {
            polylines: vec![points.iter().map(|(lat, lon)| [*lat, *lon]).collect()],
            ..Self::default()
        }
    }
}

/// The guest's answer to one event.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Answer {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ops: Vec<Op>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    pub consumed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview: Option<Preview>,
}

impl Answer {
    /// The mode handled the event but changed nothing.
    pub fn consumed() -> Self {
        Self {
            ops: Vec::new(),
            status: None,
            consumed: true,
            preview: None,
        }
    }

    /// The mode handled the event and has something to say in the status bar.
    pub fn status(text: impl Into<String>) -> Self {
        Self {
            ops: Vec::new(),
            status: Some(text.into()),
            consumed: true,
            preview: None,
        }
    }

    /// A status line with the preview that should stay on screen.
    pub fn status_with_preview(text: impl Into<String>, preview: Option<Preview>) -> Self {
        Self {
            ops: Vec::new(),
            status: Some(text.into()),
            consumed: true,
            preview,
        }
    }

    pub fn with_ops(
        ops: Vec<Op>,
        status: Option<String>,
        preview: Option<Preview>,
    ) -> Self {
        Self {
            ops,
            status,
            consumed: true,
            preview,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_event_parses_the_fields_the_plugin_reads() {
        let event: Event = serde_json::from_str(
            r#"{"kind":"press","mode":"buildings","screen":[400.0,300.0],
                "lat":52.5,"lon":13.4,"buttons":1,
                "modifiers":{"shift":false,"ctrl":false,"alt":false},
                "size":[800.0,600.0],"data":{"nodes":10,"ways":2,"relations":0},
                "selection":{"nodes":[],"ways":[2],"relations":[]},
                "hover":{"kind":"way","id":2,"segment":1,"lat":52.5001,"lon":13.4001},
                "selection_geometry":{"nodes":[],
                  "ways":[{"id":2,"nodes":[{"id":3,"lat":52.5,"lon":13.4},
                                           {"id":4,"lat":52.5001,"lon":13.4}]}]}}"#,
        )
        .unwrap();
        assert_eq!(event.kind(), EventKind::Press);
        assert_eq!(event.position(), Some((52.5, 13.4)));
        assert_eq!(event.screen, [400.0, 300.0]);
        assert_eq!(
            event.hover,
            Some(Hover::Way {
                id: 2,
                segment: 1,
                lat: 52.5001,
                lon: 13.4001,
            })
        );
        assert_eq!(event.selection_geometry.ways[0].id, 2);
        assert_eq!(event.selection_geometry.ways[0].nodes[1].id, 4);
        assert!(!event.selection_geometry.truncated);
    }

    #[test]
    fn a_null_position_and_unknown_fields_do_not_break_parsing() {
        let event: Event = serde_json::from_str(
            r#"{"kind":"escape","lat":null,"lon":null,"hover":null,"new_host_field":[1,2,3]}"#,
        )
        .unwrap();
        assert_eq!(event.kind(), EventKind::Escape);
        assert_eq!(event.position(), None);
        assert_eq!(event.hover, None);
        assert_eq!(EventKind::parse("something-new"), EventKind::Unknown);
    }

    #[test]
    fn an_answer_only_serialises_what_it_uses() {
        let empty = Answer::consumed();
        assert_eq!(
            serde_json::to_string(&empty).unwrap(),
            r#"{"consumed":true}"#
        );
        let tags = BTreeMap::from([("building".to_owned(), "yes".to_owned())]);
        let answer = Answer::with_ops(
            vec![
                Op::InsertNode {
                    way: 9,
                    lat: 52.5,
                    lon: 13.4,
                    as_ref: Some("p1".to_owned()),
                },
                Op::AddWay {
                    nodes: vec![
                        WayNode::Ref {
                            reference: "p1".to_owned(),
                        },
                        WayNode::Point(PointJson {
                            lat: 52.5,
                            lon: 13.4,
                        }),
                    ],
                    tags,
                    select: false,
                },
            ],
            Some("added".to_owned()),
            Some(Preview::polyline(&[(52.5, 13.4), (52.5001, 13.4)])),
        );
        let json = serde_json::to_string(&answer).unwrap();
        assert!(json.starts_with(
            r#"{"ops":[{"op":"insert_node","way":9,"lat":52.5,"lon":13.4,"as":"p1"},"#
        ));
        assert!(json.contains(r#"{"op":"add_way","nodes":[{"ref":"p1"},{"lat":52.5,"lon":13.4}]"#));
        assert!(json.contains(r#""tags":{"building":"yes"}"#));
        assert!(!json.contains("select"), "false select is omitted");
        assert!(
            json.contains(r#""preview":{"polylines":[[[52.5,13.4],[52.5001,13.4]]]}"#),
            "{json}"
        );
        assert!(json.contains(r#""status":"added""#));
        assert!(json.contains(r#""consumed":true"#));
    }
}
