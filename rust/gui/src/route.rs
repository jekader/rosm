//! Route member connectivity and ordering.
//!
//! This is a port of the part of JOSM's `gui/dialogs/relation/sort` package
//! that the member table uses to draw its connection column and to sort a
//! route by connectivity:
//!
//! - [`way_connections`] is a simplified `WayConnectionTypeCalculator`: it
//!   walks the members in order, links neighbouring ways that share an end
//!   node, reports whether a way is traversed forward or backward, notices
//!   closed loops and flags oneway members whose direction contradicts the
//!   order.
//! - [`connected_member_order`] is `RelationSorter.sortMembersByConnectivity`:
//!   it groups members that share nodes and walks each group into a chain,
//!   then appends the members it cannot sort (non-ways, missing or incomplete
//!   ways).
//!
//! JOSM's full calculator also handles `type=superroute`, oneway loops split
//! over several branches and roundabout heads/tails; ROSM keeps the roundabout
//! direction icon and the ordinary forward/backward links, and documents the
//! rest as a remaining difference instead of guessing.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::osm::{DataSet, Member, Relation};

/// Direction of one way relative to the route order, JOSM's
/// `WayConnectionType.Direction`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Direction {
    /// The way is traversed from its first node to its last node.
    Forward,
    /// The way is traversed from its last node to its first node.
    Backward,
    RoundaboutLeft,
    RoundaboutRight,
    #[default]
    None,
}

impl Direction {
    #[cfg(test)]
    pub fn reversed(self) -> Self {
        match self {
            Self::Forward => Self::Backward,
            Self::Backward => Self::Forward,
            other => other,
        }
    }

    pub fn is_roundabout(self) -> bool {
        matches!(self, Self::RoundaboutLeft | Self::RoundaboutRight)
    }
}

/// One row of the connection column, JOSM's `WayConnectionType`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WayConnection {
    /// False for a member that is not a usable way (missing, incomplete,
    /// fewer than two nodes) or not a way at all.
    pub valid: bool,
    /// Linked to the previous member in the list.
    pub link_prev: bool,
    /// Linked to the next member in the list.
    pub link_next: bool,
    pub direction: Direction,
    /// This row is part of a closed loop of ways.
    pub is_loop: bool,
    /// Oneway arrows are not meaningful for boundary and multipolygon
    /// relations, JOSM's `isOnewayIgnored`.
    pub ignore_oneway: bool,
    /// How often the way was used while walking the route forward.
    pub oneway_loop_forward_part: bool,
    /// How often the way was used while walking the route backward.
    pub oneway_loop_backward_part: bool,
    pub oneway_head: bool,
    pub oneway_tail: bool,
    /// False when the way's oneway direction contradicts the route order.
    pub oneway_follows_previous: bool,
    /// False when the next way's oneway direction contradicts the route order.
    pub oneway_follows_next: bool,
}

impl Default for WayConnection {
    fn default() -> Self {
        Self {
            valid: false,
            link_prev: false,
            link_next: false,
            direction: Direction::None,
            is_loop: false,
            ignore_oneway: false,
            oneway_loop_forward_part: false,
            oneway_loop_backward_part: false,
            oneway_head: false,
            oneway_tail: false,
            oneway_follows_previous: true,
            oneway_follows_next: true,
        }
    }
}

impl WayConnection {
    fn valid() -> Self {
        Self {
            valid: true,
            ..Self::default()
        }
    }

    /// The tooltip of the connection cell, JOSM's
    /// `WayConnectionType.getTooltip` msgid.
    pub fn tooltip_msgid(&self) -> &'static str {
        if !self.valid {
            return "";
        }
        let oneway_good = self.oneway_follows_previous && self.oneway_follows_next;
        match (self.link_prev, self.link_next, oneway_good) {
            (true, true, true) => "way is connected",
            (true, true, false) => "way is connected but has a wrong oneway direction",
            (true, false, true) => "way is connected to previous relation member",
            (true, false, false) => {
                "way is connected to previous relation member but has a wrong oneway direction"
            }
            (false, true, true) => "way is connected to next relation member",
            (false, true, false) => {
                "way is connected to next relation member but has a wrong oneway direction"
            }
            _ => "way is not connected to previous or next relation member",
        }
    }
}

/// The direction `member` asks for: a `backward` role swaps the way's ends
/// (JOSM's `RelationNodeMap.firstOnewayNode`/`lastOnewayNode`).
fn role_start(way: &[i64], member: &Member) -> Option<i64> {
    if member.role == "backward" {
        way.last().copied()
    } else {
        way.first().copied()
    }
}

