//! Canonical text dump of a data set.
//!
//! The workflow oracle uses this format on both sides (JOSM's Java harness and the Rust
//! runner) so edit results can be diffed without depending on file formatting quirks. It is
//! intentionally small: ids, coordinates, node/member references, sorted tags, deleted flags,
//! and undo/redo stack sizes.

use std::fmt::Write;

use crate::editor::Editor;
use crate::model::{DataSet, Tags, by_id, format_coord};

pub fn dump(editor: &Editor) -> String {
    let mut out = String::new();
    dump_into(&mut out, &editor.data);
    let _ = writeln!(out, "undo {}", editor.undo_len());
    let _ = writeln!(out, "redo {}", editor.redo_len());
    out
}

pub fn dump_data(data: &DataSet) -> String {
    let mut out = String::new();
    dump_into(&mut out, data);
    out
}

fn dump_into(out: &mut String, data: &DataSet) {
    out.push_str("dataset\n");

    let mut nodes: Vec<&crate::model::Node> = data.nodes.values().collect();
    nodes.sort_by(|a, b| by_id(*a, *b));
    for node in nodes {
        let _ = writeln!(
            out,
            "node {} {:.7} {:.7}{}{}",
            node.id,
            node.lat,
            node.lon,
            tags(&node.tags),
            deleted(node.deleted)
        );
    }

    let mut ways: Vec<&crate::model::Way> = data.ways.values().collect();
    ways.sort_by(|a, b| by_id(*a, *b));
    for way in ways {
        let refs = way
            .nodes
            .iter()
            .map(|id| id.to_string())
            .collect::<Vec<_>>()
            .join(",");
        let _ = writeln!(
            out,
            "way {} {}{}{}",
            way.id,
            refs,
            tags(&way.tags),
            deleted(way.deleted)
        );
    }

    let mut relations: Vec<&crate::model::Relation> = data.relations.values().collect();
    relations.sort_by(|a, b| by_id(*a, *b));
    for relation in relations {
        let mut line = format!("relation {}", relation.id);
        for member in &relation.members {
            let _ = write!(line, " {}:{}:{}", member.kind, member.id, member.role);
        }
        line.push_str(&tags(&relation.tags));
        line.push_str(deleted(relation.deleted));
        let _ = writeln!(out, "{line}");
    }
}

fn tags(tags: &Tags) -> String {
    if tags.is_empty() {
        return String::new();
    }
    let mut out = String::from(" [");
    for (index, (key, value)) in tags.sorted().into_iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        out.push_str(key);
        out.push('=');
        out.push_str(value);
    }
    out.push(']');
    out
}

fn deleted(deleted: bool) -> &'static str {
    if deleted { " deleted" } else { "" }
}

/// Coordinates in the dump use seven decimal places (JOSM's OSM precision) regardless of the
/// writer's shorter `format_coord`.
pub fn dump_coord(value: f64) -> String {
    let _ = format_coord(value);
    format!("{value:.7}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Node, Way};

    #[test]
    fn dumps_nodes_ways_and_stack_sizes() {
        let mut data = DataSet::default();
        data.insert_node(Node::new(1, 1.5, 2.5));
        let mut way = Way::new(2);
        way.nodes = vec![1];
        way.tags.put("highway", "path");
        data.insert_way(way);
        let editor = Editor::from_data(data);
        assert_eq!(
            dump(&editor),
            "dataset\nnode 1 1.5000000 2.5000000\nway 2 1 [highway=path]\nundo 0\nredo 0\n"
        );
    }
}
