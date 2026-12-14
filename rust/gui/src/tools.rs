//! Window-free tool state machines: selection, way drawing and node dragging.
//!
//! Everything here is plain data with small methods, so the behaviour of the
//! editing tools can be unit-tested without an egui context or a window.

use std::collections::HashSet;

use egui::{Pos2, Rect, Vec2};

use crate::osm::{self, DataSet, PrimitiveRef, Way};

/// The set of selected primitives. The last clicked primitive is the primary
/// one shown in the inspector when exactly one is selected.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Selection {
    items: Vec<PrimitiveRef>,
}

impl Selection {
    pub fn items(&self) -> &[PrimitiveRef] {
        &self.items
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn contains(&self, primitive: PrimitiveRef) -> bool {
        self.items.contains(&primitive)
    }

    /// The selected primitive when exactly one is selected.
    pub fn single(&self) -> Option<PrimitiveRef> {
        match self.items.as_slice() {
            [primitive] => Some(*primitive),
            _ => None,
        }
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }

    /// Replaces the selection with one primitive.
    pub fn set(&mut self, primitive: PrimitiveRef) {
        self.items = vec![primitive];
    }

    /// Removes one primitive from the selection.
    pub fn remove(&mut self, primitive: PrimitiveRef) {
        self.items.retain(|item| *item != primitive);
    }

    /// Replaces the selection with several primitives, keeping first-seen order.
    pub fn set_many(&mut self, primitives: impl IntoIterator<Item = PrimitiveRef>) {
        self.items.clear();
        for primitive in primitives {
            if !self.items.contains(&primitive) {
                self.items.push(primitive);
            }
        }
    }

    /// Applies one click on `hit`. A plain click replaces the selection;
    /// shift-click (additive) toggles the clicked primitive.
    pub fn click(&mut self, hit: Option<PrimitiveRef>, additive: bool) {
        match (hit, additive) {
            (Some(primitive), true) => {
                if let Some(index) = self.items.iter().position(|item| *item == primitive) {
                    self.items.remove(index);
                } else {
                    self.items.push(primitive);
                }
            }
            (Some(primitive), false) => self.items = vec![primitive],
            (None, false) => self.items.clear(),
            (None, true) => {}
        }
    }

    /// Drops primitives that were deleted or no longer exist (after undo/redo
    /// or a delete).
    pub fn retain_existing(&mut self, data: &DataSet) {
        self.items
            .retain(|primitive| osm::is_live(data, *primitive));
    }

    /// Selects every live primitive of the data set in JOSM's dataset order
    /// (nodes, ways, relations, each by id). JOSM's `SelectAllAction`.
    pub fn select_all(&mut self, data: &DataSet) {
        self.items.clear();
        self.items.extend(live_primitives(data));
    }

    /// Selects exactly the live primitives that are not selected. JOSM's
    /// `InvertSelectionAction`.
    pub fn invert(&mut self, data: &DataSet) {
        self.items = live_primitives(data)
            .filter(|primitive| !self.items.contains(primitive))
            .collect();
    }

    /// Extends the selected ways along their endpoints while the continuation
    /// is unambiguous, JOSM's `SelectNonBranchingWaySequencesAction` (Shift+W).
    ///
    /// A node sequences on when exactly one unselected live way has it as an
    /// endpoint; two or more candidates are a branch and stop that end. Other
    /// selected primitives stay selected, and no undo entry is created because
    /// this only changes the selection.
    pub fn extend_non_branching_way_sequences(&mut self, data: &DataSet) {
        let mut selected_ways: HashSet<i64> = self
            .items
            .iter()
            .filter_map(|primitive| match primitive {
                PrimitiveRef::Way(id) => Some(*id),
                _ => None,
            })
            .collect();
        if selected_ways.is_empty() {
            return;
        }

        let mut endpoints: HashSet<i64> = HashSet::new();
        let mut outer: HashSet<i64> = HashSet::new();
        for id in selected_ways.iter().copied().collect::<Vec<_>>() {
            if let Some(way) = data.way(id).filter(|way| !way.deleted) {
                add_endpoints(&way.nodes, &mut endpoints, &mut outer);
            }
        }

        let mut added = Vec::new();
        loop {
            let mut candidates: Vec<i64> = outer.iter().copied().collect();
            candidates.sort_unstable();
            let mut next = None;
            for node in candidates {
                let mut found: Option<i64> = None;
                for way in data.ways.values() {
                    if way.deleted
                        || way.nodes.len() < 2
                        || selected_ways.contains(&way.id)
                        || (way.nodes.first() != Some(&node)
                            && way.nodes.last() != Some(&node))
                    {
                        continue;
                    }
                    if found.is_some() {
                        // A branch: more than one way continues here.
                        found = None;
                        break;
                    }
                    found = Some(way.id);
                }
                if let Some(id) = found {
                    next = Some(id);
                    break;
                }
            }
            let Some(id) = next else { break };
            selected_ways.insert(id);
            added.push(PrimitiveRef::Way(id));
            if let Some(way) = data.way(id).filter(|way| !way.deleted) {
                add_endpoints(&way.nodes, &mut endpoints, &mut outer);
            }
        }

        if !added.is_empty() {
            let mut items = self.items.clone();
            items.extend(added);
            self.set_many(items);
        }
    }

    /// Selects the child objects (way nodes and relation members) shared by
    /// every selected primitive, JOSM's `SelectSharedChildObjectsAction`.
    /// A selected node has no children, so it makes the result empty.
    pub fn select_shared_children(&mut self, data: &DataSet) {
        if self.items.is_empty() {
            return;
        }
        let selections = self.items.clone();
        let mut shared: Option<Vec<PrimitiveRef>> = None;
        for primitive in selections {
            let children = child_primitives(data, primitive);
            match &mut shared {
                None => shared = Some(children),
                Some(acc) => acc.retain(|child| children.contains(child)),
            }
            if shared.as_ref().is_some_and(|items| items.is_empty()) {
                break;
            }
        }
        if let Some(shared) = shared {
            self.set_many(shared);
        }
    }
}

/// Child primitives referred by `primitive`: a way's nodes, a relation's
/// members, nothing for a node. Only live objects are returned.
fn child_primitives(data: &DataSet, primitive: PrimitiveRef) -> Vec<PrimitiveRef> {
    match primitive {
        PrimitiveRef::Node(_) => Vec::new(),
        PrimitiveRef::Way(id) => data
            .way(id)
            .filter(|way| !way.deleted)
            .map(|way| {
                way.nodes
                    .iter()
                    .map(|node| PrimitiveRef::Node(*node))
                    .filter(|child| osm::is_live(data, *child))
                    .collect()
            })
            .unwrap_or_default(),
        PrimitiveRef::Relation(id) => data
            .relation(id)
            .filter(|relation| !relation.deleted)
            .map(|relation| {
                relation
                    .members
                    .iter()
                    .filter_map(|member| match member.kind.as_str() {
                        "node" => Some(PrimitiveRef::Node(member.id)),
                        "way" => Some(PrimitiveRef::Way(member.id)),
                        "relation" => Some(PrimitiveRef::Relation(member.id)),
                        _ => None,
                    })
                    .filter(|child| osm::is_live(data, *child))
                    .collect()
            })
            .unwrap_or_default(),
    }
}

/// Registers a way's endpoints for the non-branching sequence search. An
/// endpoint seen twice is an inner junction, not an outer end.
fn add_endpoints(nodes: &[i64], endpoints: &mut HashSet<i64>, outer: &mut HashSet<i64>) {
    for node in [nodes.first(), nodes.last()].into_iter().flatten() {
        if endpoints.insert(*node) {
            outer.insert(*node);
        } else {
            outer.remove(node);
        }
    }
}

/// Every live primitive in JOSM's dataset order.
fn live_primitives(data: &DataSet) -> impl Iterator<Item = PrimitiveRef> + '_ {
    data.nodes
        .values()
        .filter(|node| !node.deleted)
        .map(|node| PrimitiveRef::Node(node.id))
        .chain(
            data.ways
                .values()
                .filter(|way| !way.deleted)
                .map(|way| PrimitiveRef::Way(way.id)),
        )
        .chain(
            data.relations
                .values()
                .filter(|relation| !relation.deleted)
                .map(|relation| PrimitiveRef::Relation(relation.id)),
        )
}