fn role_end(way: &[i64], member: &Member) -> Option<i64> {
    if member.role == "backward" {
        way.first().copied()
    } else {
        way.last().copied()
    }
}

/// The permitted travel start of a way: the oneway tag can reverse the
/// storage order too.
fn legal_start(way: &[i64], oneway: i32) -> Option<i64> {
    if oneway < 0 {
        way.last().copied()
    } else {
        way.first().copied()
    }
}

fn legal_end(way: &[i64], oneway: i32) -> Option<i64> {
    if oneway < 0 {
        way.first().copied()
    } else {
        way.last().copied()
    }
}

/// JOSM's `Way.isOneway`: 1 for `oneway=yes/true/1`, -1 for `oneway=-1`,
/// 0 otherwise.
fn way_oneway(way: &crate::osm::Way) -> i32 {
    match way.tags.get("oneway").map(|value| value.trim()) {
        Some("-1") => -1,
        Some(value)
            if matches!(
                value.to_ascii_lowercase().as_str(),
                "yes" | "true" | "1"
            ) =>
        {
            1
        }
        _ => 0,
    }
}

/// JOSM's `RelationSortUtils.roundaboutType`: the direction a roundabout is
/// driven in, from the turn of its first three nodes.
fn roundabout_type(data: &DataSet, way: &crate::osm::Way) -> Direction {
    let Some(junction) = way.tags.get("junction") else {
        return Direction::None;
    };
    if junction != "circular" && junction != "roundabout" {
        return Direction::None;
    }
    if way.nodes.len() <= 2 || way.nodes.len() >= 200 || way.nodes.first() != way.nodes.last()
    {
        return Direction::None;
    }
    let position = |id: i64| data.node(id).map(|node| (node.lon, node.lat));
    let (Some(first), Some(second), Some(third)) = (
        position(way.nodes[0]),
        position(way.nodes[1]),
        position(way.nodes[2]),
    ) else {
        return Direction::None;
    };
    // Same cross product as JOSM's EastNorth determinant: the sign of the
    // turn is unchanged by the local equirectangular scaling.
    let (dx1, dy1) = (second.0 - first.0, second.1 - first.1);
    let (dx2, dy2) = (third.0 - second.0, third.1 - second.1);
    if dy1 * dx2 - dy2 * dx1 > 0.0 {
        Direction::RoundaboutLeft
    } else {
        Direction::RoundaboutRight
    }
}

/// One way member resolved against the data set.
struct WayRow<'a> {
    way: &'a crate::osm::Way,
    nodes: &'a [i64],
    oneway: i32,
}

fn way_row<'a>(data: &'a DataSet, member: &Member) -> Option<WayRow<'a>> {
    if member.kind != "way" {
        return None;
    }
    let way = data.way(member.id).filter(|way| !way.deleted)?;
    if way.nodes.len() < 2 {
        return None;
    }
    Some(WayRow {
        way,
        nodes: &way.nodes,
        oneway: way_oneway(way),
    })
}

