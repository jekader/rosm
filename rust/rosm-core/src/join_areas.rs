//! Headless core of JOSM's `JoinAreasAction` (`src/org/openstreetmap/josm/actions/JoinAreasAction.java`):
//! the polygon assembly that turns the boundary ways of joined areas into oriented rings and
//! nested multipolygons, plus the command side (`join`) that inserts intersections, splits the
//! ways there, reassembles the rings and fixes the relations.
//!
//! Ported: `join` / `joinAreas`, `testJoin`, `removeDuplicateNodes`, `Geometry.addIntersections`
//! (with `Line2D.linesIntersect` and the segment intersection), `removeFromAllRelations`,
//! `splitWayOnNodes` / `buildNodeChunks` (SplitWayCommand, keepFirstChunk), `markWayInsideSide`,
//! `revertDuplicateTwoNodeWays`, `WayTraverser` (`walk`, `leftComingWay`),
//! `findBoundaryPolygons`, `fixTouchingPolygons`, `findPolygons` / `findOuterWaysImpl`,
//! `wayInsideWay`, `keepOlder`, `joinPolygon` / `joinWays` / `joinOrientedWays`,
//! `addOwnMultipolygonRelation`, `fixRelations`, `stripTags`,
//! `CreateMultipolygonAction.removeTagsFromWaysIfNeeded` and `Geometry.nodeInsidePolygon`.
//!
//! Coordinates are EPSG:3857 values (the projection the recordings use); the assembly helpers
//! take point-index lists, the command side works on a [`DataSet`].

use std::cmp::Ordering;
use std::collections::{BTreeSet, HashMap, HashSet};

use crate::model::{DataSet, IdGenerator, Member, Node, Relation, Tags, Way};

/// A projected coordinate (JOSM `EastNorth`): (east, north).
pub type Point = (f64, f64);

/// An error with the Java message (the original throws `IllegalArgumentException` or
/// `JosmRuntimeException`).
#[derive(Debug, PartialEq, Eq)]
pub struct JoinError(pub String);

impl std::fmt::Display for JoinError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for JoinError {}

/// `JoinAreasAction.WayInPolygon`: a way and which side is "inside".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WayInPolygon {
    pub way: usize,
    pub inside_to_the_right: bool,
}

/// `JoinAreasAction.AssembledPolygon`: an oriented ring assembled from ways.
#[derive(Clone, Debug)]
pub struct AssembledPolygon {
    pub ways: Vec<WayInPolygon>,
}

impl AssembledPolygon {
    pub fn new(ways: Vec<WayInPolygon>) -> Self {
        Self { ways }
    }

    /// `getNodes`: the ring's node sequence in orientation order (the last node of each way
    /// is repeated as the first of the next, so it is skipped).
    pub fn nodes(&self, ways: &[Vec<usize>]) -> Vec<usize> {
        let mut nodes = Vec::new();
        for way in &self.ways {
            let w = &ways[way.way];
            if way.inside_to_the_right {
                nodes.extend_from_slice(&w[..w.len().saturating_sub(1)]);
            } else {
                nodes.extend(w.iter().skip(1).rev());
            }
        }
        nodes
    }

    /// `reverse`: invert inside and outside.
    pub fn reverse(&mut self) {
        for way in &mut self.ways {
            way.inside_to_the_right = !way.inside_to_the_right;
        }
        self.ways.reverse();
    }
}

/// `JoinAreasAction.AssembledMultipolygon`: an outer ring with its inner rings.
#[derive(Clone, Debug)]
pub struct AssembledMultipolygon {
    pub outer_way: AssembledPolygon,
    pub inner_ways: Vec<AssembledPolygon>,
}

/// `JoinAreasAction.Multipolygon`: an outer way with its inner ways.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Multipolygon {
    pub outer_way: i64,
    pub inner_ways: Vec<i64>,
}

/// `collectMultipolygons`: analyses the multipolygon relations the selected ways belong to
/// and adds the ways not in any relation one by one. `Err` is the notification JOSM shows
/// before returning `null` (too complex relation input).
pub fn collect_multipolygons(
    data: &DataSet,
    selected_ways: &[i64],
) -> Result<Vec<Multipolygon>, JoinError> {
    let mut result = Vec::new();
    let mut outer_ways: Vec<i64> = Vec::new();
    let mut inner_ways: Vec<i64> = Vec::new();
    let mut processed_outer_ways: Vec<i64> = Vec::new();
    let mut processed_inner_ways: Vec<i64> = Vec::new();
    let selected: HashSet<i64> = selected_ways.iter().copied().collect();

    for relation_id in data.relation_ids() {
        let relation = data.relation(relation_id).expect("id from iterator");
        if relation.deleted {
            continue;
        }
        let is_multipolygon = relation
            .tags
            .get("type")
            .is_some_and(|t| t == "multipolygon" || t == "boundary");
        if !is_multipolygon {
            continue;
        }

        let mut has_known_outer = false;
        outer_ways.clear();
        inner_ways.clear();
        for member in &relation.members {
            if member.kind != "way" {
                continue;
            }
            if member.role.eq_ignore_ascii_case("outer") {
                outer_ways.push(member.id);
                has_known_outer |= selected.contains(&member.id);
            } else if member.role.eq_ignore_ascii_case("inner") {
                inner_ways.push(member.id);
            }
        }
        if !has_known_outer {
            continue;
        }
        if outer_ways.len() > 1 {
            return Err(JoinError(
                "Sorry. Cannot handle multipolygon relations with multiple outer ways."
                    .to_string(),
            ));
        }
        let outer_way = outer_ways[0];
        // Retain only selected inner ways.
        inner_ways.retain(|way| selected.contains(way));
        if !inner_ways.is_empty() && selected.contains(&outer_way) {
            return Err(JoinError(
                "Cannot join inner and outer ways of a multipolygon".to_string(),
            ));
        }
        if processed_outer_ways.contains(&outer_way) {
            return Err(JoinError(
                "Sorry. Cannot handle way that is outer in multiple multipolygon relations."
                    .to_string(),
            ));
        }
        if processed_inner_ways.contains(&outer_way) {
            return Err(JoinError(
                "Sorry. Cannot handle way that is both inner and outer in multipolygon relations."
                    .to_string(),
            ));
        }
        for way in &inner_ways {
            if processed_outer_ways.contains(way) {
                return Err(JoinError(
                    "Sorry. Cannot handle way that is both inner and outer in multipolygon relations."
                        .to_string(),
                ));
            }
            if processed_inner_ways.contains(way) {
                return Err(JoinError(
                    "Sorry. Cannot handle way that is inner in multiple multipolygon relations."
                        .to_string(),
                ));
            }
        }
        processed_outer_ways.push(outer_way);
        processed_inner_ways.extend(inner_ways.iter().copied());
        result.push(Multipolygon {
            outer_way,
            inner_ways: inner_ways.clone(),
        });
    }

    // Add remaining ways, not in relations.
    for way in selected_ways {
        if processed_outer_ways.contains(way) || processed_inner_ways.contains(way) {
            continue;
        }
        result.push(Multipolygon {
            outer_way: *way,
            inner_ways: Vec::new(),
        });
    }

    Ok(result)
}

/// `WayTraverser`: walks connected ways of a ring.
struct WayTraverser {
    available_ways: Vec<WayInPolygon>,
    last_way: Option<WayInPolygon>,
    last_way_reverse: bool,
}

impl WayTraverser {
    fn new(ways: Vec<WayInPolygon>) -> Self {
        Self {
            available_ways: ways,
            last_way: None,
            last_way_reverse: false,
        }
    }

    fn remove_ways(&mut self, ways: &[WayInPolygon]) {
        self.available_ways.retain(|w| !ways.contains(w));
    }

    fn remove_way(&mut self, way: WayInPolygon) {
        self.available_ways.retain(|w| *w != way);
    }

    fn set_start_way(&mut self, way: WayInPolygon) {
        self.last_way = Some(way);
        self.last_way_reverse = !way.inside_to_the_right;
    }

    fn start_new_way(&mut self) -> Option<WayInPolygon> {
        self.last_way = self.available_ways.first().copied();
        if let Some(way) = self.last_way {
            self.last_way_reverse = !way.inside_to_the_right;
        }
        self.last_way
    }

    fn head_node(&self, ways: &[Vec<usize>]) -> usize {
        let way = self.last_way.expect("walk started").way;
        let nodes = &ways[way];
        if !self.last_way_reverse {
            *nodes.last().expect("non-empty")
        } else {
            nodes[0]
        }
    }

    fn prev_node(&self, ways: &[Vec<usize>]) -> usize {
        let way = self.last_way.expect("walk started").way;
        let nodes = &ways[way];
        if !self.last_way_reverse {
            nodes[nodes.len() - 2]
        } else {
            nodes[1]
        }
    }

    /// Oriented angle (n1n2, n1n3) in [0, 2π).
    fn get_angle(points: &[Point], n1: usize, n2: usize, n3: usize) -> f64 {
        let en1 = points[n1];
        let en2 = points[n2];
        let en3 = points[n3];
        let mut angle = (en3.1 - en1.1).atan2(en3.0 - en1.0) - (en2.1 - en1.1).atan2(en2.0 - en1.0);
        while angle >= 2.0 * std::f64::consts::PI {
            angle -= 2.0 * std::f64::consts::PI;
        }
        while angle < 0.0 {
            angle += 2.0 * std::f64::consts::PI;
        }
        angle
    }

