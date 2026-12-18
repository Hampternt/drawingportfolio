// Checks for the blueprint planner's model, run on plain node by
// ./scripts/verify.sh. It loads the served file, static/blueprint-model.js,
// never a copy of it. Prints one line per failure and a final count line.
const { join } = require('path');
const fs = require('fs');
const M = require(join(__dirname, '..', '..', 'static', 'blueprint-model.js'));
const DEMO = JSON.parse(fs.readFileSync(join(__dirname, '..', '..', 'docs', 'design', 'blueprint-planner', 'demo-plan.json'), 'utf8'));

let fails = 0, checks = 0;
function ok(cond, msg) { checks++; if (!cond) { fails++; console.log('  FAIL  ' + msg); } }
function eq(a, b, msg) { ok(JSON.stringify(a) === JSON.stringify(b), msg + '  got=' + JSON.stringify(a) + ' want=' + JSON.stringify(b)); }
function near(a, b, msg, tol) { ok(Math.abs(a - b) <= (tol || 1e-9), msg + '  got=' + a + ' want=' + b); }

// ── 1. Node size matches the reviewed canvas ───────────────────────────────
// The design canvas (canvas/Plan.dc.html) measured in px at 1u = 16px. The
// model works in u. This is that px formula, kept as the oracle: the two must
// agree on every node, or the app and the design have drifted apart.
function canvasMeasure(name, n, doc) {
  const U = 16, CH = 7.2, CH_TITLE = 7.8, CH_NOTE = 6.6, CH_BADGE = 6.6;
  const outs = Object.entries(n.out || {}), ins = Object.entries(n.in || {});
  const len = ([p, t]) => p.length + 1 + String(t).length;
  const longest = Math.max(0, ...outs.map(len), ...ins.map(len));
  const portPx = 2 + 14 + longest * CH + 14;
  const status = n.status || '';
  const badgePx = status ? 23 + status.length * CH_BADGE : 0;
  const iconPx = n.kind && n.kind !== 'machine' ? 22 : 0;
  const titlePx = 2 + 12 + iconPx + name.length * CH_TITLE + (badgePx ? 8 + badgePx : 0) + 10;
  let footPx = 0;
  if (n.kind === 'blueprint') {
    const sub = doc.graphs[n.graph];
    const foot = sub ? 'graph ' + n.graph + ' · ' + Object.keys(sub.nodes || {}).length + ' nodes' : 'graph ' + (n.graph || '?') + ' · missing';
    footPx = 2 + 12 + foot.length * CH_NOTE + 8 + (14 + 12 * CH_NOTE) + 8;
  }
  const w = Math.max(9 * U, Math.ceil(Math.max(portPx, titlePx, footPx) / U) * U);
  const noteLines = n.note ? M.wrapWords(n.note, Math.floor((w - 24) / CH_NOTE)) : [];
  const rows = Math.max(outs.length + ins.length, 1);
  const raw = 2 + 32 + 8 + rows * 24 + 8 + (noteLines.length ? noteLines.length * 16 + 6 : 0) + (n.kind === 'blueprint' ? 28 : 0);
  return { w: w / U, h: Math.ceil(raw / U), lines: noteLines.length };
}

{
  const all = [];
  Object.keys(DEMO.graphs).forEach((g) => Object.keys(DEMO.graphs[g].nodes).forEach((name) => all.push([name, DEMO.graphs[g].nodes[name], DEMO])));
  const stress = M.stressDoc(40, 60);
  Object.keys(stress.graphs.main.nodes).forEach((name) => all.push([name, stress.graphs.main.nodes[name], stress]));
  // Long names, long types, a missing sub-graph: the edges of the formula.
  const edge = { v: 1, root: 'main', graphs: { main: { nodes: {}, wires: [] } }, layout: {} };
  edge.graphs.main.nodes.a_very_long_machine_name = { kind: 'machine', status: 'building', in: { x: 'T' }, out: {} };
  edge.graphs.main.nodes.wide = { kind: 'machine', in: { payload: 'HashMap<String, Vec<Option<Row>>>' }, out: {} };
  edge.graphs.main.nodes.lost = { kind: 'blueprint', graph: 'nowhere', status: 'idea', in: {}, out: {}, note: 'a note long enough to wrap over more than one line of the node' };
  edge.graphs.main.nodes.bare = { kind: 'machine' };
  Object.keys(edge.graphs.main.nodes).forEach((name) => all.push([name, edge.graphs.main.nodes[name], edge]));

  all.forEach(([name, n, doc]) => {
    const m = M.measure(name, n, doc), c = canvasMeasure(name, n, doc);
    eq([m.w, m.h, m.noteLines.length], [c.w, c.h, c.lines], 'measure(' + name + ') agrees with the canvas');
    ok(Number.isInteger(m.w) && Number.isInteger(m.h), name + ' is a whole number of units');
    ok(m.w >= 9, name + ' is at least 9u wide');
  });
  ok(all.length > 50, 'the size check covered ' + all.length + ' nodes');
}