/// The connection column for every member of `relation`.
pub fn way_connections(data: &DataSet, relation: &Relation) -> Vec<WayConnection> {
    let ignore_oneway = matches!(
        relation.tags.get("type"),
        Some("boundary" | "multipolygon")
    );
    let members = &relation.members;
    let mut out = vec![WayConnection::default(); members.len()];
    let rows: Vec<Option<WayRow<'_>>> = members
        .iter()
        .map(|member| way_row(data, member))
        .collect();

    // Travel direction of the chain currently being walked, as (entry, exit).
    let mut chain: Option<(i64, i64)> = None;
    let mut chain_rows: Vec<usize> = Vec::new();
    let mut previous: Option<usize> = None;

    let finish_chain = |out: &mut [WayConnection], rows: &mut Vec<usize>, chain: &mut Option<(i64, i64)>| {
        if let Some((entry, exit)) = *chain
            && rows.len() > 1
            && entry == exit
        {
            for index in rows.drain(..) {
                out[index].is_loop = true;
            }
        } else {
            rows.clear();
        }
        *chain = None;
    };

    for (index, row) in rows.iter().enumerate() {
        let Some(row) = row else {
            finish_chain(&mut out, &mut chain_rows, &mut chain);
            previous = None;
            continue;
        };
        let mut connection = WayConnection::valid();
        connection.ignore_oneway = ignore_oneway;
        connection.direction = roundabout_type(data, row.way);

        let mut entry = role_start(row.nodes, &members[index]).unwrap_or_default();
        let mut exit = role_end(row.nodes, &members[index]).unwrap_or_default();

        if let Some(prev_index) = previous {
            let previous_row = rows[prev_index].as_ref().expect("previous row is a way");
            let previous_exit = chain.map(|(_, exit)| exit).unwrap_or_else(|| {
                role_end(previous_row.nodes, &members[prev_index]).unwrap_or_default()
            });
            let first = row.nodes.first().copied().unwrap_or_default();
            let last = row.nodes.last().copied().unwrap_or_default();
            let shared = if previous_exit == first {
                Some((first, last, Direction::Forward))
            } else if previous_exit == last {
                Some((last, first, Direction::Backward))
            } else if previous_row.nodes.contains(&first) {
                Some((first, last, Direction::Forward))
            } else if previous_row.nodes.contains(&last) {
                Some((last, first, Direction::Backward))
            } else {
                None
            };
            if let Some((shared, other, direction)) = shared {
                connection.link_prev = true;
                connection.direction = if connection.direction.is_roundabout() {
                    connection.direction
                } else {
                    direction
                };
                entry = shared;
                exit = other;
                out[prev_index].link_next = true;
                // A oneway member traversed against its legal direction.
                if !ignore_oneway && row.oneway != 0 {
                    let legal = legal_start(row.nodes, row.oneway);
                    if legal != Some(entry) {
                        connection.oneway_follows_previous = false;
                        out[prev_index].oneway_follows_next = false;
                    }
                }
                if !ignore_oneway && previous_row.oneway != 0 {
                    let previous_legal_end = legal_end(previous_row.nodes, previous_row.oneway);
                    if previous_legal_end != Some(shared) {
                        connection.oneway_follows_previous = false;
                        out[prev_index].oneway_follows_next = false;
                    }
                }
            } else {
                finish_chain(&mut out, &mut chain_rows, &mut chain);
            }
        }
        if chain.is_none() {
            chain = Some((entry, exit));
        } else if let Some((_, chain_exit)) = chain.as_mut() {
            *chain_exit = exit;
        }
        chain_rows.push(index);
        previous = Some(index);
        out[index] = connection;
    }
    finish_chain(&mut out, &mut chain_rows, &mut chain);

    // A one-member chain that is one closed way is a loop too.
    for (index, row) in rows.iter().enumerate() {
        if let Some(row) = row
            && row.nodes.first() == row.nodes.last()
            && row.nodes.len() >= 3
            && out[index].valid
        {
            out[index].is_loop = true;
        }
    }

    // The first row of a chain has no previous link: guess its direction from
    // the next row, like JOSM's determineDirectionOfFirst.
    for (index, row) in rows.iter().enumerate() {
        if let Some(row) = row
            && out[index].valid
            && !out[index].link_prev
            && !out[index].direction.is_roundabout()
            && out[index].direction == Direction::None
            && let Some(next) = rows[index + 1..].iter().flatten().next()
        {
            let first = row.nodes[0];
            let last = row.nodes[row.nodes.len() - 1];
            out[index].direction = if next.nodes.contains(&last) {
                Direction::Forward
            } else if next.nodes.contains(&first) {
                Direction::Backward
            } else {
                Direction::None
            };
        }
    }
    out
}

/// What the connection column adds up to, shown in the editor header.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RouteSummary {
    /// Way members the connection check could look at.
    pub ways: usize,
    /// Places where two consecutive ways do not share a node.
    pub breaks: usize,
    /// Oneway ways traversed against their legal direction.
    pub wrong_oneway: usize,
    /// Ways that are part of a closed loop.
    pub loops: usize,
}

impl RouteSummary {
    pub fn is_sorted(self) -> bool {
        self.breaks == 0 && self.wrong_oneway == 0
    }
}

pub fn route_summary(connections: &[WayConnection]) -> RouteSummary {
    let mut summary = RouteSummary::default();
    let mut previous_valid = false;
    for connection in connections {
        if !connection.valid {
            previous_valid = false;
            continue;
        }
        summary.ways += 1;
        if connection.is_loop {
            summary.loops += 1;
        }
        if previous_valid && !connection.link_prev && !connection.is_loop {
            summary.breaks += 1;
        }
        if !connection.oneway_follows_previous || !connection.oneway_follows_next {
            summary.wrong_oneway += 1;
        }
        previous_valid = true;
    }
    summary
}

