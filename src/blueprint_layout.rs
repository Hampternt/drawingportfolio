//! Blueprints: laying a graph out by its wires.
//!
//! One engine, in Rust only (decision 2026-12-06): the editor's **Arrange**
//! button posts its document to a compute route that calls [`arrange`], and an
//! AI's write will place the nodes it adds with the same call. Two engines
//! would lay the same graph out two ways.
//!
//! It is pure and deterministic: a document, a graph's name and the positions
//! to keep go in, positions come out, and the same input always gives the same
//! output. Nothing iterates a hash map where order could reach the result;
//! every tie is broken by document order.
//!
//! The layout is layered, left to right (Sugiyama-style):
//!
//! 1. **Wires.** A dangling wire, a node wired to itself and a repeat of a
//!    wire already seen are ignored. They still draw and count as before.
//! 2. **Layers.** A wire that closes a cycle is turned round, for layering
//!    only (a depth-first search in document order finds them). Each node goes
//!    in the layer of its longest path from a node with no inputs, and a node
//!    with no outputs is pulled to the last layer.
//! 3. **Order.** A few barycentre sweeps, down and up, each ordering a layer
//!    by where its wires' far ends sit, port rows included; the order with
//!    the fewest crossings between neighbouring layers is kept. A wire that
//!    skips layers counts its far end, with no placeholder nodes between
//!    (decision 2026-12-13): they would cost layers × long wires on a 1 MB
//!    plan, and the canvas draws a wire as one curve anyway.
//! 4. **Coordinates.** Each layer is a column as wide as its widest box. Down
//!    the column, each box is pulled to the height that lines its wires' ends
//!    up, as near as its order and the spacing allow (least squares under the
//!    order, solved exactly by pool-adjacent-violators).
//! 5. **Unwired nodes** are a grid of their own, below the wired block.
//!
//! **Groups** (`"group": "now"` on a node, #42 S9) sit side by side as
//! columns, in the order each group is first seen, each laid out on its own
//! as above and framed: the browser draws the frame from the members' boxes,
//! padded by [`FRAME_PAD`] with [`FRAME_LABEL`] on top for its name. Both
//! numbers are pinned for the browser too by
//! `tests/fixtures/blueprint-frames.json`, or two groups' frames would
//! overlap on the canvas. A wire between two groups does not pull them
//! together. Columns past [`WRAP_W`] start a new band below.
//!
//! **An AI's new nodes** ([`place_new`], #42 S8) are placed without moving a
//! box the owner placed: under their group's frame when it has one and the
//! frame can grow there without covering anything new, else in one block
//! beside everything.
//!
//! **Bounds.** Every position lands within `MAX_POSITION` of the origin,
//! where the next merge still counts it as placed. A block whose corner
//! would reach past it is moved whole until it fits ([`fit`]), never clamped
//! box by box onto its neighbours; a block too big for the plane at all (a
//! chain of many thousand boxes) is laid out as grids, its wires set aside.
//! The clamp at the end is only a last guard.
//!
//! Every box is sized by [`blueprint_doc::node_size`], which the canvas's
//! `measure()` is pinned to, plus the stack a blueprint draws behind itself,
//! so what this places does not overlap on the canvas.

use crate::blueprint_doc::{self, Doc, Node, Side, MAX_POSITION};
use indexmap::IndexMap;
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};

/// Space between one layer's column and the next, in u. A wire's curve leaves
/// a port with a handle of at least 3u (`wireCurve()`), so 6u lets two of them
/// meet without folding.
const LAYER_GAP: f64 = 6.0;
/// Space between two boxes in one column, and between two rows of the
/// unwired grid, in u.
const ROW_GAP: f64 = 2.0;
/// Space between the wired block and the unwired grid under it, in u.
const BLOCK_GAP: f64 = 4.0;
/// Space between two boxes side by side in the unwired grid, in u.
const GRID_GAP: f64 = 3.0;
/// The narrowest the unwired grid wraps at, in u, so a plan with few wires
/// still gets a grid rather than a column.
const GRID_MIN_WIDTH: f64 = 60.0;
/// Space between the placed boxes and a block placed beside them, in u: the
/// gap the AI write's column has always kept.
pub(crate) const BESIDE_GAP: f64 = 3.0;
/// How far a blueprint's stack reaches past its box, right and down, in u
/// (`bounds()` in `static/blueprint-model.js`).
const STACK: f64 = 0.375;
/// Barycentre rounds (one down and one up sweep each).
const ORDER_ROUNDS: usize = 8;
/// Coordinate rounds (one down and one up sweep each), before the last pass
/// that weighs both sides at once.
const COORD_ROUNDS: usize = 4;
/// A frame's padding round its members' boxes, in u.
pub const FRAME_PAD: f64 = 1.0;
/// The height of a frame's name above its padding, in u.
pub const FRAME_LABEL: f64 = 2.0;
/// Space between two groups' frames, in u.
const GROUP_GAP: f64 = 4.0;
/// How wide a band of group columns may grow before the next band starts
/// below it, in u; also where the grids of a block too big for the plane
/// wrap.
const WRAP_W: f64 = 1500.0;
/// How many new members [`place_new`] tries to put under their group's frame
/// in one write. Each try checks every placed box and frame.
const UNDER_GROUP_TRIES: usize = 256;

/// One wire the layout uses, in the direction it is layered: `from` is in an
/// earlier layer than `to`. `*_off` is the port's height on that node.
#[derive(Debug, Clone, Copy)]
struct Edge {
    from: usize,
    to: usize,
    from_off: f64,
    to_off: f64,
}

/// Positions for graph `g`'s nodes, by node name, in document order.
///
/// `placed` is the positions to keep, by node name; those nodes get no
/// answer, and a name that is not a node of `g` is ignored. Every other node
/// is laid out among themselves, by the wires between them and their groups:
///
/// - with nothing placed, the block's top-left corner is the origin (the
///   caller moves it where it wants it, through [`fit`]);
/// - otherwise the block goes [`BESIDE_GAP`] right of the placed boxes'
///   widest reach (frames included), level with the topmost of them, so it
///   overlaps none ([`beside`] says where it goes when that would cross the
///   bound).
///
/// An unknown graph answers nothing. Every position is two integers.
pub fn arrange(
    doc: &Doc,
    g: &str,
    placed: &IndexMap<String, (f64, f64)>,
) -> IndexMap<String, (i64, i64)> {
    let Some(graph) = doc.graphs.get(g) else {
        return IndexMap::new();
    };
    let b = lay_out_free(doc, graph, placed);
    let (dx, dy) = match placed_hull(placed, graph, doc) {
        Some(hull) => beside(hull, b.w, b.h),
        None => fit(0.0, 0.0, b.w, b.h),
    };
    b.at.into_iter()
        .map(|(name, (x, y))| (name, (clamp(x + dx), clamp(y + dy))))
        .collect()
}

/// Every node of graph `g` laid out, the editor's Arrange with nothing
/// selected. The block keeps the top-left corner the graph's boxes had,
/// frames included (`current` is the graph's positions, by node name), so
/// the view does not jump and pressing it twice moves nothing; it is moved
/// in when the block would reach past the bound there.
pub fn arrange_whole(
    doc: &Doc,
    g: &str,
    current: &IndexMap<String, (f64, f64)>,
) -> IndexMap<String, (i64, i64)> {
    let Some(graph) = doc.graphs.get(g) else {
        return IndexMap::new();
    };
    let b = lay_out_free(doc, graph, &IndexMap::new());
    let corner = placed_hull(current, graph, doc).map_or((0.0, 0.0), |r| (r.x, r.y));
    let (dx, dy) = fit(corner.0, corner.1, b.w, b.h);
    b.at.into_iter()
        .map(|(name, (x, y))| (name, (clamp(x + dx), clamp(y + dy))))
        .collect()
}

/// A laid-out block: each free node's corner relative to the block's
/// top-left (frames included), in document order, and the block's size.
struct Block {
    at: Vec<(String, (f64, f64))>,
    w: f64,
    h: f64,
}

/// The nodes of `graph` not in `placed`, laid out as one block.
fn lay_out_free(
    doc: &Doc,
    graph: &blueprint_doc::Graph,
    placed: &IndexMap<String, (f64, f64)>,
) -> Block {
    let free: Vec<(&str, &Node)> = graph
        .nodes
        .iter()
        .filter(|(name, _)| !placed.contains_key(name.as_str()))
        .map(|(name, node)| (name.as_str(), node))
        .collect();
    let sizes: Vec<(f64, f64)> = free
        .iter()
        .map(|(name, n)| box_size(name, n, doc))
        .collect();
    let groups: Vec<Option<&str>> = free.iter().map(|(_, n)| n.group()).collect();
    let edges = usable_edges(graph, &free);
    let mut laid = lay_out_grouped(&sizes, &edges, &groups);
    // Too big for the plane whichever way it is moved (a chain of many
    // thousand boxes): grids instead, the wires set aside, which a plan of
    // 1 MB always fits.
    if laid.1 > 2.0 * MAX_POSITION || laid.2 > 2.0 * MAX_POSITION {
        laid = lay_out_grouped(&sizes, &[], &groups);
    }
    let (pos, w, h) = laid;
    Block {
        at: free
            .iter()
            .zip(pos)
            .map(|((name, _), p)| (name.to_string(), p))
            .collect(),
        w,
        h,
    }
}