/// The way a draw draft is extending, and which end it grows from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WayExtension {
    pub way: i64,
    pub at_start: bool,
}

/// The rectangle dragged in JOSM's Zoom map mode, in screen points.
///
/// The box is drawn while dragging and frames the view on release; the map
/// view itself does the projection so this stays a tiny testable state.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ZoomBox {
    start: Pos2,
    current: Pos2,
}

impl ZoomBox {
    /// JOSM ignores boxes narrower or shorter than three pixels.
    pub const MIN_SIZE: f32 = 3.0;

    pub fn new(start: Pos2) -> Self {
        Self {
            start,
            current: start,
        }
    }

    pub fn update(&mut self, current: Pos2) {
        self.current = current;
    }

    /// The rectangle in screen coordinates, normalized to positive extents.
    pub fn rect(&self) -> egui::Rect {
        egui::Rect::from_two_pos(self.start, self.current)
    }

    /// Whether the box is large enough to zoom to instead of cancelling.
    pub fn is_meaningful(&self) -> bool {
        let rect = self.rect();
        rect.width() >= Self::MIN_SIZE && rect.height() >= Self::MIN_SIZE
    }
}

/// A hand-drawn selection polygon, stored in geographic coordinates so it is
/// independent of the viewport (pan/zoom) and scriptable.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Lasso {
    points: Vec<(f64, f64)>,
}

impl Lasso {
    /// Points closer than this (in degrees) are ignored while dragging.
    const MIN_STEP: f64 = 1e-7;

    pub fn is_active(&self) -> bool {
        !self.points.is_empty()
    }

    pub fn points(&self) -> &[(f64, f64)] {
        &self.points
    }

    /// Adds one point; returns false for a repeated point.
    pub fn push(&mut self, point: (f64, f64)) -> bool {
        if let Some(last) = self.points.last() {
            if (last.0 - point.0).abs() < Self::MIN_STEP
                && (last.1 - point.1).abs() < Self::MIN_STEP
            {
                return false;
            }
        }
        self.points.push(point);
        true
    }

    /// Takes the polygon when it can enclose an area (at least three points).
    pub fn finish(&mut self) -> Option<Vec<(f64, f64)>> {
        if self.points.len() < 3 {
            return None;
        }
        Some(std::mem::take(&mut self.points))
    }

    /// Abandons the polygon and returns its points.
    pub fn cancel(&mut self) -> Vec<(f64, f64)> {
        std::mem::take(&mut self.points)
    }
}

/// The in-progress way of the draw tool.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DrawState {
    pub nodes: Vec<i64>,
    /// Set when the draft grows an existing way instead of creating one.
    pub extension: Option<WayExtension>,
    /// The next click starts a new way instead of continuing the selected
    /// one. Esc sets it so the finished way stays selected for tagging but
    /// the next click does not extend it again; the next draw click consumes
    /// it.
    pub start_fresh: bool,
}

impl DrawState {
    pub fn is_active(&self) -> bool {
        !self.nodes.is_empty()
    }

    pub fn extension(&self) -> Option<WayExtension> {
        self.extension
    }

    /// Starts extending `way` from one of its endpoints (JOSM's
    /// `findNodeToContinueFrom`). Returns false when a draft is already active.
    pub fn start_from_way(&mut self, way: &Way, at_start: bool) -> bool {
        if self.is_active() || way.nodes.len() < 2 {
            return false;
        }
        let endpoint = if at_start {
            way.nodes[0]
        } else {
            *way.nodes.last().expect("at least two nodes")
        };
        self.nodes = vec![endpoint];
        self.extension = Some(WayExtension { way: way.id, at_start });
        self.start_fresh = false;
        true
    }

    /// Moves an active extension to the other end of the same way, seeding
    /// the draft with that endpoint.
    pub fn switch_end(&mut self, endpoint: i64) -> bool {
        let Some(extension) = &mut self.extension else {
            return false;
        };
        extension.at_start = !extension.at_start;
        self.nodes = vec![endpoint];
        true
    }

    /// Appends a node, ignoring a repeated click on the same node.
    pub fn push(&mut self, node: i64) -> bool {
        if self.nodes.last() == Some(&node) {
            return false;
        }
        self.nodes.push(node);
        true
    }