// ── 2. Ports sit on the node edges, one row each, outputs first ─────────────
{
  const n = DEMO.graphs.main.nodes.router, m = M.measure('router', n, DEMO);
  eq(M.portAt(m, 'out', 'page'), [m.w, 0.0625 + 2 + 0.5 + 0.75], 'the first output is on the right edge of row 0');
  eq(M.portAt(m, 'out', 'ai')[1], 0.0625 + 2 + 0.5 + 2 * 1.5 + 0.75, 'the third output is two rows down');
  eq(M.portAt(m, 'in', 'req'), [0, 0.0625 + 2 + 0.5 + 3 * 1.5 + 0.75], 'the input follows the outputs, on the left edge');
  eq(M.portAt(m, 'in', 'nope'), null, 'an unknown port has no position');
  eq(M.portAt(m, 'in', 'page'), null, 'an output name asked for as an input has no position');
  const geo = M.geometry(DEMO, 'main');
  eq(M.portXY(geo, 'router', 'in', 'req'), [13, 5 + 0.0625 + 2 + 0.5 + 3 * 1.5 + 0.75], 'portXY adds the layout position');
  // Every port of every demo node lies inside the node's height.
  Object.keys(geo).forEach((name) => M.portList(geo[name].m).forEach((p) => {
    const y = M.portAt(geo[name].m, p.side, p.port)[1];
    ok(y > 2 && y < geo[name].m.h, name + '.' + p.port + ' is inside its node');
  }));
}

// ── 3. Validation: dangling wires and type mismatches ───────────────────────
{
  eq(M.summarize(DEMO, 'main'), { nodes: 8, wires: 12, dangling: 1, mismatch: 1 }, 'the demo plan counts');
  eq(M.checkGraph(DEMO, 'main').filter((w) => w.mismatch).map((w) => [w.a, w.b, w.ft, w.tt]),
    [['router.ai', 'token_gate.bearer', 'Request', 'Header']], 'its one mismatch: a Request into a Header');
  const checks = M.checkGraph(DEMO, 'main');
  const d = checks.filter((w) => w.dangling);
  eq(d.map((w) => [w.a, w.b, w.why]), [['exporter.outline', 'claude.context', 'no node "claude"']], 'the one dangling wire, and why');
  ok(d[0].fromOk && !d[0].toOk, 'its source end still resolves, so a stub can be drawn');

  const doc = M.clone(DEMO);
  doc.graphs.main.nodes.render.in.rows = 'vec < post >';
  ok(!M.checkGraph(doc, 'main').some((w) => w.b === 'render.rows' && w.mismatch), 'case and spaces are folded before compare');
  doc.graphs.main.nodes.render.in.rows = 'Vec<Clean>';
  eq(M.checkGraph(doc, 'main').filter((w) => w.mismatch).map((w) => w.b), ['render.rows', 'token_gate.bearer'], 'a different type is a mismatch');
  doc.graphs.main.wires.push(['ghost.x', 'render.view'], ['handler.nope', 'render.view'], ['handler.view', 'render.nope']);
  eq(M.checkGraph(doc, 'main').slice(-3).map((w) => w.why), ['no node "ghost"', 'no out port "handler.nope"', 'no in port "render.nope"'], 'each dangling reason');
  eq(M.summarize(doc, 'main').dangling, 4, 'and they are counted, not dropped');
  eq(M.summarize(DEMO, 'nothing'), { nodes: 0, wires: 0, dangling: 0, mismatch: 0 }, 'an unknown graph counts as empty');
}

// ── 4. Colour comes from the folded type label ──────────────────────────────
{
  eq(M.hueOf('Vec<Row>'), M.hueOf('vec < row >'), 'two labels that count as one type share a hue');
  ok(M.hueOf('Request') !== M.hueOf('Viewer'), 'different types usually differ');
  for (let i = 0; i < 500; i++) {
    const h = M.hueOf('T' + i);
    if (h < 30 || h > 329) { ok(false, 'hue ' + h + ' for T' + i + ' is in the rose band'); break; }
  }
  ok(true, 'no hue lands in the rose band kept for mismatches');
  eq(M.fnv1a(''), 0x811c9dc5, 'fnv1a of the empty string is the offset basis');
  eq(M.fnv1a('a'), 0xe40c292c, 'fnv1a("a") is the published value');
}

// ── 5. Wire curves ──────────────────────────────────────────────────────────
{
  const f = M.wireCurve(0, 0, 20, 4);
  eq([f.c1x, f.c1y, f.c2x, f.c2y], [10, 0, 10, 4], 'forward: c = dx/2, tangents horizontal');
  const s = M.wireCurve(0, 0, 2, 0);
  eq([s.c1x, s.c2x], [3, -1], 'a short forward wire still bows out at least 3u');
  const b = M.wireCurve(10, 0, 0, 5);
  eq([b.c1x, b.c2x], [18, -8], 'backward: c = max(6u, |dx|/2 + 3u), so it loops out of the node');
  eq(M.pathD(f), 'M0 0C10 0 10 4 20 4', 'the path string');
  eq(M.curveMid(f), [10, 2], 'the midpoint, for a mismatch label');
}

