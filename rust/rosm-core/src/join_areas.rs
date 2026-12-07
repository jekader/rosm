//! Headless core of JOSM's `JoinAreasAction` (`src/org/openstreetmap/josm/actions/JoinAreasAction.java`):
//! the polygon assembly that turns the boundary ways of joined areas into oriented rings and
//! nested multipolygons.
//!
//! Ported: `collectMultipolygons`, `markWayInsideSide`, `revertDuplicateTwoNodeWays`,
//! `WayTraverser` (`walk`, `leftComingWay`), `findBoundaryPolygons`, `fixTouchingPolygons`,
//! `findPolygons` / `findOuterWaysImpl`, `wayInsideWay` and `Geometry.nodeInsidePolygon`.
//!
//! Not ported here (still in the original): the command side of the action - intersection
//! insertion (`Geometry.addIntersections`), way splitting/merging and relation fixup.
//!
//! Coordinates are projected EastNorth values; ways are point-index lists.

use std::collections::{HashMap, HashSet};

use crate::model::DataSet;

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
