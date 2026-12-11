//! Geometry for the MapCSS spatial selectors (`∈`/`⊆`, `⊇`, `⧉`).
//!
//! The validation stylesheets only need containment and boundary-crossing
//! tests between areas on a country extract, so the polygons are kept in
//! lon/lat (topology is unaffected by the small map projection) and the
//! even-odd rule is used like Java's `Area` with `WIND_EVEN_ODD`.

use std::sync::Arc;

use crate::mapcss::data::{DataSet, Prim};

type Point = (f64, f64);

/// `Way.isArea()` / `IRelation.isMultipolygon()`: a closed way with at least
/// four nodes, or a complete multipolygon/boundary relation.
pub fn is_area(ds: &DataSet, prim: Prim) -> bool {
    ds.area_flag(prim)
}

/// Every ring of an area (outer and inner), closed.
pub fn rings(ds: &DataSet, prim: Prim) -> Vec<Vec<Point>> {
    let (outer, inner) = &*rings_split(ds, prim);
    outer.iter().chain(inner).cloned().collect()
}

/// Outer and inner rings of an area separately (JOSM's `Multipolygon` splits
/// them; inner rings are holes for containment tests). Shared with the ring
/// cache, so a cache hit is an `Arc` bump instead of a deep copy.
fn rings_split(ds: &DataSet, prim: Prim) -> Arc<(Vec<Vec<Point>>, Vec<Vec<Point>>)> {
    let key = match prim {
        Prim::Node(_) => {
            return Arc::new((Vec::new(), Vec::new()));
        }
        Prim::Way(id) => (0u8, id),
        Prim::Relation(id) => (1u8, id),
    };
    let cache = ds.ring_cache();
    if let Some(cached) = cache.lock().ok().and_then(|cache| cache.get(&key).cloned()) {
        return cached;
    }
    let computed = Arc::new(rings_split_uncached(ds, prim));
    if let Ok(mut cache) = cache.lock() {
        cache.insert(key, computed.clone());
    }
    computed
}

fn rings_split_uncached(ds: &DataSet, prim: Prim) -> (Vec<Vec<Point>>, Vec<Vec<Point>>) {
    match prim {
        Prim::Way(id) => (
            ds.way(id)
                .map(|way| vec![node_ring(ds, &way.nodes)])
                .unwrap_or_default(),
            Vec::new(),
        ),
        Prim::Relation(id) => {
            let Some(relation) = ds.relation(id) else {
                return (Vec::new(), Vec::new());
            };
            let mut outer_sequences: Vec<Vec<i64>> = Vec::new();
            let mut inner_sequences: Vec<Vec<i64>> = Vec::new();
            for (kind, member, role) in &relation.members {
                if kind != "way" {
                    continue;
                }
                let Some(way) = ds.way(*member) else {
                    continue;
                };
                if role == "inner" {
                    inner_sequences.push(way.nodes.clone());
                } else if role == "outer" || role.is_empty() {
                    outer_sequences.push(way.nodes.clone());
                }
            }
            let convert = |sequences: Vec<Vec<i64>>| -> Vec<Vec<Point>> {
                join_rings(sequences)
                    .into_iter()
                    .map(|nodes| node_ring(ds, &nodes))
                    .filter(|ring| ring.len() >= 3)
                    .collect()
            };
            (convert(outer_sequences), convert(inner_sequences))
        }
        Prim::Node(_) => (Vec::new(), Vec::new()),
    }
}

/// Whether `prim` is a member of `relation` (JOSM's `filterInsideMultipolygon`
/// ignores the multipolygon's own members).
pub fn is_member(ds: &DataSet, relation: Prim, prim: Prim) -> bool {
    let Prim::Relation(relation_id) = relation else {
        return false;
    };
    let (kind, member) = match prim {
        Prim::Node(id) => (0u8, id),
        Prim::Way(id) => (1, id),
        Prim::Relation(id) => (2, id),
    };
    // The member -> relations index is built for the MapCSS parent selectors;
    // looking the primitive up there is O(parents) instead of scanning every
    // member of a country-sized multipolygon (each building query sees dozens
    // of those).
    ds.member_relations()
        .get(&(kind, member))
        .is_some_and(|relations| relations.contains(&relation_id))
}