// ── 6. Screen and world, at every zoom the spike promises ───────────────────
{
  const unit = 16;
  [0.2, 0.3, 1, 3].forEach((z) => {
    const view = { x: 123.5, y: -40, z: z };
    const s = M.toScreen(view, unit, 7.25, 3);
    const w = M.toWorld(view, unit, s[0], s[1]);
    near(w[0], 7.25, 'world → screen → world round-trips x at zoom ' + z, 1e-9);
    near(w[1], 3, 'and y', 1e-9);
  });
  // Zooming at the pointer keeps the world point under it where it was.
  const v0 = { x: 50, y: 20, z: 1 };
  const before = M.toWorld(v0, unit, 400, 300);
  [0.3, 3, 10, 0.01].forEach((z) => {
    const v1 = M.zoomAt(v0, unit, 400, 300, z);
    const after = M.toWorld(v1, unit, 400, 300);
    near(after[0], before[0], 'zoomAt(' + z + ') pins the point under the pointer (x)', 1e-9);
    near(after[1], before[1], 'zoomAt(' + z + ') pins it (y)', 1e-9);
    ok(v1.z >= M.ZOOM_MIN && v1.z <= M.ZOOM_MAX, 'zoomAt clamps ' + z + ' to the range');
  });
  // Fit centres the plan and never zooms past 100%.
  const geo = M.geometry(DEMO, 'main'), b = M.bounds(geo);
  const fv = M.fitView(b, unit, 1200, 700);
  ok(fv.z <= 1 && fv.z >= M.ZOOM_MIN, 'fit stays in range');
  const tl = M.toScreen(fv, unit, b.x1, b.y1), br = M.toScreen(fv, unit, b.x2, b.y2);
  ok(tl[0] >= 31.9 && tl[1] >= 31.9 && br[0] <= 1200 - 31.9 && br[1] <= 700 - 31.9, 'fit keeps a 2u margin all round');
  near((tl[0] + br[0]) / 2, 600, 'fit centres horizontally', 1e-6);
  eq(M.fitView(b, unit, 100000, 100000).z, 1, 'a small plan in a big viewport fits at 100%');
  eq(M.fitView(null, unit, 800, 600), { x: 32, y: 32, z: 1 }, 'an empty plan fits at 100%');
  // Fit covers the dangling stub and its tag, not just the nodes.
  const withStubs = M.bounds(geo, M.checkGraph(DEMO, 'main'));
  const port = M.portXY(geo, 'exporter', 'out', 'outline');
  const tag = M.danglingTag(M.checkGraph(DEMO, 'main').find((w) => w.dangling));
  eq(tag.text, '→ claude.context  ?', 'the dangling tag names the missing end');
  near(withStubs.x2, port[0] + M.STUB + 0.375 + tag.w, 'bounds reach the end of the dangling tag', 1e-9);
  ok(withStubs.x2 > b.x2, 'which is past the last node');
  eq([withStubs.x1, withStubs.y1], [b.x1, b.y1], 'and change nothing on the other sides');
}

// ── 7. Drops land on ports at zoom 0.3 and 3 ────────────────────────────────
// The S0 promise. The hit radius is fixed on screen, so the test drops the
// pointer a fixed number of *screen* pixels away from the dot and checks it
// still lands, then checks it misses just outside the radius.
{
  const unit = 16, geo = M.geometry(DEMO, 'main');
  const target = M.portXY(geo, 'render', 'in', 'view');
  [0.3, 1, 3].forEach((z) => {
    const r = M.HIT_SCREEN * unit; // screen px
    const inside = (r * 0.9) / (unit * z), outside = (r * 1.1) / (unit * z);
    const hit = M.nearestPort(geo, target[0] - inside, target[1], z, 'in', 'handler');
    eq(hit && [hit.node, hit.port], ['render', 'view'], 'a drop 0.9 radius off render.view lands at zoom ' + z);
    const miss = M.nearestPort(geo, target[0] - outside, target[1], z, 'in', 'handler');
    ok(!miss || miss.node !== 'render' || miss.port !== 'view', 'a drop 1.1 radius off misses at zoom ' + z);
  });
  // At 0.3 the rows are 7.2px apart on screen, so neighbours overlap: the
  // nearest port has to win.
  const rows = M.portXY(geo, 'render', 'in', 'rows');
  const between = M.nearestPort(geo, rows[0], rows[1] + 0.2, 0.3, 'in', 'db');
  eq(between && between.port, 'rows', 'with overlapping targets the nearest port wins');
  eq(M.nearestPort(geo, rows[0], rows[1], 1, 'out', null), null, 'an input is never offered when an output is wanted');
  eq(M.nearestPort(geo, rows[0], rows[1], 1, 'in', 'render'), null, 'the start node is skipped');
}

// ── 8. Box select and keyboard navigation ───────────────────────────────────
{
  const geo = M.geometry(DEMO, 'main');
  eq(M.nodesInRect(geo, 0, 0, 30, 30).sort(), ['nginx', 'router', 'session', 'token_gate'], 'a box over the left of the plan');
  eq(M.nodesInRect(geo, 30, 30, 0, 0).sort(), ['nginx', 'router', 'session', 'token_gate'], 'dragged up and left, the same box');
  eq(M.nodesInRect(geo, 200, 200, 210, 210), [], 'an empty box selects nothing');
  eq(M.readingOrder(geo), ['nginx', 'router', 'session', 'token_gate', 'handler', 'db', 'render', 'exporter'], 'Tab order: by x, then y, then name');
  eq(M.nearestInDirection(geo, 'router', 'right'), 'session', 'Ctrl + → from router');
  eq(M.nearestInDirection(geo, 'session', 'down'), 'token_gate', 'Ctrl + ↓ from session');
  eq(M.nearestInDirection(geo, 'nginx', 'left'), null, 'nothing left of the leftmost machine');
  eq(M.portList(geo.router.m).map((p) => p.side + ':' + p.port), ['out:page', 'out:api', 'out:ai', 'in:req'], '] walks outputs first');
}