/// [`lay_out`], with groups as framed columns side by side in first-seen
/// order (the nodes with no group a column of their own, where the first of
/// them is seen), wrapping onto a new band past [`WRAP_W`]. With no group it
/// is [`lay_out`] itself. Answers the corners and the block's width and
/// height, frames included.
fn lay_out_grouped(
    sizes: &[(f64, f64)],
    edges: &[Edge],
    groups: &[Option<&str>],
) -> (Vec<(f64, f64)>, f64, f64) {
    let n = sizes.len();
    if groups.iter().all(Option::is_none) {
        let pos = lay_out(sizes, edges);
        let (w, h) = extent(&pos, sizes);
        return (pos, w, h);
    }
    let mut columns: Vec<(Option<&str>, Vec<usize>)> = Vec::new();
    let mut col_of: HashMap<Option<&str>, usize> = HashMap::new();
    let mut col_at = vec![0usize; n];
    let mut local = vec![0usize; n];
    for (i, &g) in groups.iter().enumerate() {
        let c = *col_of.entry(g).or_insert_with(|| {
            columns.push((g, Vec::new()));
            columns.len() - 1
        });
        local[i] = columns[c].1.len();
        columns[c].1.push(i);
        col_at[i] = c;
    }
    // Each column's own wires, on its own indices: one pass over the wires.
    let mut col_edges: Vec<Vec<Edge>> = vec![Vec::new(); columns.len()];
    for e in edges {
        if col_at[e.from] == col_at[e.to] {
            col_edges[col_at[e.from]].push(Edge {
                from: local[e.from],
                to: local[e.to],
                ..*e
            });
        }
    }
    let mut pos = vec![(0.0, 0.0); n];
    let (mut x, mut band_y, mut band_h, mut w) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
    for ((group, members), edges) in columns.iter().zip(&col_edges) {
        let sub: Vec<(f64, f64)> = members.iter().map(|&i| sizes[i]).collect();
        let inner = lay_out(&sub, edges);
        let (iw, ih) = extent(&inner, &sub);
        let (pad_x, pad_top, pad_bottom) = if group.is_some() {
            (FRAME_PAD, FRAME_PAD + FRAME_LABEL, FRAME_PAD)
        } else {
            (0.0, 0.0, 0.0)
        };
        let (cw, ch) = (iw + 2.0 * pad_x, ih + pad_top + pad_bottom);
        if x > 0.0 && x + cw > WRAP_W {
            band_y += band_h + GROUP_GAP;
            x = 0.0;
            band_h = 0.0;
        }
        for (&i, (ix, iy)) in members.iter().zip(inner) {
            pos[i] = (x + pad_x + ix, band_y + pad_top + iy);
        }
        w = w.max(x + cw);
        band_h = band_h.max(ch);
        x += cw + GROUP_GAP;
    }
    (pos, w, band_y + band_h)
}

/// The width and height a set of boxes reaches from the origin.
fn extent(pos: &[(f64, f64)], sizes: &[(f64, f64)]) -> (f64, f64) {
    pos.iter()
        .zip(sizes)
        .fold((0.0, 0.0), |(w, h), (&(x, y), &(bw, bh))| {
            (f64::max(w, x + bw), f64::max(h, y + bh))
        })
}

/// A rectangle in u.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    fn right(&self) -> f64 {
        self.x + self.w
    }
    fn bottom(&self) -> f64 {
        self.y + self.h
    }
    /// Whether the two share any area. Touching edges do not.
    pub fn overlaps(&self, o: &Rect) -> bool {
        self.x < o.right() && o.x < self.right() && self.y < o.bottom() && o.y < self.bottom()
    }
    /// The rectangle a box takes up on the canvas: its own, or with a group,
    /// its share of the frame round it.
    pub fn footprint(self, grouped: bool) -> Rect {
        if grouped {
            Rect {
                x: self.x - FRAME_PAD,
                y: self.y - FRAME_PAD - FRAME_LABEL,
                w: self.w + 2.0 * FRAME_PAD,
                h: self.h + 2.0 * FRAME_PAD + FRAME_LABEL,
            }
        } else {
            self
        }
    }
    /// The box round both.
    fn hull(self, o: Rect) -> Rect {
        let (x, y) = (self.x.min(o.x), self.y.min(o.y));
        Rect {
            x,
            y,
            w: self.right().max(o.right()) - x,
            h: self.bottom().max(o.bottom()) - y,
        }
    }
}

/// Node `name`'s drawn box (stack included) at `(x, y)`.
fn rect_of(name: &str, node: &Node, doc: &Doc, (x, y): (f64, f64)) -> Rect {
    let (w, h) = box_size(name, node, doc);
    Rect { x, y, w, h }
}

/// The box round the placed boxes of `graph` and their frames, or `None`
/// when nothing of it is placed.
fn placed_hull(
    placed: &IndexMap<String, (f64, f64)>,
    graph: &blueprint_doc::Graph,
    doc: &Doc,
) -> Option<Rect> {
    placed
        .iter()
        .filter_map(|(name, &p)| {
            let node = graph.nodes.get(name)?;
            Some(rect_of(name, node, doc, p).footprint(node.group().is_some()))
        })
        .reduce(Rect::hull)
}

/// A whole-unit coordinate inside the bound. Floored, never truncated, so a
/// negative fraction moves the same way as a positive one.
fn clamp(v: f64) -> i64 {
    v.floor().clamp(-MAX_POSITION, MAX_POSITION) as i64
}

/// One coordinate of a block's corner, moved so the block's `size` along
/// that axis fits inside the bound: `[-MAX_POSITION, MAX_POSITION - size]`,
/// in whole units. A block bigger than the whole plane keeps its low edge at
/// the bound.
fn fit_axis(v: f64, size: f64) -> f64 {
    v.floor()
        .min((MAX_POSITION - size).floor())
        .max(-MAX_POSITION)
}

/// A block's corner `(x, y)`, moved as little as it takes for a block of
/// `w` × `h` to fit inside the bound.
fn fit(x: f64, y: f64, w: f64, h: f64) -> (f64, f64) {
    (fit_axis(x, w), fit_axis(y, h))
}

/// Where a block of `w` × `h` goes beside `hull`, what is already placed:
/// [`BESIDE_GAP`] to its right, level with its top. When that would reach
/// past `MAX_POSITION` (a box the owner left near the edge, or a block taller
/// than the room below the top), the block goes below the hull instead, then
/// left of it, then above it: the first that fits. A side clears the hull
/// along one axis whatever the other, so failing that, each side is tried
/// again slid along its open axis (up or down for right and left, sideways
/// for below and above). Only a block that fits on no side at all is moved
/// into bounds wherever it lands.
fn beside(hull: Rect, w: f64, h: f64) -> (f64, f64) {
    let fits = |x: f64, y: f64| {
        x >= -MAX_POSITION && y >= -MAX_POSITION && x + w <= MAX_POSITION && y + h <= MAX_POSITION
    };
    let (left, top) = (hull.x.floor(), hull.y.floor());
    let right = hull.right().ceil() + BESIDE_GAP;
    let below = hull.bottom().ceil() + BESIDE_GAP;
    let to_left = left - BESIDE_GAP - w.ceil();
    let above = top - BESIDE_GAP - h.ceil();
    [
        (right, top),
        (left, below),
        (to_left, top),
        (left, above),
        (right, fit_axis(top, h)),
        (fit_axis(left, w), below),
        (to_left, fit_axis(top, h)),
        (fit_axis(left, w), above),
    ]
    .into_iter()
    .find(|&(x, y)| fits(x, y))
    .unwrap_or_else(|| fit(right, top, w, h))
}

/// How [`place_new`] placed a graph's new nodes, each list in document order.
#[derive(Debug, Default, PartialEq)]
pub struct NewPlaces {
    /// The graph had no placed box: every node, arranged from the origin.
    pub arranged: IndexMap<String, (i64, i64)>,
    /// Put under their group's lowest box, the group named.
    pub under_group: Vec<(String, (i64, i64), String)>,
    /// Arranged among themselves as one block beside the placed boxes.
    pub beside: IndexMap<String, (i64, i64)>,
}

