//! Port of `org.openstreetmap.josm.data.validation.util`, the headless parts: HTML
//! entity unescaping, primitive aggregation and the grid-cell walk of `ValUtil`.
//!
//! `NameVisitor`/`MultipleNameVisitor` depend on Swing icons and JOSM's display-name
//! formatter, so they stay in the original for now; `ValUtil.getWaysInCell` needs the
//! projection registry and is ported only as its pure segment-cell helper.

use crate::osm::DataSet;
use crate::validate::Prim;

mod entities_table {
    include!("entities_table.rs");
}

/// `Entities.unescape`: decodes named and numeric HTML entities (`&amp;`, `&#65;`,
/// `&#x42;`); unknown or malformed entities are left unchanged.
pub fn unescape(input: &str) -> String {
    let Some(first_amp) = input.find('&') else {
        return input.to_string();
    };
    let mut result = String::from(&input[..first_amp]);
    let chars: Vec<char> = input.chars().collect();
    let mut index = input[..first_amp].chars().count();
    while index < chars.len() {
        let c = chars[index];
        if c != '&' {
            result.push(c);
            index += 1;
            continue;
        }
        let next_index = index + 1;
        let Some(semicolon_offset) = chars[next_index..].iter().position(|c| *c == ';') else {
            result.push(c);
            index += 1;
            continue;
        };
        let semicolon_index = next_index + semicolon_offset;
        if let Some(ampersand_offset) = chars[next_index..semicolon_index]
            .iter()
            .position(|c| *c == '&')
        {
            // "&...&...;": keep the first ampersand.
            let _ = ampersand_offset;
            result.push(c);
            index += 1;
            continue;
        }
        let content: String = chars[next_index..semicolon_index].iter().collect();
        let mut entity_value: i64 = -1;
        if !content.is_empty() {
            if content.starts_with('#') {
                if content.len() > 1 {
                    let digits = &content[1..];
                    entity_value = if digits.starts_with('x') || digits.starts_with('X') {
                        u32::from_str_radix(&digits[1..], 16)
                            .map(i64::from)
                            .unwrap_or(-1)
                    } else {
                        digits.parse::<i64>().unwrap_or(-1)
                    };
                }
            } else if let Some((_, value)) = entities_table::ENTITIES
                .iter()
                .find(|(name, _)| *name == content)
            {
                entity_value = i64::from(*value);
            }
        }
        if entity_value > 0xFFFF {
            entity_value = -1;
        }
        if entity_value == -1 {
            result.push('&');
            result.push_str(&content);
            result.push(';');
        } else {
            if let Some(c) = char::from_u32(entity_value as u32) {
                result.push(c);
            }
        }
        index = semicolon_index + 1;
    }
    result
}

/// `AggregatePrimitivesVisitor`: the primitives plus their way nodes and relation
/// members, recursively, each once (in first-visit order).
pub fn aggregate(ds: &DataSet, data: &[Prim]) -> Vec<Prim> {
    let mut aggregated = Vec::new();
    for prim in data {
        visit(ds, *prim, &mut aggregated);
    }
    aggregated
}

fn visit(ds: &DataSet, prim: Prim, aggregated: &mut Vec<Prim>) {
    if aggregated.contains(&prim) {
        return;
    }
    aggregated.push(prim);
    match prim {
        Prim::Node(_) => {}
        Prim::Way(id) => {
            if let Some(way) = ds.way(id) {
                for node in &way.nodes {
                    visit(ds, Prim::Node(*node), aggregated);
                }
            }
        }
        Prim::Relation(id) => {
            if let Some(relation) = ds.relation(id) {
                for (kind, member, _) in &relation.members {
                    let child = match kind.as_str() {
                        "node" => Prim::Node(*member),
                        "way" => Prim::Way(*member),
                        _ => Prim::Relation(*member),
                    };
                    visit(ds, child, aggregated);
                }
            }
        }
    }
}