// ── 9. Edits ────────────────────────────────────────────────────────────────
{
  const doc = M.clone(DEMO);
  eq(M.connect(doc, 'main', { node: 'render', side: 'in', port: 'rows' }, { node: 'db', side: 'out', port: 'rows' }), null, 'an existing wire is not doubled, from either end');
  eq(M.connect(doc, 'main', { node: 'render', side: 'in', port: 'view' }, { node: 'nginx', side: 'out', port: 'static' }), ['nginx.static', 'render.view'], 'dragging from an input stores [out, in]');
  eq(M.connect(doc, 'main', { node: 'db', side: 'out', port: 'rows' }, { node: 'db', side: 'in', port: 'query' }), null, 'a machine is not wired to itself');
  eq(M.connect(doc, 'main', { node: 'db', side: 'out', port: 'rows' }, { node: 'nginx', side: 'out', port: 'req' }), null, 'two outputs are not a wire');
  eq(M.summarize(doc, 'main').mismatch, 2, 'fan-in and a mismatch are both allowed, and the mismatch counts');

  eq(M.connect(doc, 'main', { node: 'gone', side: 'out', port: 'x' }, { node: 'render', side: 'in', port: 'view' }), null, 'a machine deleted mid-drag is never wired');
  M.moveNodes(doc, 'main', ['gone'], 1, 1);
  ok(!('main/gone' in doc.layout), 'moving a missing machine leaves no stray position');
  M.moveNodes(doc, 'main', ['nginx', 'router'], 2, -1);
  eq([doc.layout['main/nginx'], doc.layout['main/router']], [[3, 5], [15, 4]], 'moveNodes shifts each by whole units');
  eq(DEMO.layout['main/nginx'], [1, 6], 'clone() kept the original untouched');

  const name = M.addNode(doc, 'main', 'nginx', [4.4, 7.6], { kind: 'machine', status: 'idea', in: {}, out: {} });
  eq([name, doc.layout['main/nginx_2']], ['nginx_2', [4, 8]], 'addNode picks a free name and snaps to the grid');

  M.removeNodes(doc, 'main', ['render']);
  ok(!doc.graphs.main.nodes.render && !doc.layout['main/render'], 'removeNodes drops the node and its position');
  ok(!doc.graphs.main.wires.some((w) => w[0].startsWith('render.') || w[1].startsWith('render.')), 'and every wire on it');
  ok(doc.graphs.main.wires.some((w) => w[1] === 'claude.context'), 'but leaves an unrelated dangling wire alone');
  const before = doc.graphs.main.wires.length;
  M.removeWire(doc, 'main', 0);
  eq(doc.graphs.main.wires.length, before - 1, 'removeWire drops one wire');
}

// ── 10. The demo plan's layout ──────────────────────────────────────────────
// Node widths grew when the review made them count the badge and footer, and
// db ended up on top of exporter. Nothing else would notice that again.
{
  const geo = M.geometry(DEMO, 'main'), keys = Object.keys(geo), hits = [];
  for (let i = 0; i < keys.length; i++) for (let j = i + 1; j < keys.length; j++) {
    const a = geo[keys[i]], b = geo[keys[j]], gap = 0.375; // the blueprint stack's offset
    if (a.x < b.x + b.m.w + gap && b.x < a.x + a.m.w + gap && a.y < b.y + b.m.h + gap && b.y < a.y + a.m.h + gap) hits.push(keys[i] + '/' + keys[j]);
  }
  eq(hits, [], 'no two demo machines overlap');
}

// ── 11. The load test plan ──────────────────────────────────────────────────
{
  const doc = M.stressDoc(200, 400);
  const s = M.summarize(doc, 'main');
  eq([s.nodes, s.wires, s.dangling, s.mismatch], [200, 400, 0, 0], '200 machines, 400 wires, none dangling or mismatched');
  eq(JSON.stringify(M.stressDoc(200, 400)), JSON.stringify(doc), 'the same plan on every load');
  const geo = M.geometry(doc, 'main');
  const keys = Object.keys(geo);
  let overlap = 0;
  for (let i = 0; i < keys.length; i++) for (let j = i + 1; j < keys.length; j++) {
    const a = geo[keys[i]], b = geo[keys[j]];
    if (a.x < b.x + b.m.w && b.x < a.x + a.m.w && a.y < b.y + b.m.h && b.y < a.y + a.m.h) overlap++;
  }
  eq(overlap, 0, 'no two machines overlap');
}

// ── 12. Validation, against the fixtures the server is pinned to as well ────
// src/blueprint_doc.rs reads the same file. If one validator refuses what the
// other accepts, the editor saves plans the server throws away (or the other
// way round), so both run every case.
{
  const FIX = JSON.parse(fs.readFileSync(join(__dirname, '..', 'fixtures', 'blueprint-validation.json'), 'utf8'));
  ok(FIX.cases.length >= 40, 'the fixture has ' + FIX.cases.length + ' cases');
  ok(FIX.cases.some((c) => c.ok) && FIX.cases.some((c) => !c.ok), 'and both accepted and refused ones');
  FIX.cases.forEach((c) => {
    const doc = c.text !== undefined ? JSON.parse(c.text) : c.doc === 'demo' ? DEMO : c.doc;
    const errs = M.validate(doc);
    if (c.ok) {
      eq(errs, [], 'accepts: ' + c.name);
      eq(M.summarizeDoc(doc), c.summary, 'counts: ' + c.name);
    } else {
      ok(errs.length > 0, 'refuses: ' + c.name);
    }
  });
  // A JSON text, not a literal: JSON.parse makes "__proto__" an own key,
  // which is how a pasted or saved document would arrive.
  const proto = JSON.parse('{"v":1,"root":"main","graphs":{"main":{"nodes":{"__proto__":{"kind":"machine"}},"wires":[]}}}');
  ok(M.validate(proto).length > 0, 'refuses __proto__ arriving as JSON text');
}

// ── 13. The reserved names are the engine's own ─────────────────────────────
{
  const own = Object.getOwnPropertyNames(Object.prototype).filter((k) => M.NAME_RE.test(k)).sort();
  eq(M.RESERVED.slice().sort(), own, 'RESERVED is every Object.prototype name that fits the pattern');
  ok(!M.isName('toString') && !M.isName('__proto__') && M.isName('to_string'), 'and isName refuses them');
  ok(!M.isName('2fa') && !M.isName('a.b') && !M.isName('a/b') && !M.isName('') && !M.isName('a b'), 'digits first, dots, slashes, empty and spaces are refused');
  ok(M.isName('a') && M.isName('_x') && M.isName('token-gate_2') && M.isName('A'.repeat(64)) && !M.isName('A'.repeat(65)), 'the rest of the pattern');
  eq(M.uniqueName({}, 'constructor'), 'constructor', 'uniqueName asks the object itself, not its prototype');
}