    /// `walk`: the next way making the path clockwise (the most right one, #7959).
    fn walk(&mut self, points: &[Point], ways: &[Vec<usize>]) -> Option<WayInPolygon> {
        let head_node = self.head_node(ways);
        let prev_node = self.prev_node(ways);

        let head_angle = (points[head_node].0 - points[prev_node].0)
            .atan2(points[head_node].1 - points[prev_node].1);
        let mut best_angle = 0.0;
        let mut best_way: Option<WayInPolygon> = None;
        let mut best_way_reverse = false;

        for &way in &self.available_ways {
            let nodes = &ways[way.way];
            let next_node;
            if *nodes.first().expect("non-empty") == head_node && way.inside_to_the_right {
                next_node = nodes[1];
            } else if *nodes.last().expect("non-empty") == head_node && !way.inside_to_the_right {
                next_node = nodes[nodes.len() - 2];
            } else {
                continue;
            }

            if next_node == prev_node {
                // Go back.
                self.last_way = Some(way);
                self.last_way_reverse = !way.inside_to_the_right;
                return self.last_way;
            }

            let mut angle = (points[next_node].0 - points[head_node].0)
                .atan2(points[next_node].1 - points[head_node].1)
                - head_angle;
            if angle > std::f64::consts::PI {
                angle -= 2.0 * std::f64::consts::PI;
            }
            if angle <= -std::f64::consts::PI {
                angle += 2.0 * std::f64::consts::PI;
            }

            if best_way.is_none() || angle > best_angle {
                best_way = Some(way);
                best_way_reverse = !way.inside_to_the_right;
                best_angle = angle;
            }
        }

        self.last_way = best_way;
        self.last_way_reverse = best_way_reverse;
        self.last_way
    }

    /// `leftComingWay`: another way coming to the head node from the left (#9951).
    fn left_coming_way(&mut self, points: &[Point], ways: &[Vec<usize>]) -> Option<WayInPolygon> {
        let head_node = self.head_node(ways);
        let prev_node = self.prev_node(ways);

        let mut most_left: Option<WayInPolygon> = None;
        let mut coming_to_head = false;
        let mut angle = 2.0 * std::f64::consts::PI;

        for &candidate in &self.available_ways {
            let nodes = &ways[candidate.way];
            let candidate_coming_to_head;
            let candidate_prev_node;
            if *nodes.first().expect("non-empty") == head_node {
                candidate_coming_to_head = !candidate.inside_to_the_right;
                candidate_prev_node = nodes[1];
            } else if *nodes.last().expect("non-empty") == head_node {
                candidate_coming_to_head = candidate.inside_to_the_right;
                candidate_prev_node = nodes[nodes.len() - 2];
            } else {
                continue;
            }
            if candidate_coming_to_head && Some(candidate) == self.last_way {
                continue;
            }

            let candidate_angle = Self::get_angle(points, head_node, candidate_prev_node, prev_node);

            if most_left.is_none()
                || candidate_angle < angle
                || ((candidate_angle - angle).abs() <= 1e-11 && !candidate_coming_to_head)
            {
                most_left = Some(candidate);
                coming_to_head = candidate_coming_to_head;
                angle = candidate_angle;
            }
        }

        if coming_to_head { most_left } else { None }
    }
}

fn angle_is_clockwise(common: Point, first: Point, second: Point) -> bool {
    let dy1 = first.1 - common.1;
    let dy2 = second.1 - common.1;
    let dx1 = first.0 - common.0;
    let dx2 = second.0 - common.0;
    dy1 * dx2 - dx1 * dy2 > 0.0
}

/// `Geometry.isToTheRightSideOfLine`.
fn is_to_the_right_side_of_line(p1: Point, p2: Point, p3: Point, test: Point) -> bool {
    let path_bend_to_right = angle_is_clockwise(p1, p2, p3);
    let right_of_seg1 = angle_is_clockwise(p1, p2, test);
    let right_of_seg2 = angle_is_clockwise(p2, p3, test);
    if path_bend_to_right {
        right_of_seg1 && right_of_seg2
    } else {
        !(!right_of_seg1 && !right_of_seg2)
    }
}

/// `markWayInsideSide`: orient the parts of one ring and mark which side is inside.
pub fn mark_way_inside_side(
    points: &[Point],
    ways: &[Vec<usize>],
    parts: &[usize],
    is_inner: bool,
) -> Result<Vec<WayInPolygon>, JoinError> {
    // Prepare next map.
    let mut next_way_map: HashMap<usize, usize> = HashMap::new();
    for pos in 0..parts.len() {
        let current = &ways[parts[pos]];
        let next = &ways[parts[(pos + 1) % parts.len()]];
        if current.last() != next.first() {
            return Err(JoinError("Way not circular".to_string()));
        }
        next_way_map.insert(parts[pos], parts[(pos + 1) % parts.len()]);
    }

    // Find the node with minimum y - it's guaranteed to be outer.
    let mut top_way: Option<usize> = None;
    let mut top_node: Option<usize> = None;
    let mut top_index = 0_usize;
    let mut min_y = f64::INFINITY;
    for &way in parts {
        for (pos, &node) in ways[way].iter().enumerate() {
            if points[node].1 < min_y {
                min_y = points[node].1;
                top_way = Some(way);
                top_node = Some(node);
                top_index = pos;
            }
        }
    }
    let (Some(mut top_way), Some(top_node)) = (top_way, top_node) else {
        return Err(JoinError(String::new()));
    };

    // Get the upper way and its orientation.
    let way_clockwise;
    if ways[top_way].first() == Some(&top_node) || ways[top_way].last() == Some(&top_node) {
        // Node is in split point - find the outermost way from this point.
        let head_node = top_node;
        // A fake node downwards from the head node: the division point between paths.
        let prev_node = (points[head_node].0, points[head_node].1 - 1e5);

        let mut best_way: Option<usize> = None;
        let mut best_way_next_node: Option<usize> = None;
        let mut clockwise = false;
        for &way in parts {
            if ways[way].first() == Some(&head_node) {
                let next_node = ways[way][1];
                let better = match (best_way, best_way_next_node) {
                    (None, _) => true,
                    (_, Some(best_next)) => !is_to_the_right_side_of_line(
                        prev_node,
                        points[head_node],
                        points[best_next],
                        points[next_node],
                    ),
                    _ => true,
                };
                if better {
                    best_way = Some(way);
                    clockwise = true;
                    best_way_next_node = Some(next_node);
                }
            }
            if ways[way].last() == Some(&head_node) {
                let next_node = ways[way][ways[way].len() - 2];
                let better = match (best_way, best_way_next_node) {
                    (None, _) => true,
                    (_, Some(best_next)) => !is_to_the_right_side_of_line(
                        prev_node,
                        points[head_node],
                        points[best_next],
                        points[next_node],
                    ),
                    _ => true,
                };
                if better {
                    best_way = Some(way);
                    clockwise = false;
                    best_way_next_node = Some(next_node);
                }
            }
        }
        top_way = best_way.expect("a way touches the top node");
        way_clockwise = clockwise;
    } else {
        // Node is inside way - pick the clockwise going end.
        let prev = ways[top_way][top_index - 1];
        let next = ways[top_way][top_index + 1];
        way_clockwise = angle_is_clockwise(points[prev], points[top_node], points[next]);
    }

    let mut cur_way = top_way;
    let mut cur_way_inside_to_the_right = way_clockwise ^ is_inner;
    let mut result: Vec<WayInPolygon> = Vec::new();
    loop {
        result.push(WayInPolygon {
            way: cur_way,
            inside_to_the_right: cur_way_inside_to_the_right,
        });

        let next_way = next_way_map[&cur_way];
        let prev_node = ways[cur_way][ways[cur_way].len() - 2];
        let head_node = *ways[cur_way].last().expect("non-empty");
        let next_node = ways[next_way][1];

        if next_way == top_way {
            // Full loop traversed.
            break;
        }

        // Find intersecting segments.
        let mut intersection_count = 0;
        for &way_a in parts {
            if way_a == cur_way {
                continue;
            }
            if ways[way_a].last() == Some(&head_node) {
                let way_b = next_way_map[&way_a];
                let way_a_node = ways[way_a][ways[way_a].len() - 2];
                let way_b_node = ways[way_b][1];
                let way_a_to_the_right = is_to_the_right_side_of_line(
                    points[prev_node],
                    points[head_node],
                    points[next_node],
                    points[way_a_node],
                );
                let way_b_to_the_right = is_to_the_right_side_of_line(
                    points[prev_node],
                    points[head_node],
                    points[next_node],
                    points[way_b_node],
                );
                if way_a_to_the_right != way_b_to_the_right {
                    intersection_count += 1;
                }
            }
        }

        if intersection_count % 2 != 0 {
            cur_way_inside_to_the_right = !cur_way_inside_to_the_right;
        }
        cur_way = next_way;
    }

    revert_duplicate_two_node_ways(ways, &mut result);
    Ok(result)
}

/// `revertDuplicateTwoNodeWays` (#10511).
fn revert_duplicate_two_node_ways(ways: &[Vec<usize>], parts: &mut [WayInPolygon]) {
    for i in 0..parts.len() {
        let w1 = parts[i];
        if ways[w1.way].len() != 2 {
            continue;
        }
        for j in i + 1..parts.len() {
            let w2 = parts[j];
            if ways[w2.way].len() == 2
                && w1.inside_to_the_right == w2.inside_to_the_right
                && ways[w1.way].first() == ways[w2.way].first()
                && ways[w1.way].last() == ways[w2.way].last()
            {
                parts[j].inside_to_the_right = !w2.inside_to_the_right;
            }
        }
    }
}