/// `ValUtil.getSegmentCells(EastNorth, EastNorth, double)`: the grid cells a segment
/// passes through (the projection is the caller's business).
pub fn segment_cells(
    start: (f64, f64),
    end: (f64, f64),
    grid_detail: f64,
) -> Vec<(f64, f64)> {
    let mut cells = Vec::new();
    let mut x0 = start.0 * grid_detail;
    let mut x1 = end.0 * grid_detail;
    let mut y0 = start.1 * grid_detail + 1.0;
    let mut y1 = end.1 * grid_detail + 1.0;
    if x0 > x1 {
        std::mem::swap(&mut x0, &mut x1);
        std::mem::swap(&mut y0, &mut y1);
    }
    let dx = x1 - x0;
    let dy = y1 - y0;
    let step_y: i64 = if y0 <= y1 { 1 } else { -1 };
    let mut grid_x = x0.floor() as i64;
    let grid_x1 = x1.floor() as i64;
    let mut grid_y = y0.floor() as i64;
    let grid_y1 = y1.floor() as i64;
    let mut max_steps = (grid_x1 - grid_x) + (grid_y1 - grid_y).abs() + 1;
    while grid_x <= grid_x1 && (grid_y - grid_y1) * step_y <= 0 && max_steps > 0 {
        max_steps -= 1;
        cells.push((grid_x as f64, grid_y as f64));
        let scan_y = dy / dx * (grid_x as f64 + 1.0 - x1) + y1 + if dy < 0.0 { -1.0 } else { 0.0 };
        let scan_x = dx / dy * (grid_y as f64 + if dy < 0.0 { 0 } else { step_y } as f64 - y1) + x1;
        let dist_x = (grid_x as f64 + 1.0 - x0).powi(2) + (scan_y - y0).powi(2);
        let dist_y = (scan_x - x0).powi(2) + (grid_y as f64 + step_y as f64 - y0).powi(2);
        if dist_x < dist_y {
            grid_x += 1;
        } else {
            grid_y += step_y;
        }
    }
    cells
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::osm::{Node, Relation, Tags, Way};

    #[test]
    fn unescapes_named_and_numeric_entities() {
        assert_eq!(unescape("a &amp; b"), "a & b");
        assert_eq!(unescape("&lt;tag&gt;"), "<tag>");
        assert_eq!(unescape("&#65;&#x42;&#X43;"), "ABC");
        assert_eq!(unescape("&euro;"), "\u{20ac}");
        // Unknown names, missing semicolons and a second ampersand stay as-is.
        assert_eq!(unescape("&unknown;"), "&unknown;");
        assert_eq!(unescape("&amp"), "&amp");
        assert_eq!(unescape("&amp &lt;"), "&amp <");
        assert_eq!(unescape("plain"), "plain");
        // Out-of-range numeric entities are kept literally.
        assert_eq!(unescape("&#x110000;"), "&#x110000;");
        // Recorded from the original for the tricky ampersand cases.
        assert_eq!(unescape("&#0;"), "\0");
        assert_eq!(unescape("&&amp;"), "&&");
        assert_eq!(unescape("&amp&amp;"), "&amp&");
        assert_eq!(unescape("&#-1;"), "&#-1;");
        assert_eq!(unescape("&#x-1;"), "&#x-1;");
    }

    fn dataset() -> DataSet {
        let mut ds = DataSet::default();
        for id in 1..=3 {
            ds.nodes.push(Node {
                id,
                lon: 0.0,
                lat: 0.0,
                tags: Tags::new(),
            });
        }
        ds.ways.push(Way {
            id: 10,
            nodes: vec![1, 2, 3],
            tags: Tags::new(),
        });
        ds.relations.push(Relation {
            id: 20,
            members: vec![("way".to_string(), 10, "outer".to_string())],
            tags: Tags::new(),
        });
        ds
    }

    #[test]
    fn aggregates_primitives_recursively_once() {
        let ds = dataset();
        assert_eq!(
            aggregate(&ds, &[Prim::Relation(20)]),
            vec![
                Prim::Relation(20),
                Prim::Way(10),
                Prim::Node(1),
                Prim::Node(2),
                Prim::Node(3)
            ]
        );
        // Already aggregated children are not repeated.
        assert_eq!(
            aggregate(&ds, &[Prim::Node(1), Prim::Relation(20)]),
            vec![
                Prim::Node(1),
                Prim::Relation(20),
                Prim::Way(10),
                Prim::Node(2),
                Prim::Node(3)
            ]
        );
    }

    #[test]
    fn walks_segment_cells() {
        let horizontal = segment_cells((0.0, 0.0), (10.0, 0.0), 1.0);
        assert_eq!(horizontal.len(), 11);
        assert_eq!(horizontal.first(), Some(&(0.0, 1.0)));
        assert_eq!(horizontal.last(), Some(&(10.0, 1.0)));
        let vertical = segment_cells((0.0, 0.0), (0.0, 10.0), 1.0);
        assert_eq!(vertical.len(), 11);
        assert_eq!(vertical.first(), Some(&(0.0, 1.0)));
        assert_eq!(vertical.last(), Some(&(0.0, 11.0)));
        // A diagonal crosses one cell per step.
        let diagonal = segment_cells((0.0, 0.0), (3.0, 3.0), 1.0);
        assert!(diagonal.len() >= 4, "{diagonal:?}");
        assert_eq!(diagonal.first(), Some(&(0.0, 1.0)));
    }
}