// ── 14. Whole-plan counts ───────────────────────────────────────────────────
{
  eq(M.graphOrder(DEMO), ['main', 'db'], 'the root first, then the others');
  eq(M.summarizeDoc(DEMO), { nodes: 11, wires: 14, dangling: 1, mismatch: 1 }, 'the demo, every graph added up');
}

// ── 15. Renames rewrite the wires that name them ────────────────────────────
{
  const doc = M.clone(DEMO);
  const before = M.summarizeDoc(doc);
  eq(M.renameNode(doc, 'main', 'session', 'auth'), '', 'renameNode succeeds');
  ok(!doc.graphs.main.nodes.session && doc.graphs.main.nodes.auth, 'the node has its new name');
  eq(Object.keys(doc.graphs.main.nodes), ['nginx', 'router', 'auth', 'token_gate', 'handler', 'db', 'render', 'exporter'], 'in the same place among the nodes');
  eq(doc.graphs.main.wires.filter((w) => w.join(' ').includes('auth.')), [['router.page', 'auth.req'], ['router.api', 'auth.req'], ['auth.viewer', 'handler.viewer']], 'every wire that named it follows');
  ok(!doc.graphs.main.wires.some((w) => w.join(' ').includes('session.')), 'and none names the old one');
  eq([doc.layout['main/auth'], 'main/session' in doc.layout], [[25, 12], false], 'its position moves to the new key');
  eq(M.summarizeDoc(doc), before, 'nothing dangles that did not before');

  eq(M.renameNode(doc, 'main', 'auth', 'router'), 'There is already a node called router.', 'a taken name is refused');
  ok(/starts with a letter/.test(M.renameNode(doc, 'main', 'auth', 'a.b')), 'a name with a dot is refused');
  ok(/reserved/.test(M.renameNode(doc, 'main', 'auth', 'constructor')), 'a reserved name is refused');
  eq(M.renameNode(doc, 'main', 'nobody', 'x'), 'There is no node called nobody.', 'renaming a missing node says so');
  eq(M.renameNode(doc, 'main', 'auth', 'auth'), '', 'renaming to itself is a no-op');
  eq(M.validate(doc), [], 'the result still validates');

  // The prefix trap: renaming "db" must not touch a node called "db_x".
  const p = M.clone(DEMO);
  M.addNode(p, 'main', 'db_x', [90, 0], { kind: 'machine', in: {}, out: { rows: 'Vec<Post>' } });
  p.graphs.main.wires.push(['db_x.rows', 'render.rows']);
  M.renameNode(p, 'main', 'db', 'store');
  ok(p.graphs.main.wires.some((w) => w[0] === 'db_x.rows'), 'a node whose name starts with the old one is left alone');
  ok(p.graphs.main.wires.some((w) => w[0] === 'store.rows'), 'while the renamed one follows');
}

{
  // A node with an input and an output of the same name: only one side moves.
  const doc = M.clone(DEMO);
  doc.graphs.main.nodes.router.out.req = 'Request';
  doc.graphs.main.wires.push(['router.req', 'handler.req']);
  eq(M.renamePort(doc, 'main', 'router', 'in', 'req', 'incoming'), '', 'renamePort succeeds');
  eq(doc.graphs.main.wires.filter((w) => w.join(' ').match(/router\.(req|incoming)/)).map((w) => w.join('>')),
    ['nginx.req>router.incoming', 'router.req>handler.req'], 'the input side follows and the output of the same name stays');
  eq(Object.keys(doc.graphs.main.nodes.router.in), ['incoming'], 'the input has its new name');
  eq(Object.keys(doc.graphs.main.nodes.router.out), ['page', 'api', 'ai', 'req'], 'the outputs keep their names and order');

  eq(M.renamePort(doc, 'main', 'router', 'out', 'page', 'pages'), '', 'renaming an output');
  eq(Object.keys(doc.graphs.main.nodes.router.out), ['pages', 'api', 'ai', 'req'], 'keeps its row');
  eq(doc.graphs.main.wires.filter((w) => w[0] === 'router.pages').map((w) => w[1]), ['session.req', 'handler.req'], 'and both of its wires');
  eq(M.renamePort(doc, 'main', 'router', 'out', 'pages', 'api'), 'There is already an output called api.', 'a taken port name is refused');
  ok(/starts with a letter/.test(M.renamePort(doc, 'main', 'router', 'out', 'api', '9lives')), 'a port name starting with a digit is refused');
  eq(M.renamePort(doc, 'main', 'router', 'in', 'nope', 'x'), 'There is no in port called nope.', 'renaming a missing port says so');
  eq(M.validate(doc), [], 'the result still validates');
}