/// `findBoundaryPolygons`: assemble oriented rings from the prepared ways.
pub fn find_boundary_polygons(
    points: &[Point],
    ways: &[Vec<usize>],
    multigon_ways: &[WayInPolygon],
    discarded: &mut Vec<usize>,
) -> Result<Vec<AssembledPolygon>, JoinError> {
    // Remove ways that are just a point (invalid input, #9911).
    let clean: Vec<WayInPolygon> = multigon_ways
        .iter()
        .filter(|w| {
            let nodes = &ways[w.way];
            !(nodes.len() == 2 && nodes.first() == nodes.last())
        })
        .copied()
        .collect();
    let mut traverser = WayTraverser::new(clean);
    let mut result: Vec<AssembledPolygon> = Vec::new();

    while let Some(start_way) = traverser.start_new_way() {
        let mut path = vec![start_way];
        let mut start_ways: Vec<WayInPolygon> = Vec::new();
        loop {
            while let Some(left_coming) = traverser.left_coming_way(points, ways) {
                if start_ways.contains(&left_coming) {
                    break;
                }
                // Need restart traverser walk.
                path.clear();
                path.push(left_coming);
                traverser.set_start_way(left_coming);
                start_ways.push(left_coming);
                break;
            }
            let next_way = traverser
                .walk(points, ways)
                .ok_or_else(|| JoinError("Join areas internal error.".to_string()))?;
            if path[0] == next_way {
                // Path is closed.
                let ring = AssembledPolygon::new(path.clone());
                if ring.nodes(ways).len() <= 2 {
                    // Invalid ring (2 nodes) -> remove.
                    traverser.remove_ways(&path);
                    for way in &path {
                        discarded.push(way.way);
                    }
                } else {
                    result.push(ring);
                    traverser.remove_ways(&path);
                }
                break;
            }
            if let Some(index) = path.iter().position(|w| *w == next_way) {
                // Inner loop -> remove.
                while path.len() > index {
                    let current_way = path[index];
                    discarded.push(current_way.way);
                    traverser.remove_way(current_way);
                    path.remove(index);
                }
                traverser.set_start_way(path[index - 1]);
            } else {
                path.push(next_way);
            }
        }
    }

    fix_touching_polygons(points, ways, result)
}

/// `fixTouchingPolygons`: split rings that touch themselves into simple rings.
pub fn fix_touching_polygons(
    points: &[Point],
    ways: &[Vec<usize>],
    polygons: Vec<AssembledPolygon>,
) -> Result<Vec<AssembledPolygon>, JoinError> {
    let mut new_polygons = Vec::new();
    for mut ring in polygons {
        ring.reverse();
        let mut traverser = WayTraverser::new(ring.ways);
        while let Some(start_way) = traverser.start_new_way() {
            let mut simple_ring_ways = vec![start_way];
            loop {
                let next_way = traverser
                    .walk(points, ways)
                    .ok_or_else(|| JoinError("Join areas internal error.".to_string()))?;
                if next_way == start_way {
                    break;
                }
                simple_ring_ways.push(next_way);
            }
            traverser.remove_ways(&simple_ring_ways);
            let mut simple_ring = AssembledPolygon::new(simple_ring_ways);
            simple_ring.reverse();
            new_polygons.push(simple_ring);
        }
    }
    Ok(new_polygons)
}

/// `Geometry.nodeInsidePolygon`, on projected coordinates.
fn node_inside_polygon(point: Point, polygon: &[usize], points: &[Point]) -> bool {
    if polygon.len() < 2 {
        return false;
    }
    let mut old_point = *polygon.last().expect("non-empty");
    let mut inside = false;
    for &new_point in polygon {
        if new_point == old_point {
            continue;
        }
        let (p1, p2) = if points[new_point].1 > points[old_point].1 {
            (old_point, new_point)
        } else {
            (new_point, old_point)
        };
        let p_en = point;
        let op_en = points[old_point];
        let np_en = points[new_point];
        let p1_en = points[p1];
        let p2_en = points[p2];
        if (np_en.1 < p_en.1) == (p_en.1 <= op_en.1)
            && (p_en.0 - p1_en.0) * (p2_en.1 - p1_en.1)
                < (p2_en.0 - p1_en.0) * (p_en.1 - p1_en.1)
        {
            inside = !inside;
        }
        old_point = new_point;
    }
    inside
}

/// `wayInsideWay`: whether one assembled ring lies inside another.
pub fn way_inside_way(
    points: &[Point],
    ways: &[Vec<usize>],
    inside: &AssembledPolygon,
    outside: &AssembledPolygon,
) -> bool {
    let outside_nodes: HashSet<usize> = outside.nodes(ways).into_iter().collect();
    let inside_nodes = inside.nodes(ways);
    for inside_node in inside_nodes {
        if !outside_nodes.contains(&inside_node) {
            // Simply test the one node.
            return node_inside_polygon(points[inside_node], &outside.nodes(ways), points);
        }
    }
    // All nodes shared.
    false
}

struct PolygonLevel {
    level: usize,
    pol: AssembledMultipolygon,
}

/// `findPolygons`: outer and inner multipolygons from the assembled boundaries.
pub fn find_polygons(
    points: &[Point],
    ways: &[Vec<usize>],
    boundaries: &[AssembledPolygon],
) -> Vec<AssembledMultipolygon> {
    let levels = find_outer_ways_impl(points, ways, 0, boundaries);
    levels
        .into_iter()
        .filter(|pol| pol.level % 2 == 0)
        .map(|pol| pol.pol)
        .collect()
}

/// `findOuterWaysImpl`: collect outer ways and their inner ways by nesting level.
fn find_outer_ways_impl(
    points: &[Point],
    ways: &[Vec<usize>],
    level: usize,
    boundary_ways: &[AssembledPolygon],
) -> Vec<PolygonLevel> {
    let mut result = Vec::new();
    for (i, outer_way) in boundary_ways.iter().enumerate() {
        let mut outer_good = true;
        let mut inner_candidates: Vec<AssembledPolygon> = Vec::new();
        for (j, inner_way) in boundary_ways.iter().enumerate() {
            if i == j {
                continue;
            }
            if way_inside_way(points, ways, outer_way, inner_way) {
                outer_good = false;
                break;
            } else if way_inside_way(points, ways, inner_way, outer_way) {
                inner_candidates.push(inner_way.clone());
            }
        }
        if !outer_good {
            continue;
        }

        let mut pol = AssembledMultipolygon {
            outer_way: outer_way.clone(),
            inner_ways: Vec::new(),
        };

        if !inner_candidates.is_empty() {
            let inner_list = find_outer_ways_impl(points, ways, level + 1, &inner_candidates);
            for pl in &inner_list {
                if pl.level == level + 1 {
                    pol.inner_ways.push(pl.pol.outer_way.clone());
                }
            }
            result.extend(inner_list);
        }

        result.push(PolygonLevel { level, pol });
    }
    result
}

// ---------------------------------------------------------------------------
// Command side: `JoinAreasAction.join` / `joinAreas` and its helpers.
// ---------------------------------------------------------------------------

const EARTH_RADIUS: f64 = 6_378_137.0;

/// EPSG:3857 EastNorth of a WGS84 coordinate (the projection the recordings use).
pub fn project(lat: f64, lon: f64) -> Point {
    (
        lon.to_radians() * EARTH_RADIUS,
        (std::f64::consts::FRAC_PI_4 + lat.to_radians() / 2.0).tan().ln() * EARTH_RADIUS,
    )
}

/// Inverse of [`project`].
pub fn unproject((x, y): Point) -> (f64, f64) {
    let lon = (x / EARTH_RADIUS).to_degrees();
    let lat = (2.0 * (y / EARTH_RADIUS).exp().atan() - std::f64::consts::FRAC_PI_2).to_degrees();
    (lat, lon)
}

/// What a join-areas command produced.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct JoinAreasOutcome {
    /// The multipolygon relation created for inner rings, when the result needed one.
    pub relation: Option<i64>,
    /// The outer and inner ways of the result, in polygon order.
    pub ways: Vec<i64>,
}

/// A `WayInPolygon` that refers to a dataset way id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WayInPolygonId {
    pub way: i64,
    pub inside_to_the_right: bool,
}

fn is_new(id: i64) -> bool {
    id <= 0
}

fn internal_error() -> JoinError {
    JoinError("Join areas internal error.".to_string())
}

/// `NodePositionComparator`: coordinates within the server precision compare equal,
/// otherwise latitude first, then longitude.
fn position_cmp(a: (f64, f64), b: (f64, f64)) -> Ordering {
    const HALF_PRECISION: f64 = 5e-8;
    if (a.0 - b.0).abs() <= HALF_PRECISION && (a.1 - b.1).abs() <= HALF_PRECISION {
        return Ordering::Equal;
    }
    let lat = a.0.total_cmp(&b.0);
    if lat != Ordering::Equal {
        lat
    } else {
        a.1.total_cmp(&b.1)
    }
}

/// The `TreeMap<Node, Node>` of `removeDuplicateNodes`, keyed by position with the
/// comparator above.
#[derive(Default)]
struct PositionMap(Vec<((f64, f64), i64)>);