/// A member the connectivity sorter can place in a chain: a complete way.
struct Sortable<'a> {
    nodes: &'a [i64],
    member: &'a Member,
    roundabout: bool,
}

/// JOSM's `RelationSorter.sortMembersByConnectivity`: a permutation that
/// groups members sharing nodes and walks each group into a chain. Members it
/// cannot sort (non-ways, missing or incomplete ways) keep their order at the
/// end, exactly like JOSM.
pub fn connected_member_order(data: &DataSet, members: &[Member]) -> Vec<usize> {
    let sortable: Vec<Option<Sortable<'_>>> = members
        .iter()
        .map(|member| {
            let row = way_row(data, member)?;
            Some(Sortable {
                nodes: row.nodes,
                member,
                roundabout: roundabout_type(data, row.way) != Direction::None,
            })
        })
        .collect();

    // Which ways touch each node, JOSM's RelationNodeMap.
    let mut by_node: BTreeMap<i64, BTreeSet<usize>> = BTreeMap::new();
    for (index, entry) in sortable.iter().enumerate() {
        let Some(entry) = entry else {
            continue;
        };
        let mut endpoints: Vec<i64> = if entry.roundabout {
            entry.nodes.to_vec()
        } else if entry.member.role == "backward" {
            vec![
                role_start(entry.nodes, entry.member).unwrap_or_default(),
                role_end(entry.nodes, entry.member).unwrap_or_default(),
            ]
        } else {
            vec![
                entry.nodes.first().copied().unwrap_or_default(),
                entry.nodes.last().copied().unwrap_or_default(),
            ]
        };
        endpoints.sort_unstable();
        endpoints.dedup();
        for node in endpoints {
            by_node.entry(node).or_default().insert(index);
        }
    }

    let mut visited = vec![false; members.len()];
    let mut order = Vec::with_capacity(members.len());
    let mut remaining: BTreeSet<usize> = by_node.values().flatten().copied().collect();
    while let Some(&first) = remaining.iter().next() {
        remaining.remove(&first);
        visited[first] = true;
        let mut group: VecDeque<usize> = VecDeque::from([first]);

        // Extend the chain at its tail, then at its head, like JOSM's
        // popAdjacent in both directions.
        let mut tail = first;
        while let Some(next) = adjacent(&sortable, &by_node, &remaining, tail) {
            remaining.remove(&next);
            visited[next] = true;
            group.push_back(next);
            tail = next;
        }
        let mut head = first;
        while let Some(previous) = adjacent(&sortable, &by_node, &remaining, head) {
            remaining.remove(&previous);
            visited[previous] = true;
            group.push_front(previous);
            head = previous;
        }
        order.extend(group);
    }
    // Not sortable rows keep their original order at the end (JOSM).
    for (index, entry) in sortable.iter().enumerate() {
        if entry.is_none() && !visited[index] {
            order.push(index);
        }
    }
    order
}