    /// Takes the way's node list when it can become a way (at least two
    /// nodes). With fewer nodes the draft is left alone.
    pub fn finish(&mut self) -> Option<Vec<i64>> {
        if self.nodes.len() < 2 {
            return None;
        }
        self.extension = None;
        self.start_fresh = false;
        Some(std::mem::take(&mut self.nodes))
    }

    /// Abandons the draft and returns the nodes it referenced.
    pub fn cancel(&mut self) -> Vec<i64> {
        self.extension = None;
        self.start_fresh = false;
        std::mem::take(&mut self.nodes)
    }
}

/// The primitives being dragged on the map. Screen-space only; the app
/// converts the final position back to a coordinate and issues one move
/// command. A node press carries one node; a way press carries every node of
/// the way, so the preview moves the whole outline, not just its anchor.
#[derive(Clone, Debug, PartialEq)]
pub struct MoveDrag {
    pub nodes: Vec<i64>,
    pub start: Pos2,
    pub current: Pos2,
}

impl MoveDrag {
    pub fn new(node: i64, start: Pos2) -> Self {
        Self::with_nodes(vec![node], start)
    }

    pub fn with_nodes(nodes: Vec<i64>, start: Pos2) -> Self {
        Self {
            nodes,
            start,
            current: start,
        }
    }

    pub fn update(&mut self, pos: Pos2) {
        self.current = pos;
    }

    /// Total pointer movement since the drag started.
    pub fn delta(&self) -> Vec2 {
        self.current - self.start
    }

    /// The visual offset applied to the dragged primitives (and the rest of
    /// the selection) while the pointer is down, before the single undoable
    /// move is committed.
    pub fn preview(&self, selection: &Selection) -> MovePreview {
        let delta = self.delta();
        let mut offsets: Vec<(i64, Vec2)> =
            self.nodes.iter().map(|node| (*node, delta)).collect();
        for primitive in selection.items() {
            if let PrimitiveRef::Node(id) = primitive
                && !self.nodes.contains(id)
            {
                offsets.push((*id, delta));
            }
        }
        MovePreview { offsets }
    }
}

/// JOSM's `findNodeToContinueFrom` decision for the Add mode: when a node is
/// clicked, continue the one way that ends there; if no way or more than one
/// way ends there (or the node is only an interior node), start a new way from
/// the node.
pub fn way_to_continue(data: &DataSet, node: i64) -> Option<i64> {
    let mut ending = data
        .ways
        .values()
        .filter(|way| !way.deleted && way.nodes.len() >= 2)
        .filter(|way| way.nodes.first() == Some(&node) || way.nodes.last() == Some(&node))
        .map(|way| way.id);
    let first = ending.next()?;
    if ending.next().is_some() {
        None
    } else {
        Some(first)
    }
}

/// What a press in the select/move mode grabbed, decided with the same
/// picking the hover highlight uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectCandidate {
    Node(i64),
    /// A way and the lower index of the segment under the pointer.
    Way(i64, usize),
}

impl SelectCandidate {
    /// The one picking both the hover highlight and a select press use: the
    /// nearest candidate under the pointer, in the same order repeated clicks
    /// cycle through (see [`order_hits`]).
    pub fn pick(
        map: &crate::map::MapView,
        rect: Rect,
        pos: Pos2,
        data: &DataSet,
    ) -> Option<Self> {
        order_hits(map.hit_candidates(rect, pos, data))
            .into_iter()
            .next()
    }

    /// The primitive this candidate points at, without the segment.
    pub fn primitive(self) -> PrimitiveRef {
        match self {
            Self::Node(id) => PrimitiveRef::Node(id),
            Self::Way(id, _) => PrimitiveRef::Way(id),
        }
    }

    /// Sort rank of the primitive kind: nodes before ways when distances tie.
    fn kind_rank(self) -> u8 {
        match self {
            Self::Node(_) => 0,
            Self::Way(_, _) => 1,
        }
    }

    fn id(self) -> i64 {
        match self {
            Self::Node(id) | Self::Way(id, _) => id,
        }
    }
}

/// One primitive under the pointer with its screen distance, as returned by
/// [`crate::map::MapView::hit_candidates`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SelectHit {
    pub candidate: SelectCandidate,
    pub distance: f32,
}

/// The repeated-click order: nearest first by screen distance, ties broken by
/// primitive kind (node before way) and then by id. A way appears once, at its
/// closest segment, so every overlapping primitive is one candidate. The
/// order is deterministic and independent of the data set's iteration order.
pub fn order_hits(hits: Vec<SelectHit>) -> Vec<SelectCandidate> {
    let mut hits = hits;
    hits.sort_by(|a, b| {
        a.distance
            .total_cmp(&b.distance)
            .then_with(|| a.candidate.kind_rank().cmp(&b.candidate.kind_rank()))
            .then_with(|| a.candidate.id().cmp(&b.candidate.id()))
    });
    hits.into_iter().map(|hit| hit.candidate).collect()
}

/// The next index of a cycle, wrapping after the last candidate.
pub fn next_candidate(index: usize, len: usize) -> Option<usize> {
    (len > 0).then(|| (index + 1) % len)
}

/// The repeated-click cycle: a click within [`Self::SAME_SPOT`] of the last one
/// on the same candidate set advances to the next candidate, wrapping at the
/// end. Anywhere else starts over at the nearest candidate.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ClickCycle {
    anchor: Option<Pos2>,
    candidates: Vec<SelectCandidate>,
    index: usize,
}

impl ClickCycle {
    /// How far the pointer may move and still count as the same spot, in
    /// screen points.
    pub const SAME_SPOT: f32 = 4.0;

    pub fn reset(&mut self) {
        self.anchor = None;
        self.candidates.clear();
        self.index = 0;
    }

    pub fn selected(&self) -> Option<SelectCandidate> {
        self.candidates.get(self.index).copied()
    }

    /// 1-based progress through the cycle, when one is active.
    pub fn progress(&self) -> Option<(usize, usize)> {
        (!self.candidates.is_empty()).then_some((self.index + 1, self.candidates.len()))
    }