impl PositionMap {
    fn get(&self, key: (f64, f64)) -> Option<i64> {
        let mut low = 0usize;
        let mut high = self.0.len();
        while low < high {
            let mid = (low + high) / 2;
            match position_cmp(key, self.0[mid].0) {
                Ordering::Less => high = mid,
                Ordering::Greater => low = mid + 1,
                Ordering::Equal => return Some(self.0[mid].1),
            }
        }
        None
    }

    fn put(&mut self, key: (f64, f64), value: i64) {
        let mut low = 0usize;
        let mut high = self.0.len();
        while low < high {
            let mid = (low + high) / 2;
            match position_cmp(key, self.0[mid].0) {
                Ordering::Less => high = mid,
                Ordering::Greater => low = mid + 1,
                Ordering::Equal => {
                    self.0[mid].1 = value;
                    return;
                }
            }
        }
        self.0.insert(low, (key, value));
    }
}

/// `java.awt.geom.Line2D.relativeCCW`.
fn relative_ccw(x1: f64, y1: f64, x2: f64, y2: f64, px: f64, py: f64) -> i32 {
    let x2 = x2 - x1;
    let y2 = y2 - y1;
    let px = px - x1;
    let py = py - y1;
    let mut ccw = px * y2 - py * x2;
    if ccw == 0.0 {
        ccw = px * x2 + py * y2;
        if ccw > 0.0 {
            let px = px - x2;
            let py = py - y2;
            ccw = px * x2 + py * y2;
            if ccw < 0.0 {
                ccw = 0.0;
            }
        }
    }
    if ccw < 0.0 {
        -1
    } else if ccw > 0.0 {
        1
    } else {
        0
    }
}

/// `java.awt.geom.Line2D.linesIntersect`.
#[allow(clippy::too_many_arguments)]
fn lines_intersect(x1: f64, y1: f64, x2: f64, y2: f64, x3: f64, y3: f64, x4: f64, y4: f64) -> bool {
    relative_ccw(x1, y1, x2, y2, x3, y3) * relative_ccw(x1, y1, x2, y2, x4, y4) <= 0
        && relative_ccw(x3, y3, x4, y4, x1, y1) * relative_ccw(x3, y3, x4, y4, x2, y2) <= 0
}

/// `Geometry.getSegmentSegmentIntersection`.
fn segment_segment_intersection(p1: Point, p2: Point, p3: Point, p4: Point) -> Option<Point> {
    let (x1, y1) = p1;
    let (x2, y2) = p2;
    let (x3, y3) = p3;
    let (x4, y4) = p4;
    if !lines_intersect(x1, y1, x2, y2, x3, y3, x4, y4) {
        return None;
    }
    let a1 = x2 - x1;
    let b1 = x3 - x4;
    let c1 = x3 - x1;
    let a2 = y2 - y1;
    let b2 = y3 - y4;
    let c2 = y3 - y1;
    let det = a1 * b2 - a2 * b1;
    let uu = b2 * c1 - b1 * c2;
    let vv = a1 * c2 - a2 * c1;
    let mag = uu.abs() + vv.abs();
    if det.abs() > 1e-12 * mag {
        let mut u = uu / det;
        let v = vv / det;
        if u > -1e-8 && u < 1.0 + 1e-8 && v > -1e-8 && v < 1.0 + 1e-8 {
            if u < 0.0 {
                u = 0.0;
            }
            if u > 1.0 {
                u = 1.0;
            }
            return Some((x1 + a1 * u, y1 + a2 * u));
        }
        None
    } else {
        None
    }
}

fn push_unique(nodes: &mut Vec<i64>, node: i64) {
    if !nodes.contains(&node) {
        nodes.push(node);
    }
}

fn bounds_intersect(a: (f64, f64, f64, f64), b: (f64, f64, f64, f64)) -> bool {
    // (min_lat, min_lon, max_lat, max_lon), inclusive like BBox.intersects.
    a.0 <= b.2 && a.2 >= b.0 && a.1 <= b.3 && a.3 >= b.1
}

/// `Geometry.addIntersections`: insert a node at every segment intersection of the ways.
/// Returns the intersection nodes in insertion order. In `test` mode it stops at the first
/// intersection (JOSM's `testJoin`) but still allocates the node id, like the original.
fn add_intersections(
    data: &mut DataSet,
    ids: &mut IdGenerator,
    ways: &[i64],
    test: bool,
) -> Vec<i64> {
    let n = ways.len();
    if n == 0 {
        return Vec::new();
    }
    let mut new_nodes: Vec<Vec<i64>> = ways
        .iter()
        .map(|way| data.way(*way).expect("starting way exists").nodes.clone())
        .collect();
    let mut coords: HashMap<i64, (f64, f64)> = HashMap::new();
    for node in data.nodes.values() {
        coords.insert(node.id, (node.lat, node.lon));
    }
    let mut way_bounds: Vec<(f64, f64, f64, f64)> = Vec::with_capacity(n);
    for nodes in &new_nodes {
        let mut bounds = (
            f64::INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NEG_INFINITY,
        );
        for id in nodes {
            let (lat, lon) = coords[id];
            bounds.0 = bounds.0.min(lat);
            bounds.1 = bounds.1.min(lon);
            bounds.2 = bounds.2.max(lat);
            bounds.3 = bounds.3.max(lon);
        }
        way_bounds.push(bounds);
    }
    let mut changed = vec![false; n];
    let mut intersection_nodes: Vec<i64> = Vec::new();
    let mut pending: Vec<(i64, f64, f64)> = Vec::new();

    for seg1_way in 0..n {
        for seg2_way in seg1_way..n {
            if !bounds_intersect(way_bounds[seg1_way], way_bounds[seg2_way]) {
                continue;
            }
            if seg1_way == seg2_way {
                let mut list = std::mem::take(&mut new_nodes[seg1_way]);
                let mut seg1_pos = 0usize;
                while seg1_pos + 1 < list.len() {
                    let mut seg2_pos = seg1_pos + 2;
                    while seg2_pos + 1 < list.len() {
                        let seg1_node1 = list[seg1_pos];
                        let seg1_node2 = list[seg1_pos + 1];
                        let seg2_node1 = list[seg2_pos];
                        let seg2_node2 = list[seg2_pos + 1];
                        let mut common = 0;
                        if seg1_node1 == seg2_node1 || seg1_node1 == seg2_node2 {
                            common += 1;
                            if !(seg1_pos == 0 && seg2_pos == list.len() - 2) {
                                push_unique(&mut intersection_nodes, seg1_node1);
                            }
                        }
                        if seg1_node2 == seg2_node1 || seg1_node2 == seg2_node2 {
                            common += 1;
                            push_unique(&mut intersection_nodes, seg1_node2);
                        }
                        if common == 0 {
                            if let Some(intersection) = segment_segment_intersection(
                                project(coords[&seg1_node1].0, coords[&seg1_node1].1),
                                project(coords[&seg1_node2].0, coords[&seg1_node2].1),
                                project(coords[&seg2_node1].0, coords[&seg2_node1].1),
                                project(coords[&seg2_node2].0, coords[&seg2_node2].1),
                            ) {
                                let (lat, lon) = unproject(intersection);
                                let new_id = ids.new_node();
                                coords.insert(new_id, (lat, lon));
                                let mut int_node = new_id;
                                let mut insert1 = false;
                                let mut insert2 = false;
                                let position = (lat, lon);
                                if position_cmp(position, coords[&seg1_node1]) == Ordering::Equal
                                {
                                    int_node = seg1_node1;
                                } else if position_cmp(position, coords[&seg1_node2])
                                    == Ordering::Equal
                                {
                                    int_node = seg1_node2;
                                } else {
                                    insert1 = true;
                                }
                                if position_cmp(position, coords[&seg2_node1]) == Ordering::Equal
                                {
                                    int_node = seg2_node1;
                                } else if position_cmp(position, coords[&seg2_node2])
                                    == Ordering::Equal
                                {
                                    int_node = seg2_node2;
                                } else {
                                    insert2 = true;
                                }
                                if test {
                                    push_unique(&mut intersection_nodes, int_node);
                                    return intersection_nodes;
                                }
                                if insert1 {
                                    list.insert(seg1_pos + 1, int_node);
                                    changed[seg1_way] = true;
                                    seg2_pos += 1;
                                }
                                if insert2 {
                                    list.insert(seg2_pos + 1, int_node);
                                    changed[seg1_way] = true;
                                    seg2_pos += 1;
                                }
                                push_unique(&mut intersection_nodes, int_node);
                                if int_node == new_id {
                                    pending.push((new_id, lat, lon));
                                }
                            }
                        } else if test && !intersection_nodes.is_empty() {
                            return intersection_nodes;
                        }
                        seg2_pos += 1;
                    }
                    seg1_pos += 1;
                }
                new_nodes[seg1_way] = list;
            } else {
                let mut list1 = std::mem::take(&mut new_nodes[seg1_way]);
                let mut list2 = std::mem::take(&mut new_nodes[seg2_way]);
                let mut seg1_pos = 0usize;
                while seg1_pos + 1 < list1.len() {
                    let mut seg2_pos = 0usize;
                    while seg2_pos + 1 < list2.len() {
                        let seg1_node1 = list1[seg1_pos];
                        let seg1_node2 = list1[seg1_pos + 1];
                        let seg2_node1 = list2[seg2_pos];
                        let seg2_node2 = list2[seg2_pos + 1];
                        let mut common = 0;
                        if seg1_node1 == seg2_node1 || seg1_node1 == seg2_node2 {
                            common += 1;
                            push_unique(&mut intersection_nodes, seg1_node1);
                        }
                        if seg1_node2 == seg2_node1 || seg1_node2 == seg2_node2 {
                            common += 1;
                            push_unique(&mut intersection_nodes, seg1_node2);
                        }
                        if common == 0 {
                            if let Some(intersection) = segment_segment_intersection(
                                project(coords[&seg1_node1].0, coords[&seg1_node1].1),
                                project(coords[&seg1_node2].0, coords[&seg1_node2].1),
                                project(coords[&seg2_node1].0, coords[&seg2_node1].1),
                                project(coords[&seg2_node2].0, coords[&seg2_node2].1),
                            ) {
                                let (lat, lon) = unproject(intersection);
                                let new_id = ids.new_node();
                                coords.insert(new_id, (lat, lon));
                                let mut int_node = new_id;
                                let mut insert1 = false;
                                let mut insert2 = false;
                                let position = (lat, lon);
                                if position_cmp(position, coords[&seg1_node1]) == Ordering::Equal
                                {
                                    int_node = seg1_node1;
                                } else if position_cmp(position, coords[&seg1_node2])
                                    == Ordering::Equal
                                {
                                    int_node = seg1_node2;
                                } else {
                                    insert1 = true;
                                }
                                if position_cmp(position, coords[&seg2_node1]) == Ordering::Equal
                                {
                                    int_node = seg2_node1;
                                } else if position_cmp(position, coords[&seg2_node2])
                                    == Ordering::Equal
                                {
                                    int_node = seg2_node2;
                                } else {
                                    insert2 = true;
                                }
                                if test {
                                    push_unique(&mut intersection_nodes, int_node);
                                    return intersection_nodes;
                                }
                                if insert1 {
                                    list1.insert(seg1_pos + 1, int_node);
                                    changed[seg1_way] = true;
                                }
                                if insert2 {
                                    list2.insert(seg2_pos + 1, int_node);
                                    changed[seg2_way] = true;
                                    seg2_pos += 1;
                                }
                                push_unique(&mut intersection_nodes, int_node);
                                if int_node == new_id {
                                    pending.push((new_id, lat, lon));
                                }
                            }
                        } else if test && !intersection_nodes.is_empty() {
                            return intersection_nodes;
                        }
                        seg2_pos += 1;
                    }
                    seg1_pos += 1;
                }
                new_nodes[seg1_way] = list1;
                new_nodes[seg2_way] = list2;
            }
        }
    }

    for (id, lat, lon) in pending {
        let mut node = Node::new(id, lat, lon);
        node.modified = true;
        data.insert_node(node);
    }
    for (pos, nodes) in new_nodes.into_iter().enumerate() {
        if changed[pos] {
            if let Some(way) = data.way_mut(ways[pos]) {
                way.nodes = nodes;
                way.modified = true;
            }
        }
    }
    intersection_nodes
}