fn node_ring(ds: &DataSet, nodes: &[i64]) -> Vec<Point> {
    let mut ring: Vec<Point> = nodes
        .iter()
        .filter_map(|id| ds.node(*id))
        .map(|node| (node.lon, node.lat))
        .collect();
    if ring.len() >= 3 && ring.first() != ring.last() {
        ring.push(ring[0]);
    }
    ring
}

/// Joins way node sequences whose ends meet, the same idea as
/// `Multipolygon.joinWays` (one ring at a time).
fn join_rings(mut sequences: Vec<Vec<i64>>) -> Vec<Vec<i64>> {
    let mut out = Vec::new();
    while let Some(mut current) = sequences.pop() {
        loop {
            let last = current.last().copied();
            let first = current.first().copied();
            let mut found: Option<(usize, bool, bool)> = None; // index, reverse, append
            for (index, other) in sequences.iter().enumerate() {
                let (Some(a), Some(b)) = (other.first().copied(), other.last().copied()) else {
                    continue;
                };
                if last == Some(a) {
                    found = Some((index, false, true));
                    break;
                }
                if last == Some(b) {
                    found = Some((index, true, true));
                    break;
                }
                if first == Some(b) {
                    found = Some((index, false, false));
                    break;
                }
                if first == Some(a) {
                    found = Some((index, true, false));
                    break;
                }
            }
            let Some((index, reverse, append)) = found else {
                break;
            };
            let mut other = sequences.remove(index);
            if reverse {
                other.reverse();
            }
            if append {
                current.extend_from_slice(&other[1..]);
            } else {
                other.pop();
                other.extend_from_slice(&current);
                current = other;
            }
        }
        out.push(current);
    }
    out
}

/// Even-odd point in a ring collection.
pub fn point_in_rings(rings: &[Vec<Point>], lon: f64, lat: f64) -> bool {
    rings.iter().any(|ring| point_in_ring(ring, lon, lat))
}

fn point_in_ring(ring: &[Point], lon: f64, lat: f64) -> bool {
    let mut inside = false;
    for pair in ring.windows(2) {
        let (x1, y1) = pair[0];
        let (x2, y2) = pair[1];
        if (y1 > lat) != (y2 > lat) && lon < (x2 - x1) * (lat - y1) / (y2 - y1) + x1 {
            inside = !inside;
        }
    }
    inside
}

fn point_on_segment(p: Point, a: Point, b: Point) -> bool {
    let cross = (b.0 - a.0) * (p.1 - a.1) - (b.1 - a.1) * (p.0 - a.0);
    if cross.abs() > 1e-12 {
        return false;
    }
    let dot = (p.0 - a.0) * (b.0 - a.0) + (p.1 - a.1) * (b.1 - a.1);
    let len_sq = (b.0 - a.0) * (b.0 - a.0) + (b.1 - a.1) * (b.1 - a.1);
    dot >= 0.0 && dot <= len_sq
}

fn point_inside_or_boundary(rings: &[Vec<Point>], lon: f64, lat: f64) -> bool {
    // One pass per ring: the crossing count and the boundary test share the
    // segment loop instead of scanning the ring twice when the point is
    // outside.
    for ring in rings {
        let mut inside = false;
        for pair in ring.windows(2) {
            let (x1, y1) = pair[0];
            let (x2, y2) = pair[1];
            if (y1 > lat) != (y2 > lat) && lon < (x2 - x1) * (lat - y1) / (y2 - y1) + x1 {
                inside = !inside;
            }
            if point_on_segment((lon, lat), pair[0], pair[1]) {
                return true;
            }
        }
        if inside {
            return true;
        }
    }
    false
}

