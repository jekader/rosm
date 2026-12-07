//! Headless port of the area path of JOSM's `data/osm/visitor/paint/relations/Multipolygon`:
//! the ring assembly (`joinWays`), the inner-to-outer matching (`addInnerToOuters` /
//! `findOuterPolygon`) and `PolyData.getAreaAndPerimeter`. It is what `Geometry.computeArea`
//! uses for `areaSize:` on multipolygon relations.
//!
//! Not ported: the paint-oriented parts (Path2D caching, selection, open ends, node-move
//! listeners). Containment uses the same non-zero winding rule as `Path2D.contains`.

use std::collections::HashMap;

use crate::osm::{DataSet, Relation, Way};
use crate::proj::Projection;

type Point = (f64, f64);
type Coords = HashMap<i64, Point>;

/// `Multipolygon.PolyData`: a ring of node ids and the inner rings assigned to it.
#[derive(Clone, Debug)]
struct PolyData {
    nodes: Vec<i64>,
    inners: Vec<PolyData>,
}

impl PolyData {
    fn new(nodes: Vec<i64>) -> Self {
        Self {
            nodes,
            inners: Vec::new(),
        }
    }

    /// Every ring of the path: own nodes, then the inners recursively.
    fn rings<'a>(&'a self, out: &mut Vec<&'a [i64]>) {
        out.push(&self.nodes);
        for inner in &self.inners {
            inner.rings(out);
        }
    }

    fn points<'a>(&'a self, coords: &'a Coords) -> Vec<Point> {
        let mut rings = Vec::new();
        self.rings(&mut rings);
        rings
            .into_iter()
            .flat_map(|ring| ring.iter().filter_map(|id| coords.get(id).copied()))
            .collect()
    }

    fn bounds(&self, coords: &Coords) -> Rect {
        Rect::from_points(self.points(coords))
    }

    /// `PolyData.contains(Path2D)`: classify another polygon against this path.
    fn contains(&self, other: &PolyData, coords: &Coords) -> Intersection {
        let mut rings = Vec::new();
        self.rings(&mut rings);
        let mut contains = 0;
        let mut total = 0;
        for ring in other.rings_all() {
            for id in ring {
                let Some(point) = coords.get(id) else {
                    continue;
                };
                total += 1;
                if point_inside(&rings, coords, *point) {
                    contains += 1;
                }
            }
        }
        if contains == total {
            Intersection::Inside
        } else if contains == 0 {
            Intersection::Outside
        } else {
            Intersection::Crossing
        }
    }

    fn rings_all(&self) -> Vec<&[i64]> {
        let mut rings = Vec::new();
        self.rings(&mut rings);
        rings
    }

    fn area(&self, coords: &Coords, projection: &Projection) -> f64 {
        let mut area = ring_area(&self.nodes, coords, projection);
        for inner in &self.inners {
            area -= inner.area(coords, projection);
        }
        area
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Intersection {
    Inside,
    Outside,
    Crossing,
}

/// `Rectangle2D` bounds with `Rectangle2D.Double.contains`/`intersects` semantics.
#[derive(Clone, Copy, Debug)]
struct Rect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

impl Rect {
    fn from_points(points: Vec<Point>) -> Self {
        if points.is_empty() {
            return Self {
                x: 0.0,
                y: 0.0,
                w: 0.0,
                h: 0.0,
            };
        }
        let mut min_x = f64::INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        for (x, y) in points {
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        }
        Self {
            x: min_x,
            y: min_y,
            w: max_x - min_x,
            h: max_y - min_y,
        }
    }

    fn is_empty(&self) -> bool {
        self.w <= 0.0 || self.h <= 0.0
    }

    fn contains_rect(&self, other: Rect) -> bool {
        if self.is_empty() || other.w <= 0.0 || other.h <= 0.0 {
            return false;
        }
        other.x >= self.x
            && other.y >= self.y
            && other.x + other.w <= self.x + self.w
            && other.y + other.h <= self.y + self.h
    }

    fn intersects(&self, other: Rect) -> bool {
        if self.is_empty() || other.w <= 0.0 || other.h <= 0.0 {
            return false;
        }
        other.x + other.w > self.x
            && other.y + other.h > self.y
            && other.x < self.x + self.w
            && other.y < self.y + self.h
    }
}

/// `Path2D.contains` with the default non-zero winding rule over every ring of the path.
fn point_inside(rings: &[&[i64]], coords: &Coords, point: Point) -> bool {
    let mut winding = 0i32;
    for ring in rings {
        let mut prev: Option<Point> = None;
        for id in ring.iter() {
            let Some(&cur) = coords.get(id) else {
                prev = None;
                continue;
            };
            if let Some(a) = prev {
                if a.1 <= point.1 {
                    if cur.1 > point.1 && is_left(a, cur, point) > 0.0 {
                        winding += 1;
                    }
                } else if cur.1 <= point.1 && is_left(a, cur, point) < 0.0 {
                    winding -= 1;
                }
            }
            prev = Some(cur);
        }
    }
    winding != 0
}

fn is_left(a: Point, b: Point, p: Point) -> f64 {
    (b.0 - a.0) * (p.1 - a.1) - (p.0 - a.0) * (b.1 - a.1)
}

/// `Geometry.getAreaAndPerimeter(nodes, projection).getArea()` for one ring.
fn ring_area(nodes: &[i64], coords: &Coords, projection: &Projection) -> f64 {
    if nodes.is_empty() {
        return 0.0;
    }
    let points: Vec<Option<Point>> = nodes
        .iter()
        .map(|id| {
            coords
                .get(id)
                .map(|(lat, lon)| projection.latlon2east_north(*lat, *lon))
        })
        .collect();
    let closed = nodes.first() == nodes.last();
    let num_segments = if closed { nodes.len() - 1 } else { nodes.len() };
    let mut area = 0.0;
    let mut p1 = points[0];
    for i in 1..=num_segments {
        let p2 = points[if i == num_segments { 0 } else { i }];
        if let (Some(a), Some(b)) = (p1, p2) {
            area += a.0 * b.1 - b.0 * a.1;
        }
        p1 = p2;
    }
    area.abs() / 2.0
}

/// `Multipolygon.joinWays`: join ways sharing end nodes into rings.
fn join_ways(ways: &[&Way]) -> Vec<Vec<i64>> {
    let mut join_array: Vec<Option<&Way>> = ways.iter().map(|way| Some(*way)).collect();
    let mut left = ways.len();
    let mut result = Vec::new();
    while left > 0 {
        let mut nodes: Option<Vec<i64>> = None;
        let mut joined = true;
        while joined && left > 0 {
            joined = false;
            for slot in join_array.iter_mut() {
                let Some(c) = *slot else { continue };
                if c.nodes.is_empty() {
                    *slot = None;
                    left -= 1;
                    continue;
                }
                let Some(current) = nodes.as_mut() else {
                    *slot = None;
                    left -= 1;
                    nodes = Some(c.nodes.clone());
                    continue;
                };
                let cl = c.nodes.len() - 1;
                let nl = current.len() - 1;
                let mode = if current[nl] == c.nodes[0] {
                    21
                } else if current[0] == c.nodes[cl] {
                    12
                } else if current[0] == c.nodes[0] {
                    11
                } else if current[nl] == c.nodes[cl] {
                    22
                } else {
                    0
                };
                if mode == 0 {
                    continue;
                }
                *slot = None;
                joined = true;
                left -= 1;
                let mut cn = c.nodes.clone();
                match mode {
                    21 => current.extend_from_slice(&cn[1..=cl]),
                    12 => {
                        let mut joined_nodes = cn[..cl].to_vec();
                        joined_nodes.extend_from_slice(current);
                        *current = joined_nodes;
                    }
                    _ => {
                        cn.reverse();
                        if mode == 22 {
                            current.extend_from_slice(&cn[1..=cl]);
                        } else {
                            let mut joined_nodes = cn[..cl].to_vec();
                            joined_nodes.extend_from_slice(current);
                            *current = joined_nodes;
                        }
                    }
                }
            }
        }
        if let Some(nodes) = nodes {
            result.push(nodes);
        }
    }
    result
}

fn create_polygons(ways: &[&Way]) -> Vec<PolyData> {
    let mut result = Vec::new();
    let mut to_join = Vec::new();
    for way in ways {
        if way.nodes.len() > 1 && way.nodes.first() == way.nodes.last() {
            result.push(PolyData::new(way.nodes.clone()));
        } else {
            to_join.push(*way);
        }
    }
    for nodes in join_ways(&to_join) {
        result.push(PolyData::new(nodes));
    }
    result
}

/// `Multipolygon.findOuterPolygon`: index of the outer polygon that contains an inner one.
fn find_outer_polygon(
    inner: &PolyData,
    outer_polygons: &[PolyData],
    coords: &Coords,
) -> Option<usize> {
    let inner_box = inner.bounds(coords);
    let mut inside_polygon = None;
    let mut intersecting_polygon = None;
    let mut inside_count = 0;
    let mut intersecting_count = 0;
    for (index, outer) in outer_polygons.iter().enumerate() {
        let outer_box = outer.bounds(coords);
        if outer_box.contains_rect(inner_box) {
            inside_polygon = Some(index);
            inside_count += 1;
        } else if outer_box.intersects(inner_box) {
            intersecting_polygon = Some(index);
            intersecting_count += 1;
        }
    }
    if inside_count == 1 {
        return inside_polygon;
    } else if intersecting_count == 1 {
        return intersecting_polygon;
    }
    let mut result: Option<usize> = None;
    for (index, combined) in outer_polygons.iter().enumerate() {
        if combined.contains(inner, coords) != Intersection::Outside
            && (result.is_none()
                || outer_polygons[result.unwrap()].contains(combined, coords)
                    == Intersection::Inside)
        {
            result = Some(index);
        }
    }
    result
}

fn add_inner_to_outers(
    inner_polygons: Vec<PolyData>,
    outer_polygons: Vec<PolyData>,
    coords: &Coords,
) -> Vec<PolyData> {
    if inner_polygons.is_empty() {
        outer_polygons
    } else if outer_polygons.len() == 1 {
        let mut combined = outer_polygons.into_iter().next().expect("one outer");
        combined.inners.extend(inner_polygons);
        vec![combined]
    } else {
        let mut combined: Vec<PolyData> = outer_polygons.to_vec();
        for inner in inner_polygons {
            let index = find_outer_polygon(&inner, &combined, coords).unwrap_or(0);
            combined[index].inners.push(inner);
        }
        combined
    }
}

/// `Geometry.multipolygonArea`: the area of a multipolygon relation in the given projection.
/// `None` when a member is missing (an incomplete relation).
pub fn relation_area(
    data_set: &DataSet,
    relation: &Relation,
    projection: &Projection,
) -> Option<f64> {
    let coords: Coords = data_set
        .nodes
        .iter()
        .map(|node| (node.id, (node.lat, node.lon)))
        .collect();

    let mut outer_ways: Vec<&Way> = Vec::new();
    let mut inner_ways: Vec<&Way> = Vec::new();
    for (kind, id, role) in &relation.members {
        let exists = match kind.as_str() {
            "node" => data_set.node(*id).is_some(),
            "way" => data_set.way(*id).is_some(),
            "relation" => data_set.relation(*id).is_some(),
            _ => false,
        };
        if !exists {
            // hasIncompleteMembers()
            return None;
        }
        if kind != "way" {
            continue;
        }
        let way = data_set.way(*id).expect("checked above");
        if way.nodes.len() < 2 || way.nodes.iter().any(|node| !coords.contains_key(node)) {
            continue;
        }
        if role == "inner" {
            inner_ways.push(way);
        } else if role.is_empty() || role == "outer" {
            outer_ways.push(way);
        }
    }

    let inner_polygons = create_polygons(&inner_ways);
    let outer_polygons = create_polygons(&outer_ways);
    let combined = if outer_polygons.is_empty() {
        Vec::new()
    } else {
        add_inner_to_outers(inner_polygons, outer_polygons, &coords)
    };
    Some(
        combined
            .iter()
            .map(|polygon| polygon.area(&coords, projection))
            .sum(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    /// Values recorded from JOSM's `Geometry.computeArea` (AreaOracle) on
    /// `rust/fixtures/multipolygon-area.osm`.
    #[test]
    fn multipolygon_areas_match_josm() {
        let data_set = crate::osm::open_file(Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../fixtures/multipolygon-area.osm"
        )))
        .unwrap();
        let projection = crate::search::epsg54008().unwrap();
        for (id, expected) in [
            (201, 542220.5314941406),
            (202, 510115.1984863281),
            (203, 1863789.8352050781),
        ] {
            let relation = data_set.relation(id).unwrap();
            let area = relation_area(&data_set, relation, projection).unwrap();
            assert!((area - expected).abs() < 1e-6, "{id}: {area} != {expected}");
        }
        assert_eq!(
            relation_area(&data_set, data_set.relation(204).unwrap(), projection),
            None
        );
    }
}