    /// Registers one click at `pos` with the candidates found under it and
    /// returns the candidate it selects. An empty candidate list clears the
    /// cycle; a click away from the anchor or on a different candidate set
    /// restarts it at the nearest candidate.
    pub fn click(&mut self, pos: Pos2, candidates: Vec<SelectCandidate>) -> Option<SelectCandidate> {
        if candidates.is_empty() {
            self.reset();
            return None;
        }
        let same_spot = self
            .anchor
            .is_some_and(|anchor| anchor.distance(pos) <= Self::SAME_SPOT);
        let same_candidates = self.candidates == candidates;
        self.index = if same_spot && same_candidates {
            next_candidate(self.index, candidates.len()).unwrap_or(0)
        } else {
            0
        };
        self.anchor = Some(pos);
        self.candidates = candidates;
        self.selected()
    }
}

/// A press that has not moved past the drag threshold yet. The candidate is
/// fixed at press time: once a gesture commits it never switches target.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SelectPress {
    pub start: Pos2,
    pub candidate: Option<SelectCandidate>,
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
}

/// What a select-mode press commits to once the pointer moved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectCommit {
    /// Move the grabbed primitive (the whole selection moves with it).
    Move(SelectCandidate),
    /// Start the rubber-band box.
    Box,
    /// Released without leaving the threshold: a plain click.
    Click,
}

impl SelectPress {
    /// Movement in points before a press becomes a drag.
    pub const DRAG_THRESHOLD: f32 = 3.0;

    /// Decides what the pointer position commits to. Before the threshold
    /// nothing happens; releasing below it is a click. The candidate captured
    /// at press time decides between moving and the rubber band, so a drag can
    /// never turn into a box once it started on an object.
    pub fn update(&self, pointer: Pos2, released: bool) -> Option<SelectCommit> {
        if pointer.distance(self.start) <= Self::DRAG_THRESHOLD {
            return released.then_some(SelectCommit::Click);
        }
        Some(match self.candidate {
            Some(candidate) => SelectCommit::Move(candidate),
            None => SelectCommit::Box,
        })
    }
}

/// A rubber-band selection box dragged on empty canvas in the combined
/// select/move mode.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SelectBox {
    pub start: Pos2,
    pub current: Pos2,
    /// Shift was held at the start: add to the selection.
    pub additive: bool,
    /// Ctrl was held at the start: remove from the selection.
    pub subtractive: bool,
}

impl SelectBox {
    pub fn new(start: Pos2, additive: bool, subtractive: bool) -> Self {
        Self {
            start,
            current: start,
            additive,
            subtractive,
        }
    }

    pub fn update(&mut self, pos: Pos2) {
        self.current = pos;
    }

    pub fn rect(&self) -> Rect {
        Rect::from_two_pos(self.start, self.current)
    }
}

/// A way node being placed precisely by the Accuracy tool: the pointer
/// position is snapped to nearby nodes and segments before committing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AccuracyDrag {
    pub node: i64,
    pub start: Pos2,
    pub current: Pos2,
}

impl AccuracyDrag {
    pub fn new(node: i64, start: Pos2) -> Self {
        Self {
            node,
            start,
            current: start,
        }
    }

    pub fn update(&mut self, pos: Pos2) {
        self.current = pos;
    }

    pub fn delta(&self) -> Vec2 {
        self.current - self.start
    }
}

/// A way being offset into a parallel copy by dragging to one side.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ParallelDrag {
    pub way: i64,
    pub start: Pos2,
    pub current: Pos2,
}

impl ParallelDrag {
    pub fn new(way: i64, start: Pos2) -> Self {
        Self {
            way,
            start,
            current: start,
        }
    }

    pub fn update(&mut self, pos: Pos2) {
        self.current = pos;
    }

    pub fn delta(&self) -> Vec2 {
        self.current - self.start
    }
}

/// Paint-time offsets for the nodes being dragged.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MovePreview {
    pub offsets: Vec<(i64, Vec2)>,
}

/// Which transform a Shift/Alt drag applies to the selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransformKind {
    Rotate,
    Scale,
}

/// A rotate or scale drag on the selection, around the selection's centre.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TransformDrag {
    pub kind: TransformKind,
    pub pivot: Pos2,
    pub start: Pos2,
    pub current: Pos2,
}

impl TransformDrag {
    pub fn new(kind: TransformKind, pivot: Pos2, start: Pos2) -> Self {
        Self {
            kind,
            pivot,
            start,
            current: start,
        }
    }

    pub fn update(&mut self, pos: Pos2) {
        self.current = pos;
    }

    pub fn delta(&self) -> Vec2 {
        self.current - self.start
    }

    /// The angle from the pivot to a point, measured like JOSM's
    /// `RotateCommand` (clockwise from north, because the map is north-up).
    fn josm_angle(&self, pos: Pos2) -> f64 {
        f64::from(pos.x - self.pivot.x).atan2(f64::from(self.pivot.y - pos.y))
    }

    /// Clockwise-positive rotation in degrees, wrapped to (-180, 180].
    pub fn angle_degrees(&self) -> f64 {
        let mut degrees = (self.josm_angle(self.current) - self.josm_angle(self.start)).to_degrees();
        while degrees > 180.0 {
            degrees -= 360.0;
        }
        while degrees <= -180.0 {
            degrees += 360.0;
        }
        degrees
    }

    /// Ratio of the current pivot distance to the starting one.
    pub fn scale_factor(&self) -> f64 {
        let start = f64::from((self.start - self.pivot).length()).max(1e-3);
        f64::from((self.current - self.pivot).length()) / start
    }
}

/// A way segment being extruded by dragging it. Screen-space only; the app
/// converts the final offset back to a geographic delta and issues one
/// `Extrude segment` command.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ExtrudeDrag {
    pub way: i64,
    pub segment: usize,
    pub start: Pos2,
    pub current: Pos2,
    /// Perpendicular lock: move only along the segment's normal. On by
    /// default; Ctrl or Shift frees the angle.
    pub angle_lock: bool,
}

impl ExtrudeDrag {
    pub fn new(way: i64, segment: usize, start: Pos2) -> Self {
        Self {
            way,
            segment,
            start,
            current: start,
            angle_lock: true,
        }
    }

    /// The perpendicular lock for the held modifiers: it is on by default and
    /// Ctrl or Shift frees the angle.
    pub fn locks_angle(ctrl: bool, shift: bool) -> bool {
        !(ctrl || shift)
    }

    pub fn update(&mut self, pos: Pos2) {
        self.current = pos;
    }

    /// Total pointer movement since the drag started.
    pub fn delta(&self) -> Vec2 {
        self.current - self.start
    }

