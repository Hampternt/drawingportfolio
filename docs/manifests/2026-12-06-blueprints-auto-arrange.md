# Blueprints part 3 — S7–S9: auto-arrange, AI placement, groups

**Status:** approved 2026-12-13 (owner's go, with the "taken as recommended" items below). S7 merged to `dev` 2026-12-14 on the owner's go (#48, from `kepler/43-feat/research-task-approach`). S8 and S9 built 2026-12-14 on `kepler/42-feat/auto-arrange-graph-boxes`, on dev's S7, and merged to `dev` 2026-12-14 on the owner's go (#49). Tracking: epic #42, with sub-issues for S7, S8 and S9; milestone "Blueprints part 3 (S7–S9)".

## Goal

A plan reads as a picture, not a column. The owner presses **Arrange** and the
current graph lays itself out by its wires: left to right, crossings kept few,
unwired boxes set apart. An AI that writes a plan gets its new boxes placed
the same way, and can say which **group** each belongs to (*now*, *new*,
*walk*, *decisions*), so the groups land side by side in labelled frames. A box
the owner placed never moves unless the owner presses Arrange.

## Decisions

Made by the owner (2026-12-06):

- **AI placement: auto-arrange on write, with a group as a hint** (issue
  options 2 + 1). The server lays out only the nodes the AI added, by their
  wires and their group; stored positions are untouched. Not chosen: hints
  alone (order / "near" rules, more for the AI to get right), auto-arrange
  without groups (loses the now/new split), positions on request (option 3:
  gives up "an AI never sees `layout`", and an AI's own coordinates are poor).
- **A group is a field on the node**: `"group": "now"`. The AI sees and sets it
  in the export, it moves with a rename, the inspector edits it, and a frame
  is drawn around a group's members, derived on the canvas, never stored. Not
  chosen: a top-level `frames` object (member lists to rewrite on rename, a
  stored rectangle is a second layout), or no groups yet.
- **One layout engine, in Rust**, next to `node_size`. The editor's Arrange
  button sends its current document to an owner-only compute endpoint, gets
  positions back and applies them through `edit()`. Not chosen: a JS engine
  for the button plus a Rust one for the write (two algorithms that would lay
  the same graph out differently).
- **Groups sit side by side as columns**, in first-seen document order, each a
  framed block whose inside flows left to right. Not chosen: stacked bands,
  a packed grid.
- **Tracking:** #42 becomes the epic with three sub-issues; `security review`
  on S8 only.

Made by the owner (2026-12-13), at S7's planning:

- **This plan is committed on S7's branch** (`kepler/43-…`), and S8 and S9
  build on it. Not chosen: committing it on `dev` first.
- **Slices merge into `dev`**, like parts 1 and 2. Not chosen: straight into
  `master`.
- **No placeholder (dummy) nodes for wires that skip layers** in v1: a long
  wire counts its far end in the barycentre. Placeholders cost about layers ×
  long wires on a 1 MB plan, and the canvas draws a wire as one curve anyway.
  Revisit if the seed plan reads badly. Not chosen: capped placeholders.
- **Wired subgraphs not connected to each other share one layering**, as the
  issue words it. Not chosen: each component laid out apart and stacked.

Made by the owner at S8–S9's build:

- **S8 and S9 on one branch** (2026-12-13), the #42 task's, not the
  sub-issue worktrees.
- **S8 and S9 ported onto dev's S7** (2026-12-14). The #42 branch had built
  its own S7 alongside S8–S9 before #48 landed; the owner kept dev's engine,
  route and button as shipped and had S8–S9 brought onto them. Not chosen:
  replacing dev's S7 with the branch's. The branch's own S7 is kept locally
  as `backup/42-own-s7-41e377e`.
- *Taken as recommended:* S7 shipped without two "Done when" items, Arrange
  on a selection and the glide; they are built here, with S9.

Made by the owner (2026-12-13):

- **Arrange lays out the selection, else the whole graph.** With boxes
  selected it arranges only those, as one block placed beside the rest
  (unselected boxes stay put); with nothing selected, the whole current
  graph. One undo step either way, saved like a drag (the rev moves); other
  graphs are untouched. Not chosen: whole graph only.
- **An AI's new node in a group that already has a frame goes below its
  group**: under the lowest box of that group's column, so the derived frame
  grows to take it in. If anything already sits in that spot (a box the owner
  dragged there), it falls back to the block right of everything. Not chosen:
  always the block on the right (outside its frame until Arrange), a second
  frame of the same group on the right.
- **The outline and `outline.md` tag each node line with its group**
  (`[now]` at the end); line order unchanged. Not chosen: one section per
  group (changes the shape an AI reads).
- **Group columns go in first-seen order** among the nodes. Not chosen:
  alphabetical, a stored top-level group list (changes the document's shape).
- **Unwired nodes go in a block below the wired ones**, inside their group's
  frame when they have a group. Not chosen: a column on the right, leaving
  them where they are.
- **Frames are neutral**: one thin outline in the design tokens' colour with
  the group's name top-left. Not chosen: a tint per group (competes with the
  status colours).
- **Arrange glides**: about 200 ms of easing, instant under
  `prefers-reduced-motion`; Undo and Redo glide too. Not chosen: an instant
  jump.
- **#38 (visual polish) comes after this**, marked blocked by #42 on GitHub,
  so the polish pass covers the Arrange button and the frames.

Taken as recommended (say if any is wrong):

- **The layout is layered (Sugiyama-style) and deterministic**: back edges of
  cycles reversed for layering only; a node with no inputs in the first layer
  and one with no outputs pulled to the last; a few barycentre sweeps to cut
  crossings, ties broken by document order; port rows taken into account so a
  wire's ends line up where they can. The same document always gives the same
  layout.
- **Dangling wires, a node wired to itself and duplicate wires are ignored**
  by the layout (they still draw and count as today).
- **An AI write to a graph that already has boxes**: new nodes without a
  group, or whose group has no frame yet, are laid out
  as one block (by the same engine, among themselves and by group) in the free
  space right of the placed boxes, top-aligned with them. This generalises
  today's column, so "new boxes overlap neither the old ones nor each other"
  still holds and its test keeps its meaning. A graph with no placed box gets
  a full arrange, which is the from-scratch case in the issue.
- **No AI-triggered whole-graph re-arrange.** Re-arranging the owner's boxes
  is the owner's button only.
- **`group` must be text when present**; empty or absent means no group. The
  frame's label is the group as written. It does not change a node's size.
- **ttrpgtools' existing column plan is not re-placed by the server.** The
  owner presses Arrange on it once (now with groups set by the AI's next
  write, or by hand).

## Slices

- **S7 — the arranger and the Arrange button.** `src/blueprint_layout.rs`
  (layering, ordering, coordinates, unwired block, "place only these"), the
  compute route, the toolbar button, its keyboard shortcut and announcement.
- **S8 — AI writes placed by the arranger** (`security review`). `merge_layout`
  calls the engine for the nodes without a position instead of stacking a
  column; `notes` says what it did; the snippet and its test change with it.
- **S9 — groups and frames.** The `group` field in both validators and the
  fixture, the inspector field, frames drawn behind the boxes, the arranger
  reading groups (side-by-side columns), the outline lines, the snippet's
  sentence on groups, and the seed plan.

S8 and S9 each need S7; they do not need each other. Placing an AI's new node
below its group needs both, so it lands with whichever of the two comes
second.

## Guidelines

Read first: this repo's `CLAUDE.md` (the Blueprints entries, `safe_json`,
`RequireOwner`), `docs/manifests/2026-11-28-blueprints-ai-api.md`,
`src/blueprint_doc.rs` ("An AI's write: the layout stays the server's",
`node_size`), `static/blueprint-model.js` (`measure`, `portAt`, `geometry`),
`static/blueprint-app.js` (`edit()`, the save queue, `pause`).

- **The engine lives in Rust only** and is pure: a document and a graph name
  in, positions out. It uses `node_size` for every box, so the boxes it places
  match what the canvas draws (already pinned by
  `tests/fixtures/blueprint-node-sizes.json`).
- **Frames are drawn by the browser and spaced by the server**, so their
  padding and label height are constants on both sides. Pin them the way node
  sizes are pinned (a small fixture both test suites read), or two groups'
  frames overlap.
- **The compute route** — `POST /api/blueprints/{project}/{plan}/arrange?graph=<g>`
  (name to settle in the build) — is `RequireOwner`, reads its body through
  `safe_json`, keeps the 1 MB limit, refuses an unreadable plan with the
  validator's 400, writes nothing and moves no rev. The body carries the
  document and, for a selection, the names to arrange; a name not in the
  graph is a 400. It answers positions for the nodes it moved only. `tests/json_input.rs` must stay green.
- **The button respects the save queue.** It runs only while editable and
  not paused. If the document changed while the request was out (any edit,
  undo, a 412 pause), the answer is dropped rather than applied by name onto
  an edited plan. A failed request says so and changes nothing.
- **Everything else in an AI's body stays byte for byte**: only the top-level
  `layout` is written, as today. Stored positions are spliced back as the
  bytes they were. The engine never sees or changes a stored position on
  that path.
- **Tests that pin the column change with it**: the merge tests in
  `blueprint_doc.rs`, `test_after_a_write_survivors_keep_their_place_and_new_nodes_get_a_column`
  in `blueprint_ai.rs`, and the token panel's snippet test
  (`…covers_its_six_points`) when the *No `layout`* bullet is reworded.
  Rewrite them for the new rule; do not weaken them.
- **CLAUDE.md changes in the same work**: the `blueprint_doc.rs` test list and
  the "Layout is the server's on an AI write" paragraph, plus a line for the
  new route and module.
- **ttrpgtools' `CLAUDE.md`** (the *No `layout`* bullet under "The plan
  (Blueprints)") is another repo and only `master` deploys: change it at the
  release, not at the merge to `dev`, and only with the owner's go.
- **Test data is made up**: a 30-odd-node, four-group plan added to
  `scripts/seed-blueprints.sql`, plus one stored as a single column to try
  Arrange on. Never a copy of the real ttrpgtools plan.

## Done when

- The plan page has an **Arrange** button; pressing it lays the current graph
  out left to right by its wires, unwired boxes in a block below, the boxes
  gliding to their places, and Undo puts it back. With boxes selected it
  arranges only those, beside the rest.
- After Arrange the tab saves once, the rev moves, and History shows it.
- An AI write that creates a plan from scratch lands arranged, not as a
  column; one that adds a few nodes to an arranged plan leaves every old box
  where it was and puts the new ones in a tidy block beside them, or under
  their group when that group already has a frame.
- A node can carry a group; the canvas draws a labelled frame around each
  group; Arrange (and an AI's placement) puts the groups side by side.
- Each node line in the outline and `outline.md` ends with its group.
- The snippet on the token panel tells an AI about `group` and still says it
  sends no `layout`.
- `./scripts/verify.sh` is green.

## Test it yourself

Load the seed into the local dev DB (python3's sqlite3, as in the seed
script's header), run the site, sign in as the owner, open Blueprints.

1. Open the made-up **column** plan: one tall column. Press Arrange: the boxes
   glide left to right, wires mostly running forward, unwired boxes in a
   block below. Undo: the column comes back. Redo, wait for "Saved", open
   History: one new revision. Select three boxes and press Arrange: only
   those three move, into a block beside the rest.
2. Open the **four-group** plan: four labelled frames side by side (now, new,
   walk, decisions). Select a node, change its group in the inspector: after
   Arrange it moves to that group's frame.
3. Drag a box, then press Arrange while a save is in flight: nothing
   doubles, the tab ends "Saved", no "changed elsewhere" banner.
4. With a write token, PUT a plan from scratch (the curl below): reload, the
   plan is arranged and grouped. PUT again with two new
   nodes, one with no group and one in `now`: the old boxes stay put, the
   ungrouped one sits in a block beside them, the `now` one under the `now`
   frame's lowest box (the frame grows to take it in), and the answer's
   `notes` say so.
5. Open the plan's `outline.md` with the token: each node line ends with its
   group, like `[now]`.
6. Sign out, open `/blueprints`: the demo has no Arrange button and nothing
   is sent. POST to the arrange route without a session: refused like every
   other owner route.

**The curl for step 4.** Mint a write token for the plan on the token panel
(`/blueprints/tokens`), then, with the site on `:3000`:

```bash
T=bp_…   # the token, shown once
P=http://localhost:3000/api/blueprints/ai/drawingportfolio/scratch
REV=$(curl -s -D - -o /dev/null -H "Authorization: Bearer $T" "$P.json" | grep -i '^etag' | tr -dc 0-9)
curl -s -X PUT -H "Authorization: Bearer $T" -H "If-Match: $REV" \
  -H 'Content-Type: application/json' --data-binary @plan.json "$P.json"
```

where `plan.json` is a made-up plan with some `"group"` fields and no
`layout`. The answer's `notes` name what was arranged; fetch the ETag again
before the second PUT.

## Built

### S7 — the arranger and the Arrange button (2026-12-14)

**What changed**

- `src/blueprint_layout.rs` (new): `arrange(doc, graph, placed)`. With
  `placed` empty it lays the whole graph out with its top-left at the origin;
  with positions in it, it lays out only the other nodes and puts them
  beside the placed boxes, level with their top. That second form is S8's
  call, and is tested now. The steps: usable wires only; cycles turned round
  by a depth-first search in document order; longest-path layers with sinks
  pulled to the last; eight barycentre rounds on port rows, keeping the
  order with the fewest adjacent-layer crossings (merge-sort inversion
  count); y by pool-adjacent-violators toward each wire's port heights, four
  down/up rounds then one two-sided pass; unwired nodes in a grid below.
  Gaps: 6u between layers, 2u between rows, 4u between the wired block and
  the grid, 3u across the grid, which wraps at the wired block's width or
  60u.
- `src/blueprint_doc.rs`: `Side` + `port_offset` (the twin of `portAt()`),
  `graph_positions` (a graph's usable stored positions), `split` made
  `pub(crate)`.
- `src/routes/blueprint.rs`: `POST /api/blueprints/{project}/{plan}/arrange
  ?graph=<g>` (`arrange_plan`), the page's `data-arrange`, and 4 route
  tests plus assertions in the plan-page and demo tests.
- `static/blueprint-model.js`: `arrangeVerdict`, `applyArrange`, with their
  node checks in `tests/js/blueprint-model.test.js`.
- `static/blueprint-app.js`: `arrange()`, the toolbar action and the `L`
  key. `templates/blueprint/plan.html`: the button.
  `templates/blueprint/partials/keys.html`: the key, in edit mode only.
- `scripts/seed-blueprints.sql`: `csv-import`, twelve made-up boxes in one
  column, with a cycle and two unwired boxes. `src/db.rs`'s seed test now
  expects five plans and checks each one passes the validator.
- `CLAUDE.md` (the test list, the count, an Arrange paragraph under
  `blueprint.rs`); `src/routes/docs.rs` (1533 tests, measured 2026-12-14).

**Full gate** (`./scripts/verify.sh`, after the last code change):

```
=== cargo fmt --check
=== cargo clippy
=== cargo test
test result: ok. 559 passed; 0 failed   (drawingportfolio)
test result: ok. 2 passed; 0 failed     (tests/json_input.rs)
test result: ok. 8 passed; 0 failed     (tests/static_assets.rs)
test result: ok. 709 passed; 0 failed   (drinkinggame unit)
test result: ok. 255 passed; 0 failed   (drinkinggame/tests/http.rs)
=== node --check (static JS)
=== node (the board suites)
ok   docs/design/sorting-live/src/model.test.js — passed 265/265 checks
ok   docs/design/sorting-live/src/board.test.js — passed 193/193 checks
ok   tests/js/blueprint-model.test.js — 508 checks, all passed
VERIFY OK — fmt, clippy, tests, JS syntax, board suites all clean.
```

Workspace: 1533 tests (1516 + 13 engine + 4 route). Clippy names nothing in
the new code; it was not re-measured from a `cargo clean`.

After merging `dev` (#38, port presses and double-click to edit; JS, CSS
and templates only) the gate ran again with the same output, 1533 tests, and
the smoke below passed unchanged on the merged editor. The two conflicts kept
both sides: #38's Wire and Edit rows in `keys.html` with the Arrange row, and
both entries in `docs/INVENTORY.md`.

**Smoke load** (headless Chromium, a fresh worktree DB with the seed and a
dev owner session): on `csv-import`, Arrange moved all 12 boxes and the
tab went to rev 2. Arrange again said "Already arranged." and sent no
save. Undo brought the column back exactly, at rev 3. With the arrange
answer held back 1.2 s and Redo pressed meanwhile, the answer was dropped
("The plan changed while it was being arranged…"), the tab ended "saved"
and no banner appeared. The visitor demo has no button, and pressing `L`
there sent nothing. The only console error was `/favicon.ico` 404ing,
which this change did not cause.

**Done differently, or worth knowing**

- The route reads the plan once (a `404` for one that is not the owner's),
  as every id route does, though it writes nothing. `?graph=` defaults to
  the root.
- The arranged block keeps the top-left corner the graph's boxes already
  had, and the editor fits the view afterwards.
- `#bp-live` is screen-reader only, so a failure also shows on the button
  for 4 s ("Not arranged", with the reason in its title), and the button
  reads "Arranging…" while the question is out.
- In `csv-import`, `review` lands in the last layer: its only output closes
  the validate ↔ review cycle, so once that wire is turned round it is a
  sink. That is the plan's rule, and it reads acceptably.
- **A quirk in the `tests/json_input.rs` sweep:** a statement containing
  `safe_json::` skips the check that ends a "function returning a Value".
  So the first reader (`into_iter` counts as one) in the function after
  `stored_layout` gets flagged. Working around it, `graph_positions` sits
  above `stored_layout`. The sweep itself is unchanged; fixing it is worth
  a small issue.
- **A pre-existing flaky test:** `blueprint_tokens::tests::
  test_the_list_shows_scope_plans_and_use` failed once in a full run. It
  reads the panel before the token's spawned `last_used_at` touch has
  landed. It passes alone and in both gate runs; it is not touched here.

### S8 + S9 — an AI's new nodes placed, groups and frames (2026-12-14)

Built on `kepler/42-feat/auto-arrange-graph-boxes`, on dev's S7 (#48), in
three commits after `7be5249`.

**What changed**

- `src/blueprint_layout.rs`: `arrange()` lays groups out as framed columns
  side by side in first-seen order (each on its own, wrapping past 1500 u);
  a plan with no group lays out exactly as before. A block beside placed
  boxes clears their frames. `arrange_whole()` is the whole-graph Arrange,
  keeping the corner of the graph's frames, so a second press moves nothing.
  `place_new()` is an AI's write: a graph with no placed box is arranged
  whole; a new member of a framed group goes under its lowest box when the
  frame it grows into covers nothing outside the group it did not already;
  the rest go in one block beside everything. **Bounds:** a block that would
  cross ±100 000 u is moved whole (`fit`, and `beside()` tries the other
  sides, then slides), one too big for the plane is laid out as grids with
  its wires set aside, and positions are floored, not truncated. 14 tests
  added, and S7's near-limit test now also checks bounds and overlaps.
- `src/blueprint_doc.rs`: `"group"` in the validator and on `Node`;
  `[group]` ending each `outline.md` line, and on the HTML outline;
  `merge_layout` calls `place_new` and reports `arranged`, `under_group`
  and `beside`; `MAX_POSITION` is public.
- `src/routes/blueprint.rs`: the arrange route takes `nodes=a,b` (a
  selection, laid out beside the rest; a stray name a 400).
- `src/routes/blueprint_ai.rs`: `notes` names what went where; tests for a
  plan written from scratch and a node added to a framed group.
- `static/blueprint-model.js` (`FRAME`, `groupOf`, `frames`, `setGroup`,
  `positionsOf`, `bounds` takes frames in, `arrangeVerdict` refuses during a
  drag), `blueprint-view.js` (frames, the glide), `blueprint-app.js` (the
  selection, the glide on Arrange, Undo and Redo, a typed-in field committed
  before an answer lands), `blueprint-inspector.js` (the Group field).
- `tests/fixtures/blueprint-frames.json` (new) and five group cases in
  `blueprint-validation.json`; the snippet and its test; the seed's
  `plugin-loader` (thirty machines, four groups); `CLAUDE.md`, the design
  README, `docs/INVENTORY.md`, `docs/WORKTREES.md`.

**Review.** The branch's first build (its own S7 with S8–S9) had a review of
the saved-data path, robustness and the editor: three finders, two refuters
each. All seven confirmed findings were carried into this port and have
tests here:
- the grown-frame check (two cases, plus a stored fraction hiding a
  collision);
- the bounds (a tall layer, a graph near the edge);
- the typed-in field;
- the button style (already right on dev).

Since then the engine underneath is dev's, which that review did not read,
and the frame-aware `beside()` is new. Its tests pass. A second review of
the ported saved-data path is offered, not run.

**Done differently, or worth knowing**

- *Left as decided:* when the spot under a group is taken, or its grown
  frame would cover something, the new member falls back to the block
  beside. A frame is drawn round all its members, so that group's frame
  then stretches across to the block until Arrange. The alternative is to
  try more spots next to the frame (under its whole bottom edge, or right of
  it within its height) before falling back. That is the owner's call.
- dev's engine lines each box's input up with the output feeding it
  exactly, so a long chain (the seed's ten-step `walk`) climbs one port row
  per step. That is S7's coordinate rule and is untouched here; a box that
  never climbs above the one feeding it would read as a level row.
- A selection is sent in the query, so one longer than about 6 000
  characters of names is refused in the editor with a hint to arrange the
  whole graph.
- The ttrpgtools `CLAUDE.md` edit waits for the release and the owner's go.

**Smoke load** (headless Chromium, the worktree's dev DB with the seed): the
demo has no Arrange button and `L` there sends nothing; on `csv-import`,
Arrange moved all 12 boxes, the glide visible half-way, and saved (rev 2); two boxes shift-selected and `L` moved only those two (rev 3), and
Undo restored them exactly; `plugin-loader` shows the frames now / new /
walk / decisions; the Group field holds `now` for `logger`, and setting it
to `walk` reframed it and saved; the outline
carries 30 `[group]` tags. The only console error was `/favicon.ico`
404ing in dev, which existed before.

**Full gate** (`./scripts/verify.sh`, 2026-12-14, after the last code
change):

```
=== cargo fmt --check
=== cargo clippy        (18 distinct warnings, the baseline; none in the files #42 touched)
=== cargo test
test result: ok. 577 passed; 0 failed   (drawingportfolio)
test result: ok. 2 passed; 0 failed     (tests/json_input.rs)
test result: ok. 8 passed; 0 failed     (tests/static_assets.rs)
test result: ok. 709 passed; 0 failed   (drinkinggame unit)
test result: ok. 255 passed; 0 failed   (drinkinggame/tests/http.rs)
=== node --check (static JS)
=== node (the board suites)
ok   docs/design/sorting-live/src/model.test.js — passed 265/265 checks
ok   docs/design/sorting-live/src/board.test.js — passed 193/193 checks
ok   tests/js/blueprint-model.test.js — 530 checks, all passed
VERIFY OK — fmt, clippy, tests, JS syntax, board suites all clean.
```

Workspace: 1551 tests (was 1533), in `CLAUDE.md` and `/docs`.