/// `JoinAreasAction.removeDuplicateNodes`.
fn remove_duplicate_nodes(data: &mut DataSet, ways: &[i64]) -> bool {
    let mut node_map = PositionMap::default();
    let mut total_ways_modified = 0usize;
    for way_id in ways {
        let Some(way) = data.way(*way_id) else {
            continue;
        };
        if way.nodes.len() < 2 {
            continue;
        }
        let nodes = way.nodes.clone();
        let mut new_nodes: Vec<i64> = Vec::new();
        let mut prev_node: Option<i64> = None;
        let mut modify_way = false;
        for node in nodes {
            let Some(target) = data.node(node) else {
                continue;
            };
            let position = (target.lat, target.lon);
            let representator = match node_map.get(position) {
                Some(representator) => {
                    if representator != node {
                        modify_way = true;
                    }
                    representator
                }
                None => {
                    node_map.put(position, node);
                    node
                }
            };
            if prev_node != Some(representator) {
                new_nodes.push(representator);
                prev_node = Some(representator);
            } else {
                modify_way = true;
            }
        }
        if modify_way {
            if new_nodes.len() == 1 {
                new_nodes.push(new_nodes[0]);
            }
            if let Some(target) = data.way_mut(*way_id) {
                target.nodes = new_nodes;
                target.modified = true;
            }
            total_ways_modified += 1;
        }
    }
    total_ways_modified > 0
}

fn node_is_referenced(data: &DataSet, node: i64) -> bool {
    data.ways
        .values()
        .any(|way| !way.deleted && way.nodes.contains(&node))
        || data
            .relations
            .values()
            .any(|relation| {
                !relation.deleted
                    && relation
                        .members
                        .iter()
                        .any(|member| member.kind == "node" && member.id == node)
            })
}

/// `JoinAreasAction.removeFromAllRelations`: take the way out of every relation, recording
/// the relation and role for `fixRelations`.
fn remove_from_all_relations(data: &mut DataSet, way: i64, result: &mut Vec<(i64, String)>) {
    let relation_ids: Vec<i64> = data.relation_ids().collect();
    for relation_id in relation_ids {
        let Some(relation) = data.relation(relation_id) else {
            continue;
        };
        if relation.deleted {
            continue;
        }
        let Some(position) = relation
            .members
            .iter()
            .position(|member| member.kind == "way" && member.id == way)
        else {
            continue;
        };
        let role = relation.members[position].role.clone();
        if let Some(relation) = data.relation_mut(relation_id) {
            relation.members.remove(position);
            relation.modified = true;
        }
        if !result.contains(&(relation_id, role.clone())) {
            result.push((relation_id, role));
        }
    }
}

/// `JoinAreasAction.buildNodeChunks`.
fn build_node_chunks(nodes: &[i64], split_nodes: &HashSet<i64>) -> Vec<Vec<i64>> {
    let mut result: Vec<Vec<i64>> = Vec::new();
    let mut current: Vec<i64> = Vec::new();
    for node in nodes {
        current.push(*node);
        if current.len() > 1 && split_nodes.contains(node) {
            result.push(std::mem::take(&mut current));
            current.push(*node);
        }
    }
    if current.len() > 1 {
        result.push(current);
    }
    result
}

/// `JoinAreasAction.splitWayOnNodes`: split the way at the given nodes, keeping the first
/// chunk's id (`SplitWayCommand.Strategy.keepFirstChunk`).
fn split_way_on_nodes(
    data: &mut DataSet,
    ids: &mut IdGenerator,
    way: i64,
    split_nodes: &HashSet<i64>,
    oldest_way_map: &mut HashMap<i64, i64>,
) -> Vec<i64> {
    let Some(original) = data.way(way).cloned() else {
        return vec![way];
    };
    let chunks = build_node_chunks(&original.nodes, split_nodes);
    let mut result: Vec<i64> = Vec::new();
    if chunks.len() > 1 {
        // JOSM creates a Way object (and thus an id) for every chunk, then discards the
        // kept one.
        let allocated: Vec<i64> = chunks.iter().map(|_| ids.new_way()).collect();
        if let Some(target) = data.way_mut(way) {
            target.nodes = chunks[0].clone();
            target.modified = true;
        }
        for (index, chunk) in chunks.iter().enumerate().skip(1) {
            let mut part = Way::new(allocated[index]);
            part.nodes = chunk.clone();
            part.tags = original.tags.clone();
            part.modified = true;
            data.insert_way(part);
        }
        result.push(way);
        result.extend(allocated.iter().skip(1).copied());
        if !is_new(way) {
            for part in &result {
                let Some(first) = data.way(*part).and_then(|way| way.nodes.first().copied())
                else {
                    continue;
                };
                match oldest_way_map.get(&first) {
                    Some(old) if *old <= way => {}
                    _ => {
                        oldest_way_map.insert(first, way);
                    }
                }
            }
        }
    }
    if result.is_empty() {
        result.push(way);
    }
    result
}

/// `markWayInsideSide` on split ways of a dataset, keeping JOSM's node-id allocation.
fn mark_way_inside_side_ways(
    data: &DataSet,
    ids: &mut IdGenerator,
    parts: &[i64],
    is_inner: bool,
) -> Result<Vec<WayInPolygonId>, JoinError> {
    let mut node_index: HashMap<i64, usize> = HashMap::new();
    let mut points: Vec<Point> = Vec::new();
    let mut ways: Vec<Vec<usize>> = Vec::new();
    for way in parts {
        let mut indices = Vec::new();
        if let Some(target) = data.way(*way) {
            for node in &target.nodes {
                let index = match node_index.get(node) {
                    Some(index) => *index,
                    None => {
                        let Some(source) = data.node(*node) else {
                            continue;
                        };
                        points.push(project(source.lat, source.lon));
                        let index = points.len() - 1;
                        node_index.insert(*node, index);
                        index
                    }
                };
                indices.push(index);
            }
        }
        ways.push(indices);
    }

    // JOSM constructs a fake node downwards from the top node when it is a split point;
    // that allocates a node id even though the node is never added.
    let mut min_y = f64::INFINITY;
    let mut top: Option<(usize, usize)> = None;
    for (way_pos, way) in ways.iter().enumerate() {
        for (node_pos, node) in way.iter().enumerate() {
            if points[*node].1 < min_y {
                min_y = points[*node].1;
                top = Some((way_pos, node_pos));
            }
        }
    }
    if let Some((way_pos, node_pos)) = top {
        if node_pos == 0 || node_pos == ways[way_pos].len() - 1 {
            let _ = ids.new_node();
        }
    }

    let part_indices: Vec<usize> = (0..ways.len()).collect();
    let prepared = mark_way_inside_side(&points, &ways, &part_indices, is_inner)?;
    Ok(prepared
        .into_iter()
        .map(|way| WayInPolygonId {
            way: parts[way.way],
            inside_to_the_right: way.inside_to_the_right,
        })
        .collect())
}

