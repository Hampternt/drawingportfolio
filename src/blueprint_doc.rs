//! Blueprints: what a plan document is, on the server.
//!
//! The editor's model is `static/blueprint-model.js`. This is its server-side
//! twin, and this is what it does with a plan:
//!
//! - **Validate** a save. A document that cannot be read is refused with a
//!   400 that names each problem. A dangling wire or a type mismatch is not a
//!   problem: a plan is allowed to be unfinished, so those are counted and
//!   reported, never refused.
//! - **Count** it, for the save response and the outline's headline.
//! - **Outline** it, for the Askama view beside the canvas (the no-JS and
//!   screen-reader view) and for the `outline.md` an AI reads. Both are drawn
//!   from one [`Outline`], so they cannot disagree about a plan.
//! - **Export** it for an AI: the same text with `layout` taken out
//!   ([`export_without_layout`]).
//! - **Take an AI's write**: the body without its `layout`, joined with the
//!   stored one ([`read_ai_body`], [`merge_layout`]), which needs a node's
//!   size ([`node_size`]) to place the nodes the AI added.
//!
//! It never rewrites what is inside a document. The browser's save is stored
//! exactly as it arrived; an AI's write has only its top-level `layout`
//! replaced. Parsing here keeps key order ([`IndexMap`]), because a port's
//! place among its keys is its row on the node.
//!
//! The two validators must agree on every document, or the editor saves plans
//! the server refuses. `tests/fixtures/blueprint-validation.json` holds the
//! cases both of them run.

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{value::RawValue, Value};
use std::collections::HashMap;

pub const STATUSES: [&str; 4] = ["idea", "planned", "building", "done"];
pub const KINDS: [&str; 2] = ["machine", "blueprint"];

/// The largest plan a save may send. The demo is about 4 KB; a 200-machine
/// plan is about 60 KB.
pub const MAX_PAYLOAD: usize = 1024 * 1024;

/// The names every JavaScript object already answers to. The editor keeps a
/// plan in plain objects, where `nodes.constructor` exists before anyone adds
/// it and `nodes.__proto__ = …` replaces the prototype, so both sides refuse
/// them as names. The JS test checks the list against the engine.
const RESERVED: [&str; 12] = [
    "__defineGetter__",
    "__defineSetter__",
    "__lookupGetter__",
    "__lookupSetter__",
    "__proto__",
    "constructor",
    "hasOwnProperty",
    "isPrototypeOf",
    "propertyIsEnumerable",
    "toLocaleString",
    "toString",
    "valueOf",
];

/// A node, port or graph name: a letter or `_`, then up to 63 letters,
/// digits, `_` or `-`. No `.` (it splits a wire into node and port), no `/`
/// (it joins a layout key), and never a leading digit, which JavaScript would
/// move to the front of an object and so to the top row of a node.
pub fn is_name(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && b.len() <= 64
        && (b[0].is_ascii_alphabetic() || b[0] == b'_')
        && b.iter()
            .all(|c| c.is_ascii_alphanumeric() || *c == b'_' || *c == b'-')
        && !RESERVED.contains(&s)
}

/// A project or plan name: lower case, digits and dashes, starting with a
/// letter or digit. It is the name the AI will ask for.
pub fn is_slug(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && b.len() <= 64
        && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit())
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
}

/// Splits a wire end at its first `.`.
pub(crate) fn split(r: &str) -> (&str, &str) {
    r.split_once('.').unwrap_or((r, ""))
}

fn is_wire_end(v: &Value) -> bool {
    match v.as_str() {
        Some(r) => {
            let (node, port) = split(r);
            r.contains('.') && is_name(node) && is_name(port)
        }
        None => false,
    }
}

