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
//! Every box is sized by [`blueprint_doc::node_size`], which the canvas's
//! `measure()` is pinned to, plus the stack a blueprint draws behind itself,
//! so what this places does not overlap on the canvas.

use crate::blueprint_doc::{self, Doc, Node, Side};
use indexmap::IndexMap;
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashSet};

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
const BESIDE_GAP: f64 = 3.0;
/// How far a blueprint's stack reaches past its box, right and down, in u
/// (`bounds()` in `static/blueprint-model.js`).
const STACK: f64 = 0.375;
/// Barycentre rounds (one down and one up sweep each).
const ORDER_ROUNDS: usize = 8;
/// Coordinate rounds (one down and one up sweep each), before the last pass
/// that weighs both sides at once.
const COORD_ROUNDS: usize = 4;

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
/// is laid out among themselves, by the wires between them:
///
/// - with nothing placed, the block's top-left corner is the origin (the
///   caller moves it where it wants it);
/// - otherwise the block goes [`BESIDE_GAP`] right of the placed boxes'
///   widest reach, level with the topmost of them, so it overlaps none.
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
    let edges = usable_edges(graph, &free);
    let block = lay_out(&sizes, &edges);

    let (dx, dy) = beside(placed, graph, doc);
    free.iter()
        .zip(block)
        .map(|((name, _), (x, y))| (name.to_string(), ((x + dx) as i64, (y + dy) as i64)))
        .collect()
}

/// Where a block placed beside `placed` starts: the origin when nothing is.
fn beside(
    placed: &IndexMap<String, (f64, f64)>,
    graph: &blueprint_doc::Graph,
    doc: &Doc,
) -> (f64, f64) {
    let (mut right, mut top): (Option<f64>, Option<f64>) = (None, None);
    for (name, &(x, y)) in placed {
        let Some(node) = graph.nodes.get(name) else {
            continue;
        };
        let edge = x + box_size(name, node, doc).0;
        right = Some(right.map_or(edge, |r| r.max(edge)));
        top = Some(top.map_or(y, |t| t.min(y)));
    }
    match (right, top) {
        (Some(r), Some(t)) => (r.ceil() + BESIDE_GAP, t.floor()),
        _ => (0.0, 0.0),
    }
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
        }
    }
}