// ── 16. Ports, status and note ──────────────────────────────────────────────
{
  const doc = M.clone(DEMO);
  eq(M.addPort(doc, 'main', 'render', 'out', 'html', 'Fragment'), 'html_2', 'addPort picks a free name on that side');
  eq(Object.keys(doc.graphs.main.nodes.render.out), ['html', 'html_2'], 'and adds it at the end');
  eq(M.addPort(doc, 'main', 'nginx', 'in', 'in'), 'in', 'a default type');
  eq(doc.graphs.main.nodes.nginx.in.in, 'Item', 'is Item');
  const bare = { v: 1, root: 'main', graphs: { main: { nodes: { b: { kind: 'machine' } }, wires: [] } }, layout: {} };
  eq(M.addPort(bare, 'main', 'b', 'out', 'out', 'T'), 'out', 'a node with no ports gets its first');
  eq(M.addPort(bare, 'main', 'gone', 'out', 'out', 'T'), '', 'a missing node gets nothing, and nothing throws');

  eq(M.setPortType(doc, 'main', 'render', 'in', 'rows', 'Vec<Clean>'), '', 'setPortType');
  eq(M.summarizeDoc(doc).mismatch, 2, 'and a changed type shows up as a mismatch');

  const wiresBefore = doc.graphs.main.wires.length;
  eq(M.removePort(doc, 'main', 'session', 'in', 'req'), '', 'removePort');
  eq(doc.graphs.main.wires.length, wiresBefore - 2, 'takes both wires into session.req with it');
  eq(M.summarizeDoc(doc).dangling, 1, 'so nothing new dangles');
  eq(M.removePort(doc, 'main', 'session', 'in', 'req'), 'There is no in port called req.', 'removing it twice says so');

  eq(M.setStatus(doc, 'main', 'exporter', 'building'), '', 'setStatus');
  eq(doc.graphs.main.nodes.exporter.status, 'building', 'stores it');
  ok(/one of idea, planned, building, done/.test(M.setStatus(doc, 'main', 'exporter', 'blocked')), 'an unknown status is refused');
  eq(doc.graphs.main.nodes.exporter.status, 'building', 'and changes nothing');

  eq(M.setNote(doc, 'main', 'exporter', '  trimmed  '), '', 'setNote');
  eq(doc.graphs.main.nodes.exporter.note, 'trimmed', 'trims');
  M.setNote(doc, 'main', 'exporter', '   ');
  ok(!('note' in doc.graphs.main.nodes.exporter), 'an empty note is removed, not stored as ""');
  eq(M.validate(doc), [], 'the result still validates');
}

// ── 17. A wire dragged into empty space makes the machine at its other end ──
{
  const doc = M.clone(DEMO);
  const r = M.addWiredNode(doc, 'main', { node: 'render', side: 'out', port: 'html' }, [90, 10], 'browser');
  eq(r, { name: 'browser' }, 'addWiredNode from an output');
  const n = doc.graphs.main.nodes.browser;
  eq([n.kind, n.status, n.in, n.out], ['machine', 'idea', { html: 'Html' }, {}], 'one input, named and typed like the output');
  ok(doc.graphs.main.wires.some((w) => w[0] === 'render.html' && w[1] === 'browser.html'), 'already wired');
  const dot = M.portXY(M.geometry(doc, 'main'), 'browser', 'in', 'html');
  ok(Math.abs(dot[0] - 90) <= 0.5 && Math.abs(dot[1] - 10) <= 0.5, 'its dot lands at the drop point, to the grid');
  eq(M.summarizeDoc(doc).mismatch, 1, 'and adds no mismatch');

  const up = M.addWiredNode(doc, 'main', { node: 'nginx', side: 'in', port: 'https' }, [-10, 8], 'client');
  eq(up, { name: 'client' }, 'addWiredNode from an input');
  eq(doc.graphs.main.nodes.client.out, { https: 'Request' }, 'makes the upstream machine, with an output');
  ok(doc.graphs.main.wires.some((w) => w[0] === 'client.https' && w[1] === 'nginx.https'), 'wired out to in');

  eq(M.addWiredNode(doc, 'main', { node: 'render', side: 'out', port: 'html' }, [0, 0], 'router'), { error: 'There is already a node called router.' }, 'a taken name is refused');
  ok(/starts with a letter/.test(M.addWiredNode(doc, 'main', { node: 'render', side: 'out', port: 'html' }, [0, 0], '1x').error), 'a bad name is refused');
  ok(/no out port/.test(M.addWiredNode(doc, 'main', { node: 'render', side: 'out', port: 'nope' }, [0, 0], 'x').error), 'a missing port is refused');
  eq(M.validate(doc), [], 'the result still validates');

  // The generic names swap rather than read "in: out".
  const g2 = { v: 1, root: 'main', graphs: { main: { nodes: { a: { kind: 'machine', in: { in: 'T' }, out: { out: 'T' } } }, wires: [] } }, layout: { 'main/a': [0, 0] } };
  M.addWiredNode(g2, 'main', { node: 'a', side: 'out', port: 'out' }, [30, 0], 'b');
  eq(g2.graphs.main.nodes.b.in, { in: 'T' }, 'from an output called out comes an input called in');
  M.addWiredNode(g2, 'main', { node: 'a', side: 'in', port: 'in' }, [-30, 0], 'c');
  eq(g2.graphs.main.nodes.c.out, { out: 'T' }, 'and from an input called in, an output called out');
  eq(g2.graphs.main.wires, [['a.out', 'b.in'], ['c.out', 'a.in']], 'both wired');
}