    /// The pointer movement, projected onto `normal` when the 90° lock is on.
    /// `normal` must be a unit vector.
    pub fn constrained_delta(&self, normal: Vec2) -> Vec2 {
        let delta = self.delta();
        if self.angle_lock {
            normal * delta.dot(normal)
        } else {
            delta
        }
    }
}

impl MovePreview {
    /// The offset for one node, zero when it is not being moved.
    pub fn offset(&self, node: i64) -> Vec2 {
        self.offsets
            .iter()
            .find(|(id, _)| *id == node)
            .map(|(_, delta)| *delta)
            .unwrap_or(Vec2::ZERO)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parallel_drag_tracks_the_pointer() {
        let mut drag = ParallelDrag::new(10, Pos2::new(0.0, 0.0));
        drag.update(Pos2::new(-4.0, 6.0));
        assert_eq!(drag.delta(), Vec2::new(-4.0, 6.0));
        assert_eq!(drag.way, 10);
    }

    #[test]
    fn accuracy_drag_tracks_the_pointer() {
        let mut drag = AccuracyDrag::new(7, Pos2::new(1.0, 1.0));
        drag.update(Pos2::new(4.0, 5.0));
        assert_eq!(drag.node, 7);
        assert_eq!(drag.delta(), Vec2::new(3.0, 4.0));
    }

    #[test]
    fn extrude_drag_tracks_the_pointer() {
        let mut drag = ExtrudeDrag::new(10, 1, Pos2::new(5.0, 5.0));
        assert_eq!(drag.delta(), Vec2::ZERO);
        drag.update(Pos2::new(15.0, 2.0));
        assert_eq!(drag.delta(), Vec2::new(10.0, -3.0));
        assert_eq!(drag.way, 10);
        assert_eq!(drag.segment, 1);
    }

    fn data(xml: &str) -> DataSet {
        rosm_core::xml::parse_str(xml)
    }

    #[test]
    fn add_mode_continues_the_one_way_that_ends_at_the_node() {
        // One ending way (plus another way using the node inside).
        let ds = data(
            "<osm version='0.6'>
               <node id='1' lat='0' lon='0'/><node id='2' lat='1' lon='0'/>
               <node id='3' lat='2' lon='0'/><node id='4' lat='3' lon='0'/>
               <node id='5' lat='4' lon='0'/>
               <way id='10'><nd ref='1'/><nd ref='2'/><nd ref='3'/></way>
               <way id='11'><nd ref='3'/><nd ref='4'/><nd ref='5'/></way>
             </osm>",
        );
        // Two ways end at node 3 now: ambiguous.
        assert_eq!(way_to_continue(&ds, 3), None);
        // Node 1 ends only way 10; node 2 is one of its interior nodes.
        assert_eq!(way_to_continue(&ds, 1), Some(10));
        assert_eq!(way_to_continue(&ds, 2), None);
        // The other way's interior node 4 starts a new way; its end 5 continues it.
        assert_eq!(way_to_continue(&ds, 4), None);
        assert_eq!(way_to_continue(&ds, 5), Some(11));
        // A node used by a single way is continued only at its end.
        let ds = data(
            "<osm version='0.6'>
               <node id='1' lat='0' lon='0'/><node id='2' lat='1' lon='0'/>
               <node id='3' lat='2' lon='0'/>
               <way id='10'><nd ref='1'/><nd ref='2'/><nd ref='3'/></way>
             </osm>",
        );
        assert_eq!(way_to_continue(&ds, 2), None, "interior node");
        assert_eq!(way_to_continue(&ds, 3), Some(10), "endpoint");
        assert_eq!(way_to_continue(&ds, 99), None, "node on no way");
    }

    #[test]
    fn the_selection_box_is_the_dragged_rectangle() {
        let mut select_box = SelectBox::new(Pos2::new(10.0, 20.0), true, false);
        select_box.update(Pos2::new(4.0, 30.0));
        assert_eq!(
            select_box.rect(),
            Rect::from_min_max(Pos2::new(4.0, 20.0), Pos2::new(10.0, 30.0))
        );
        assert!(select_box.additive);
        assert!(!select_box.subtractive);
    }

    #[test]
    fn the_extrude_angle_lock_projects_onto_the_segment_normal() {
        let mut drag = ExtrudeDrag::new(10, 1, Pos2::new(0.0, 0.0));
        drag.update(Pos2::new(10.0, 4.0));
        assert!(drag.angle_lock, "perpendicular by default");
        let normal = Vec2::new(0.0, -1.0);
        assert_eq!(drag.constrained_delta(normal), Vec2::new(0.0, 4.0));
        drag.angle_lock = false;
        assert_eq!(drag.constrained_delta(normal), Vec2::new(10.0, 4.0));
        let normal = Vec2::new(1.0, 0.0);
        drag.angle_lock = true;
        assert_eq!(drag.constrained_delta(normal), Vec2::new(10.0, 0.0));
        drag.angle_lock = false;
        assert_eq!(drag.constrained_delta(normal), Vec2::new(10.0, 4.0));
    }

    #[test]
    fn ctrl_or_shift_frees_the_extrude_angle() {
        assert!(ExtrudeDrag::locks_angle(false, false));
        assert!(!ExtrudeDrag::locks_angle(true, false));
        assert!(!ExtrudeDrag::locks_angle(false, true));
        assert!(!ExtrudeDrag::locks_angle(true, true));
    }

    #[test]
    fn plain_clicks_replace_and_shift_clicks_toggle() {
        let mut selection = Selection::default();
        selection.click(Some(PrimitiveRef::Node(1)), false);
        assert_eq!(selection.single(), Some(PrimitiveRef::Node(1)));

        selection.click(Some(PrimitiveRef::Way(2)), false);
        assert_eq!(selection.single(), Some(PrimitiveRef::Way(2)));

        selection.click(Some(PrimitiveRef::Node(1)), true);
        assert_eq!(selection.len(), 2);
        assert!(selection.contains(PrimitiveRef::Node(1)));

        selection.click(Some(PrimitiveRef::Node(1)), true);
        assert_eq!(selection.items(), &[PrimitiveRef::Way(2)]);

        selection.click(None, false);
        assert!(selection.is_empty());

        selection.set_many([PrimitiveRef::Node(1), PrimitiveRef::Node(1), PrimitiveRef::Way(2)]);
        assert_eq!(selection.items(), &[PrimitiveRef::Node(1), PrimitiveRef::Way(2)]);
    }

    #[test]
    fn repeated_click_candidates_are_nearest_first_with_a_stable_tie_break() {
        let hits = vec![
            SelectHit {
                candidate: SelectCandidate::Way(12, 0),
                distance: 5.0,
            },
            SelectHit {
                candidate: SelectCandidate::Node(9),
                distance: 5.0,
            },
            SelectHit {
                candidate: SelectCandidate::Way(10, 0),
                distance: 5.0,
            },
            SelectHit {
                candidate: SelectCandidate::Node(3),
                distance: 1.0,
            },
        ];
        assert_eq!(
            order_hits(hits),
            vec![
                SelectCandidate::Node(3),
                SelectCandidate::Node(9),
                SelectCandidate::Way(10, 0),
                SelectCandidate::Way(12, 0),
            ],
            "nearest first, then node before way, then id"
        );
    }

    #[test]
    fn next_candidate_wraps_and_handles_an_empty_cycle() {
        assert_eq!(next_candidate(0, 3), Some(1));
        assert_eq!(next_candidate(2, 3), Some(0));
        assert_eq!(next_candidate(0, 1), Some(0));
        assert_eq!(next_candidate(0, 0), None);
    }

    #[test]
    fn the_click_cycle_advances_wraps_and_restarts_away_from_the_spot() {
        let pos = Pos2::new(100.0, 100.0);
        let candidates = vec![
            SelectCandidate::Node(1),
            SelectCandidate::Way(10, 0),
            SelectCandidate::Way(11, 0),
        ];
        let mut cycle = ClickCycle::default();
        assert_eq!(cycle.click(pos, candidates.clone()), Some(SelectCandidate::Node(1)));
        assert_eq!(cycle.progress(), Some((1, 3)));
        assert_eq!(
            cycle.click(pos, candidates.clone()),
            Some(SelectCandidate::Way(10, 0))
        );
        assert_eq!(cycle.progress(), Some((2, 3)));
        assert_eq!(
            cycle.click(pos, candidates.clone()),
            Some(SelectCandidate::Way(11, 0))
        );
        assert_eq!(cycle.progress(), Some((3, 3)));
        assert_eq!(
            cycle.click(pos, candidates.clone()),
            Some(SelectCandidate::Node(1)),
            "after the last candidate the cycle wraps"
        );
        // Up to 4 px is still the same spot.
        assert_eq!(
            cycle.click(pos + Vec2::new(4.0, 0.0), candidates.clone()),
            Some(SelectCandidate::Way(10, 0))
        );
        // 6 px from the previous click (at pos + 4) restarts at the nearest
        // candidate.
        assert_eq!(
            cycle.click(pos + Vec2::new(10.0, 0.0), candidates.clone()),
            Some(SelectCandidate::Node(1))
        );
        assert_eq!(cycle.progress(), Some((1, 3)));
        // A different candidate set restarts as well.
        assert_eq!(
            cycle.click(pos + Vec2::new(10.0, 0.0), vec![SelectCandidate::Way(10, 0)]),
            Some(SelectCandidate::Way(10, 0))
        );
        assert_eq!(cycle.progress(), Some((1, 1)));
        // Empty space ends the cycle.
        assert_eq!(cycle.click(pos, Vec::new()), None);
        assert_eq!(cycle.progress(), None);
        assert_eq!(cycle.selected(), None);
    }

    #[test]
    fn selection_drops_missing_or_deleted_primitives() {
        let mut data = rosm_core::xml::parse_str(
            r#"<osm version='0.6'>
              <node id='1' lat='1' lon='2'/>
              <node id='2' lat='3' lon='4'/>
              <way id='10'><nd ref='1'/></way>
            </osm>"#,
        );
        let mut selection = Selection::default();
        selection.click(Some(PrimitiveRef::Node(1)), false);
        selection.click(Some(PrimitiveRef::Node(2)), true);
        selection.click(Some(PrimitiveRef::Way(10)), true);
        assert_eq!(selection.len(), 3);

        data.nodes.get_mut(&2).unwrap().deleted = true;
        selection.retain_existing(&data);
        assert_eq!(selection.len(), 2);
        assert!(!selection.contains(PrimitiveRef::Node(2)));
    }

    #[test]
    fn select_all_takes_live_primitives_and_invert_flips_them() {
        let mut data = rosm_core::xml::parse_str(
            r#"<osm version='0.6'>
              <node id='2' lat='1' lon='2'/>
              <node id='1' lat='3' lon='4'/>
              <way id='10'><nd ref='1'/></way>
              <relation id='20'><member type='way' ref='10' role=''/></relation>
            </osm>"#,
        );
        data.nodes.get_mut(&1).unwrap().deleted = true;
        let mut selection = Selection::default();
        selection.select_all(&data);
        assert_eq!(
            selection.items(),
            &[
                PrimitiveRef::Node(2),
                PrimitiveRef::Way(10),
                PrimitiveRef::Relation(20)
            ]
        );

        selection.set(PrimitiveRef::Way(10));
        selection.invert(&data);
        assert_eq!(
            selection.items(),
            &[PrimitiveRef::Node(2), PrimitiveRef::Relation(20)]
        );
        selection.invert(&data);
        assert_eq!(selection.items(), &[PrimitiveRef::Way(10)]);
    }

    #[test]
    fn non_branching_sequences_extend_both_ends_and_stop_at_a_branch() {
        let data = rosm_core::xml::parse_str(
            r#"<osm version='0.6'>
              <node id='1' lat='1' lon='1'/>
              <node id='2' lat='1' lon='2'/>
              <node id='3' lat='1' lon='3'/>
              <node id='4' lat='1' lon='4'/>
              <node id='5' lat='1' lon='5'/>
              <node id='6' lat='2' lon='4'/>
              <way id='10'><nd ref='1'/><nd ref='2'/></way>
              <way id='11'><nd ref='2'/><nd ref='3'/></way>
              <way id='12'><nd ref='3'/><nd ref='4'/></way>
              <way id='13'><nd ref='4'/><nd ref='5'/></way>
              <way id='14'><nd ref='4'/><nd ref='6'/></way>
            </osm>"#,
        );
        let mut selection = Selection::default();
        selection.set(PrimitiveRef::Way(11));
        selection.extend_non_branching_way_sequences(&data);
        assert_eq!(
            selection.items(),
            &[
                PrimitiveRef::Way(11),
                PrimitiveRef::Way(10),
                PrimitiveRef::Way(12)
            ],
            "both ends extend, the branch at node 4 stops the sequence"
        );
    }

    #[test]
    fn non_branching_sequences_need_a_selected_way_and_stop_at_a_shared_endpoint() {
        let data = rosm_core::xml::parse_str(
            r#"<osm version='0.6'>
              <node id='1' lat='1' lon='1'/>
              <node id='2' lat='1' lon='2'/>
              <node id='3' lat='1' lon='3'/>
              <node id='4' lat='2' lon='2'/>
              <way id='10'><nd ref='1'/><nd ref='2'/></way>
              <way id='20'><nd ref='2'/><nd ref='3'/></way>
              <way id='21'><nd ref='2'/><nd ref='4'/></way>
            </osm>"#,
        );
        let mut empty = Selection::default();
        empty.extend_non_branching_way_sequences(&data);
        assert!(empty.is_empty(), "no selected way means no change");

        let mut selection = Selection::default();
        selection.set(PrimitiveRef::Node(1));
        selection.extend_non_branching_way_sequences(&data);
        assert_eq!(
            selection.items(),
            &[PrimitiveRef::Node(1)],
            "non-way selection is left alone"
        );

        selection.set(PrimitiveRef::Way(10));
        selection.extend_non_branching_way_sequences(&data);
        assert_eq!(
            selection.items(),
            &[PrimitiveRef::Way(10)],
            "two ways branch off node 2, so the sequence cannot extend"
        );
    }

    #[test]
    fn shared_children_intersect_way_nodes_and_relation_members() {
        let data = rosm_core::xml::parse_str(
            r#"<osm version='0.6'>
              <node id='1' lat='1' lon='1'/>
              <node id='2' lat='1' lon='2'/>
              <node id='3' lat='1' lon='3'/>
              <node id='4' lat='2' lon='3'/>
              <way id='10'><nd ref='1'/><nd ref='2'/><nd ref='3'/></way>
              <way id='11'><nd ref='3'/><nd ref='2'/><nd ref='4'/></way>
              <relation id='20'><member type='way' ref='10' role='outer'/></relation>
              <relation id='21'><member type='way' ref='10' role=''/></relation>
            </osm>"#,
        );
        let mut selection = Selection::default();
        selection.set_many([PrimitiveRef::Way(10), PrimitiveRef::Way(11)]);
        selection.select_shared_children(&data);
        assert_eq!(
            selection.items(),
            &[PrimitiveRef::Node(2), PrimitiveRef::Node(3)],
            "only the nodes used by both ways"
        );

        selection.set(PrimitiveRef::Way(10));
        selection.select_shared_children(&data);
        assert_eq!(
            selection.items(),
            &[
                PrimitiveRef::Node(1),
                PrimitiveRef::Node(2),
                PrimitiveRef::Node(3)
            ],
            "one selected way contributes all its nodes"
        );

        selection.set_many([PrimitiveRef::Relation(20), PrimitiveRef::Relation(21)]);
        selection.select_shared_children(&data);
        assert_eq!(selection.items(), &[PrimitiveRef::Way(10)]);

        selection.set_many([PrimitiveRef::Way(10), PrimitiveRef::Node(1)]);
        selection.select_shared_children(&data);
        assert!(selection.is_empty(), "a selected node has no children");
    }

    #[test]
    fn shared_children_ignore_missing_members_and_empty_selection() {
        let mut data = rosm_core::xml::parse_str(
            r#"<osm version='0.6'>
              <node id='1' lat='1' lon='1'/>
              <node id='2' lat='1' lon='2'/>
              <way id='10'><nd ref='1'/><nd ref='2'/></way>
              <relation id='20'><member type='way' ref='10' role=''/><member type='node' ref='99' role=''/></relation>
            </osm>"#,
        );
        let mut selection = Selection::default();
        selection.set(PrimitiveRef::Relation(20));
        selection.select_shared_children(&data);
        assert_eq!(selection.items(), &[PrimitiveRef::Way(10)]);

        selection.clear();
        selection.select_shared_children(&data);
        assert!(selection.is_empty());

        data.ways.get_mut(&10).unwrap().deleted = true;
        selection.set(PrimitiveRef::Relation(20));
        selection.select_shared_children(&data);
        assert!(selection.is_empty(), "deleted children are skipped");
    }

    #[test]
    fn draw_state_rejects_repeats_and_needs_two_nodes() {
        let mut draft = DrawState::default();
        assert!(!draft.is_active());
        assert!(draft.finish().is_none());

        assert!(draft.push(1));
        assert!(
            !draft.push(1),
            "a repeated click on the same node is ignored"
        );
        assert!(draft.finish().is_none(), "one node is not a way");
        assert!(draft.is_active(), "the draft is kept");

        assert!(draft.push(2));
        assert_eq!(draft.finish(), Some(vec![1, 2]));
        assert!(!draft.is_active());
    }

    #[test]
    fn lasso_collects_points_and_needs_three() {
        let mut lasso = Lasso::default();
        assert!(!lasso.is_active());
        assert!(lasso.finish().is_none());
        assert!(lasso.push((1.0, 1.0)));
        assert!(!lasso.push((1.0, 1.0)), "a repeated point is ignored");
        assert!(lasso.push((1.0, 2.0)));
        assert!(lasso.finish().is_none(), "two points are not a polygon");
        assert!(lasso.is_active(), "the points are kept");
        assert!(lasso.push((2.0, 2.0)));
        assert_eq!(lasso.finish(), Some(vec![(1.0, 1.0), (1.0, 2.0), (2.0, 2.0)]));
        assert!(!lasso.is_active());

        lasso.push((1.0, 1.0));
        assert_eq!(lasso.cancel(), vec![(1.0, 1.0)]);
        assert!(!lasso.is_active());
    }

    #[test]
    fn cancelling_a_draft_returns_its_nodes() {
        let mut draft = DrawState::default();
        draft.push(1);
        draft.push(2);
        assert_eq!(draft.cancel(), vec![1, 2]);
        assert!(!draft.is_active());
    }

    #[test]
    fn draw_state_extends_a_way_from_either_end() {
        let data = rosm_core::xml::parse_str(
            r#"<osm version='0.6'>
              <node id='1' lat='1' lon='1'/>
              <node id='2' lat='2' lon='2'/>
              <node id='3' lat='3' lon='3'/>
              <way id='10'><nd ref='1'/><nd ref='2'/><nd ref='3'/></way>
            </osm>"#,
        );
        let way = data.way(10).unwrap().clone();
        let mut draft = DrawState::default();
        assert!(draft.start_from_way(&way, false));
        assert_eq!(draft.nodes, vec![3], "extension starts at the last node");
        assert_eq!(
            draft.extension(),
            Some(WayExtension {
                way: 10,
                at_start: false
            })
        );
        assert!(!draft.start_from_way(&way, true), "a draft is active");

        assert!(draft.push(4));
        assert!(draft.switch_end(1));
        assert_eq!(draft.nodes, vec![1]);
        assert!(draft.extension().unwrap().at_start);
        assert!(draft.push(5));
        assert_eq!(draft.finish(), Some(vec![1, 5]));
        assert_eq!(draft.extension(), None);

        draft.start_from_way(&way, false);
        draft.cancel();
        assert_eq!(draft.extension(), None);
        assert!(!draft.is_active());
    }

    #[test]
    fn transform_drag_measures_angle_and_scale() {
        let mut rotate = TransformDrag::new(
            TransformKind::Rotate,
            Pos2::new(0.0, 0.0),
            Pos2::new(10.0, 0.0),
        );
        rotate.update(Pos2::new(0.0, 10.0));
        assert!((rotate.angle_degrees() - 90.0).abs() < 1e-9, "{}", rotate.angle_degrees());
        rotate.update(Pos2::new(-10.0, 0.0));
        assert!((rotate.angle_degrees().abs() - 180.0).abs() < 1e-9);

        let mut scale = TransformDrag::new(
            TransformKind::Scale,
            Pos2::new(0.0, 0.0),
            Pos2::new(10.0, 0.0),
        );
        scale.update(Pos2::new(25.0, 0.0));
        assert!((scale.scale_factor() - 2.5).abs() < 1e-9);
        assert_eq!(scale.kind, TransformKind::Scale);
    }

    #[test]
    fn selection_remove_keeps_the_rest() {
        let mut selection = Selection::default();
        selection.set_many([PrimitiveRef::Node(1), PrimitiveRef::Way(2), PrimitiveRef::Node(3)]);
        selection.remove(PrimitiveRef::Way(2));
        assert_eq!(
            selection.items(),
            &[PrimitiveRef::Node(1), PrimitiveRef::Node(3)]
        );
        selection.remove(PrimitiveRef::Relation(9));
        assert_eq!(selection.len(), 2);
    }

    #[test]
    fn zoom_box_normalizes_and_rejects_tiny_drags() {
        let mut zoom = ZoomBox::new(Pos2::new(100.0, 80.0));
        assert!(!zoom.is_meaningful(), "a click is not a zoom box");
        zoom.update(Pos2::new(60.0, 140.0));
        assert_eq!(zoom.rect(), egui::Rect::from_min_max(Pos2::new(60.0, 80.0), Pos2::new(100.0, 140.0)));
        assert!(zoom.is_meaningful());

        let mut thin = ZoomBox::new(Pos2::new(0.0, 0.0));
        thin.update(Pos2::new(20.0, 2.0));
        assert!(!thin.is_meaningful());
        thin.update(Pos2::new(2.0, 20.0));
        assert!(!thin.is_meaningful());
        thin.update(Pos2::new(3.0, 3.0));
        assert!(thin.is_meaningful(), "exactly the JOSM minimum");
    }

    #[test]
    fn move_drag_tracks_the_pointer_offset() {
        let mut drag = MoveDrag::new(7, Pos2::new(10.0, 20.0));
        assert_eq!(drag.delta(), Vec2::ZERO);
        drag.update(Pos2::new(16.0, 12.0));
        assert_eq!(drag.delta(), Vec2::new(6.0, -8.0));
        let mut selection = Selection::default();
        selection.set_many([PrimitiveRef::Node(7), PrimitiveRef::Node(9)]);
        let preview = drag.preview(&selection);
        assert_eq!(preview.offset(7), Vec2::new(6.0, -8.0));
        assert_eq!(preview.offset(9), Vec2::new(6.0, -8.0));
        assert_eq!(preview.offset(3), Vec2::ZERO);
    }

    #[test]
    fn select_press_needs_the_threshold_before_committing() {
        let press = SelectPress {
            start: Pos2::new(100.0, 100.0),
            candidate: Some(SelectCandidate::Node(7)),
            shift: false,
            ctrl: false,
            alt: false,
        };
        // Below 3 px: nothing while the button is down, a click on release.
        assert_eq!(press.update(Pos2::new(102.0, 100.0), false), None);
        assert_eq!(
            press.update(Pos2::new(102.0, 100.0), true),
            Some(SelectCommit::Click)
        );
        // Just past 3 px: a move of the node captured at press time.
        assert_eq!(
            press.update(Pos2::new(103.5, 100.0), false),
            Some(SelectCommit::Move(SelectCandidate::Node(7)))
        );
    }

    #[test]
    fn select_press_on_empty_space_commits_to_a_box_only_after_the_threshold() {
        let press = SelectPress {
            start: Pos2::new(10.0, 10.0),
            candidate: None,
            shift: false,
            ctrl: false,
            alt: false,
        };
        assert_eq!(press.update(Pos2::new(11.0, 10.0), false), None);
        assert_eq!(press.update(Pos2::new(11.0, 10.0), true), Some(SelectCommit::Click));
        assert_eq!(press.update(Pos2::new(20.0, 10.0), false), Some(SelectCommit::Box));
    }

    #[test]
    fn a_select_press_that_grabbed_an_object_never_becomes_a_box() {
        let press = SelectPress {
            start: Pos2::new(0.0, 0.0),
            candidate: Some(SelectCandidate::Way(10, 1)),
            shift: false,
            ctrl: false,
            alt: false,
        };
        // However far the pointer goes, the captured way stays the target.
        for x in [4.0, 40.0, 400.0] {
            assert_eq!(
                press.update(Pos2::new(x, x), false),
                Some(SelectCommit::Move(SelectCandidate::Way(10, 1)))
            );
        }
    }
}
