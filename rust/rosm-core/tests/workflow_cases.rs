//! Runs every recorded workflow case through the Rust runner and diffs it against the
//! JOSM oracle output in `rust/workflow-cases`.
//!
//! Join-areas cases are marked with a `canonical` file: JOSM's `JoinAreasAction` allocates a
//! different number of throw-away ids and may rotate/reverse the resulting rings, so those
//! dumps are canonicalized (per-type negative-id labels, closed rings rotated to the smallest
//! node and oriented deterministically, undo/redo ignored) before diffing.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;

fn cases_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crate lives under rust/")
        .join("workflow-cases")
        .join("cases")
}

#[derive(Default)]
struct Labels {
    node: HashMap<i64, usize>,
    way: HashMap<i64, usize>,
    relation: HashMap<i64, usize>,
}

impl Labels {
    fn assign(map: &mut HashMap<i64, usize>, id: i64) {
        if id < 0 && !map.contains_key(&id) {
            let next = map.len() + 1;
            map.insert(id, next);
        }
    }

    fn label(map: &HashMap<i64, usize>, kind: char, id: i64) -> String {
        match map.get(&id) {
            Some(number) => format!("{kind}{number}"),
            None => id.to_string(),
        }
    }

    fn node_label(&self, id: i64) -> String {
        Self::label(&self.node, 'n', id)
    }

    fn way_label(&self, id: i64) -> String {
        Self::label(&self.way, 'w', id)
    }

    fn relation_label(&self, id: i64) -> String {
        Self::label(&self.relation, 'r', id)
    }
}

/// Ordering key of a node id: labelled new nodes first (by label), then old ids.
fn node_key(node: i64, labels: &Labels) -> (u8, i64) {
    if node < 0 {
        (0, *labels.node.get(&node).unwrap_or(&usize::MAX) as i64)
    } else {
        (1, node)
    }
}

/// Rotate a closed ring to its smallest node and pick the lexicographically smaller direction.
fn canonical_ring(nodes: &mut Vec<i64>, labels: &Labels) {
    if nodes.len() < 4 || nodes.first() != nodes.last() {
        return;
    }
    nodes.pop();
    let Some(min_position) = nodes
        .iter()
        .enumerate()
        .min_by_key(|(_, node)| node_key(**node, labels))
        .map(|(position, _)| position)
    else {
        return;
    };
    nodes.rotate_left(min_position);
    let mut reversed = vec![nodes[0]];
    reversed.extend(nodes[1..].iter().rev().copied());
    let key = |ring: &Vec<i64>| {
        ring.iter()
            .map(|node| node_key(*node, labels))
            .collect::<Vec<_>>()
    };
    if key(&reversed) < key(nodes) {
        *nodes = reversed;
    }
    nodes.push(nodes[0]);
}

fn canonical_dump(dump: &str) -> String {
    let mut labels = Labels::default();
    let parsed: Vec<Vec<&str>> = dump
        .lines()
        .map(|line| line.split_whitespace().collect())
        .collect();
    for tokens in &parsed {
        if tokens.len() < 2 {
            continue;
        }
        let Ok(id) = tokens[1].parse::<i64>() else {
            continue;
        };
        match tokens[0] {
            "node" => Labels::assign(&mut labels.node, id),
            "way" => Labels::assign(&mut labels.way, id),
            "relation" => Labels::assign(&mut labels.relation, id),
            _ => {}
        }
    }

    let mut out = String::from("dataset\n");
    for tokens in &parsed {
        match tokens[0] {
            "node" => {
                let id: i64 = tokens[1].parse().unwrap();
                let mut fields = vec![format!("node {}", labels.node_label(id))];
                fields.extend(tokens[2..].iter().map(|token| token.to_string()));
                out.push_str(&fields.join(" "));
                out.push('\n');
            }
            "way" => {
                let id: i64 = tokens[1].parse().unwrap();
                let mut nodes: Vec<i64> = tokens.get(2).map_or(Vec::new(), |refs| {
                    refs.split(',')
                        .filter_map(|node| node.parse().ok())
                        .collect()
                });
                canonical_ring(&mut nodes, &labels);
                let refs = nodes
                    .iter()
                    .map(|node| labels.node_label(*node))
                    .collect::<Vec<_>>()
                    .join(",");
                let mut fields = vec![format!("way {}", labels.way_label(id))];
                if !refs.is_empty() {
                    fields.push(refs);
                }
                fields.extend(tokens[3..].iter().map(|token| token.to_string()));
                out.push_str(&fields.join(" "));
                out.push('\n');
            }
            "relation" => {
                let id: i64 = tokens[1].parse().unwrap();
                let mut fields = vec![format!("relation {}", labels.relation_label(id))];
                let mut index = 2;
                while index < tokens.len() && tokens[index].contains(':') {
                    let parts: Vec<&str> = tokens[index].split(':').collect();
                    if parts.len() == 3 {
                        let member_id: i64 = parts[1].parse().unwrap();
                        let member = match parts[0] {
                            "node" => labels.node_label(member_id),
                            "way" => labels.way_label(member_id),
                            _ => labels.relation_label(member_id),
                        };
                        fields.push(format!("{}:{}:{}", parts[0], member, parts[2]));
                    }
                    index += 1;
                }
                fields.extend(tokens[index..].iter().map(|token| token.to_string()));
                out.push_str(&fields.join(" "));
                out.push('\n');
            }
            _ => {}
        }
    }
    out
}

#[test]
fn recorded_workflow_cases_match_java_oracle() {
    let root = cases_root();
    let binary = env!("CARGO_BIN_EXE_rosm-workflow");
    let mut cases: Vec<PathBuf> = std::fs::read_dir(&root)
        .expect("workflow-cases/cases exists")
        .map(|entry| entry.expect("readable directory entry").path())
        .filter(|path| path.is_dir())
        .collect();
    cases.sort();
    assert!(!cases.is_empty(), "no workflow cases found");

    for case in cases {
        let name = case.file_name().unwrap().to_string_lossy().into_owned();
        let expected_dump =
            std::fs::read_to_string(case.join("expected.dump")).expect("expected.dump");
        let saved = case.join("saved.osm");
        let _ = std::fs::remove_file(&saved);

        let output = Command::new(binary)
            .current_dir(&case)
            .args(["input.osm", "script.txt"])
            .output()
            .expect("run rosm-workflow");
        assert!(
            output.status.success(),
            "case {name} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let actual = String::from_utf8(output.stdout).expect("utf-8 dump");
        if case.join("canonical").exists() {
            assert_eq!(
                canonical_dump(&actual),
                canonical_dump(&expected_dump),
                "case {name}: canonical dump differs from JOSM oracle\n--- rust ---\n{}\n--- java ---\n{}",
                canonical_dump(&actual),
                canonical_dump(&expected_dump)
            );
        } else {
            assert_eq!(
                actual, expected_dump,
                "case {name}: dump differs from JOSM oracle"
            );
        }

        let expected_osm = case.join("expected.osm");
        if expected_osm.exists() {
            let expected = std::fs::read_to_string(&expected_osm).expect("expected.osm");
            let actual = std::fs::read_to_string(&saved)
                .unwrap_or_else(|_| panic!("case {name} did not write saved.osm"));
            assert_eq!(
                actual, expected,
                "case {name}: saved XML differs from JOSM output"
            );
        }
        let _ = std::fs::remove_file(&saved);
    }
}