// ── The poll that notices a change made elsewhere ───────────────────────────
// The two rules blueprint-app.js's poll() runs on. They are what keeps the
// owner from being shown "changed elsewhere" for their own save.
{
  const idle = { visible: true, attached: true, gone: false, paused: false, inFlight: false, polling: false, dirty: false, rev: 14 };
  const but = (o) => Object.assign({}, idle, o);

  ok(M.mayPoll(idle), 'a visible, idle tab asks');
  ok(M.mayPoll(but({ dirty: true })), 'unsent edits do not stop it asking');
  ok(!M.mayPoll(but({ inFlight: true })), 'it never asks while its own save is in flight');
  ok(!M.mayPoll(but({ visible: false })), 'nor while hidden');
  ok(!M.mayPoll(but({ polling: true })), 'nor while a question is already out');
  ok(!M.mayPoll(but({ paused: true })), 'nor once the banner is up');
  ok(!M.mayPoll(but({ gone: true })), 'nor after teardown');
  ok(!M.mayPoll(but({ attached: false })), 'nor once its canvas has left the page (Back from htmx history)');
  ok(!M.mayPoll(but({ attached: undefined })), 'and a state that does not say counts as left');

  eq(M.pollVerdict(idle, 14, 15), 'clean', 'a newer rev with nothing unsaved loses nothing');
  eq(M.pollVerdict(but({ dirty: true }), 14, 15), 'lost', 'a newer rev over unsent edits loses them');
  eq(M.pollVerdict(idle, 14, 14), '', 'the same rev is no news');
  eq(M.pollVerdict(idle, 14, 13), '', 'an older rev is no news');
  // The races with the tab's own save: asked at 14, then a save went out.
  eq(M.pollVerdict(but({ inFlight: true }), 14, 15), '', 'an answer that arrives mid-save is thrown away');
  eq(M.pollVerdict(but({ rev: 15 }), 14, 15), '', 'so is one overtaken by a save that already landed');
  eq(M.pollVerdict(but({ rev: 15 }), 14, 16), '', 'even if it names a rev newer still: the next poll will say');
  eq(M.pollVerdict(but({ paused: true }), 14, 15), '', 'nothing after the banner is up');
  eq(M.pollVerdict(but({ gone: true }), 14, 15), '', 'nothing after teardown');
  eq(M.pollVerdict(but({ attached: false }), 14, 15), '', 'nothing once its canvas has left the page');
  eq(M.pollVerdict(idle, 14, undefined), '', 'an answer with no rev is no news');
  eq(M.pollVerdict(idle, 14, '15'), '', 'nor one whose rev is not a number');
}

// ── Node sizes, against the fixture the server is pinned to as well ─────────
// On an AI's write the server places the nodes the AI added, using its own
// copy of this arithmetic (node_size in src/blueprint_doc.rs). Both run the
// same cases, so a placed node cannot overlap its neighbour on the canvas.
{
  const SIZES = JSON.parse(fs.readFileSync(join(__dirname, '..', 'fixtures', 'blueprint-node-sizes.json'), 'utf8'));
  let n = 0;
  SIZES.docs.forEach((c) => {
    eq(M.validate(c.doc), [], c.name + ' is a valid plan');
    const seen = [];
    Object.keys(c.doc.graphs).forEach((g) => Object.keys(c.doc.graphs[g].nodes).forEach((name) => {
      const m = M.measure(name, c.doc.graphs[g].nodes[name], c.doc);
      eq([m.w, m.h], c.sizes[g + '/' + name], c.name + ': ' + g + '/' + name + ' is the size the server expects');
      seen.push(g + '/' + name);
      n++;
    }));
    eq(Object.keys(c.sizes).sort(), seen.sort(), c.name + ': a size for every node and no other');
  });
  ok(n >= 20, 'the shared size fixture covered ' + n + ' nodes');

  // wrapWords splits on \s. The server's node_size splits on the same set,
  // listed in src/blueprint_doc.rs's test_is_js_space_is_javascripts_whitespace.
  const want = [0x9, 0xa, 0xb, 0xc, 0xd, 0x20, 0xa0, 0x1680, 0x2028, 0x2029, 0x202f, 0x205f, 0x3000, 0xfeff];
  for (let c = 0x2000; c <= 0x200a; c++) want.push(c);
  want.sort((a, b) => a - b);
  const got = [];
  for (let c = 0; c <= 0x10ffff; c++) if (/\s/u.test(String.fromCodePoint(c))) got.push(c);
  eq(got, want, '\\s is the set node_size splits a note on');
}

// ── Long labels on many wires cost the plan, not wires × label length ──────
// The case the server's test_long_labels_on_many_wires_… pins too: each label
// is folded once per check, and the tag a wire shows is cut as the server's
// problem lines are.
{
  const L = 50000, W = 5000;
  const doc = { v: 1, root: 'main', graphs: { main: { nodes: {
    a: { kind: 'machine', out: { p: 'T'.repeat(L) } },
    b: { kind: 'machine', in: { x: 'U'.repeat(L) } },
  }, wires: Array.from({ length: W }, () => ['a.p', 'b.x']) } } };
  let t = Date.now();
  const checked = M.checkGraph(doc, 'main');
  for (const w of checked) M.portColor(w.ft);
  const took = Date.now() - t;
  eq(checked.filter((w) => w.mismatch).length, W, 'every wire of the long-label plan is a mismatch');
  ok(took < 1000, 'checking and colouring it took ' + took + ' ms');
  const same = JSON.parse(JSON.stringify(doc));
  same.graphs.main.nodes.b.in.x = 'T'.repeat(L);
  t = Date.now();
  eq(M.checkGraph(same, 'main').filter((w) => w.mismatch).length, 0, 'and none when the labels agree');
  ok(Date.now() - t < 1000, 'which is as quick');
  const cut = M.shownLabel('T'.repeat(L));
  eq(Array.from(cut).length, M.SHOWN_LABEL_CHARS + 1, 'a long label is cut to the server\'s length and an ellipsis');
  ok(cut.endsWith('…'), 'and says so');
  eq(M.shownLabel('Vec<Row>'), 'Vec<Row>', 'an ordinary label is whole');
  eq(M.shownLabel('😀'.repeat(M.SHOWN_LABEL_CHARS)), '😀'.repeat(M.SHOWN_LABEL_CHARS), 'counted in code points, as Rust counts chars');
  eq(Array.from(M.shownLabel('😀'.repeat(M.SHOWN_LABEL_CHARS + 1))).length, M.SHOWN_LABEL_CHARS + 1, 'and cut in them');
  eq(M.portColor('Vec<Row>'), M.portColor(' vec<row> '), 'colours still fold case and spaces');
}