/// Every reason a document cannot be read, one sentence each. Empty means it
/// is a plan. Mirrors `validate()` in `static/blueprint-model.js`.
pub fn validate(doc: &Value) -> Vec<String> {
    let mut errs = Vec::new();
    let Some(top) = doc.as_object() else {
        return vec!["the plan is not a JSON object".into()];
    };
    if top.get("v").and_then(Value::as_f64) != Some(1.0) {
        errs.push(r#""v" must be 1"#.into());
    }
    let Some(graphs) = top.get("graphs").and_then(Value::as_object) else {
        errs.push(r#""graphs" must be an object"#.into());
        return errs;
    };
    match top.get("root").and_then(Value::as_str) {
        Some(root) if graphs.contains_key(root) => {}
        _ => errs.push(r#""root" must name a graph"#.into()),
    }
    for (g, graph) in graphs {
        if !is_name(g) {
            errs.push(format!(r#"graph "{g}": not a valid name"#));
        }
        let Some(graph) = graph.as_object() else {
            errs.push(format!(r#"graph "{g}" must be an object"#));
            continue;
        };
        match graph.get("nodes").and_then(Value::as_object) {
            None => errs.push(format!(r#"graph "{g}": "nodes" must be an object"#)),
            Some(nodes) => {
                for (name, n) in nodes {
                    validate_node(graphs, g, name, n, &mut errs);
                }
            }
        }
        match graph.get("wires").and_then(Value::as_array) {
            None => errs.push(format!(r#"graph "{g}": "wires" must be a list"#)),
            Some(wires) => {
                for (i, w) in wires.iter().enumerate() {
                    let good = w
                        .as_array()
                        .is_some_and(|pair| pair.len() == 2 && pair.iter().all(is_wire_end));
                    if !good {
                        errs.push(format!(
                            r#"graph "{g}": wire {i} is not a pair of "node.port""#
                        ));
                    }
                }
            }
        }
    }
    if let Some(layout) = top.get("layout") {
        match layout.as_object() {
            None => errs.push(r#""layout" must be an object"#.into()),
            Some(layout) => {
                for (k, p) in layout {
                    let good = p
                        .as_array()
                        .is_some_and(|xy| xy.len() == 2 && xy.iter().all(Value::is_number));
                    if !good {
                        errs.push(format!(r#"layout "{k}" must be [x, y]"#));
                    }
                }
            }
        }
    }
    errs
}

fn validate_node(
    graphs: &serde_json::Map<String, Value>,
    g: &str,
    name: &str,
    n: &Value,
    errs: &mut Vec<String>,
) {
    let at = format!("{g}/{name}");
    if !is_name(name) {
        errs.push(format!("node {at}: not a valid name"));
    }
    let Some(n) = n.as_object() else {
        errs.push(format!("node {at} must be an object"));
        return;
    };
    let kind = n.get("kind").and_then(Value::as_str);
    if !kind.is_some_and(|k| KINDS.contains(&k)) {
        errs.push(format!("node {at}: unknown kind {}", show(n.get("kind"))));
    }
    // Absent is fine; present (null included) must be one of the four.
    if let Some(status) = n.get("status") {
        if !status.as_str().is_some_and(|s| STATUSES.contains(&s)) {
            errs.push(format!("node {at}: unknown status {status}"));
        }
    }
    if n.get("note").is_some_and(|note| !note.is_string()) {
        errs.push(format!(r#"node {at}: "note" must be text"#));
    }
    // A group names the frame a node is drawn in. Absent or empty is none.
    if n.get("group").is_some_and(|group| !group.is_string()) {
        errs.push(format!(r#"node {at}: "group" must be text"#));
    }
    for side in ["in", "out"] {
        let Some(ports) = n.get(side) else { continue };
        let Some(ports) = ports.as_object() else {
            errs.push(format!(r#"node {at}: "{side}" must be an object"#));
            continue;
        };
        for (p, t) in ports {
            if !is_name(p) {
                errs.push(format!(
                    r#"node {at}: {side} port "{p}" is not a valid name"#
                ));
            }
            if !t.is_string() {
                errs.push(format!(r#"node {at}: {side} port "{p}" needs a text type"#));
            }
        }
    }
    if kind == Some("blueprint") {
        let opens = n.get("graph").and_then(Value::as_str);
        if !opens.is_some_and(|sub| graphs.contains_key(sub)) {
            errs.push(format!(
                "node {at}: blueprint names a missing graph {}",
                show(n.get("graph"))
            ));
        }
    }
}

fn show(v: Option<&Value>) -> String {
    v.map(Value::to_string).unwrap_or_else(|| "(none)".into())
}

// ── The parsed plan ─────────────────────────────────────────────────────────

/// A plan that passed [`validate`], parsed with its key order kept. Fields the
/// server does not read (layout, anything an AI adds) are not modelled here;
/// they stay in the stored text untouched.
#[derive(Debug, Deserialize)]
pub struct Doc {
    pub root: String,
    pub graphs: IndexMap<String, Graph>,
}

#[derive(Debug, Deserialize)]
pub struct Graph {
    pub nodes: IndexMap<String, Node>,
    pub wires: Vec<(String, String)>,
}

#[derive(Debug, Deserialize)]
pub struct Node {
    pub kind: String,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
    /// The group the node is drawn in, framed with the rest of it. `None`
    /// and `""` are both no group: use [`Node::group`].
    #[serde(default, rename = "group")]
    pub group_name: Option<String>,
    /// Read only for a blueprint. A machine may carry anything here.
    #[serde(default, deserialize_with = "crate::safe_json::option")]
    pub graph: Option<Value>,
    #[serde(rename = "in", default)]
    pub ins: IndexMap<String, String>,
    #[serde(default)]
    pub out: IndexMap<String, String>,
}

impl Node {
    /// The node's group, or `None` when it has none (absent or empty).
    pub fn group(&self) -> Option<&str> {
        self.group_name.as_deref().filter(|g| !g.is_empty())
    }
}

/// Parses and validates a plan's text. `Err` carries every problem found.
pub fn parse(text: &str) -> Result<Doc, Vec<String>> {
    let value =
        crate::safe_json::from_str(text).map_err(|e| vec![format!("not valid JSON: {e}")])?;
    let errs = validate(&value);
    if !errs.is_empty() {
        return Err(errs);
    }
    // Validation has already checked every field this reads. This second pass
    // (the one that keeps key order) is stricter in one way: a key repeated in
    // one object is refused here, where the first pass let the last one win.
    // JSON.stringify never repeats a key, so the editor cannot hit it.
    serde_json::from_str(text).map_err(|e| vec![format!("not a plan: {e}")])
}

// ── Checks and counts ───────────────────────────────────────────────────────

/// Case and whitespace are folded before two type labels are compared
/// (decision 2026-11-10, open issue 6).
pub fn type_key(t: &str) -> String {
    t.chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect()
}

/// How many characters of a type label a problem line or a wire's flag
/// shows. These repeat a label once per wire, so a plan of long labels on
/// many wires would otherwise answer with wires × label length. No ordinary
/// label comes near it; the node's own port list always shows it whole.
pub const SHOWN_LABEL_CHARS: usize = 120;

/// `label` as a problem line or a flag shows it: whole, or cut to
/// [`SHOWN_LABEL_CHARS`] characters and an ellipsis.
pub fn shown_label(label: &str) -> std::borrow::Cow<'_, str> {
    match label.char_indices().nth(SHOWN_LABEL_CHARS) {
        None => std::borrow::Cow::Borrowed(label),
        Some((at, _)) => std::borrow::Cow::Owned(format!("{}…", &label[..at])),
    }
}

/// One wire and what is wrong with it, as `checkGraph()` reports it.
///
/// It borrows from the plan: nothing here copies a label, so checking costs
/// the plan's own size, not wires × label length.
#[derive(Debug)]
pub struct WireCheck<'a> {
    pub a: &'a str,
    pub b: &'a str,
    /// The output's type, if that end resolves.
    pub from_type: Option<&'a str>,
    /// The input's type, if that end resolves.
    pub to_type: Option<&'a str>,
    /// Why the wire dangles; empty when it does not.
    pub why: String,
    pub mismatch: bool,
}

impl WireCheck<'_> {
    pub fn dangling(&self) -> bool {
        !self.why.is_empty()
    }
}

/// Each port's folded type ([`type_key`]) as a small number, folded the
/// first time the port is asked about: equal numbers, matching types.
#[derive(Default)]
struct TypeIds<'a> {
    by_key: HashMap<String, usize>,
    by_port: HashMap<(&'a str, &'a str, bool), usize>,
}

impl<'a> TypeIds<'a> {
    fn id(&mut self, node: &'a str, port: &'a str, out: bool, label: &str) -> usize {
        if let Some(&id) = self.by_port.get(&(node, port, out)) {
            return id;
        }
        let next = self.by_key.len();
        let id = *self.by_key.entry(type_key(label)).or_insert(next);
        self.by_port.insert((node, port, out), id);
        id
    }
}

pub fn check_graph(graph: &Graph) -> Vec<WireCheck<'_>> {
    // Each port's folded type, as a number: two ports' types match when
    // their numbers do. Folded once per port, so a label on a thousand
    // wires is folded once, and comparing two is comparing two numbers.
    let mut types = TypeIds::default();
    graph
        .wires
        .iter()
        .map(|(a, b)| {
            let (an, ap) = split(a);
            let (bn, bp) = split(b);
            let na = graph.nodes.get(an);
            let nb = graph.nodes.get(bn);
            let ft = na.and_then(|n| n.out.get(ap)).map(String::as_str);
            let tt = nb.and_then(|n| n.ins.get(bp)).map(String::as_str);
            let why = if na.is_none() {
                format!(r#"no node "{an}""#)
            } else if ft.is_none() {
                format!(r#"no out port "{a}""#)
            } else if nb.is_none() {
                format!(r#"no node "{bn}""#)
            } else if tt.is_none() {
                format!(r#"no in port "{b}""#)
            } else {
                String::new()
            };
            let mismatch = match (ft, tt) {
                (Some(f), Some(t)) => {
                    why.is_empty() && types.id(an, ap, true, f) != types.id(bn, bp, false, t)
                }
                _ => false,
            };
            WireCheck {
                a,
                b,
                from_type: ft,
                to_type: tt,
                why,
                mismatch,
            }
        })
        .collect()
}

/// The root first, then the other graphs in document order.
pub fn graph_order(doc: &Doc) -> Vec<&str> {
    let mut order = vec![doc.root.as_str()];
    order.extend(
        doc.graphs
            .keys()
            .map(String::as_str)
            .filter(|g| *g != doc.root),
    );
    order
}

/// The whole plan's counts, every graph added up: the header's line and what
/// a save is answered with. Matches `summarizeDoc()`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Summary {
    pub nodes: usize,
    pub wires: usize,
    pub dangling: usize,
    pub mismatch: usize,
}

pub fn summarize(doc: &Doc) -> Summary {
    let mut s = Summary::default();
    for g in graph_order(doc) {
        let graph = &doc.graphs[g];
        s.nodes += graph.nodes.len();
        for w in check_graph(graph) {
            s.wires += 1;
            s.dangling += usize::from(w.dangling());
            s.mismatch += usize::from(w.mismatch);
        }
    }
    s
}

impl Summary {
    /// "8 machines · 12 wires · 1 dangling · 1 mismatch".
    pub fn line(&self) -> String {
        format!(
            "{} {} · {} {} · {} dangling · {} mismatch",
            self.nodes,
            if self.nodes == 1 {
                "machine"
            } else {
                "machines"
            },
            self.wires,
            if self.wires == 1 { "wire" } else { "wires" },
            self.dangling,
            self.mismatch
        )
    }

    /// The same counts as `outline.md` words them: "8 nodes · 12 wires ·
    /// 1 dangling · 1 mismatch", never pluralised (`outlineMd()`).
    pub fn md_line(&self) -> String {
        format!(
            "{} nodes · {} wires · {} dangling · {} mismatch",
            self.nodes, self.wires, self.dangling, self.mismatch
        )
    }
}

// ── The outline ─────────────────────────────────────────────────────────────
//
// What the Askama outline draws, computed here so the template only loops and
// prints. It lists every graph, root first, each node with its ports and
// where its outputs go, then the wires with what is wrong with them.
//
// Two templates draw it: the HTML outline beside the canvas, and the
// `outline.md` an AI reads (`templates/blueprint/outline.md`). The `md`
// fields are that second one's lines, in the format of `outlineMd()` in
// `docs/design/blueprint-planner/canvas/Plan.dc.html`.

pub struct Outline {
    pub summary: Summary,
    pub graphs: Vec<OutlineGraph>,
    /// Every problem in the plan, graph by graph, as `outline.md` lists them:
    /// "mismatch: a.x (T) → b.y (U)" or "dangling: a.x → b.y (why)".
    pub problems: Vec<String>,
}

pub struct OutlineGraph {
    pub title: String,
    /// The `outline.md` heading: "main (root)" or "db (opened by main/db)".
    pub md_title: String,
    pub sub: String,
    pub nodes: Vec<OutlineNode>,
    pub wires: Vec<OutlineWire>,
}

pub struct OutlineNode {
    pub name: String,
    /// The status, or "—" when the node has none.
    pub status: String,
    /// `idea` … `done`, or `none`: the badge's modifier class.
    pub status_class: String,
    /// "machine", or "blueprint → db".
    pub kind: String,
    pub outs: String,
    pub ins: String,
    pub note: String,
    /// The node's group as written, or empty for none.
    pub group: String,
    /// The node's one line in `outline.md`:
    /// "feed [machine, done] out(page: Html → respond.body) in(req: Request) — note",
    /// ending " [now]" when the node has a group.
    pub md: String,
}

pub struct OutlineWire {
    pub text: String,
    pub flag: String,
    /// `dangling`, `mismatch` or empty: the flag's modifier class.
    pub flag_class: String,
}

/// `text` made fit for one line of `outline.md`: each run of line breaks and
/// other control characters (U+2028 and U+2029 among them) becomes one
/// space. A note or a type label is free text, and `outline.md` is one line
/// per node: a break left in would end the node's line and start whatever
/// the text says next, a heading or another plan's section included. Only
/// `outline.md` folds; the stored plan, the JSON export and the HTML outline
/// keep the text as written.
fn one_line(text: &str) -> String {
    let breaks = |c: char| c.is_control() || c == '\u{2028}' || c == '\u{2029}';
    let mut out = String::with_capacity(text.len());
    let mut in_run = false;
    for c in text.chars() {
        if breaks(c) {
            if !in_run {
                out.push(' ');
            }
            in_run = true;
        } else {
            out.push(c);
            in_run = false;
        }
    }
    out
}

/// Each graph's opener, "graph/node": the first blueprint node, in document
/// order, that opens it. One pass, so `outline` asks it in constant time.
fn openers(doc: &Doc) -> HashMap<&str, String> {
    let mut by_graph = HashMap::new();
    for (pg, graph) in &doc.graphs {
        for (name, n) in &graph.nodes {
            if n.kind != "blueprint" {
                continue;
            }
            if let Some(g) = n.graph.as_ref().and_then(Value::as_str) {
                by_graph.entry(g).or_insert_with(|| format!("{pg}/{name}"));
            }
        }
    }
    by_graph
}

pub fn outline(doc: &Doc) -> Outline {
    let mut problems = Vec::new();
    let openers = openers(doc);
    let graphs = graph_order(doc)
        .into_iter()
        .map(|g| {
            let graph = &doc.graphs[g];
            let checks = check_graph(graph);
            // The wires out of each output, in wire order. Indexed once, so
            // a node's ports cost their own wires rather than every wire.
            let mut from_port: HashMap<&str, Vec<&WireCheck>> = HashMap::new();
            for w in &checks {
                from_port.entry(w.a).or_default().push(w);
            }
            let wires_from = |from: &str| from_port.get(from).map_or(&[][..], Vec::as_slice);
            let nodes = graph
                .nodes
                .iter()
                .map(|(name, n)| {
                    let outs: Vec<String> = n
                        .out
                        .iter()
                        .map(|(k, t)| {
                            let from = format!("{name}.{k}");
                            let to: Vec<&str> = wires_from(&from).iter().map(|w| w.b).collect();
                            if to.is_empty() {
                                format!("{k}: {t}")
                            } else {
                                format!("{k}: {t} → {}", to.join(", "))
                            }
                        })
                        .collect();
                    // The same outputs for `outline.md`, where each
                    // destination also says what is wrong with its wire.
                    let md_outs: Vec<String> = n
                        .out
                        .iter()
                        .map(|(k, t)| {
                            let from = format!("{name}.{k}");
                            let to: Vec<String> = wires_from(&from)
                                .iter()
                                .map(|w| {
                                    let flag = if w.dangling() {
                                        " (dangling)"
                                    } else if w.mismatch {
                                        " (mismatch)"
                                    } else {
                                        ""
                                    };
                                    format!("{}{flag}", w.b)
                                })
                                .collect();
                            let t = one_line(t);
                            if to.is_empty() {
                                format!("{k}: {t}")
                            } else {
                                format!("{k}: {t} → {}", to.join(", "))
                            }
                        })
                        .collect();
                    let ins: Vec<String> = n.ins.iter().map(|(k, t)| format!("{k}: {t}")).collect();
                    let md_ins: Vec<String> = n
                        .ins
                        .iter()
                        .map(|(k, t)| format!("{k}: {}", one_line(t)))
                        .collect();
                    let kind = if n.kind == "blueprint" {
                        let sub = n.graph.as_ref().and_then(Value::as_str).unwrap_or("?");
                        format!("blueprint → {sub}")
                    } else {
                        n.kind.clone()
                    };
                    let md = format!(
                        "{name} [{kind}, {}] out({}) in({}){}{}",
                        n.status.as_deref().unwrap_or("—"),
                        md_outs.join("; "),
                        md_ins.join(", "),
                        n.note
                            .as_deref()
                            .filter(|note| !note.is_empty())
                            .map(|note| format!(" — {}", one_line(note)))
                            .unwrap_or_default(),
                        // The group last, so a line without one reads as
                        // the design's format does (decision 2026-12-13).
                        n.group()
                            .map(|g| format!(" [{}]", one_line(g)))
                            .unwrap_or_default()
                    );
                    OutlineNode {
                        md,
                        name: name.clone(),
                        status: n.status.clone().unwrap_or_else(|| "—".into()),
                        status_class: n.status.clone().unwrap_or_else(|| "none".into()),
                        kind,
                        outs: if outs.is_empty() {
                            "—".into()
                        } else {
                            outs.join("; ")
                        },
                        ins: if ins.is_empty() {
                            "—".into()
                        } else {
                            ins.join(", ")
                        },
                        note: n.note.clone().unwrap_or_default(),
                        group: n.group().unwrap_or_default().to_string(),
                    }
                })
                .collect();
            let wires = checks
                .iter()
                .map(|w| {
                    let (flag, flag_class) = if w.dangling() {
                        (format!("dangling: {}", w.why), "dangling")
                    } else if w.mismatch {
                        (
                            format!(
                                "mismatch: {} ≠ {}",
                                shown_label(w.from_type.unwrap_or("")),
                                shown_label(w.to_type.unwrap_or(""))
                            ),
                            "mismatch",
                        )
                    } else {
                        (String::new(), "")
                    };
                    OutlineWire {
                        text: format!("{} → {}", w.a, w.b),
                        flag,
                        flag_class: flag_class.into(),
                    }
                })
                .collect();
            // `outline.md`'s problem lines: one line each, as the nodes are.
            for w in &checks {
                let (ft, tt) = (
                    one_line(&shown_label(w.from_type.unwrap_or(""))),
                    one_line(&shown_label(w.to_type.unwrap_or(""))),
                );
                if w.mismatch {
                    problems.push(format!("mismatch: {} ({ft}) → {} ({tt})", w.a, w.b));
                }
                if w.dangling() {
                    problems.push(format!(
                        "dangling: {} → {} ({})",
                        w.a,
                        w.b,
                        one_line(&w.why)
                    ));
                }
            }
            let (title, md_title, sub) = if g == doc.root {
                (
                    format!("{g} (root)"),
                    format!("{g} (root)"),
                    "the plan’s top level".to_string(),
                )
            } else {
                let opener = openers.get(g).cloned();
                (
                    g.to_string(),
                    format!("{g} (opened by {})", opener.as_deref().unwrap_or("")),
                    format!("opened by {}", opener.as_deref().unwrap_or("nothing")),
                )
            };
            OutlineGraph {
                title,
                md_title,
                sub,
                nodes,
                wires,
            }
        })
        .collect();
    Outline {
        summary: summarize(doc),
        graphs,
        problems,
    }
}

// ── The export an AI edits ──────────────────────────────────────────────────

/// A stored plan as the AI gets it: the same text with the top-level
/// `layout` taken out, so an AI edit cannot shuffle the boxes.
///
/// Only the top level is parsed, and each value there is kept as the text it
/// was ([`RawValue`]). What is written back is therefore byte for byte what
/// was stored, inside every value: a port's place among its keys is its row
/// on the node, and nothing here can reorder one. `None` if the text is not
/// a JSON object, which a stored plan always is.
pub fn export_without_layout(payload: &str) -> Option<String> {
    let mut top = crate::safe_json::top_level(payload).ok()?;
    top.shift_remove("layout");
    serde_json::to_string(&top).ok()
}

// ── Node size ───────────────────────────────────────────────────────────────
//
// `measure()` in `static/blueprint-model.js`, width and height only. The
// server needs it for one thing: giving a position to a node an AI added
// without stacking it on its neighbours. The browser still does all the
// drawing. The two must agree, or a placed node overlaps on the canvas;
// `tests/fixtures/blueprint-node-sizes.json` holds the cases both run.
//
// The arithmetic is kept in the same order as the JavaScript, term for term:
// both sides work in the same 64-bit floats, so the same order gives the same
// box.

const HEAD: f64 = 2.0;
const PAD: f64 = 0.5;
const ROW: f64 = 1.5;
const NOTE_LH: f64 = 1.0;
const NOTE_GAP: f64 = 0.375;
const FOOT: f64 = 1.75;
const BORDER: f64 = 0.0625;
const MIN_W: f64 = 9.0;
const CH: f64 = 0.45;
const CH_TITLE: f64 = 0.4875;
const CH_NOTE: f64 = 0.4125;
const CH_BADGE: f64 = 0.4125;
const EPS: f64 = 1e-9;

/// A string's length as JavaScript counts it (UTF-16 units), which is what
/// the model's widths are multiplied from.
fn js_len(s: &str) -> usize {
    s.encode_utf16().count()
}

fn ceil_u(x: f64) -> f64 {
    (x - EPS).ceil()
}

/// Whether JavaScript's `\s` matches `c`: Unicode's White_Space, as Rust's
/// `char::is_whitespace` reads it, less U+0085 and plus U+FEFF.
fn is_js_space(c: char) -> bool {
    (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}'
}

/// How many lines `wrapWords(text, max)` makes of a note. Only the count is
/// needed here: a word longer than a line is cut short there, never wrapped.
/// The words are split where `wrapWords` splits them, on `\s`.
fn wrapped_lines(text: &str, max: usize) -> usize {
    let (mut lines, mut cur) = (0, 0);
    for word in text.split(is_js_space).filter(|w| !w.is_empty()) {
        let w = js_len(word);
        if cur == 0 {
            cur = w;
        } else if cur + 1 + w <= max {
            cur += 1 + w;
        } else {
            lines += 1;
            cur = w;
        }
    }
    lines + usize::from(cur > 0)
}

/// A node's box in u, `(width, height)`, as the canvas draws it.
pub fn node_size(name: &str, n: &Node, doc: &Doc) -> (f64, f64) {
    let longest = n
        .out
        .iter()
        .chain(n.ins.iter())
        .map(|(port, ty)| js_len(port) + 1 + js_len(ty))
        .max()
        .unwrap_or(0);
    let port_w = 1.875 + longest as f64 * CH;
    let status = n.status.as_deref().unwrap_or("");
    let badge_w = if status.is_empty() {
        0.0
    } else {
        1.4375 + js_len(status) as f64 * CH_BADGE
    };
    let icon_w = if n.kind != "machine" { 1.375 } else { 0.0 };
    let title_w = 1.5
        + icon_w
        + js_len(name) as f64 * CH_TITLE
        + if badge_w > 0.0 { 0.5 + badge_w } else { 0.0 };
    let is_blueprint = n.kind == "blueprint";
    let foot_w = if is_blueprint {
        // The footer's own words, as `footText()` writes them.
        let target = n.graph.as_ref().and_then(Value::as_str).unwrap_or("");
        let foot = match doc.graphs.get(target) {
            Some(sub) => format!("graph {target} · {} nodes", sub.nodes.len()),
            None if target.is_empty() => "graph ? · missing".to_string(),
            None => format!("graph {target} · missing"),
        };
        2.75 + (js_len(&foot) + 12) as f64 * CH_NOTE
    } else {
        0.0
    };
    let w = MIN_W.max(ceil_u(port_w.max(title_w).max(foot_w)));
    let per_line = ((w - 1.5) / CH_NOTE + EPS).floor() as usize;
    let note_lines = match n.note.as_deref() {
        Some(note) if !note.is_empty() => wrapped_lines(note, per_line),
        _ => 0,
    };
    let rows = (n.out.len() + n.ins.len()).max(1);
    let raw = 2.0 * BORDER
        + HEAD
        + PAD
        + rows as f64 * ROW
        + PAD
        + if note_lines > 0 {
            note_lines as f64 * NOTE_LH + NOTE_GAP
        } else {
            0.0
        }
        + if is_blueprint { FOOT } else { 0.0 };
    (w, ceil_u(raw))
}

/// Which side of a node a port is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    In,
    Out,
}

/// How far below its node's top edge, in u, a port's dot sits, as `portAt()`
/// in `static/blueprint-model.js` puts it: the outputs are the first rows and
/// the inputs follow. `None` if the node has no such port.
///
/// The arranger uses it to line a wire's two ends up. Nothing overlaps if it
/// drifts from the canvas, so unlike [`node_size`] it has no fixture.
pub fn port_offset(n: &Node, side: Side, port: &str) -> Option<f64> {
    let row = match side {
        Side::Out => n.out.get_index_of(port)?,
        Side::In => n.out.len() + n.ins.get_index_of(port)?,
    };
    Some(BORDER + HEAD + PAD + row as f64 * ROW + ROW / 2.0)
}

// ── An AI's write: the layout stays the server's ────────────────────────────
//
// An AI never sees `layout` (the export leaves it out), so it cannot send a
// meaningful one. On its write the server therefore owns the positions:
//
// - a `layout` in the body is ignored, and the answer says so;
// - the stored layout is put back for every node that is still there;
// - the position of a node that is gone is dropped;
// - a node with no stored position (one the AI added, or renamed: layout is
//   keyed by name) gets one from the arranger (`blueprint_layout::place_new`,
//   decision 2026-12-06): a graph with no placed box is arranged whole by its
//   wires and groups; otherwise a new node whose group already has a frame
//   goes under that group's lowest box, and the rest are arranged among
//   themselves as one block beside the placed boxes. A placed box never
//   moves: re-arranging the owner's boxes is the owner's Arrange button only.
//
// Everything else in the body is stored as the text it arrived as. Only the
// top level is parsed, as in the export, so nothing inside `graphs` can be
// reordered: a port's place among its keys is its row.
//
// The browser never places a node when it loads a plan. Doing so would be a
// save of its own, and the AI's next write would be refused with a 412.

/// How far from the origin, in u, a stored position may be and still be
/// built on. The editor's drag stays far inside it; a hand-written layout
/// past it would make the arranger's arithmetic lose its precision. The
/// arranger keeps every corner it writes inside it.
pub const MAX_POSITION: f64 = 100_000.0;

/// A stored position the merge can build on: two numbers, each within
/// [`MAX_POSITION`] of the origin. `None` and the node is placed again.
fn usable_position(text: &str) -> Option<(f64, f64)> {
    let (x, y): (f64, f64) = serde_json::from_str(text).ok()?;
    let fits = |v: f64| v.is_finite() && v.abs() <= MAX_POSITION;
    (fits(x) && fits(y)).then_some((x, y))
}

/// The body of an AI's write, read and validated, `layout` already set aside.
pub struct AiBody {
    /// The top level, in the body's key order, without `layout`.
    top: IndexMap<String, Box<RawValue>>,
    /// Whether the body carried a `layout`, to be told it was ignored.
    pub had_layout: bool,
    pub doc: Doc,
}

/// Reads an AI's body. `Err` carries every problem, as [`parse`] does.
///
/// `layout` is taken out *before* validation: it is ignored whatever it
/// holds, so a malformed one is not a reason to refuse the write.
pub fn read_ai_body(text: &str) -> Result<AiBody, Vec<String>> {
    let mut top = match crate::safe_json::top_level(text) {
        Ok(top) => top,
        // Not JSON, or not an object. `parse` words both.
        Err(_) => {
            return Err(match parse(text) {
                Err(errors) => errors,
                Ok(_) => vec!["the plan must be a JSON object".into()],
            })
        }
    };
    let had_layout = top.shift_remove("layout").is_some();
    let rest = serde_json::to_string(&top).map_err(|e| vec![format!("not a plan: {e}")])?;
    Ok(AiBody {
        top,
        had_layout,
        doc: parse(&rest)?,
    })
}

/// What [`merge_layout`] made: the text to store, and what it did on the way.
pub struct Merged {
    pub text: String,
    /// The layout keys ("graph/node") that were given a position, in
    /// document order, graph by graph. The three lists below split it, and
    /// `notes` reads those; this one is the tests' view of the whole order.
    #[cfg_attr(not(test), allow(dead_code))]
    pub placed: Vec<String>,
    /// Placed by arranging a graph that had no placed box.
    pub arranged: Vec<String>,
    /// Placed under their group's lowest box, each with the group.
    pub under_group: Vec<(String, String)>,
    /// Placed as one block beside a graph's placed boxes.
    pub beside: Vec<String>,
    /// How many stored positions belonged to nodes that are gone.
    pub dropped: usize,
}

/// The usable stored positions ([`usable_position`]) of graph `g`'s nodes in a
/// plan's text, by node name, in the layout's order. A position whose node is
/// not in `doc`, or that cannot be built on, is left out.
pub fn graph_positions(text: &str, g: &str, doc: &Doc) -> IndexMap<String, (f64, f64)> {
    let Some(graph) = doc.graphs.get(g) else {
        return IndexMap::new();
    };
    stored_layout(text)
        .into_iter()
        .filter_map(|(key, pos)| {
            let (kg, name) = key.split_once('/')?;
            if kg != g || !graph.nodes.contains_key(name) {
                return None;
            }
            Some((name.to_string(), usable_position(pos.get())?))
        })
        .collect()
}

/// The stored `layout`, each position kept as the text it was stored as.
fn stored_layout(stored: &str) -> IndexMap<String, Box<RawValue>> {
    crate::safe_json::top_level(stored)
        .ok()
        .and_then(|mut top| top.shift_remove("layout"))
        .and_then(|layout| crate::safe_json::top_level(layout.get()).ok())
        .unwrap_or_default()
}

/// Joins an AI's body with the layout of the plan it replaces.
///
/// `stored` is the plan's text at the rev the write started from. The result
/// is the body with a `layout` appended as its last key: the stored positions
/// of the nodes that survive, in their stored order and as the bytes they
/// were, then a position for each node that had none, graph by graph in
/// document order, from [`crate::blueprint_layout::place_new`].
pub fn merge_layout(body: AiBody, stored: &str) -> Merged {
    let AiBody { mut top, doc, .. } = body;
    let old = stored_layout(stored);

    // Stored positions whose node is still there, untouched.
    let mut layout: IndexMap<String, Box<RawValue>> = IndexMap::new();
    let mut dropped = 0;
    for (key, pos) in old {
        let alive = key
            .split_once('/')
            .and_then(|(g, name)| {
                doc.graphs
                    .get(g)
                    .map(|graph| graph.nodes.contains_key(name))
            })
            .unwrap_or(false);
        if !alive {
            dropped += 1;
        } else if usable_position(pos.get()).is_some() {
            layout.insert(key, pos);
        }
        // A live node whose position cannot be used is placed again below,
        // rather than left where nothing can draw it.
    }

    let (mut placed, mut arranged, mut under_group, mut beside) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for (g, graph) in &doc.graphs {
        // What the arranger builds on: this graph's usable stored positions
        // (only usable ones were kept above).
        let kept: IndexMap<String, (f64, f64)> = graph
            .nodes
            .keys()
            .filter_map(|name| {
                let pos = layout.get(&format!("{g}/{name}"))?;
                Some((name.clone(), usable_position(pos.get())?))
            })
            .collect();
        let got = crate::blueprint_layout::place_new(&doc, g, &kept);
        let mut corner: HashMap<String, (i64, i64)> = HashMap::new();
        for (name, at) in got.arranged {
            arranged.push(format!("{g}/{name}"));
            corner.insert(name, at);
        }
        for (name, at, group) in got.under_group {
            under_group.push((format!("{g}/{name}"), group));
            corner.insert(name, at);
        }
        for (name, at) in got.beside {
            beside.push(format!("{g}/{name}"));
            corner.insert(name, at);
        }
        // Written in document order, as the editor would.
        for name in graph.nodes.keys() {
            let Some((x, y)) = corner.get(name) else {
                continue;
            };
            let key = format!("{g}/{name}");
            layout.insert(
                key.clone(),
                RawValue::from_string(format!("[{x},{y}]")).expect("two integers are JSON"),
            );
            placed.push(key);
        }
    }

    let layout = serde_json::value::to_raw_value(&layout).expect("a map of raw JSON");
    top.insert("layout".to_string(), layout);
    Merged {
        text: serde_json::to_string(&top).expect("a map of raw JSON"),
        placed,
        arranged,
        under_group,
        beside,
        dropped,
    }
}

/// One dangling wire or mismatch, as the answer to an AI's write lists it:
/// the shape of `validation()` in
/// `docs/design/blueprint-planner/canvas/Plan.dc.html`. It names its graph and
/// its wire, then `why` it dangles, or the two types (`from`, `to`) that
/// differ.
#[derive(Debug, Serialize)]
pub struct Problem {
    /// "dangling" or "mismatch".
    pub kind: &'static str,
    pub graph: String,
    pub wire: [String; 2],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
}

/// Every problem in the plan, the root graph's first.
pub fn problem_list(doc: &Doc) -> Vec<Problem> {
    let mut problems = Vec::new();
    for g in graph_order(doc) {
        for w in check_graph(&doc.graphs[g]) {
            let wire = [w.a.to_string(), w.b.to_string()];
            if w.dangling() {
                problems.push(Problem {
                    kind: "dangling",
                    graph: g.to_string(),
                    wire: wire.clone(),
                    why: Some(w.why.clone()),
                    from: None,
                    to: None,
                });
            }
            if w.mismatch {
                problems.push(Problem {
                    kind: "mismatch",
                    graph: g.to_string(),
                    wire,
                    why: None,
                    from: w.from_type.map(|t| shown_label(t).into_owned()),
                    to: w.to_type.map(|t| shown_label(t).into_owned()),
                });
            }
        }
    }
    problems
}

/// The document a new plan starts as: one empty root graph.
pub const EMPTY_PLAN: &str =
    r#"{"v":1,"root":"main","graphs":{"main":{"nodes":{},"wires":[]}},"layout":{}}"#;

#[cfg(test)]
mod tests {
    use super::*;

    const DEMO: &str = include_str!("../docs/design/blueprint-planner/demo-plan.json");
    const FIXTURES: &str = include_str!("../tests/fixtures/blueprint-validation.json");

    /// The same cases `tests/js/blueprint-model.test.js` runs. If the two
    /// validators disagree on one, the editor saves plans the server refuses.
    #[test]
    fn test_validator_agrees_with_the_shared_fixtures() {
        let fix: Value = serde_json::from_str(FIXTURES).unwrap();
        let cases = fix["cases"].as_array().unwrap();
        assert!(cases.len() >= 40, "only {} cases", cases.len());
        let (mut accepted, mut refused) = (0, 0);
        for c in cases {
            let name = c["name"].as_str().unwrap();
            let text = if let Some(text) = c["text"].as_str() {
                text.to_string()
            } else if c["doc"] == "demo" {
                DEMO.to_string()
            } else {
                c["doc"].to_string()
            };
            match (c["ok"].as_bool().unwrap(), parse(&text)) {
                (true, Ok(doc)) => {
                    let want: Summary = serde_json::from_value(c["summary"].clone()).unwrap();
                    assert_eq!(summarize(&doc), want, "counts: {name}");
                    accepted += 1;
                }
                (true, Err(e)) => panic!("refused {name}: {e:?}"),
                (false, Ok(_)) => panic!("accepted {name}"),
                (false, Err(e)) => {
                    assert!(!e.is_empty(), "{name}");
                    refused += 1;
                }
            }
        }
        assert!(accepted > 0 && refused > 0);
    }

    #[test]
    fn test_parse_keeps_key_order() {
        // serde_json's own map would sort these: "ai" < "api" < "page".
        let doc = parse(DEMO).unwrap();
        let router = &doc.graphs["main"].nodes["router"];
        assert_eq!(
            router.out.keys().collect::<Vec<_>>(),
            ["page", "api", "ai"],
            "ports came back in another order, so they would change rows"
        );
        assert_eq!(
            doc.graphs["main"].nodes.keys().next().map(String::as_str),
            Some("nginx")
        );
    }

    #[test]
    fn test_not_json_is_one_clear_error() {
        let e = parse("{ nope").unwrap_err();
        assert_eq!(e.len(), 1);
        assert!(e[0].starts_with("not valid JSON"), "{e:?}");
    }

    #[test]
    fn test_every_problem_is_reported_not_just_the_first() {
        let e = parse(
            r#"{"v":1,"root":"main","graphs":{"main":{"nodes":{
                "a":{"kind":"source"},"b":{"kind":"machine","status":"blocked"}},"wires":[["a","b.x"]]}}}"#,
        )
        .unwrap_err();
        assert_eq!(e.len(), 3, "{e:?}");
        assert!(e.iter().any(|m| m.contains("unknown kind")));
        assert!(e.iter().any(|m| m.contains("unknown status")));
        assert!(e.iter().any(|m| m.contains("wire 0")));
    }

    #[test]
    fn test_names_and_slugs() {
        for good in ["a", "_x", "token-gate_2", &"A".repeat(64)] {
            assert!(is_name(good), "{good}");
        }
        for bad in [
            "",
            "2fa",
            "a.b",
            "a/b",
            "a b",
            "ä",
            "constructor",
            "__proto__",
            &"A".repeat(65),
        ] {
            assert!(!is_name(bad), "{bad}");
        }
        for good in ["drawingportfolio", "request-flow", "s3", "2026-plans"] {
            assert!(is_slug(good), "{good}");
        }
        for bad in [
            "",
            "Request",
            "-x",
            "a_b",
            "a b",
            "a.b",
            "a/b",
            &"a".repeat(65),
        ] {
            assert!(!is_slug(bad), "{bad}");
        }
    }

    #[test]
    fn test_type_key_folds_case_and_whitespace() {
        assert_eq!(type_key("Vec<Post>"), type_key("vec < post >"));
        assert_eq!(type_key(" Html\t"), "html");
        assert_ne!(type_key("Request"), type_key("Header"));
        // Unicode: White_Space is dropped (U+0085 is, U+FEFF is not) and each
        // code point is lowercased alone (no final-sigma rule). The JS side
        // folds the same way; the shared fixtures pin both.
        assert_eq!(type_key("ΑΣ"), type_key("ασ"));
        assert_eq!(type_key("Html\u{85}"), "html");
        assert_ne!(type_key("Html\u{feff}"), "html");
    }

    #[test]
    fn test_outline_of_the_demo() {
        let o = outline(&parse(DEMO).unwrap());
        assert_eq!(
            o.summary.line(),
            "11 machines · 14 wires · 1 dangling · 1 mismatch"
        );
        assert_eq!(
            o.graphs
                .iter()
                .map(|g| g.title.as_str())
                .collect::<Vec<_>>(),
            ["main (root)", "db"]
        );
        assert_eq!(o.graphs[1].sub, "opened by main/db");
        let router = o.graphs[0]
            .nodes
            .iter()
            .find(|n| n.name == "router")
            .unwrap();
        assert_eq!(
            router.outs,
            "page: Request → session.req, handler.req; api: Request → session.req; ai: Request → token_gate.bearer"
        );
        assert_eq!(router.ins, "req: Request");
        let db = o.graphs[0].nodes.iter().find(|n| n.name == "db").unwrap();
        assert_eq!(db.kind, "blueprint → db");
        let flags: Vec<(&str, &str)> = o.graphs[0]
            .wires
            .iter()
            .filter(|w| !w.flag.is_empty())
            .map(|w| (w.text.as_str(), w.flag.as_str()))
            .collect();
        assert_eq!(
            flags,
            [
                (
                    "router.ai → token_gate.bearer",
                    "mismatch: Request ≠ Header"
                ),
                (
                    "exporter.outline → claude.context",
                    r#"dangling: no node "claude""#
                ),
            ]
        );
    }

    #[test]
    fn test_empty_plan_is_a_valid_plan() {
        let doc = parse(EMPTY_PLAN).unwrap();
        assert_eq!(summarize(&doc), Summary::default());
    }

    /// The node lines and problems of `outline.md`, as `outlineMd()` words
    /// them. The route's tests pin the whole rendered text.
    #[test]
    fn test_outline_carries_the_markdown_lines() {
        let o = outline(&parse(DEMO).unwrap());
        assert_eq!(
            o.summary.md_line(),
            "11 nodes · 14 wires · 1 dangling · 1 mismatch"
        );
        assert_eq!(
            o.graphs
                .iter()
                .map(|g| g.md_title.as_str())
                .collect::<Vec<_>>(),
            ["main (root)", "db (opened by main/db)"]
        );
        let router = o.graphs[0]
            .nodes
            .iter()
            .find(|n| n.name == "router")
            .unwrap();
        assert!(router.md.starts_with("router [machine, "), "{}", router.md);
        assert!(
            router.md.contains(
                "out(page: Request → session.req, handler.req; api: Request → session.req; ai: Request → token_gate.bearer (mismatch)) in(req: Request)"
            ),
            "{}",
            router.md
        );
        assert_eq!(
            o.problems,
            [
                "mismatch: router.ai (Request) → token_gate.bearer (Header)",
                r#"dangling: exporter.outline → claude.context (no node "claude")"#,
            ]
        );
        // As many problems as the headline counts.
        assert_eq!(o.problems.len(), o.summary.dangling + o.summary.mismatch);
    }

    /// A node's group ends its `outline.md` line, folded to one line like a
    /// note; a node without one keeps the design's line as it was.
    #[test]
    fn test_outline_lines_end_with_the_nodes_group() {
        let doc = parse(
            r#"{"v":1,"root":"main","graphs":{"main":{"nodes":{"a":{"kind":"machine","status":"idea","group":"now","note":"read it"},"b":{"kind":"machine","group":"two\nlines\n## heading"},"c":{"kind":"machine","group":""},"d":{"kind":"machine"}},"wires":[]}}}"#,
        )
        .unwrap();
        let o = outline(&doc);
        let md: Vec<&str> = o.graphs[0].nodes.iter().map(|n| n.md.as_str()).collect();
        assert_eq!(
            md,
            [
                "a [machine, idea] out() in() — read it [now]",
                "b [machine, —] out() in() [two lines ## heading]",
                "c [machine, —] out() in()",
                "d [machine, —] out() in()",
            ]
        );
        assert_eq!(o.graphs[0].nodes[0].group, "now");
        assert_eq!(o.graphs[0].nodes[2].group, "", "an empty group is none");
    }

    #[test]
    fn test_export_drops_only_the_top_level_layout() {
        // A node may be called `layout`; only the top-level key goes.
        let stored = r#"{"v":1, "layout":{"main/layout":[1,2]}, "root":"main",
 "graphs":{"main":{"nodes":{"layout":{"kind":"machine","in":{"b":"T","a":"T"}}},"wires":[]}}}"#;
        assert_eq!(
            export_without_layout(stored).unwrap(),
            r#"{"v":1,"root":"main","graphs":{"main":{"nodes":{"layout":{"kind":"machine","in":{"b":"T","a":"T"}}},"wires":[]}}}"#
        );
        // No layout to drop: the same document comes back.
        assert_eq!(
            export_without_layout(r#"{"v":1,"root":"main","graphs":{}}"#).unwrap(),
            r#"{"v":1,"root":"main","graphs":{}}"#
        );
        assert_eq!(
            export_without_layout(EMPTY_PLAN).unwrap(),
            r#"{"v":1,"root":"main","graphs":{"main":{"nodes":{},"wires":[]}}}"#
        );
    }

    #[test]
    fn test_export_of_something_that_is_not_an_object_is_none() {
        for bad in ["", "[]", "42", "null", "{", r#"{"v":1"#] {
            assert!(export_without_layout(bad).is_none(), "{bad:?}");
        }
    }

    // ── Node size ───────────────────────────────────────────────────────────

    const SIZES: &str = include_str!("../tests/fixtures/blueprint-node-sizes.json");

    /// The same cases `tests/js/blueprint-model.test.js` runs against
    /// `measure()`. If the two disagree, a node the server placed overlaps
    /// its neighbour on the canvas.
    #[test]
    fn test_node_size_agrees_with_the_model_on_the_shared_fixture() {
        let fix: Value = serde_json::from_str(SIZES).unwrap();
        let mut checked = 0;
        for case in fix["docs"].as_array().unwrap() {
            let doc = parse(&case["doc"].to_string()).expect("a fixture plan is valid");
            for (g, graph) in &doc.graphs {
                for (name, node) in &graph.nodes {
                    let want = &case["sizes"][format!("{g}/{name}")];
                    let (w, h) = node_size(name, node, &doc);
                    assert_eq!(
                        (Some(w), Some(h)),
                        (want[0].as_f64(), want[1].as_f64()),
                        "{}: {g}/{name}",
                        case["name"]
                    );
                    checked += 1;
                }
            }
            assert_eq!(
                case["sizes"].as_object().unwrap().len(),
                doc.graphs.values().map(|g| g.nodes.len()).sum::<usize>(),
                "{}: a size for a node that is not there",
                case["name"]
            );
        }
        assert!(checked >= 20, "only {checked} nodes checked");
    }

    /// The characters JavaScript's `\s` matches, every one of them: the same
    /// list `tests/js/blueprint-model.test.js` checks against `/\s/`.
    #[test]
    fn test_is_js_space_is_javascripts_whitespace() {
        let mut want: Vec<u32> = vec![
            0x9, 0xa, 0xb, 0xc, 0xd, 0x20, 0xa0, 0x1680, 0x2028, 0x2029, 0x202f, 0x205f, 0x3000,
            0xfeff,
        ];
        want.extend(0x2000..=0x200a);
        want.sort();
        let got: Vec<u32> = (0..=0x10ffff)
            .filter_map(char::from_u32)
            .filter(|&c| is_js_space(c))
            .map(u32::from)
            .collect();
        assert_eq!(got, want);
    }

    // ── An AI's write ───────────────────────────────────────────────────────

    /// A stored plan: three boxes with positions, one wire.
    const STORED: &str = r#"{"v":1,"root":"main","graphs":{"main":{"nodes":{"fetch":{"kind":"machine","in":{},"out":{"rows":"Vec<Row>"}},"render":{"kind":"machine","in":{"rows":"Vec<Row>"},"out":{"html":"Html"}},"cache":{"kind":"machine"}},"wires":[["fetch.rows","render.rows"]]}},"layout":{"main/fetch":[2,3],"main/render":[20.5,-4],"main/cache":[2,14]}}"#;

    fn merged(body: &str, stored: &str) -> (Merged, Value) {
        let m = merge_layout(read_ai_body(body).expect("a readable body"), stored);
        let v: Value = serde_json::from_str(&m.text).expect("the merge writes JSON");
        (m, v)
    }

    /// Every box of every graph as `(x, y, w, h)`, read back from a merged
    /// text the way the canvas reads it.
    fn boxes(text: &str) -> Vec<(String, f64, f64, f64, f64)> {
        let doc = parse(text).expect("the merged text is a valid plan");
        let v: Value = serde_json::from_str(text).unwrap();
        let mut out = Vec::new();
        for (g, graph) in &doc.graphs {
            for (name, node) in &graph.nodes {
                let key = format!("{g}/{name}");
                let at = &v["layout"][&key];
                let (w, h) = node_size(name, node, &doc);
                let (x, y) = (
                    at[0].as_f64().expect("placed"),
                    at[1].as_f64().expect("placed"),
                );
                out.push((key, x, y, w, h));
            }
        }
        out
    }

    fn overlap(a: &(String, f64, f64, f64, f64), b: &(String, f64, f64, f64, f64)) -> bool {
        a.1 < b.1 + b.3 && b.1 < a.1 + a.3 && a.2 < b.2 + b.4 && b.2 < a.2 + a.4
    }

    #[test]
    fn test_a_write_that_changes_no_node_keeps_the_stored_layout_as_it_was() {
        let body = export_without_layout(STORED).unwrap();
        let (m, v) = merged(&body, STORED);
        assert!(m.placed.is_empty() && m.dropped == 0);
        // The same text comes back: nothing inside was touched, and layout
        // is last, where the editor writes it.
        assert_eq!(m.text, STORED);
        assert_eq!(v["layout"]["main/render"], serde_json::json!([20.5, -4]));
    }

    #[test]
    fn test_a_layout_in_the_body_is_ignored_even_a_malformed_one() {
        let moved = STORED.replace(r#""main/fetch":[2,3]"#, r#""main/fetch":[900,900]"#);
        let body = read_ai_body(&moved).unwrap();
        assert!(body.had_layout);
        assert_eq!(merge_layout(body, STORED).text, STORED);

        // Ignored means ignored: a layout no plan could store is not a
        // reason to refuse the write.
        let junk = STORED.replace(
            r#""layout":{"main/fetch":[2,3],"main/render":[20.5,-4],"main/cache":[2,14]}"#,
            r#""layout":"wherever""#,
        );
        assert_ne!(junk, STORED);
        let body = read_ai_body(&junk).unwrap();
        assert!(body.had_layout);
        assert_eq!(merge_layout(body, STORED).text, STORED);

        assert!(
            !read_ai_body(&export_without_layout(STORED).unwrap())
                .unwrap()
                .had_layout
        );
    }

    #[test]
    fn test_a_body_that_is_not_a_plan_is_refused_with_every_problem() {
        let errs = read_ai_body("{ nope").err().unwrap();
        assert!(errs[0].starts_with("not valid JSON"), "{errs:?}");
        assert!(read_ai_body("[1, 2]").is_err());
        let errs = read_ai_body(
            r#"{"v":1,"root":"main","graphs":{"main":{"nodes":{"a":{"kind":"gizmo"},"1b":{"kind":"machine"}},"wires":[]}}}"#,
        )
        .err()
        .unwrap();
        assert_eq!(errs.len(), 2, "{errs:?}");
    }

    #[test]
    fn test_gone_nodes_lose_their_positions_and_new_ones_get_a_block_to_the_right() {
        // The AI drops `cache`, renames `render` to `paint` and adds two
        // machines, one of them tall.
        let body = r#"{"v":1,"root":"main","graphs":{"main":{"nodes":{"fetch":{"kind":"machine","in":{},"out":{"rows":"Vec<Row>"}},"paint":{"kind":"machine","in":{"rows":"Vec<Row>"},"out":{"html":"Html"}},"parse":{"kind":"machine","in":{"a":"A","b":"B","c":"C"},"out":{"d":"D"},"note":"a new one"},"store":{"kind":"machine"}},"wires":[["fetch.rows","paint.rows"]]}}}"#;
        let (m, v) = merged(body, STORED);

        // The survivor is where it was; the gone and the renamed are gone.
        assert_eq!(v["layout"]["main/fetch"], serde_json::json!([2, 3]));
        assert!(v["layout"].get("main/cache").is_none());
        assert!(v["layout"].get("main/render").is_none());
        assert_eq!(m.dropped, 2);
        assert_eq!(m.placed, ["main/paint", "main/parse", "main/store"]);

        let all = boxes(&m.text);
        assert_eq!(all.len(), 4, "every node has a position");
        let fetch = all.iter().find(|b| b.0 == "main/fetch").unwrap();
        let new: Vec<_> = all.iter().filter(|b| b.0 != "main/fetch").collect();
        for b in &new {
            assert!(
                b.1 >= fetch.1 + fetch.3 + crate::blueprint_layout::BESIDE_GAP,
                "{} is right of the rest",
                b.0
            );
        }
        for (i, a) in all.iter().enumerate() {
            for b in &all[i + 1..] {
                assert!(!overlap(a, b), "{} overlaps {}", a.0, b.0);
            }
        }
        // The block starts level with the topmost box that stayed, and is
        // the arranger's: none of the three is wired to another of them, so
        // they sit side by side in a row, in document order.
        assert_eq!(m.beside, m.placed);
        assert!(m.arranged.is_empty() && m.under_group.is_empty());
        assert!(new.iter().all(|b| b.2 == 3.0), "{new:?}");
        assert!(new[0].1 < new[1].1 && new[1].1 < new[2].1, "{new:?}");
    }

    #[test]
    fn test_the_block_clears_the_widest_box_not_only_the_rightmost_corner() {
        // `wide` starts left of `far` but reaches further right.
        let stored = r#"{"v":1,"root":"main","graphs":{"main":{"nodes":{"wide":{"kind":"machine","in":{"payload":"HashMap<String, Vec<Option<Row>>>"}},"far":{"kind":"machine"}},"wires":[]}},"layout":{"main/wide":[10,0],"main/far":[12,20]}}"#;
        let body = r#"{"v":1,"root":"main","graphs":{"main":{"nodes":{"wide":{"kind":"machine","in":{"payload":"HashMap<String, Vec<Option<Row>>>"}},"far":{"kind":"machine"},"added":{"kind":"machine"}},"wires":[]}}}"#;
        let (m, _) = merged(body, stored);
        let all = boxes(&m.text);
        let added = all.iter().find(|b| b.0 == "main/added").unwrap();
        for b in all.iter().filter(|b| b.0 != "main/added") {
            assert!(added.1 >= b.1 + b.3, "added is right of {}", b.0);
            assert!(!overlap(added, b));
        }
    }

    #[test]
    fn test_each_graph_is_placed_on_its_own_and_an_empty_one_is_arranged_from_the_origin() {
        let stored = r#"{"v":1,"root":"main","graphs":{"main":{"nodes":{"a":{"kind":"machine"}},"wires":[]}},"layout":{"main/a":[40,40],"gone/x":[1,1],"nonsense":[1,1]}}"#;
        let body = r#"{"v":1,"root":"main","graphs":{"main":{"nodes":{"a":{"kind":"machine"},"sub":{"kind":"blueprint","graph":"inner"}},"wires":[]},"inner":{"nodes":{"p":{"kind":"machine"},"q":{"kind":"machine"}},"wires":[]}}}"#;
        let (m, v) = merged(body, stored);
        assert_eq!(m.dropped, 2, "a key for no graph, and one that is no key");
        // `inner` had no placed box: arranged whole, from the origin, its
        // two unwired machines side by side.
        assert_eq!(v["layout"]["inner/p"], serde_json::json!([0, 0]));
        assert_eq!(v["layout"]["inner/q"][1], 0);
        assert!(v["layout"]["inner/q"][0].as_f64().unwrap() > 0.0);
        assert_eq!(m.arranged, ["inner/p", "inner/q"]);
        // `main` had one: the new node goes beside it.
        assert!(v["layout"]["main/sub"][0].as_f64().unwrap() > 49.0);
        assert_eq!(m.beside, ["main/sub"]);
        let all = boxes(&m.text);
        for (i, a) in all.iter().enumerate() {
            for b in all[i + 1..].iter().filter(|b| b.0[..4] == a.0[..4]) {
                assert!(!overlap(a, b), "{} overlaps {}", a.0, b.0);
            }
        }
    }

    /// A port's place among its keys is its row, and an AI may add keys the
    /// server does not model. None of it may move.
    #[test]
    fn test_the_merge_keeps_the_bodys_text_and_key_order_outside_layout() {
        let graphs = r#"{"main":{"wires":[],"nodes":{"zed":{"out":{"zz":"T","aa":"T","mm":"T"},"x-claude":{"b":1,"a":2},"kind":"machine","in":{"q":"U","b":"U"}}}}}"#;
        let body = format!(r#"{{"root":"main","x-top":[3, 1,  2],"graphs":{graphs},"v":1}}"#);
        let (m, _) = merged(&body, STORED);
        assert_eq!(
            m.text,
            format!(
                r#"{{"root":"main","x-top":[3, 1,  2],"graphs":{graphs},"v":1,"layout":{{"main/zed":[0,0]}}}}"#
            )
        );
    }

    #[test]
    fn test_problem_list_names_the_graph_the_wire_and_the_reason() {
        let doc = parse(DEMO).unwrap();
        let problems = problem_list(&doc);
        let s = summarize(&doc);
        assert_eq!(problems.len(), s.dangling + s.mismatch);
        let problems = serde_json::to_value(&problems).unwrap();
        let problems = problems.as_array().unwrap();
        let dangling = problems.iter().find(|p| p["kind"] == "dangling").unwrap();
        assert_eq!(dangling["graph"], "main");
        assert_eq!(dangling["wire"].as_array().unwrap().len(), 2);
        assert!(dangling["why"].as_str().unwrap().starts_with("no "));
        // A dangling wire has no types to compare, and says nothing of them.
        assert!(dangling.get("from").is_none() && dangling.get("to").is_none());
        let mismatch = problems.iter().find(|p| p["kind"] == "mismatch").unwrap();
        assert!(mismatch["from"].is_string() && mismatch["to"].is_string());
        assert!(mismatch.get("why").is_none());
        assert_ne!(mismatch["from"], mismatch["to"]);
    }

    /// The validator and the typed read take one document: a plan that uses
    /// the reserved key anywhere is refused, whatever the key's place.
    #[test]
    fn test_a_plan_using_the_reserved_key_is_refused() {
        use crate::safe_json::testkit::wrapped;
        for doc in [
            format!(
                r#"{{"v":{},"root":"main","graphs":{{"main":{{"nodes":{{}},"wires":[]}}}}}}"#,
                wrapped("1")
            ),
            format!(
                r#"{{"v":1,"root":"main","graphs":{{"main":{{"nodes":{{"a":{{"kind":"machine","out":{}}}}},"wires":[]}}}}}}"#,
                wrapped("{}")
            ),
            format!(
                r#"{{"v":1,"root":"main","graphs":{{"main":{{"nodes":{{"s":{{"kind":"blueprint","graph":{}}}}},"wires":[]}}}}}}"#,
                wrapped(r#""main""#)
            ),
            format!(
                r#"{{"v":1,"root":"main","graphs":{{"main":{}}}}}"#,
                wrapped(r#"{"nodes":{},"wires":[]}"#)
            ),
        ] {
            let errs = parse(&doc).expect_err(&doc);
            assert!(errs[0].starts_with("not valid JSON"), "{errs:?}");
        }
        assert!(parse(EMPTY_PLAN).is_ok());
    }

    #[test]
    fn test_one_line_folds_each_run_of_breaks_and_controls_to_a_space() {
        assert_eq!(one_line("plain text"), "plain text");
        assert_eq!(one_line("a\nb"), "a b");
        assert_eq!(one_line("a\r\n\r\nb"), "a b");
        assert_eq!(
            one_line("a\u{2028}b\u{2029}c\u{85}d\u{0}e\tf"),
            "a b c d e f"
        );
        assert_eq!(one_line("\nlead and trail\n"), " lead and trail ");
        // Not a control character: kept.
        assert_eq!(one_line("a\u{a0}b · c ≠ d"), "a\u{a0}b · c ≠ d");
    }

    /// A stored position past ±100 000 u is no position at all: its node is
    /// placed again, and the column is built from the positions that are
    /// left, so it neither collapses onto one point nor lands left of a box.
    #[test]
    fn test_a_position_out_of_range_is_placed_again() {
        let stored = r#"{"v":1,"root":"main","graphs":{"main":{"nodes":{"far":{"kind":"machine"},"edge":{"kind":"machine"},"near":{"kind":"machine"}},"wires":[]}},"layout":{"main/far":[1e300,-1e300],"main/edge":[100000,-100000],"main/near":[4,4]}}"#;
        let body = r#"{"v":1,"root":"main","graphs":{"main":{"nodes":{"far":{"kind":"machine"},"edge":{"kind":"machine"},"near":{"kind":"machine"},"b":{"kind":"machine"},"c":{"kind":"machine"}},"wires":[]}}}"#;
        let (m, v) = merged(body, stored);
        assert_eq!(m.dropped, 0, "every node is still in the plan");
        assert_eq!(m.placed, ["main/far", "main/b", "main/c"]);
        assert_eq!(
            v["layout"]["main/edge"],
            serde_json::json!([100000, -100000])
        );
        assert_eq!(v["layout"]["main/near"], serde_json::json!([4, 4]));
        let all = boxes(&m.text);
        for (i, a) in all.iter().enumerate() {
            for b in &all[i + 1..] {
                assert!(!overlap(a, b), "{} overlaps {}", a.0, b.0);
            }
        }
        // Just past the bound is out too.
        let stored = stored.replace("1e300,-1e300", "100000.5,0");
        let (m, _) = merged(body, &stored);
        assert_eq!(m.placed, ["main/far", "main/b", "main/c"]);
    }

    /// The work and the output of checking a plan grow with the plan, not
    /// with wires times label length: a stored plan of long, mismatched type
    /// labels on many wires is checked, counted and outlined at once, and
    /// what it is answered with stays small. Before, each wire cloned and
    /// folded both labels, and every problem carried both in full.
    #[test]
    fn test_long_labels_on_many_wires_cost_the_plan_not_wires_times_labels() {
        let (len, wires) = (50_000, 5_000);
        let doc = serde_json::json!({
            "v": 1, "root": "main",
            "graphs": { "main": {
                "nodes": {
                    "a": { "kind": "machine", "out": { "p": "T".repeat(len) } },
                    "b": { "kind": "machine", "in": { "x": "U".repeat(len) } },
                },
                "wires": vec![["a.p", "b.x"]; wires],
            } },
        })
        .to_string();
        let doc = parse(&doc).unwrap();
        let t = std::time::Instant::now();
        let s = summarize(&doc);
        let problems = problem_list(&doc);
        let o = outline(&doc);
        let took = t.elapsed();
        assert_eq!((s.wires, s.mismatch), (wires, wires));
        assert_eq!(problems.len(), wires);
        let answer = serde_json::to_string(&problems).unwrap();
        assert!(
            answer.len() < 2_000_000,
            "the answer is {} bytes",
            answer.len()
        );
        let md: usize = o.problems.iter().map(String::len).sum();
        assert!(md < 2_000_000, "outline.md's problems are {md} bytes");
        let flags: usize = o.graphs[0].wires.iter().map(|w| w.flag.len()).sum();
        assert!(
            flags < 2_000_000,
            "the HTML outline's flags are {flags} bytes"
        );
        assert!(took < std::time::Duration::from_secs(5), "took {took:?}");
        // A shortened label says so, and still starts as the label does.
        let shown = problems[0].from.as_deref().unwrap();
        assert!(
            shown.starts_with("TTTT") && shown.ends_with('…'),
            "{shown:.20}"
        );
    }

    /// A label of ordinary length is shown whole, and a long one is cut on a
    /// character boundary.
    #[test]
    fn test_shown_label_cuts_only_long_labels() {
        assert_eq!(shown_label("Vec<Row>"), "Vec<Row>");
        let exact = "a".repeat(SHOWN_LABEL_CHARS);
        assert_eq!(shown_label(&exact), exact);
        let long = "é".repeat(SHOWN_LABEL_CHARS + 5);
        let cut = shown_label(&long);
        assert_eq!(cut.chars().count(), SHOWN_LABEL_CHARS + 1);
        assert!(cut.ends_with('…'));
    }
}