/// Points and node lists of all prepared ways, indexed for the assembly helpers.
struct Assembly {
    points: Vec<Point>,
    node_index: HashMap<i64, usize>,
    way_ids: Vec<i64>,
    way_index: HashMap<i64, usize>,
    ways: Vec<Vec<usize>>,
}

impl Assembly {
    fn new(data: &DataSet, way_ids: &[i64]) -> Self {
        let mut assembly = Assembly {
            points: Vec::new(),
            node_index: HashMap::new(),
            way_ids: way_ids.to_vec(),
            way_index: HashMap::new(),
            ways: Vec::new(),
        };
        for (position, way_id) in way_ids.iter().enumerate() {
            assembly.way_index.insert(*way_id, position);
            let mut indices = Vec::new();
            if let Some(way) = data.way(*way_id) {
                for node in &way.nodes {
                    let index = match assembly.node_index.get(node) {
                        Some(index) => *index,
                        None => {
                            let Some(source) = data.node(*node) else {
                                continue;
                            };
                            assembly.points.push(project(source.lat, source.lon));
                            let index = assembly.points.len() - 1;
                            assembly.node_index.insert(*node, index);
                            index
                        }
                    };
                    indices.push(index);
                }
            }
            assembly.ways.push(indices);
        }
        assembly
    }

    fn local(&self, way: WayInPolygonId) -> WayInPolygon {
        WayInPolygon {
            way: self.way_index[&way.way],
            inside_to_the_right: way.inside_to_the_right,
        }
    }

    fn id(&self, way: WayInPolygon) -> WayInPolygonId {
        WayInPolygonId {
            way: self.way_ids[way.way],
            inside_to_the_right: way.inside_to_the_right,
        }
    }

    fn polygon_id(&self, polygon: &AssembledPolygon) -> Vec<WayInPolygonId> {
        polygon.ways.iter().map(|way| self.id(*way)).collect()
    }
}

/// `JoinAreasAction.keepOlder` (#9599).
fn keep_older(
    data: &mut DataSet,
    way: i64,
    oldest_way_map: &HashMap<i64, i64>,
    discarded: &mut Vec<i64>,
) -> Option<i64> {
    let nodes = data.way(way)?.nodes.clone();
    let mut oldest: Option<i64> = None;
    for node in &nodes {
        if let Some(original) = oldest_way_map.get(node).copied() {
            if (oldest.is_none() || oldest.is_some_and(|current| current > original))
                && discarded.contains(&original)
            {
                oldest = Some(original);
            }
        }
    }
    if let Some(oldest) = oldest {
        if let Some(position) = discarded.iter().position(|way| *way == oldest) {
            discarded.remove(position);
        }
        discarded.push(way);
        if let Some(source) = data.way(way) {
            let nodes = source.nodes.clone();
            if let Some(target) = data.way_mut(oldest) {
                target.nodes = nodes;
                target.modified = true;
            }
        }
    }
    oldest
}

/// `JoinAreasAction.joinWays` + `joinOrientedWays`: the assembled ring becomes one closed way.
fn join_polygon_ways(
    data: &mut DataSet,
    _ids: &mut IdGenerator,
    ways: &[WayInPolygonId],
) -> Result<i64, JoinError> {
    if ways.len() < 2 {
        return Ok(ways[0].way);
    }

    // JOSM joins the oriented ways with `CombineWayAction`; the result is the ring itself.
    // `AssembledPolygon.nodes` gives that ring, with the closing node appended.
    let mut path: Vec<i64> = Vec::new();
    for way in ways {
        let Some(nodes) = data.way(way.way).map(|way| way.nodes.clone()) else {
            return Err(internal_error());
        };
        if way.inside_to_the_right {
            path.extend(nodes.iter().take(nodes.len().saturating_sub(1)).copied());
        } else {
            path.extend(nodes.iter().skip(1).rev().copied());
        }
    }
    if let Some(first) = path.first().copied() {
        path.push(first);
    }
    if path.len() < 3 || path.first() != path.last() {
        return Err(internal_error());
    }

    // `joinOrientedWays` picks the oldest way as the combine target.
    let mut action: Vec<i64> = Vec::with_capacity(ways.len());
    let mut oldest_pos = 0usize;
    let mut oldest = ways[0].way;
    for way in ways {
        action.push(way.way);
        if is_new(oldest) || (!is_new(way.way) && oldest > way.way) {
            oldest = way.way;
            oldest_pos = action.len() - 1;
        }
    }
    action.rotate_left(oldest_pos);
    let target = get_target_way(data, &action);
    if let Some(way) = data.way_mut(target) {
        way.nodes = path;
        way.modified = true;
    }
    for way in &action {
        if *way == target {
            continue;
        }
        if let Some(target) = data.way_mut(*way) {
            target.deleted = true;
            target.nodes.clear();
            target.modified = true;
        }
    }
    Ok(target)
}

/// `CombineWayAction.getTargetWay`.
fn get_target_way(data: &DataSet, ways: &[i64]) -> i64 {
    let mut target = ways[0];
    for way in ways {
        target = *way;
        if !data.way(*way).is_some_and(|way| is_new(way.id)) {
            break;
        }
    }
    target
}

fn is_multipolygon(relation: &Relation) -> bool {
    relation
        .tags
        .get("type")
        .is_some_and(|kind| kind == "multipolygon" || kind == "boundary")
}

/// `JoinAreasAction.addOwnMultipolygonRelation`.
fn add_own_multipolygon_relation(
    data: &mut DataSet,
    ids: &mut IdGenerator,
    inner: &[i64],
    added: &mut Vec<i64>,
) -> Option<(i64, String)> {
    if inner.is_empty() {
        return None;
    }
    let id = ids.new_relation();
    let mut relation = Relation::new(id);
    relation.tags.put("type", "multipolygon");
    relation.members = inner
        .iter()
        .map(|way| Member {
            kind: "way".to_string(),
            id: *way,
            role: "inner".to_string(),
        })
        .collect();
    relation.modified = true;
    data.insert_relation(relation);
    added.push(id);
    Some((id, "outer".to_string()))
}

/// `JoinAreasAction.fixRelations`.
fn fix_relations(
    data: &mut DataSet,
    ids: &mut IdGenerator,
    relations: &[(i64, String)],
    outer: i64,
    own: Option<(i64, String)>,
    relations_to_delete: &mut Vec<i64>,
    created: &mut Vec<i64>,
) {
    let mut multiouters: Vec<(i64, String)> = Vec::new();
    if let Some(own) = own {
        multiouters.push(own);
    }
    for (relation_id, role) in relations {
        let is_outer_multipolygon = data
            .relation(*relation_id)
            .is_some_and(|relation| {
                !relation.deleted && is_multipolygon(relation) && role.eq_ignore_ascii_case("outer")
            });
        if is_outer_multipolygon {
            multiouters.push((*relation_id, role.clone()));
            continue;
        }
        if let Some(relation) = data.relation_mut(*relation_id) {
            relation.members.push(Member {
                kind: "way".to_string(),
                id: outer,
                role: role.clone(),
            });
            relation.modified = true;
        }
    }

    match multiouters.len() {
        0 => {}
        1 => {
            let (relation_id, role) = &multiouters[0];
            let (relation_id, role) = (*relation_id, role.clone());
            if let Some(relation) = data.relation_mut(relation_id) {
                relation.members.push(Member {
                    kind: "way".to_string(),
                    id: outer,
                    role,
                });
                relation.modified = true;
            }
        }
        _ => {
            let id = ids.new_relation();
            let mut merged = Relation::new(id);
            for (relation_id, _) in &multiouters {
                if let Some(relation) = data.relation(*relation_id) {
                    for member in &relation.members {
                        if !merged.members.contains(member) {
                            merged.members.push(member.clone());
                        }
                    }
                    for (key, value) in relation.tags.iter() {
                        merged.tags.put(key, value);
                    }
                }
                relations_to_delete.push(*relation_id);
            }
            merged.members.push(Member {
                kind: "way".to_string(),
                id: outer,
                role: "outer".to_string(),
            });
            merged.modified = true;
            data.insert_relation(merged);
            created.push(id);
        }
    }
}

/// `JoinAreasAction.stripTags`.
fn strip_tags(data: &mut DataSet, ways: &[i64]) {
    let mut keys: Vec<String> = Vec::new();
    for way in ways {
        if let Some(way) = data.way(*way) {
            for (key, _) in way.tags.iter() {
                if !keys.iter().any(|known| known == key) {
                    keys.push(key.to_string());
                }
            }
        }
    }
    if keys.is_empty() {
        return;
    }
    for way in ways {
        if let Some(way) = data.way_mut(*way) {
            for key in &keys {
                way.tags.remove(key);
            }
            way.modified = true;
        }
    }
}