// ── Arrange: when an answer may land, and how ─────────────────────────────
{
  const idle = { editable: true, paused: false, reverting: false, gone: false };
  const but = (o) => Object.assign({}, idle, o);
  const text = JSON.stringify(DEMO);
  ok(M.arrangeVerdict(idle, text, text), 'an answer for the document as it still is applies');
  ok(!M.arrangeVerdict(idle, text, text + ' '), 'one for a document edited meanwhile is dropped');
  ok(!M.arrangeVerdict(but({ paused: true }), text, text), 'nothing lands once the banner is up');
  ok(!M.arrangeVerdict(but({ editable: false }), text, text), 'nor on a tab that does not edit');
  ok(!M.arrangeVerdict(but({ reverting: true }), text, text), 'nor while a revert is out');
  ok(!M.arrangeVerdict(but({ gone: true }), text, text), 'nor after teardown');
  ok(!M.arrangeVerdict(idle, undefined, undefined), 'and an answer to no question is dropped');

  const doc = JSON.parse(text);
  const names = Object.keys(doc.graphs.main.nodes);
  const layout = {};
  names.forEach((n, i) => { layout['main/' + n] = [i * 20, 0]; });
  layout['main/ghost'] = [1, 1];
  layout['db/' + Object.keys(doc.graphs.db.nodes)[0]] = [2, 2];
  layout['main/constructor'] = [3, 3];
  layout['main/' + names[0]] = [0, 0];
  const before = JSON.stringify(doc.layout);
  const changed = M.applyArrange(doc, 'main', layout);
  ok(changed > 0 && changed <= names.length, 'it counts the positions it changed: ' + changed);
  names.forEach((n, i) => eq(doc.layout['main/' + n], i === 0 ? [0, 0] : [i * 20, 0], 'main/' + n + ' takes its new place'));
  ok(!('main/ghost' in doc.layout), 'a node the graph does not have gets no position');
  ok(!('main/constructor' in doc.layout) || JSON.parse(before)['main/constructor'], 'nor does a name every object answers to');
  eq(Object.keys(doc.layout).filter((k) => k.startsWith('db/')).map((k) => doc.layout[k]),
    Object.keys(JSON.parse(before)).filter((k) => k.startsWith('db/')).map((k) => JSON.parse(before)[k]),
    'another graph\'s positions are untouched');
  eq(M.applyArrange(doc, 'main', layout), 0, 'the same answer again changes nothing');
  eq(M.applyArrange(doc, 'main', { ['main/' + names[1]]: [1, 'x'] }), 0, 'a position that is not two numbers is not taken');
  eq(M.applyArrange(doc, 'nope', layout), 0, 'an unknown graph takes nothing');
}

// ── Groups, frames, and where a glide starts ────────────────────────────────
{
  const FR = JSON.parse(fs.readFileSync(join(__dirname, '..', 'fixtures', 'blueprint-frames.json'), 'utf8'));
  eq([M.FRAME.pad, M.FRAME.label], [FR.pad, FR.label], 'frame padding and label height are the ones the server arranges by');

  const doc = { v: 1, root: 'main', graphs: { main: { nodes: {
    a: { kind: 'machine', group: 'now' },
    b: { kind: 'machine', group: 'new' },
    c: { kind: 'machine', group: 'now' },
    d: { kind: 'machine' },
    e: { kind: 'machine', group: '' },
  }, wires: [] } }, layout: { 'main/a': [0, 0], 'main/b': [30, 0], 'main/c': [4, 10], 'main/d': [60, 0] } };
  const geo = M.geometry(doc, 'main');
  const fr = M.frames(geo);
  eq(fr.map((f) => f.group), ['now', 'new'], 'one frame per group, first-seen order; no group and "" draw none');
  const now = fr[0], m = M.measure('c', doc.graphs.main.nodes.c, doc);
  eq([now.x, now.y], [-FR.pad, -FR.pad - FR.label], 'a frame starts its padding and label above-left of its first box');
  eq([now.x + now.w, now.y + now.h], [4 + m.w + FR.pad, 10 + m.h + FR.pad], 'and reaches past its furthest box by the padding');
  const b = M.bounds(geo);
  eq([b.x1, b.y1], [-FR.pad, -FR.pad - FR.label], 'Fit shows the frames too');
  eq(M.groupOf({ group: 'x' }), 'x', 'groupOf reads a group');
  eq([M.groupOf({}), M.groupOf({ group: '' }), M.groupOf(null)], [null, null, null], 'and none for absent, empty or no node');

  const d2 = M.clone(doc);
  eq(M.setGroup(d2, 'main', 'd', '  walk '), '', 'setGroup sets a group');
  eq(d2.graphs.main.nodes.d.group, 'walk', 'trimmed');
  M.setGroup(d2, 'main', 'd', '   ');
  ok(!('group' in d2.graphs.main.nodes.d), 'an empty group is removed, not stored as ""');
  ok(M.setGroup(d2, 'main', 'zz', 'x') !== '', 'setGroup on a missing node says so');
  eq(M.validate(d2), [], 'a plan with groups is valid');

  const pos = M.positionsOf(doc, 'main');
  eq([pos.a, pos.c, pos.e], [[0, 0], [4, 10], [0, 0]], 'positionsOf reads each corner, the origin for a node with none');
  eq(M.positionsOf(doc, 'nowhere'), {}, 'and nothing for a graph that is not there');

  const text = JSON.stringify(doc);
  ok(!M.arrangeVerdict({ editable: true, drag: true }, text, text), 'an Arrange answer does not land in the middle of a drag');
}

console.log((fails ? fails + ' FAILED, ' : '') + checks + ' checks' + (fails ? '' : ', all passed'));
process.exitCode = fails ? 1 : 0;