/// Places the nodes of graph `g` that `placed` does not, without moving one
/// that it does: an AI's write (`blueprint_doc::merge_layout`). `placed` is
/// the graph's usable stored positions, by node name.
///
/// - A graph with no placed box is arranged whole, from the origin.
/// - A new node whose group already has a placed member goes under that
///   group's lowest box (the first such in document order), so its frame
///   grows down to take it in, but only if the grown frame covers nothing
///   outside the group that it did not cover already: a box with no group or
///   another group's whole frame. Otherwise it joins the block below.
/// - The rest are arranged among themselves, by their wires and groups, as
///   one block beside everything placed ([`arrange`]).
pub fn place_new(doc: &Doc, g: &str, placed: &IndexMap<String, (f64, f64)>) -> NewPlaces {
    let mut out = NewPlaces::default();
    let Some(graph) = doc.graphs.get(g) else {
        return out;
    };
    let placed: IndexMap<String, (f64, f64)> = placed
        .iter()
        .filter(|(name, _)| graph.nodes.contains_key(name.as_str()))
        .map(|(name, &p)| (name.clone(), p))
        .collect();
    if graph.nodes.keys().all(|name| placed.contains_key(name)) {
        return out;
    }
    if placed.is_empty() {
        out.arranged = arrange(doc, g, &placed);
        return out;
    }

    // What is on the canvas already, in document order: each placed box,
    // each group's lowest box (the one whose bottom is lowest, the first such
    // in document order) and its frame as the browser draws it (the box round
    // its members' footprints), and the boxes with no group.
    let mut boxes: Vec<(Option<&str>, Rect)> = Vec::new();
    let mut lowest: HashMap<&str, Rect> = HashMap::new();
    let mut frames: HashMap<&str, Rect> = HashMap::new();
    let mut loose: Vec<Rect> = Vec::new();
    for (name, node) in &graph.nodes {
        let Some(&p) = placed.get(name) else { continue };
        let r = rect_of(name, node, doc, p);
        let group = node.group();
        boxes.push((group, r));
        let Some(group) = group else {
            loose.push(r);
            continue;
        };
        if lowest.get(group).is_none_or(|a| a.bottom() < r.bottom()) {
            lowest.insert(group, r);
        }
        let fp = r.footprint(true);
        frames.insert(group, frames.get(group).map_or(fp, |f| f.hull(fp)));
    }

    let mut kept = placed.clone();
    let mut tried = 0usize;
    for (name, node) in &graph.nodes {
        if placed.contains_key(name) {
            continue;
        }
        let Some(group) = node.group() else { continue };
        let Some(&low) = lowest.get(group) else {
            continue;
        };
        // Each try checks every placed box and frame, so only so many are
        // tried; past that, new members join the block. An AI adding hundreds
        // of nodes to existing groups at once is better served by Arrange.
        if tried == UNDER_GROUP_TRIES {
            break;
        }
        tried += 1;
        // Whole units first, so the box checked is the box written.
        let spot = rect_of(
            name,
            node,
            doc,
            (low.x.floor(), (low.bottom() + ROW_GAP).ceil()),
        );
        // The frame grows to take the new box in: the box round the old frame
        // and the new box's share of it, across the frame's whole width. That
        // must cover nothing outside the group it did not cover already (a
        // box with no group, or another group's whole frame), and the new box
        // with its share must cover nothing outside the group at all. An
        // overlap the owner's own layout already has is left alone, or one
        // would send every new member of the group to the block.
        let share = spot.footprint(true);
        let old = frames[group];
        let grown = old.hull(share);
        let clear = |o: &Rect| !share.overlaps(o) && (!grown.overlaps(o) || old.overlaps(o));
        let free = boxes
            .iter()
            .all(|(gr, r)| *gr != Some(group) || !spot.overlaps(r))
            && loose.iter().all(clear)
            && frames.iter().all(|(other, f)| *other == group || clear(f));
        if !free || spot.bottom() > MAX_POSITION {
            continue;
        }
        let at = (clamp(spot.x), clamp(spot.y));
        out.under_group.push((name.clone(), at, group.to_string()));
        kept.insert(name.clone(), (at.0 as f64, at.1 as f64));
        boxes.push((Some(group), spot));
        lowest.insert(group, spot);
        frames.insert(group, grown);
    }

    // The rest, one block beside everything placed, frames included.
    out.beside = arrange(doc, g, &kept);
    out
}

/// A node's box as it is drawn, stack included, rounded up to whole u so
/// that spacing stays whole and positions stay integers.
fn box_size(name: &str, n: &Node, doc: &Doc) -> (f64, f64) {
    let (w, h) = blueprint_doc::node_size(name, n, doc);
    let extra = if n.kind == "blueprint" { STACK } else { 0.0 };
    ((w + extra).ceil(), (h + extra).ceil())
}

/// The wires between the free nodes that the layout reads: both ends a free
/// node and a port it has, not a node wired to itself, not a repeat.
fn usable_edges(graph: &blueprint_doc::Graph, free: &[(&str, &Node)]) -> Vec<Edge> {
    let index: IndexMap<&str, usize> = free
        .iter()
        .enumerate()
        .map(|(i, (name, _))| (*name, i))
        .collect();
    let mut seen: HashSet<(&str, &str)> = HashSet::new();
    let mut edges = Vec::new();
    for (a, b) in &graph.wires {
        let (an, ap) = blueprint_doc::split(a);
        let (bn, bp) = blueprint_doc::split(b);
        let (Some(&u), Some(&v)) = (index.get(an), index.get(bn)) else {
            continue;
        };
        if u == v {
            continue;
        }
        let (Some(from_off), Some(to_off)) = (
            blueprint_doc::port_offset(free[u].1, Side::Out, ap),
            blueprint_doc::port_offset(free[v].1, Side::In, bp),
        ) else {
            continue;
        };
        if !seen.insert((a.as_str(), b.as_str())) {
            continue;
        }
        edges.push(Edge {
            from: u,
            to: v,
            from_off,
            to_off,
        });
    }
    edges
}

/// The whole layout, on indices: each node's top-left corner, the block's
/// top-left at the origin.
fn lay_out(sizes: &[(f64, f64)], edges: &[Edge]) -> Vec<(f64, f64)> {
    let n = sizes.len();
    let mut pos = vec![(0.0, 0.0); n];
    let mut wired = vec![false; n];
    for e in edges {
        wired[e.from] = true;
        wired[e.to] = true;
    }

    let dag = break_cycles(n, edges);
    let layer = layers(n, &dag, &wired);
    let mut columns = columns(&layer, &wired);
    order(&mut columns, &layer, &dag, sizes);
    let (wired_w, wired_h) = coordinates(&columns, &dag, sizes, &mut pos);

    // The unwired grid, under the wired block.
    let top = if wired_h > 0.0 {
        wired_h + BLOCK_GAP
    } else {
        0.0
    };
    let wrap = wired_w.max(GRID_MIN_WIDTH);
    let (mut x, mut y, mut row_h) = (0.0, top, 0.0f64);
    for i in (0..n).filter(|&i| !wired[i]) {
        let (w, h) = sizes[i];
        if x > 0.0 && x + w > wrap {
            x = 0.0;
            y += row_h + ROW_GAP;
            row_h = 0.0;
        }
        pos[i] = (x, y);
        x += w + GRID_GAP;
        row_h = row_h.max(h);
    }
    pos
}

/// The edges with every wire that closes a cycle turned round, so they form
/// a DAG. A depth-first search in document order, written with its own stack
/// so a long chain cannot overflow the thread's.
fn break_cycles(n: usize, edges: &[Edge]) -> Vec<Edge> {
    let mut out: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (k, e) in edges.iter().enumerate() {
        out[e.from].push(k);
    }
    // 0: not seen, 1: on the search's path, 2: done.
    let mut state = vec![0u8; n];
    let mut back = vec![false; edges.len()];
    for start in 0..n {
        if state[start] != 0 {
            continue;
        }
        state[start] = 1;
        let mut stack: Vec<(usize, usize)> = vec![(start, 0)];
        while let Some(&mut (u, ref mut next)) = stack.last_mut() {
            if let Some(&k) = out[u].get(*next) {
                *next += 1;
                let v = edges[k].to;
                match state[v] {
                    0 => {
                        state[v] = 1;
                        stack.push((v, 0));
                    }
                    1 => back[k] = true,
                    _ => {}
                }
            } else {
                state[u] = 2;
                stack.pop();
            }
        }
    }
    edges
        .iter()
        .zip(back)
        .map(|(e, b)| {
            if b {
                Edge {
                    from: e.to,
                    to: e.from,
                    from_off: e.to_off,
                    to_off: e.from_off,
                }
            } else {
                *e
            }
        })
        .collect()
}

/// Each wired node's layer: its longest path from a node with no inputs,
/// with every node that has no outputs pulled to the last layer. Unwired
/// nodes are left at 0 and not used.
fn layers(n: usize, dag: &[Edge], wired: &[bool]) -> Vec<usize> {
    let mut indeg = vec![0usize; n];
    let mut out: Vec<Vec<usize>> = vec![Vec::new(); n];
    for e in dag {
        indeg[e.to] += 1;
        out[e.from].push(e.to);
    }
    let mut layer = vec![0usize; n];
    // Kahn's order, lowest index first, so the walk is the same every time.
    let mut ready: BinaryHeap<Reverse<usize>> =
        (0..n).filter(|&i| indeg[i] == 0).map(Reverse).collect();
    while let Some(Reverse(u)) = ready.pop() {
        for &v in &out[u] {
            layer[v] = layer[v].max(layer[u] + 1);
            indeg[v] -= 1;
            if indeg[v] == 0 {
                ready.push(Reverse(v));
            }
        }
    }
    let last = (0..n)
        .filter(|&i| wired[i])
        .map(|i| layer[i])
        .max()
        .unwrap_or(0);
    for i in 0..n {
        if wired[i] && out[i].is_empty() {
            layer[i] = last;
        }
    }
    layer
}