/// `DeleteCommand.delete(discardedWays, true)`: delete the ways and their untagged,
/// otherwise unreferenced nodes.
fn delete_discarded_ways(data: &mut DataSet, discarded: &[i64]) {
    let mut nodes: Vec<i64> = Vec::new();
    for way in discarded {
        if let Some(way) = data.way(*way) {
            for node in &way.nodes {
                if !nodes.contains(node) {
                    nodes.push(*node);
                }
            }
        }
    }
    let mut nodes_to_delete: Vec<i64> = Vec::new();
    for node in nodes {
        let Some(source) = data.node(node) else {
            continue;
        };
        if !source.tags.is_empty() {
            continue;
        }
        let referenced = data.ways.values().any(|way| {
            !way.deleted && !discarded.contains(&way.id) && way.nodes.contains(&node)
        }) || data.relations.values().any(|relation| {
            !relation.deleted
                && relation
                    .members
                    .iter()
                    .any(|member| member.kind == "node" && member.id == node)
        });
        if !referenced {
            nodes_to_delete.push(node);
        }
    }
    for way in discarded {
        if let Some(way) = data.way_mut(*way) {
            way.deleted = true;
            way.nodes.clear();
            way.modified = true;
        }
    }
    for node in nodes_to_delete {
        if let Some(node) = data.node_mut(node) {
            node.deleted = true;
            node.modified = true;
        }
    }
}

/// `CreateMultipolygonAction.removeTagsFromWaysIfNeeded` with JOSM's default preferences.
fn remove_tags_from_ways_if_needed(data: &mut DataSet, relation_id: i64) {
    let Some(relation) = data.relation(relation_id).cloned() else {
        return;
    };
    let mut values: Tags = relation.tags.clone();
    let mut inner_ways: Vec<i64> = Vec::new();
    let mut outer_ways: Vec<i64> = Vec::new();
    let mut conflicting: BTreeSet<String> = BTreeSet::new();

    for member in &relation.members {
        if member.kind != "way" {
            continue;
        }
        let Some(way) = data.way(member.id) else {
            continue;
        };
        if member.role.eq_ignore_ascii_case("inner") && !way.tags.is_empty() {
            inner_ways.push(member.id);
        }
        if member.role.eq_ignore_ascii_case("outer") && !way.tags.is_empty() {
            outer_ways.push(member.id);
            for (key, value) in way.tags.iter() {
                match values.get(key) {
                    None => {
                        values.put(key, value);
                    }
                    Some(existing) if existing != value => {
                        conflicting.insert(key.to_string());
                    }
                    _ => {}
                }
            }
        }
    }

    // `multipoly.alltags` defaults to false.
    for member in &relation.members {
        if member.role.eq_ignore_ascii_case("outer") && member.kind == "way" {
            let Some(way) = data.way(member.id) else {
                continue;
            };
            for (key, _) in values.iter() {
                if way.tags.get(key).is_none() && relation.tags.get(key).is_none() {
                    conflicting.insert(key.to_string());
                }
            }
        }
    }
    for key in &conflicting {
        values.remove(key);
    }
    for linear in ["barrier", "fence_type", "source"] {
        values.remove(linear);
    }
    if values.get("natural") == Some("coastline") {
        values.remove("natural");
    }
    values.put("area", "yes");

    let entries: Vec<(String, String)> = values
        .iter()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect();
    for (key, value) in &entries {
        let mut affected: Vec<i64> = Vec::new();
        if key == "area" {
            affected.extend(inner_ways.iter().copied().filter(|way| {
                data.way(*way)
                    .is_some_and(|way| way.tags.get("area") == Some(value))
            }));
        }
        for way in &outer_ways {
            if data
                .way(*way)
                .is_some_and(|way| way.tags.contains_key(key))
            {
                affected.push(*way);
            }
        }
        for way in affected {
            if let Some(way) = data.way_mut(way) {
                way.tags.remove(key);
                way.modified = true;
            }
        }
    }
    values.remove("area");
    let mut tags_to_add: Vec<(String, String)> = Vec::new();
    for (key, value) in values.iter() {
        if relation.tags.get(key).is_none() {
            tags_to_add.push((key.to_string(), value.to_string()));
        }
    }
    if !tags_to_add.is_empty() {
        if let Some(relation) = data.relation_mut(relation_id) {
            for (key, value) in tags_to_add {
                relation.tags.put(key, value);
            }
            relation.modified = true;
        }
    }
}