pub fn point_in_area(ds: &DataSet, area: Prim, lon: f64, lat: f64) -> bool {
    let rings = rings_split(ds, area);
    point_inside_or_boundary(&rings.0, lon, lat) && !point_inside_or_boundary(&rings.1, lon, lat)
}

/// `Geometry.filterInsideAnyPolygon`: every coordinate of `primitive` lies in
/// the area and the boundaries do not properly cross it.
pub fn primitive_inside(ds: &DataSet, primitive: Prim, area: Prim) -> bool {
    let area_rings = rings_split(ds, area);
    let (area_outer, area_holes) = (&area_rings.0, &area_rings.1);
    if area_outer.is_empty() {
        return false;
    }
    match primitive {
        Prim::Node(id) => ds.node(id).is_some_and(|node| {
            point_inside_or_boundary(area_outer, node.lon, node.lat)
                && !point_inside_or_boundary(area_holes, node.lon, node.lat)
        }),
        Prim::Way(_) | Prim::Relation(_) => {
            let candidate_rings = rings_split(ds, primitive);
            let candidate = &candidate_rings.0;
            if candidate.is_empty() || area_outer.is_empty() {
                return false;
            }
            let all_inside = candidate.iter().flatten().all(|(lon, lat)| {
                point_inside_or_boundary(area_outer, *lon, *lat)
                    && !point_inside_or_boundary(area_holes, *lon, *lat)
            });
            all_inside && !rings_cross(candidate, area_outer)
        }
    }
}

fn orientation(a: Point, b: Point, c: Point) -> f64 {
    (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0)
}

fn segments_properly_cross(a: Point, b: Point, c: Point, d: Point) -> bool {
    let o1 = orientation(a, b, c);
    let o2 = orientation(a, b, d);
    let o3 = orientation(c, d, a);
    let o4 = orientation(c, d, b);
    // Strict opposites: a shared endpoint (zero orientation) does not count.
    (o1 > 0.0) != (o2 > 0.0)
        && (o3 > 0.0) != (o4 > 0.0)
        && o1 != 0.0
        && o2 != 0.0
        && o3 != 0.0
        && o4 != 0.0
}