/// The wired nodes grouped by layer, each layer in document order.
fn columns(layer: &[usize], wired: &[bool]) -> Vec<Vec<usize>> {
    let mut columns: Vec<Vec<usize>> = Vec::new();
    for i in (0..layer.len()).filter(|&i| wired[i]) {
        if columns.len() <= layer[i] {
            columns.resize(layer[i] + 1, Vec::new());
        }
        columns[layer[i]].push(i);
    }
    columns
}

/// Orders each column by barycentre sweeps, keeping the order with the
/// fewest crossings between neighbouring columns seen along the way.
fn order(columns: &mut [Vec<usize>], layer: &[usize], dag: &[Edge], sizes: &[(f64, f64)]) {
    let n = layer.len();
    // For each node, its wires' far ends on either side: (node, far end's
    // port height as a fraction of that node's box).
    let mut preds: Vec<Vec<(usize, f64)>> = vec![Vec::new(); n];
    let mut succs: Vec<Vec<(usize, f64)>> = vec![Vec::new(); n];
    for e in dag {
        preds[e.to].push((e.from, e.from_off / sizes[e.from].1));
        succs[e.from].push((e.to, e.to_off / sizes[e.to].1));
    }

    let mut rank = vec![0usize; n];
    let mut col_len = vec![1.0; n];
    for col in columns.iter() {
        for (r, &v) in col.iter().enumerate() {
            rank[v] = r;
            col_len[v] = col.len() as f64;
        }
    }
    let mut best = columns.to_vec();
    let mut best_c = crossings(columns, layer, dag, &rank);

    for _ in 0..ORDER_ROUNDS {
        for l in 1..columns.len() {
            sweep(columns, l, &preds, &col_len, &mut rank);
        }
        for l in (0..columns.len().saturating_sub(1)).rev() {
            sweep(columns, l, &succs, &col_len, &mut rank);
        }
        let c = crossings(columns, layer, dag, &rank);
        if c < best_c {
            best_c = c;
            best = columns.to_vec();
        }
        if best_c == 0 {
            break;
        }
    }
    columns.clone_from_slice(&best);
}

/// Reorders column `l` by the mean place of each node's far ends in `side`,
/// each place a fraction of its own column (`col_len`) so columns of any
/// length compare. A node with no wire on that side keeps its own place.
/// Ties go to the node that comes first in the document.
fn sweep(
    columns: &mut [Vec<usize>],
    l: usize,
    side: &[Vec<(usize, f64)>],
    col_len: &[f64],
    rank: &mut [usize],
) {
    let own_len = columns[l].len() as f64;
    let mut keyed: Vec<(f64, usize)> = columns[l]
        .iter()
        .map(|&v| {
            let ends = &side[v];
            let key = if ends.is_empty() {
                (rank[v] as f64 + 0.5) / own_len
            } else {
                ends.iter()
                    .map(|&(u, frac)| (rank[u] as f64 + frac) / col_len[u])
                    .sum::<f64>()
                    / ends.len() as f64
            };
            (key, v)
        })
        .collect();
    keyed.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    columns[l] = keyed.into_iter().map(|(_, v)| v).collect();
    for (r, &v) in columns[l].iter().enumerate() {
        rank[v] = r;
    }
}

/// One end of a wire, for counting crossings: its node's place in the column,
/// then the port's height on the node.
type End = (usize, f64);

/// The crossings between neighbouring columns, by the wires that join them.
/// Two wires cross when their ends come in opposite orders, ports included.
/// Counted as inversions with a merge sort, so a big plan stays cheap.
fn crossings(columns: &[Vec<usize>], layer: &[usize], dag: &[Edge], rank: &[usize]) -> u64 {
    let mut by_gap: Vec<Vec<(End, End)>> = vec![Vec::new(); columns.len()];
    for e in dag {
        if layer[e.to] == layer[e.from] + 1 {
            by_gap[layer[e.from]].push(((rank[e.from], e.from_off), (rank[e.to], e.to_off)));
        }
    }
    let cmp = |a: &End, b: &End| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1));
    by_gap
        .into_iter()
        .map(|mut wires| {
            wires.sort_by(|a, b| cmp(&a.0, &b.0).then(cmp(&a.1, &b.1)));
            let mut ends: Vec<End> = wires.into_iter().map(|w| w.1).collect();
            inversions(&mut ends, &cmp)
        })
        .sum()
}

/// Sorts `v` and answers how many pairs it had out of order (equal pairs do
/// not count).
fn inversions<T: Copy>(v: &mut [T], cmp: &impl Fn(&T, &T) -> std::cmp::Ordering) -> u64 {
    if v.len() < 2 {
        return 0;
    }
    let mid = v.len() / 2;
    let mut count = inversions(&mut v[..mid], cmp) + inversions(&mut v[mid..], cmp);
    let mut merged = Vec::with_capacity(v.len());
    let (mut i, mut j) = (0, mid);
    while i < mid && j < v.len() {
        if cmp(&v[j], &v[i]) == std::cmp::Ordering::Less {
            merged.push(v[j]);
            count += (mid - i) as u64;
            j += 1;
        } else {
            merged.push(v[i]);
            i += 1;
        }
    }
    merged.extend_from_slice(&v[i..mid]);
    merged.extend_from_slice(&v[j..]);
    v.copy_from_slice(&merged);
    count
}

/// Gives each wired node its corner, columns left to right and each column's
/// boxes at the heights that line their wires up. Answers the wired block's
/// width and height (0 when nothing is wired).
fn coordinates(
    columns: &[Vec<usize>],
    dag: &[Edge],
    sizes: &[(f64, f64)],
    pos: &mut [(f64, f64)],
) -> (f64, f64) {
    if columns.is_empty() {
        return (0.0, 0.0);
    }
    let n = sizes.len();
    // Each wire seen from either end: (other node, other end's height, own
    // end's height).
    let mut preds: Vec<Vec<(usize, f64, f64)>> = vec![Vec::new(); n];
    let mut succs: Vec<Vec<(usize, f64, f64)>> = vec![Vec::new(); n];
    for e in dag {
        preds[e.to].push((e.from, e.from_off, e.to_off));
        succs[e.from].push((e.to, e.to_off, e.from_off));
    }

    // x: one column per layer.
    let mut x = 0.0;
    for col in columns {
        let w = col.iter().map(|&v| sizes[v].0).fold(0.0, f64::max);
        for &v in col {
            pos[v].0 = x;
        }
        x += w + LAYER_GAP;
    }
    let width = x - LAYER_GAP;

    // y: stacked to start with, then pulled toward the wires.
    let mut y = vec![0.0; n];
    for col in columns {
        let mut at = 0.0;
        for &v in col {
            y[v] = at;
            at += sizes[v].1 + ROW_GAP;
        }
    }
    let both: Vec<Vec<(usize, f64, f64)>> = (0..n)
        .map(|v| preds[v].iter().chain(&succs[v]).copied().collect())
        .collect();
    for _ in 0..COORD_ROUNDS {
        for col in columns.iter().skip(1) {
            align(col, &preds, sizes, &mut y);
        }
        for col in columns.iter().rev().skip(1) {
            align(col, &succs, sizes, &mut y);
        }
    }
    for col in columns {
        align(col, &both, sizes, &mut y);
    }

    // Whole u, top at 0. Flooring keeps every gap: boxes and gaps are whole,
    // and floor(a) + k <= floor(a + k) for a whole k.
    let top = columns
        .iter()
        .flatten()
        .map(|&v| y[v].floor())
        .fold(f64::INFINITY, f64::min);
    let mut height: f64 = 0.0;
    for &v in columns.iter().flatten() {
        pos[v].1 = y[v].floor() - top;
        height = height.max(pos[v].1 + sizes[v].1);
    }
    (width, height)
}