/// One unvisited way sharing a node with `current`, preferring the way that
/// continues the travel direction at the current end.
fn adjacent(
    sortable: &[Option<Sortable<'_>>],
    by_node: &BTreeMap<i64, BTreeSet<usize>>,
    remaining: &BTreeSet<usize>,
    current: usize,
) -> Option<usize> {
    let entry = sortable[current].as_ref()?;
    let preferred = entry.nodes.last().copied();
    let mut candidates: Vec<usize> = Vec::new();
    for node in [entry.nodes.first().copied(), entry.nodes.last().copied()] {
        if let Some(node) = node
            && let Some(ways) = by_node.get(&node)
        {
            for way in ways {
                if *way != current && remaining.contains(way) && !candidates.contains(way) {
                    candidates.push(*way);
                }
            }
        }
    }
    candidates.sort_unstable();
    candidates.into_iter().min_by_key(|way| {
        let continues = sortable[*way]
            .as_ref()
            .is_some_and(|next| next.nodes.first().copied() == preferred);
        (!continues, *way)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data(xml: &str) -> DataSet {
        rosm_core::xml::parse_str(xml)
    }

    fn relation(data: &DataSet, id: i64) -> Relation {
        data.relation(id).expect("relation").clone()
    }

    /// A three-way chain 10 -> 11 -> 12 where every way connects end to
    /// start, so a sorted route has no breaks.
    const CHAIN: &str = "<osm version='0.6'>
        <node id='1' lat='0' lon='0'/><node id='2' lat='0' lon='1'/>
        <node id='3' lat='0' lon='2'/><node id='4' lat='0' lon='3'/>
        <way id='10'><nd ref='1'/><nd ref='2'/></way>
        <way id='11'><nd ref='2'/><nd ref='3'/></way>
        <way id='12'><nd ref='3'/><nd ref='4'/></way>
        <relation id='20'>
          <member type='way' ref='10' role=''/>
          <member type='way' ref='11' role=''/>
          <member type='way' ref='12' role=''/>
          <tag k='type' v='route'/>
        </relation>
      </osm>";

    #[test]
    fn a_sorted_chain_links_every_way_forward() {
        let data = data(CHAIN);
        let connections = way_connections(&data, &relation(&data, 20));
        assert_eq!(connections.len(), 3);
        assert!(!connections[0].link_prev);
        assert!(connections[0].link_next);
        assert!(connections[1].link_prev);
        assert!(connections[1].link_next);
        assert!(connections[2].link_prev);
        assert!(!connections[2].link_next);
        assert_eq!(connections[1].direction, Direction::Forward);
        assert_eq!(connections[2].direction, Direction::Forward);
        let summary = route_summary(&connections);
        assert_eq!(summary.ways, 3);
        assert_eq!(summary.breaks, 0);
        assert!(summary.is_sorted());
        assert_eq!(connections[1].tooltip_msgid(), "way is connected");
    }

    #[test]
    fn an_out_of_order_chain_reports_a_break() {
        let data = data("<osm version='0.6'>
            <node id='1' lat='0' lon='0'/><node id='2' lat='0' lon='1'/>
            <node id='3' lat='0' lon='2'/><node id='4' lat='0' lon='3'/>
            <way id='10'><nd ref='1'/><nd ref='2'/></way>
            <way id='11'><nd ref='2'/><nd ref='3'/></way>
            <way id='12'><nd ref='3'/><nd ref='4'/></way>
            <relation id='20'>
              <member type='way' ref='10' role=''/>
              <member type='way' ref='12' role=''/>
              <member type='way' ref='11' role=''/>
              <tag k='type' v='route'/>
            </relation>
          </osm>");
        let connections = way_connections(&data, &relation(&data, 20));
        assert!(!connections[1].link_prev);
        assert!(connections[2].link_prev, "11 follows 12");
        let summary = route_summary(&connections);
        assert_eq!(summary.breaks, 1);
        assert!(!summary.is_sorted());
        assert_eq!(
            connections[1].tooltip_msgid(),
            "way is connected to next relation member"
        );
    }

    #[test]
    fn a_backward_way_is_traversed_from_its_last_node() {
        let data = data("<osm version='0.6'>
            <node id='1' lat='0' lon='0'/><node id='2' lat='0' lon='1'/>
            <node id='3' lat='0' lon='2'/>
            <way id='10'><nd ref='1'/><nd ref='2'/></way>
            <way id='11'><nd ref='3'/><nd ref='2'/></way>
            <relation id='20'>
              <member type='way' ref='10' role=''/>
              <member type='way' ref='11' role=''/>
              <tag k='type' v='route'/>
            </relation>
          </osm>");
        let connections = way_connections(&data, &relation(&data, 20));
        assert!(connections[1].link_prev);
        assert_eq!(connections[1].direction, Direction::Backward);
    }

    #[test]
    fn a_forward_role_reads_as_the_way_direction() {
        let data = data("<osm version='0.6'>
            <node id='1' lat='0' lon='0'/><node id='2' lat='0' lon='1'/>
            <node id='3' lat='0' lon='2'/>
            <way id='10'><nd ref='1'/><nd ref='2'/></way>
            <way id='11'><nd ref='2'/><nd ref='3'/></way>
            <relation id='20'>
              <member type='way' ref='10' role='forward'/>
              <member type='way' ref='11' role='forward'/>
              <tag k='type' v='route'/>
            </relation>
          </osm>");
        let connections = way_connections(&data, &relation(&data, 20));
        assert!(connections[1].link_prev);
        assert!(connections[0].oneway_follows_next);
    }

    #[test]
    fn a_wrong_oneway_direction_is_flagged() {
        let data = data("<osm version='0.6'>
            <node id='1' lat='0' lon='0'/><node id='2' lat='0' lon='1'/>
            <node id='3' lat='0' lon='2'/>
            <way id='10'><nd ref='1'/><nd ref='2'/><tag k='oneway' v='yes'/></way>
            <way id='11'><nd ref='2'/><nd ref='3'/><tag k='oneway' v='yes'/></way>
            <relation id='20'>
              <member type='way' ref='11' role=''/>
              <member type='way' ref='10' role=''/>
              <tag k='type' v='route'/>
            </relation>
          </osm>");
        let connections = way_connections(&data, &relation(&data, 20));
        let summary = route_summary(&connections);
        assert!(summary.wrong_oneway > 0);
        assert!(!summary.is_sorted());
        assert!(
            connections
                .iter()
                .any(|connection| !connection.oneway_follows_previous
                    || !connection.oneway_follows_next),
            "the oneway direction contradicts the order"
        );
    }

    #[test]
    fn a_closed_ring_is_a_loop() {
        let data = data("<osm version='0.6'>
            <node id='1' lat='0' lon='0'/><node id='2' lat='0' lon='1'/>
            <node id='3' lat='1' lon='1'/>
            <way id='10'><nd ref='1'/><nd ref='2'/></way>
            <way id='11'><nd ref='2'/><nd ref='3'/></way>
            <way id='12'><nd ref='3'/><nd ref='1'/></way>
            <relation id='20'>
              <member type='way' ref='10' role=''/>
              <member type='way' ref='11' role=''/>
              <member type='way' ref='12' role=''/>
              <tag k='type' v='route'/>
            </relation>
          </osm>");
        let connections = way_connections(&data, &relation(&data, 20));
        assert!(connections.iter().all(|connection| connection.is_loop));
    }

    #[test]
    fn missing_and_incomplete_ways_are_not_valid() {
        let data = data("<osm version='0.6'>
            <node id='1' lat='0' lon='0'/><node id='2' lat='0' lon='1'/>
            <way id='10'><nd ref='1'/><nd ref='2'/></way>
            <way id='11'/>
            <relation id='20'>
              <member type='way' ref='10' role=''/>
              <member type='way' ref='11' role=''/>
              <member type='way' ref='99' role=''/>
              <member type='node' ref='1' role=''/>
              <tag k='type' v='route'/>
            </relation>
          </osm>");
        let connections = way_connections(&data, &relation(&data, 20));
        assert!(connections[0].valid);
        assert!(!connections[1].valid);
        assert!(!connections[2].valid);
        assert!(!connections[3].valid);
        assert_eq!(connections[1].tooltip_msgid(), "");
    }

    #[test]
    fn sorting_puts_the_chain_in_order_and_keeps_unsortable_rows_last() {
        let data = data("<osm version='0.6'>
            <node id='1' lat='0' lon='0'/><node id='2' lat='0' lon='1'/>
            <node id='3' lat='0' lon='2'/><node id='4' lat='0' lon='3'/>
            <way id='10'><nd ref='1'/><nd ref='2'/></way>
            <way id='11'><nd ref='2'/><nd ref='3'/></way>
            <way id='12'><nd ref='3'/><nd ref='4'/></way>
            <relation id='20'>
              <member type='way' ref='12' role=''/>
              <member type='node' ref='1' role='stop'/>
              <member type='way' ref='10' role=''/>
              <member type='way' ref='11' role=''/>
              <tag k='type' v='route'/>
            </relation>
          </osm>");
        let relation = relation(&data, 20);
        let order = connected_member_order(&data, &relation.members);
        assert_eq!(order.len(), 4);
        // The three ways form one chain, walked from the lowest-index member:
        // 12 (nodes 3-4), then 11 (2-3), then 10 (1-2).
        assert_eq!(&order[..3], &[0, 3, 2], "the way chain is walked in order");
        assert_eq!(order[3], 1, "the stop node keeps its place at the end");
    }

    #[test]
    fn sorting_a_sorted_relation_is_the_identity() {
        let data = data(CHAIN);
        let relation = relation(&data, 20);
        assert_eq!(connected_member_order(&data, &relation.members), vec![0, 1, 2]);
        assert!(connected_member_order(&data, &[]).is_empty());
    }

    #[test]
    fn direction_reverses_and_roundabouts_are_detected() {        assert_eq!(Direction::Forward.reversed(), Direction::Backward);
        assert_eq!(Direction::Backward.reversed(), Direction::Forward);
        assert_eq!(Direction::None.reversed(), Direction::None);
        assert!(Direction::RoundaboutLeft.is_roundabout());
    }
}