/// Whether two ring collections have a proper boundary crossing. Containment
/// and shared boundaries are not crossings (`Area.contains`/equal).
pub fn rings_cross(a: &[Vec<Point>], b: &[Vec<Point>]) -> bool {
    for ring_a in a {
        for segment_a in ring_a.windows(2) {
            for ring_b in b {
                for segment_b in ring_b.windows(2) {
                    if segments_properly_cross(
                        segment_a[0],
                        segment_a[1],
                        segment_b[0],
                        segment_b[1],
                    ) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// Whether the area `outer` fully contains `inner` (all rings inside, no
/// proper boundary crossing).
pub fn area_contains(ds: &DataSet, outer: Prim, inner: Prim) -> bool {
    if let (Some(a), Some(b)) = (bounds(ds, outer), bounds(ds, inner))
        && (b.0 < a.0 - 1e-12
            || b.1 < a.1 - 1e-12
            || b.2 > a.2 + 1e-12
            || b.3 > a.3 + 1e-12)
    {
        return false;
    }
    let outer_rings = rings_split(ds, outer);
    let inner_rings = rings_split(ds, inner);
    let (outer_rings, outer_holes) = (&outer_rings.0, &outer_rings.1);
    let inner_rings = &inner_rings.0;
    if outer_rings.is_empty() || inner_rings.is_empty() {
        return false;
    }
    let all_inside = inner_rings.iter().flatten().all(|(lon, lat)| {
        point_inside_or_boundary(outer_rings, *lon, *lat)
            && !point_inside_or_boundary(outer_holes, *lon, *lat)
    });
    all_inside && !rings_cross(inner_rings, outer_rings)
}

/// Java `Geometry.polygonIntersection`: CROSSING when the areas overlap but
/// neither contains the other. Multipolygons with disjoint parts can overlap
/// without crossing boundaries, so containment is tested first.
/// Containment using outer rings only: JOSM's crossing test builds the
/// multipolygon `Area` from `getCombinedPolygons`, which treats a `building:part`
/// inside the outer boundary as inside even when it overlaps an inner ring.
fn area_contains_outer(ds: &DataSet, outer: Prim, inner: Prim) -> bool {
    // Necessary condition first: the inner primitive's box must fit in the
    // outer one. For nested areas this rejects the wrong direction before any
    // ring walk (the same guard `area_contains` uses).
    if let (Some(a), Some(b)) = (bounds(ds, outer), bounds(ds, inner))
        && (b.0 < a.0 - 1e-12
            || b.1 < a.1 - 1e-12
            || b.2 > a.2 + 1e-12
            || b.3 > a.3 + 1e-12)
    {
        return false;
    }
    let outer_rings = rings_split(ds, outer);
    let inner_rings = rings_split(ds, inner);
    let outer_rings = &outer_rings.0;
    let inner_rings = &inner_rings.0;
    if outer_rings.is_empty() || inner_rings.is_empty() {
        return false;
    }
    let all_inside = inner_rings
        .iter()
        .flatten()
        .all(|(lon, lat)| point_inside_or_boundary(outer_rings, *lon, *lat));
    all_inside && !rings_cross(inner_rings, outer_rings)
}

pub fn areas_cross(ds: &DataSet, a: Prim, b: Prim) -> bool {
    if let (Some(a_bounds), Some(b_bounds)) = (bounds(ds, a), bounds(ds, b))
        && !(a_bounds.0 < b_bounds.2
            && a_bounds.2 > b_bounds.0
            && a_bounds.1 < b_bounds.3
            && a_bounds.3 > b_bounds.1)
    {
        return false;
    }
    if area_contains_outer(ds, a, b) || area_contains_outer(ds, b, a) {
        return false;
    }
    let a_rings = rings_split(ds, a);
    let b_rings = rings_split(ds, b);
    let (a_rings, a_holes) = (&a_rings.0, &a_rings.1);
    let (b_rings, b_holes) = (&b_rings.0, &b_rings.1);
    if a_rings.is_empty() || b_rings.is_empty() {
        return false;
    }
    if rings_cross(a_rings, b_rings) {
        return true;
    }
    let strictly_inside = |outer: &[Vec<Point>], holes: &[Vec<Point>], lon: f64, lat: f64| {
        // `point_inside_or_boundary(outer)` is implied by `point_in_rings`, so
        // only the strictly-inside and not-on-boundary tests remain.
        point_in_rings(outer, lon, lat)
            && !point_in_rings(holes, lon, lat)
            && !outer
                .iter()
                .any(|ring| ring.windows(2).any(|pair| point_on_segment((lon, lat), pair[0], pair[1])))
    };
    a_rings
        .iter()
        .flatten()
        .any(|(lon, lat)| strictly_inside(b_rings, b_holes, *lon, *lat))
        || b_rings
            .iter()
            .flatten()
            .any(|(lon, lat)| strictly_inside(a_rings, a_holes, *lon, *lat))
}

/// Bounding box of a primitive (lon min, lat min, lon max, lat max).
pub fn bounds(ds: &DataSet, prim: Prim) -> Option<(f64, f64, f64, f64)> {
    ds.primitive_bounds(prim)
}

/// Whether `outer`'s bounding box contains `inner`'s. A cheap necessary
/// condition for the containment selectors, checked before tag conditions.
pub fn bounds_contain(outer: (f64, f64, f64, f64), inner: (f64, f64, f64, f64)) -> bool {
    inner.0 >= outer.0 - 1e-12
        && inner.1 >= outer.1 - 1e-12
        && inner.2 <= outer.2 + 1e-12
        && inner.3 <= outer.3 + 1e-12
}