/// Moves one column's boxes as near as they can go to the heights that line
/// up their wires on `side`, keeping their order and [`ROW_GAP`] between
/// them. A box with no wire on that side wants to stay where it is.
///
/// With `c_i` the room the boxes above box `i` need, the gaps are kept
/// exactly when `y_i - c_i` never decreases down the column, so the nearest
/// such heights (least squares) are an isotonic regression of the wanted
/// heights less `c_i`: pool-adjacent-violators, one pass.
fn align(col: &[usize], side: &[Vec<(usize, f64, f64)>], sizes: &[(f64, f64)], y: &mut [f64]) {
    let mut blocks: Vec<(f64, usize)> = Vec::with_capacity(col.len());
    let mut c = 0.0;
    let mut room = Vec::with_capacity(col.len());
    for &v in col {
        let ends = &side[v];
        let want = if ends.is_empty() {
            y[v]
        } else {
            ends.iter()
                .map(|&(u, far, own)| y[u] + far - own)
                .sum::<f64>()
                / ends.len() as f64
        };
        room.push(c);
        blocks.push((want - c, 1));
        // Pool while a block wants to sit above the one before it.
        while blocks.len() >= 2 {
            let (s2, n2) = blocks[blocks.len() - 1];
            let (s1, n1) = blocks[blocks.len() - 2];
            if s1 / n1 as f64 > s2 / n2 as f64 {
                blocks.pop();
                let last = blocks.len() - 1;
                blocks[last] = (s1 + s2, n1 + n2);
            } else {
                break;
            }
        }
        c += sizes[v].1 + ROW_GAP;
    }
    let mut i = 0;
    for (sum, count) in blocks {
        let mean = sum / count as f64;
        for _ in 0..count {
            y[col[i]] = mean + room[i];
            i += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fmt::Write as _;

    fn doc(text: &str) -> Doc {
        blueprint_doc::parse(text).expect("a plan")
    }

    fn arranged(d: &Doc) -> IndexMap<String, (i64, i64)> {
        arrange(d, &d.root, &IndexMap::new())
    }

    /// A one-graph plan from `(name, ins, outs)` and `(from, to)` wires.
    fn plan(nodes: &[(&str, &[&str], &[&str])], wires: &[(&str, &str)]) -> String {
        let mut s = String::from(r#"{"v":1,"root":"main","graphs":{"main":{"nodes":{"#);
        for (i, (name, ins, outs)) in nodes.iter().enumerate() {
            let ports = |ps: &[&str]| {
                ps.iter()
                    .map(|p| format!(r#""{p}":"T""#))
                    .collect::<Vec<_>>()
                    .join(",")
            };
            let _ = write!(
                s,
                r#"{}"{name}":{{"kind":"machine","in":{{{}}},"out":{{{}}}}}"#,
                if i > 0 { "," } else { "" },
                ports(ins),
                ports(outs)
            );
        }
        s.push_str(r#"},"wires":["#);
        let wires: Vec<String> = wires
            .iter()
            .map(|(a, b)| format!(r#"["{a}","{b}"]"#))
            .collect();
        s.push_str(&wires.join(","));
        s.push_str("]}}}");
        s
    }

    /// A small deterministic generator (an LCG), so the random plans are the
    /// same on every run.
    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self, n: u64) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (self.0 >> 33) % n
        }
    }

    /// A random plan: machines and blueprints of assorted ports and notes,
    /// wires among them including cycles, repeats, self-wires and dangling
    /// ends, and some nodes left unwired.
    fn random_plan(seed: u64) -> String {
        let mut r = Lcg(seed);
        let n = 2 + r.next(30) as usize;
        let mut nodes = Vec::new();
        for i in 0..n {
            let ins = r.next(4);
            let outs = r.next(4);
            let kind = if r.next(6) == 0 {
                r#""kind":"blueprint","graph":"sub""#
            } else {
                r#""kind":"machine""#
            };
            let note = match r.next(3) {
                0 => String::new(),
                1 => r#","note":"a short note""#.to_string(),
                _ => format!(
                    r#","note":"{}""#,
                    "a rather longer note that wraps ".repeat(1 + r.next(4) as usize)
                ),
            };
            let ports = |side: &str, k: u64| {
                (0..k)
                    .map(|p| format!(r#""{side}{p}":"Type{p}""#))
                    .collect::<Vec<_>>()
                    .join(",")
            };
            nodes.push(format!(
                r#""n{i}":{{{kind}{note},"in":{{{}}},"out":{{{}}}}}"#,
                ports("i", ins),
                ports("o", outs)
            ));
        }
        let mut wires = Vec::new();
        for _ in 0..r.next(2 * n as u64 + 1) {
            let (a, b) = (r.next(n as u64 + 1), r.next(n as u64 + 1));
            let (pa, pb) = (r.next(4), r.next(4));
            wires.push(format!(r#"["n{a}.o{pa}","n{b}.i{pb}"]"#));
            if r.next(8) == 0 {
                wires.push(wires.last().unwrap().clone());
            }
        }
        format!(
            r#"{{"v":1,"root":"main","graphs":{{"main":{{"nodes":{{{}}},"wires":[{}]}},"sub":{{"nodes":{{}},"wires":[]}}}}}}"#,
            nodes.join(","),
            wires.join(",")
        )
    }

    /// Every pair of drawn boxes (stack included) is apart.
    fn assert_no_overlap(d: &Doc, at: &IndexMap<String, (i64, i64)>, what: &str) {
        let graph = &d.graphs[&d.root];
        let boxes: Vec<(&String, f64, f64, f64, f64)> = at
            .iter()
            .map(|(name, &(x, y))| {
                let (w, h) = box_size(name, &graph.nodes[name], d);
                (name, x as f64, y as f64, w, h)
            })
            .collect();
        for (i, a) in boxes.iter().enumerate() {
            for b in &boxes[i + 1..] {
                let apart =
                    a.1 + a.3 <= b.1 || b.1 + b.3 <= a.1 || a.2 + a.4 <= b.2 || b.2 + b.4 <= a.2;
                assert!(apart, "{what}: {} and {} overlap: {a:?} {b:?}", a.0, b.0);
            }
        }
    }

    fn wired_names(d: &Doc) -> HashSet<String> {
        let free: Vec<(&str, &Node)> = d.graphs[&d.root]
            .nodes
            .iter()
            .map(|(n, node)| (n.as_str(), node))
            .collect();
        usable_edges(&d.graphs[&d.root], &free)
            .iter()
            .flat_map(|e| [free[e.from].0.to_string(), free[e.to].0.to_string()])
            .collect()
    }

    const DEMO: &str = include_str!("../docs/design/blueprint-planner/demo-plan.json");

    #[test]
    fn test_the_same_document_always_gives_the_same_layout() {
        let d = doc(DEMO);
        assert_eq!(arranged(&d), arranged(&doc(DEMO)));
        for seed in 0..200 {
            let text = random_plan(seed);
            assert_eq!(arranged(&doc(&text)), arranged(&doc(&text)), "seed {seed}");
        }
    }

    #[test]
    fn test_every_node_gets_one_whole_position_in_document_order() {
        let d = doc(DEMO);
        let at = arranged(&d);
        let names: Vec<&String> = d.graphs[&d.root].nodes.keys().collect();
        assert_eq!(at.keys().collect::<Vec<_>>(), names);
        // The block starts at the origin.
        assert_eq!(at.values().map(|p| p.0).min(), Some(0));
        assert_eq!(at.values().map(|p| p.1).min(), Some(0));
        assert!(arrange(&d, "no_such_graph", &IndexMap::new()).is_empty());
    }

    #[test]
    fn test_wires_run_left_to_right_and_sinks_sit_in_the_last_layer() {
        // a → b → c → d, and a → e: e has no outputs, so it joins d's layer.
        let text = plan(
            &[
                ("a", &[], &["o"]),
                ("b", &["i"], &["o"]),
                ("c", &["i"], &["o"]),
                ("d", &["i"], &[]),
                ("e", &["i"], &[]),
            ],
            &[
                ("a.o", "b.i"),
                ("b.o", "c.i"),
                ("c.o", "d.i"),
                ("a.o", "e.i"),
            ],
        );
        let at = arranged(&doc(&text));
        let x = |n: &str| at[n].0;
        assert!(
            x("a") < x("b") && x("b") < x("c") && x("c") < x("d"),
            "{at:?}"
        );
        assert_eq!(x("a"), 0, "a source is in the first layer");
        assert_eq!(x("e"), x("d"), "a sink is pulled to the last layer");
    }

    #[test]
    fn test_every_wire_runs_forward_in_random_acyclic_plans() {
        for seed in 0..200 {
            let d = doc(&forward_only(&random_plan(seed)));
            let graph = &d.graphs[&d.root];
            let at = arranged(&d);
            for (a, b) in &graph.wires {
                let ((an, ap), (bn, bp)) = (blueprint_doc::split(a), blueprint_doc::split(b));
                let usable = graph.nodes.get(an).is_some_and(|n| n.out.contains_key(ap))
                    && graph.nodes.get(bn).is_some_and(|n| n.ins.contains_key(bp));
                if usable {
                    assert!(at[an].0 < at[bn].0, "seed {seed}: {a} → {b} runs backwards");
                }
            }
        }
    }

    /// `text` with only the wires from a lower node number to a higher one:
    /// a plan with no cycle, so no wire may be turned round.
    fn forward_only(text: &str) -> String {
        let mut v = crate::safe_json::from_str(text).unwrap();
        let wires = v["graphs"]["main"]["wires"].as_array_mut().unwrap();
        let num = |end: &serde_json::Value| -> u32 {
            let s = end.as_str().unwrap();
            s[1..s.find('.').unwrap()].parse().unwrap()
        };
        wires.retain(|w| num(&w[0]) < num(&w[1]));
        v.to_string()
    }

    #[test]
    fn test_a_cycle_is_laid_out_and_ends_with_its_back_wire_turned_round() {
        let text = plan(
            &[
                ("a", &["i"], &["o"]),
                ("b", &["i"], &["o"]),
                ("c", &["i"], &["o"]),
            ],
            &[("a.o", "b.i"), ("b.o", "c.i"), ("c.o", "a.i")],
        );
        let d = doc(&text);
        let at = arranged(&d);
        // The search starts at a, so c → a is the wire turned round.
        assert!(at["a"].0 < at["b"].0 && at["b"].0 < at["c"].0, "{at:?}");
        assert_no_overlap(&d, &at, "cycle");
    }

    #[test]
    fn test_no_two_boxes_overlap() {
        let d = doc(DEMO);
        assert_no_overlap(&d, &arranged(&d), "demo");
        for seed in 0..300 {
            let d = doc(&random_plan(seed));
            assert_no_overlap(&d, &arranged(&d), &format!("seed {seed}"));
        }
    }

    #[test]
    fn test_unwired_nodes_sit_in_a_block_below_the_wired_ones() {
        for seed in 0..200 {
            let d = doc(&random_plan(seed));
            let graph = &d.graphs[&d.root];
            let at = arranged(&d);
            let wired = wired_names(&d);
            let bottom = at
                .iter()
                .filter(|(n, _)| wired.contains(*n))
                .map(|(n, &(_, y))| y as f64 + box_size(n, &graph.nodes[n], &d).1)
                .fold(f64::NEG_INFINITY, f64::max);
            for (n, &(_, y)) in at.iter().filter(|(n, _)| !wired.contains(*n)) {
                assert!(
                    y as f64 >= bottom,
                    "seed {seed}: {n} at {y} is above the wired block's bottom {bottom}"
                );
            }
        }
        // Nothing wired: the grid starts at the origin, in document order.
        let text = plan(&[("a", &[], &[]), ("b", &[], &[]), ("c", &[], &[])], &[]);
        let at = arranged(&doc(&text));
        assert_eq!(at["a"], (0, 0));
        assert!(at["a"].0 < at["b"].0 && at["b"].0 < at["c"].0, "{at:?}");
    }

    #[test]
    fn test_unwired_grid_wraps_instead_of_running_on() {
        let nodes: Vec<String> = (0..40).map(|i| format!("n{i}")).collect();
        let specs: Vec<(&str, &[&str], &[&str])> = nodes
            .iter()
            .map(|n| (n.as_str(), &[][..], &[][..]))
            .collect();
        let at = arranged(&doc(&plan(&specs, &[])));
        let right = at.values().map(|p| p.0).max().unwrap();
        assert!(right < 70, "wraps near {GRID_MIN_WIDTH}u: reached {right}");
        assert!(
            at.values().map(|p| p.1).max().unwrap() > 0,
            "more than one row"
        );
    }

    #[test]
    fn test_dangling_self_and_repeated_wires_are_ignored() {
        let nodes: &[(&str, &[&str], &[&str])] = &[
            ("a", &["i"], &["o"]),
            ("b", &["i"], &["o"]),
            ("c", &["i"], &["o"]),
        ];
        let clean = plan(nodes, &[("a.o", "b.i"), ("b.o", "c.i")]);
        let noisy = plan(
            nodes,
            &[
                ("a.o", "b.i"),
                ("a.o", "nobody.i"),
                ("ghost.o", "c.i"),
                ("a.nope", "c.i"),
                ("c.o", "a.nope"),
                ("b.o", "b.i"),
                ("b.o", "c.i"),
                ("a.o", "b.i"),
            ],
        );
        assert_eq!(arranged(&doc(&clean)), arranged(&doc(&noisy)));
    }

    #[test]
    fn test_a_wire_between_rows_lines_its_two_ends_up() {
        // a's third output feeds b's only input: b sits two rows lower than a.
        let text = plan(
            &[("a", &[], &["o1", "o2", "o3"]), ("b", &["i"], &[])],
            &[("a.o3", "b.i")],
        );
        let at = arranged(&doc(&text));
        assert_eq!(at["b"].1 - at["a"].1, 3, "{at:?}");
    }

    #[test]
    fn test_ordering_takes_out_a_crossing_document_order_would_draw() {
        // In document order a1 → b2 and a2 → b1 cross; the sweep uncrosses them.
        let text = plan(
            &[
                ("a1", &[], &["o"]),
                ("a2", &[], &["o"]),
                ("b1", &["i"], &[]),
                ("b2", &["i"], &[]),
            ],
            &[("a1.o", "b2.i"), ("a2.o", "b1.i")],
        );
        let at = arranged(&doc(&text));
        assert!(at["a1"].1 < at["a2"].1, "{at:?}");
        assert!(at["b2"].1 < at["b1"].1, "{at:?}");
    }

    #[test]
    fn test_placing_only_some_nodes_puts_them_beside_the_placed_ones() {
        for seed in 0..200 {
            let d = doc(&random_plan(seed));
            let graph = &d.graphs[&d.root];
            let full = arranged(&d);
            // Keep every other node where the full arrange put it, shifted
            // away from the origin, and place the rest.
            let placed: IndexMap<String, (f64, f64)> = full
                .iter()
                .step_by(2)
                .map(|(n, &(x, y))| (n.clone(), (x as f64 + 10.5, y as f64 - 7.25)))
                .collect();
            let at = arrange(&d, &d.root, &placed);
            assert!(
                at.keys().all(|n| !placed.contains_key(n)),
                "seed {seed}: a placed node moved"
            );
            assert_eq!(at.len() + placed.len(), graph.nodes.len(), "seed {seed}");
            let right = placed
                .iter()
                .map(|(n, &(x, _))| x + box_size(n, &graph.nodes[n], &d).0)
                .fold(f64::NEG_INFINITY, f64::max);
            let top = placed.values().map(|p| p.1).fold(f64::INFINITY, f64::min);
            for (n, &(x, y)) in &at {
                assert!(
                    x as f64 >= right + BESIDE_GAP,
                    "seed {seed}: {n} overlaps the placed boxes"
                );
                assert!(
                    y as f64 >= top.floor(),
                    "seed {seed}: {n} above the placed boxes"
                );
            }
            if !at.is_empty() {
                assert_eq!(
                    at.values().map(|p| p.1).min().unwrap() as f64,
                    top.floor(),
                    "seed {seed}: top-aligned"
                );
            }
            assert_no_overlap(&d, &at, &format!("seed {seed}"));
        }
    }

    #[test]
    fn test_a_plan_near_the_size_limit_is_laid_out_quickly() {
        // The two worst shapes for a layered layout that fit in 1 MB: one long
        // chain (as many layers as nodes) and one wide fan.
        let chain: Vec<String> = (0..12_000).map(|i| format!("n{i}")).collect();
        let specs: Vec<(&str, &[&str], &[&str])> = chain
            .iter()
            .map(|n| (n.as_str(), &["i"][..], &["o"][..]))
            .collect();
        let ends: Vec<(String, String)> = (1..chain.len())
            .map(|i| (format!("n{}.o", i - 1), format!("n{i}.i")))
            .collect();
        let wires: Vec<(&str, &str)> = ends.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        let long = plan(&specs, &wires);

        let fan_ends: Vec<(String, String)> = (1..chain.len())
            .map(|i| ("n0.o".to_string(), format!("n{i}.i")))
            .collect();
        let fan_wires: Vec<(&str, &str)> = fan_ends
            .iter()
            .map(|(a, b)| (a.as_str(), b.as_str()))
            .collect();
        let wide = plan(&specs, &fan_wires);

        for text in [long, wide] {
            assert!(
                text.len() <= blueprint_doc::MAX_PAYLOAD,
                "{} bytes",
                text.len()
            );
            let d = doc(&text);
            let started = std::time::Instant::now();
            let at = arranged(&d);
            assert_eq!(at.len(), chain.len());
            assert!(
                started.elapsed().as_secs() < 10,
                "took {:?}",
                started.elapsed()
            );
            // Inside the bound, where the next merge still counts every box
            // as placed, and none piled on another (#42's review: corners
            // used to be clamped one by one).
            in_bounds(&at);
            assert_apart_many(&d, &at);
        }
    }

    // ── Groups, an AI's new nodes, and the bound (#42 S8, S9) ───────────────

    const FRAMES: &str = include_str!("../tests/fixtures/blueprint-frames.json");

    /// A machine for [`gplan`]: `(name, ins, outs, group)`.
    type Machine<'a> = (&'a str, &'a [&'a str], &'a [&'a str], Option<&'a str>);

    /// A one-graph plan of machines, each with an optional group.
    fn gplan(nodes: &[Machine], wires: &[(&str, &str)]) -> String {
        let ports = |ps: &[&str]| {
            ps.iter()
                .map(|p| format!(r#""{p}":"T""#))
                .collect::<Vec<_>>()
                .join(",")
        };
        let ns: Vec<String> = nodes
            .iter()
            .map(|(name, ins, outs, group)| {
                let group = group
                    .map(|g| format!(r#","group":"{g}""#))
                    .unwrap_or_default();
                format!(
                    r#""{name}":{{"kind":"machine","in":{{{}}},"out":{{{}}}{group}}}"#,
                    ports(ins),
                    ports(outs)
                )
            })
            .collect();
        let ws: Vec<String> = wires
            .iter()
            .map(|(a, b)| format!(r#"["{a}","{b}"]"#))
            .collect();
        format!(
            r#"{{"v":1,"root":"main","graphs":{{"main":{{"nodes":{{{}}},"wires":[{}]}}}}}}"#,
            ns.join(","),
            ws.join(",")
        )
    }

    fn positions(p: &[(&str, (f64, f64))]) -> IndexMap<String, (f64, f64)> {
        p.iter().map(|(n, xy)| (n.to_string(), *xy)).collect()
    }

    /// Node `name`'s drawn box at `at`.
    fn rect(d: &Doc, name: &str, at: (i64, i64)) -> Rect {
        rect_of(
            name,
            &d.graphs[&d.root].nodes[name],
            d,
            (at.0 as f64, at.1 as f64),
        )
    }

    /// Each group's frame as the browser draws it, from these positions.
    fn frames_of(d: &Doc, at: &IndexMap<String, (i64, i64)>) -> IndexMap<String, Rect> {
        let mut out: IndexMap<String, Rect> = IndexMap::new();
        for (name, &p) in at {
            let Some(g) = d.graphs[&d.root].nodes[name].group() else {
                continue;
            };
            let fp = rect(d, name, p).footprint(true);
            let f = out.get(g).map_or(fp, |f| f.hull(fp));
            out.insert(g.to_string(), f);
        }
        out
    }

    fn in_bounds(at: &IndexMap<String, (i64, i64)>) {
        for (n, &(x, y)) in at {
            assert!(
                (x.abs() as f64) <= MAX_POSITION && (y.abs() as f64) <= MAX_POSITION,
                "{n} at {x},{y}"
            );
        }
    }

    /// No two boxes overlap, checked through a grid of cells so many
    /// thousand boxes stay quick in a debug build.
    fn assert_apart_many(d: &Doc, at: &IndexMap<String, (i64, i64)>) {
        const CELL: f64 = 64.0;
        let r: Vec<(&String, Rect)> = at.iter().map(|(n, &p)| (n, rect(d, n, p))).collect();
        let mut cells: HashMap<(i64, i64), Vec<usize>> = HashMap::new();
        for (k, (_, b)) in r.iter().enumerate() {
            let (x0, x1) = (
                (b.x / CELL).floor() as i64,
                (b.right() / CELL).floor() as i64,
            );
            let (y0, y1) = (
                (b.y / CELL).floor() as i64,
                (b.bottom() / CELL).floor() as i64,
            );
            for cx in x0..=x1 {
                for cy in y0..=y1 {
                    let cell = cells.entry((cx, cy)).or_default();
                    for &o in cell.iter() {
                        assert!(!b.overlaps(&r[o].1), "{} overlaps {}", r[k].0, r[o].0);
                    }
                    cell.push(k);
                }
            }
        }
    }

    #[test]
    fn test_frame_numbers_agree_with_the_shared_fixture() {
        let f: serde_json::Value = serde_json::from_str(FRAMES).unwrap();
        assert_eq!(f["pad"].as_f64(), Some(FRAME_PAD));
        assert_eq!(f["label"].as_f64(), Some(FRAME_LABEL));
    }

    /// Groups sit side by side as framed columns, in the order each is first
    /// seen; each flows left to right inside its frame; no two frames touch
    /// and no box leaves its frame. A wire between groups does not merge them.
    #[test]
    fn test_groups_are_framed_columns_side_by_side_in_first_seen_order() {
        let d = doc(&gplan(
            &[
                ("b1", &[], &["o"], Some("new")),
                ("a1", &[], &["o"], Some("now")),
                ("b2", &["i"], &[], Some("new")),
                ("a2", &["i"], &[], Some("now")),
                ("lone", &[], &[], None),
                ("a3", &[], &[], Some("now")),
            ],
            &[("b1.o", "b2.i"), ("a1.o", "a2.i"), ("a1.o", "b2.i")],
        ));
        let at = arranged(&d);
        assert_eq!(at.len(), 6);
        assert_no_overlap(&d, &at, "groups");
        let f = frames_of(&d, &at);
        assert_eq!(f.keys().collect::<Vec<_>>(), ["new", "now"]);
        // `new` (seen first) left of `now`, with room between the frames.
        assert!(f["new"].right() + GROUP_GAP <= f["now"].x, "{f:?}");
        // Inside each group, the chain flows left to right.
        assert!(at["b1"].0 < at["b2"].0 && at["a1"].0 < at["a2"].0);
        // The box with no group is clear of both frames.
        let lone = rect(&d, "lone", at["lone"]);
        assert!(f.values().all(|fr| !fr.overlaps(&lone)), "{lone:?} {f:?}");
        // The block starts at the origin, frames included.
        let top = f.values().map(|fr| fr.y).fold(f64::INFINITY, f64::min);
        let left = f.values().map(|fr| fr.x).fold(f64::INFINITY, f64::min);
        assert_eq!((left, top), (0.0, 0.0));
    }

    /// Arranging an arranged, grouped graph again moves nothing: the block
    /// keeps the corner of the frames, not of the boxes inside them.
    #[test]
    fn test_arranging_a_grouped_graph_twice_moves_nothing() {
        let d = doc(&gplan(
            &[
                ("a", &[], &["o"], Some("now")),
                ("b", &["i"], &[], Some("now")),
                ("c", &[], &[], Some("new")),
            ],
            &[("a.o", "b.i")],
        ));
        let current = positions(&[("a", (7.0, 9.0)), ("b", (40.0, 30.0)), ("c", (5.0, 60.0))]);
        let once = arrange_whole(&d, "main", &current);
        let again: IndexMap<String, (f64, f64)> = once
            .iter()
            .map(|(n, &(x, y))| (n.clone(), (x as f64, y as f64)))
            .collect();
        assert_eq!(arrange_whole(&d, "main", &again), once);
        // The frames' corner is the old boxes' and frames' corner.
        let f = frames_of(&d, &once);
        let left = f.values().map(|r| r.x).fold(f64::INFINITY, f64::min);
        assert_eq!(left, 5.0 - FRAME_PAD);
    }

    /// A plan with no group lays out exactly as it did before groups.
    #[test]
    fn test_a_plan_with_no_group_is_laid_out_as_before() {
        let d = doc(DEMO);
        let free: Vec<(&str, &Node)> = d.graphs[&d.root]
            .nodes
            .iter()
            .map(|(n, node)| (n.as_str(), node))
            .collect();
        let sizes: Vec<(f64, f64)> = free.iter().map(|(n, node)| box_size(n, node, &d)).collect();
        let edges = usable_edges(&d.graphs[&d.root], &free);
        let plain = lay_out(&sizes, &edges);
        let at = arranged(&d);
        for ((name, _), (x, y)) in free.iter().zip(plain) {
            assert_eq!(at[*name], (x as i64, y as i64), "{name}");
        }
    }

    /// Arranging some nodes beside the rest keeps clear of the rest's
    /// frames, not only their boxes.
    #[test]
    fn test_a_block_beside_placed_boxes_clears_their_frames() {
        let d = doc(&gplan(
            &[("a", &[], &[], Some("now")), ("b", &[], &[], None)],
            &[],
        ));
        let at = arrange(&d, "main", &positions(&[("a", (0.0, 0.0))]));
        let frame = rect(&d, "a", (0, 0)).footprint(true);
        let b = rect(&d, "b", at["b"]);
        assert_eq!(b.x, frame.right().ceil() + BESIDE_GAP);
        assert_eq!(b.y, frame.y.floor(), "level with the top of the frame");
    }

    #[test]
    fn test_place_new_arranges_a_graph_with_no_placed_box_from_the_origin() {
        let d = doc(&gplan(
            &[("a", &[], &["o"], None), ("b", &["i"], &[], None)],
            &[("a.o", "b.i")],
        ));
        let got = place_new(&d, "main", &IndexMap::new());
        assert!(got.beside.is_empty() && got.under_group.is_empty());
        assert_eq!(got.arranged, arranged(&d));
        assert_eq!(got.arranged["a"], (0, 0));
        // Nothing new: nothing placed.
        let all = positions(&[("a", (0.0, 0.0)), ("b", (20.0, 0.0))]);
        assert_eq!(place_new(&d, "main", &all), NewPlaces::default());
    }

    #[test]
    fn test_place_new_puts_a_new_member_under_its_group_and_the_rest_beside() {
        let d = doc(&gplan(
            &[
                ("o1", &[], &["o"], Some("now")),
                ("o2", &["i"], &[], Some("now")),
                ("n1", &[], &[], Some("new")),
                ("o3", &[], &[], Some("now")),
                ("loose", &[], &[], None),
                ("fresh", &[], &[], Some("later")),
            ],
            &[("o1.o", "o2.i")],
        ));
        let placed = positions(&[("o1", (0.0, 0.0)), ("o2", (20.0, 4.0)), ("n1", (40.0, 0.0))]);
        let got = place_new(&d, "main", &placed);
        assert!(got.arranged.is_empty());
        // o3 goes under now's lowest box, o2, at its x.
        let o2 = rect(&d, "o2", (20, 4));
        assert_eq!(
            got.under_group,
            [(
                "o3".to_string(),
                (20, (o2.bottom() + ROW_GAP).ceil() as i64),
                "now".to_string()
            )]
        );
        // The box with no group and the one whose group has no frame yet go
        // beside everything, frames included.
        assert_eq!(got.beside.keys().collect::<Vec<_>>(), ["loose", "fresh"]);
        let n1 = rect(&d, "n1", (40, 0)).footprint(true);
        let mut all: IndexMap<String, (i64, i64)> = placed
            .iter()
            .map(|(n, &(x, y))| (n.clone(), (x as i64, y as i64)))
            .collect();
        all.insert("o3".into(), got.under_group[0].1);
        all.extend(got.beside.clone());
        assert_no_overlap(&d, &all, "placed and new");
        let block_left = got
            .beside
            .iter()
            .map(|(n, &p)| rect(&d, n, p).footprint(n == "fresh").x)
            .fold(f64::INFINITY, f64::min);
        assert_eq!(block_left, n1.right().ceil() + BESIDE_GAP);
    }

    /// A box the owner dragged into the spot under a group sends the new
    /// member to the block beside instead.
    #[test]
    fn test_place_new_falls_back_to_the_block_when_the_spot_is_taken() {
        let d = doc(&gplan(
            &[
                ("o1", &[], &[], Some("now")),
                ("blocker", &[], &[], None),
                ("o2", &[], &[], Some("now")),
            ],
            &[],
        ));
        let h = rect(&d, "o1", (0, 0)).h;
        let got = place_new(
            &d,
            "main",
            &positions(&[("o1", (0.0, 0.0)), ("blocker", (0.0, h + 3.0))]),
        );
        assert!(got.under_group.is_empty());
        assert_eq!(got.beside.keys().collect::<Vec<_>>(), ["o2"]);
    }

    /// The new member's frame would grow down across the group's whole
    /// width and take in a box with no group that sits under another member:
    /// it goes beside instead (#42's review, case a).
    #[test]
    fn test_place_new_keeps_a_growing_frame_off_a_box_under_another_member() {
        let d = doc(&gplan(
            &[
                ("a", &[], &[], Some("now")),
                ("b", &[], &[], Some("now")),
                ("z", &[], &[], None),
                ("more", &[], &[], Some("now")),
            ],
            &[],
        ));
        let h = rect(&d, "a", (0, 0)).h;
        let got = place_new(
            &d,
            "main",
            &positions(&[
                ("a", (0.0, 0.0)),
                ("b", (30.0, 0.0)),
                // Clear of now's frame (bottom h + 1), inside it once it grows.
                ("z", (30.0, h + 4.0)),
            ]),
        );
        assert!(got.under_group.is_empty(), "{:?}", got.under_group);
        assert_eq!(got.beside.keys().collect::<Vec<_>>(), ["more"]);
    }

    /// The spot under a group clears the other group's boxes but lies inside
    /// that group's frame: it goes beside instead (#42's review, case b).
    #[test]
    fn test_place_new_keeps_a_growing_frame_out_of_another_groups_frame() {
        let d = doc(&gplan(
            &[
                ("a", &[], &[], Some("g")),
                ("c", &[], &[], Some("h")),
                ("d", &[], &[], Some("h")),
                ("e", &[], &[], Some("g")),
            ],
            &[],
        ));
        let h = rect(&d, "a", (0, 0)).h;
        let got = place_new(
            &d,
            "main",
            &positions(&[
                ("a", (15.0, 0.0)),
                ("c", (0.0, h + 4.0)),
                ("d", (40.0, h + 4.0)),
            ]),
        );
        assert!(got.under_group.is_empty(), "{:?}", got.under_group);
        assert_eq!(got.beside.keys().collect::<Vec<_>>(), ["e"]);
    }

    /// A stored corner with a fraction: the spot is checked where it is
    /// written, in whole units, so it cannot land on a box the check missed
    /// (#42's review).
    #[test]
    fn test_place_new_checks_the_spot_it_writes_when_the_stored_corner_has_a_fraction() {
        let d = doc(&gplan(
            &[
                ("low", &[], &[], Some("now")),
                ("loose", &[], &[], None),
                ("more", &[], &[], Some("now")),
            ],
            &[],
        ));
        let r = rect(&d, "loose", (0, 0));
        // Its right edge clears the frame's left at 10.6 - 1, not at 10 - 1.
        let lx = 9.3 - r.w;
        let got = place_new(
            &d,
            "main",
            &positions(&[("low", (10.6, 0.0)), ("loose", (lx, r.h + 3.0))]),
        );
        assert!(got.under_group.is_empty(), "{:?}", got.under_group);
    }

    /// An overlap the owner's own layout already has (a box with no group
    /// half inside a frame) does not stop new members going under it.
    #[test]
    fn test_place_new_tolerates_an_overlap_the_owner_already_has() {
        let d = doc(&gplan(
            &[
                ("o1", &[], &[], Some("now")),
                ("stray", &[], &[], None),
                ("o2", &[], &[], Some("now")),
            ],
            &[],
        ));
        let h = rect(&d, "o1", (0, 0)).h;
        let got = place_new(
            &d,
            "main",
            // Inside now's frame on the right, above where the new box goes.
            &positions(&[("o1", (0.0, 0.0)), ("stray", (8.0, -6.0))]),
        );
        assert_eq!(
            got.under_group,
            [(
                "o2".to_string(),
                (0, (h + ROW_GAP).ceil() as i64),
                "now".to_string()
            )]
        );
    }

    /// A fan too tall for the room below the origin: the whole block moves
    /// up to fit, every corner inside the bound and no box piled on another;
    /// an AI's write of it lands the same way.
    #[test]
    fn test_a_layer_too_tall_for_the_bound_moves_the_block_instead_of_piling_boxes() {
        let sinks: Vec<String> = (0..15_000).map(|i| format!("f{i}")).collect();
        let mut specs: Vec<(&str, &[&str], &[&str])> = vec![("s", &[], &["o"])];
        specs.extend(sinks.iter().map(|n| (n.as_str(), &["i"][..], &[][..])));
        let ends: Vec<(String, String)> = sinks
            .iter()
            .map(|n| ("s.o".to_string(), format!("{n}.i")))
            .collect();
        let wires: Vec<(&str, &str)> = ends.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        let text = plan(&specs, &wires);
        assert!(text.len() <= blueprint_doc::MAX_PAYLOAD);
        let d = doc(&text);
        let at = arranged(&d);
        assert_eq!(at.len(), sinks.len() + 1);
        in_bounds(&at);
        let lowest = at.values().map(|p| p.1).max().unwrap() as f64;
        let highest = at.values().map(|p| p.1).min().unwrap() as f64;
        assert!(
            lowest - highest > MAX_POSITION,
            "tall enough to need the move"
        );
        assert_apart_many(&d, &at);
        assert_eq!(place_new(&d, "main", &IndexMap::new()).arranged, at);
    }

    /// Arrange on a graph the owner left near the edge: the block keeps its
    /// corner where it can and moves in where it must, rather than clamping
    /// later columns onto earlier ones (#42's review).
    #[test]
    fn test_arranging_near_the_edge_moves_the_block_in_rather_than_clamping() {
        let names = ["a", "b", "c", "d", "e", "f"];
        let specs: Vec<(&str, &[&str], &[&str])> =
            names.iter().map(|n| (*n, &["i"][..], &["o"][..])).collect();
        let ends: Vec<(String, String)> = names
            .windows(2)
            .map(|p| (format!("{}.o", p[0]), format!("{}.i", p[1])))
            .collect();
        let wires: Vec<(&str, &str)> = ends.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        let d = doc(&plan(&specs, &wires));
        let at = arrange_whole(
            &d,
            "main",
            &positions(&[("a", (99_950.0, 0.0)), ("b", (99_950.0, 10.0))]),
        );
        in_bounds(&at);
        assert_no_overlap(&d, &at, "near the edge");
        for (n, &p) in &at {
            assert!(
                rect(&d, n, p).right() <= MAX_POSITION,
                "{n} reaches past the bound"
            );
        }
        assert_eq!(at.values().map(|p| p.1).min(), Some(0), "the top stays");
        // And beside boxes left at the edge, a block goes where it fits.
        let placed = positions(&[("a", (99_990.0, 0.0))]);
        let got = arrange(&d, "main", &placed);
        in_bounds(&got);
        let a = rect(&d, "a", (99_990, 0));
        for (n, &p) in &got {
            let r = rect(&d, n, p);
            assert!(r.right() <= MAX_POSITION && !r.overlaps(&a), "{n}");
        }
    }
}