/// The command side of JOSM's `JoinAreasAction.join`: joins the closed ways (and the
/// inner/outer ways of the multipolygon relations among them) into their union.
pub fn join_areas_command(
    data: &mut DataSet,
    ids: &mut IdGenerator,
    selected_ways: &[i64],
) -> Result<JoinAreasOutcome, JoinError> {
    if selected_ways.is_empty() {
        return Err(JoinError(
            "Please select at least one closed way that should be joined.".to_string(),
        ));
    }
    let mut input: Vec<i64> = Vec::new();
    for id in selected_ways {
        let Some(way) = data.way(*id) else {
            return Err(JoinError(format!("way {id} does not exist")));
        };
        if way.deleted {
            return Err(JoinError(format!("way {id} is deleted")));
        }
        if !way.is_closed() {
            return Err(JoinError(format!(
                "way {id} is not closed and therefore cannot be joined"
            )));
        }
        if !input.contains(id) {
            input.push(*id);
        }
    }
    let areas = collect_multipolygons(data, &input)?;

    // `testJoin`: outer ways first, then inner ways.
    let mut test_ways: Vec<i64> = Vec::new();
    for area in &areas {
        test_ways.push(area.outer_way);
        test_ways.extend(area.inner_ways.iter().copied());
    }
    if add_intersections(data, ids, &test_ways, true).is_empty() {
        return Err(JoinError(
            "No intersection found. Nothing was changed.".to_string(),
        ));
    }

    // `joinAreas`: all starting ways are the inner ways, then the outer ways.
    let mut starting: Vec<i64> = Vec::new();
    for area in &areas {
        starting.extend(area.inner_ways.iter().copied());
    }
    for area in &areas {
        starting.push(area.outer_way);
    }

    // `removeDuplicateNodes` queues its node changes first and reads the old node lists
    // before committing them; the now unconnected nodes are deleted afterwards.
    let mut old_nodes: Vec<i64> = Vec::new();
    for way in &starting {
        if let Some(way) = data.way(*way) {
            for node in &way.nodes {
                if !old_nodes.contains(node) {
                    old_nodes.push(*node);
                }
            }
        }
    }
    let has_changes = remove_duplicate_nodes(data, &starting);
    if has_changes {
        for node in old_nodes {
            let Some(source) = data.node(node) else {
                continue;
            };
            if source.deleted || !source.tags.is_empty() {
                continue;
            }
            if !node_is_referenced(data, node) {
                if let Some(node) = data.node_mut(node) {
                    node.deleted = true;
                    node.modified = true;
                }
            }
        }
    }

    let intersection_nodes = add_intersections(data, ids, &starting, false);
    if intersection_nodes.is_empty() {
        if has_changes {
            return Ok(JoinAreasOutcome::default());
        }
        return Err(JoinError(
            "No intersection found. Nothing was changed.".to_string(),
        ));
    }
    let node_set: HashSet<i64> = intersection_nodes.iter().copied().collect();

    // Remove the ways from all relations so they can be split and combined quietly.
    let mut relation_roles: Vec<(i64, String)> = Vec::new();
    for way in &starting {
        remove_from_all_relations(data, *way, &mut relation_roles);
    }

    let outer_ways: Vec<i64> = areas.iter().map(|area| area.outer_way).collect();
    let inner_ways: Vec<i64> = areas
        .iter()
        .flat_map(|area| area.inner_ways.iter().copied())
        .collect();

    let mut prepared: Vec<WayInPolygonId> = Vec::new();
    let mut oldest_way_map: HashMap<i64, i64> = HashMap::new();
    for way in &outer_ways {
        let parts = split_way_on_nodes(data, ids, *way, &node_set, &mut oldest_way_map);
        prepared.extend(mark_way_inside_side_ways(data, ids, &parts, false)?);
    }
    for way in &inner_ways {
        let parts = split_way_on_nodes(data, ids, *way, &node_set, &mut oldest_way_map);
        prepared.extend(mark_way_inside_side_ways(data, ids, &parts, true)?);
    }

    let way_ids: Vec<i64> = prepared.iter().map(|way| way.way).collect();
    let assembly = Assembly::new(data, &way_ids);
    let local_prepared: Vec<WayInPolygon> = prepared
        .iter()
        .map(|way| assembly.local(*way))
        .collect();
    let mut discarded_local: Vec<usize> = Vec::new();
    let mut boundaries = find_boundary_polygons(
        &assembly.points,
        &assembly.ways,
        &local_prepared,
        &mut discarded_local,
    )?;
    let mut discarded: Vec<i64> = discarded_local
        .iter()
        .map(|index| assembly.way_ids[*index])
        .collect();

    // Keep older versions of the ways (#9599).
    if discarded.iter().any(|way| !is_new(*way)) {
        for ring in &mut boundaries {
            for position in 0..ring.ways.len() {
                let ring_way = ring.ways[position];
                let way_id = assembly.way_ids[ring_way.way];
                if let Some(older) = keep_older(data, way_id, &oldest_way_map, &mut discarded) {
                    if older != way_id {
                        ring.ways[position] = WayInPolygon {
                            way: assembly.way_index[&older],
                            inside_to_the_right: ring_way.inside_to_the_right,
                        };
                    }
                }
            }
        }
    }

    let polygons = find_polygons(&assembly.points, &assembly.ways, &boundaries);

    let mut relations_to_delete: Vec<i64> = Vec::new();
    let mut added_relations: Vec<i64> = Vec::new();
    let mut created_relations: Vec<i64> = Vec::new();
    let mut result_polygons: Vec<(i64, Vec<i64>)> = Vec::new();
    for polygon in polygons {
        let outer = join_polygon_ways(data, ids, &assembly.polygon_id(&polygon.outer_way))?;
        let mut inner: Vec<i64> = Vec::new();
        for inner_way in &polygon.inner_ways {
            inner.push(join_polygon_ways(data, ids, &assembly.polygon_id(inner_way))?);
        }
        let own = add_own_multipolygon_relation(data, ids, &inner, &mut added_relations);
        fix_relations(
            data,
            ids,
            &relation_roles,
            outer,
            own,
            &mut relations_to_delete,
            &mut created_relations,
        );
        strip_tags(data, &inner);
        result_polygons.push((outer, inner));
    }

    for relation in relations_to_delete {
        if let Some(relation) = data.relation_mut(relation) {
            relation.deleted = true;
            relation.members.clear();
            relation.modified = true;
        }
    }

    delete_discarded_ways(data, &discarded);

    for relation in &added_relations {
        remove_tags_from_ways_if_needed(data, *relation);
    }

    let mut ways: Vec<i64> = Vec::new();
    for (outer, inner) in result_polygons {
        ways.push(outer);
        ways.extend(inner);
    }
    Ok(JoinAreasOutcome {
        relation: added_relations.first().copied().or_else(|| created_relations.first().copied()),
        ways,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// EPSG:3857 EastNorth of a WGS84 coordinate (the projection the recordings used).
    fn en(lat: f64, lon: f64) -> Point {
        const EARTH_RADIUS: f64 = 6_378_137.0;
        (
            lon.to_radians() * EARTH_RADIUS,
            (std::f64::consts::FRAC_PI_4 + lat.to_radians() / 2.0).tan().ln() * EARTH_RADIUS,
        )
    }

    fn way(way: usize, inside_to_the_right: bool) -> WayInPolygon {
        WayInPolygon { way, inside_to_the_right }
    }

    fn member(kind: &str, id: i64, role: &str) -> crate::model::Member {
        crate::model::Member { kind: kind.to_string(), id, role: role.to_string() }
    }

    fn data_with_relations(relations: Vec<crate::model::Relation>) -> DataSet {
        let mut data = DataSet::default();
        for id in [10, 11] {
            data.insert_way(crate::model::Way::new(id));
        }
        for relation in relations {
            data.insert_relation(relation);
        }
        data
    }

    fn multipolygon(id: i64, members: Vec<crate::model::Member>) -> crate::model::Relation {
        let mut relation = crate::model::Relation::new(id);
        relation.tags.put("type", "multipolygon");
        relation.members = members;
        relation
    }

    // Recorded from JoinAreasAction.collectMultipolygons(selectedWays).
    #[test]
    fn collect_multipolygons_handles_relation_membership() {
        let data = data_with_relations(vec![multipolygon(
            100,
            vec![member("way", 10, "outer"), member("way", 11, "inner")],
        )]);
        assert_eq!(
            collect_multipolygons(&data, &[10, 11]).unwrap_err().0,
            "Cannot join inner and outer ways of a multipolygon"
        );
        assert_eq!(
            collect_multipolygons(&data, &[10]).unwrap(),
            vec![Multipolygon { outer_way: 10, inner_ways: vec![] }]
        );

        let data = data_with_relations(vec![]);
        assert_eq!(
            collect_multipolygons(&data, &[10, 11]).unwrap(),
            vec![
                Multipolygon { outer_way: 10, inner_ways: vec![] },
                Multipolygon { outer_way: 11, inner_ways: vec![] }
            ]
        );

        let data = data_with_relations(vec![multipolygon(
            100,
            vec![member("way", 10, "outer"), member("way", 11, "outer")],
        )]);
        assert_eq!(
            collect_multipolygons(&data, &[10, 11]).unwrap_err().0,
            "Sorry. Cannot handle multipolygon relations with multiple outer ways."
        );

        let data = data_with_relations(vec![
            multipolygon(100, vec![member("way", 10, "outer")]),
            multipolygon(101, vec![member("way", 11, "outer"), member("way", 10, "inner")]),
        ]);
        assert_eq!(
            collect_multipolygons(&data, &[10, 11]).unwrap_err().0,
            "Cannot join inner and outer ways of a multipolygon"
        );
    }

    #[test]
    fn assembles_a_square_split_into_four_parts() {
        let points = [en(50.0, 10.0), en(50.0, 10.001), en(50.001, 10.001), en(50.001, 10.0)];
        let ways = vec![vec![0, 1], vec![1, 2], vec![2, 3], vec![3, 0]];
        let prepared = mark_way_inside_side(&points, &ways, &[0, 1, 2, 3], false).unwrap();
        assert_eq!(prepared, vec![way(3, false), way(0, false), way(1, false), way(2, false)]);

        let mut discarded = Vec::new();
        let boundaries = find_boundary_polygons(&points, &ways, &prepared, &mut discarded).unwrap();
        assert!(discarded.is_empty());
        assert_eq!(boundaries.len(), 1);
        assert_eq!(boundaries[0].nodes(&ways), vec![0, 3, 2, 1]);

        let polygons = find_polygons(&points, &ways, &boundaries);
        assert_eq!(polygons.len(), 1);
        assert_eq!(polygons[0].outer_way.nodes(&ways), vec![0, 3, 2, 1]);
        assert!(polygons[0].inner_ways.is_empty());
    }

    #[test]
    fn nests_an_inner_ring() {
        let points = [
            en(50.0, 10.0),
            en(50.0, 10.004),
            en(50.004, 10.004),
            en(50.004, 10.0),
            en(50.001, 10.001),
            en(50.001, 10.002),
            en(50.002, 10.002),
            en(50.002, 10.001),
        ];
        let ways = vec![
            vec![0, 1, 2, 3, 0],
            vec![4, 5, 6, 7, 4],
        ];
        let mut prepared = mark_way_inside_side(&points, &ways, &[0], false).unwrap();
        prepared.extend(mark_way_inside_side(&points, &ways, &[1], true).unwrap());
        assert_eq!(prepared, vec![way(0, false), way(1, true)]);

        let mut discarded = Vec::new();
        let boundaries = find_boundary_polygons(&points, &ways, &prepared, &mut discarded).unwrap();
        assert!(discarded.is_empty());
        assert_eq!(boundaries.len(), 2);
        assert_eq!(boundaries[0].nodes(&ways), vec![0, 3, 2, 1]);
        assert_eq!(boundaries[1].nodes(&ways), vec![4, 5, 6, 7]);

        let polygons = find_polygons(&points, &ways, &boundaries);
        assert_eq!(polygons.len(), 1);
        assert_eq!(polygons[0].outer_way.nodes(&ways), vec![0, 3, 2, 1]);
        assert_eq!(polygons[0].inner_ways.len(), 1);
        assert_eq!(polygons[0].inner_ways[0].nodes(&ways), vec![4, 5, 6, 7]);
    }

    #[test]
    fn keeps_two_separate_squares_separate() {
        let points = [
            en(50.0, 10.0),
            en(50.0, 10.001),
            en(50.001, 10.001),
            en(50.001, 10.0),
            en(50.010, 10.010),
            en(50.010, 10.011),
            en(50.011, 10.011),
            en(50.011, 10.010),
        ];
        let ways = vec![
            vec![0, 1, 2, 3, 0],
            vec![4, 5, 6, 7, 4],
        ];
        let mut prepared = mark_way_inside_side(&points, &ways, &[0], false).unwrap();
        prepared.extend(mark_way_inside_side(&points, &ways, &[1], false).unwrap());
        assert_eq!(prepared, vec![way(0, false), way(1, false)]);

        let mut discarded = Vec::new();
        let boundaries = find_boundary_polygons(&points, &ways, &prepared, &mut discarded).unwrap();
        assert_eq!(boundaries.len(), 2);
        assert_eq!(boundaries[0].nodes(&ways), vec![0, 3, 2, 1]);
        assert_eq!(boundaries[1].nodes(&ways), vec![4, 7, 6, 5]);

        let polygons = find_polygons(&points, &ways, &boundaries);
        assert_eq!(polygons.len(), 2);
        assert_eq!(polygons[0].outer_way.nodes(&ways), vec![0, 3, 2, 1]);
        assert_eq!(polygons[1].outer_way.nodes(&ways), vec![4, 7, 6, 5]);
    }

    #[test]
    fn assembles_a_figure_eight() {
        let points = [
            en(50.0, 10.0),
            en(50.001, 10.001),
            en(50.002, 10.0),
            en(50.001, 9.999),
        ];
        let ways = vec![vec![0, 1, 2, 1], vec![1, 3, 0]];
        let mut prepared = mark_way_inside_side(&points, &ways, &[0, 1], false).unwrap();
        assert_eq!(prepared, vec![way(1, false), way(0, false)]);
        prepared.shrink_to_fit();

        let mut discarded = Vec::new();
        let boundaries = find_boundary_polygons(&points, &ways, &prepared, &mut discarded).unwrap();
        assert!(discarded.is_empty());
        assert_eq!(boundaries.len(), 1);
        assert_eq!(boundaries[0].nodes(&ways), vec![0, 3, 1, 2, 1]);
    }
}
