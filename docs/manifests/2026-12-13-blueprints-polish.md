# Blueprints: minor visual and feedback polish

**Status:** approved (owner, 2026-12-13)

Issue #38. Spec: the design doc "Blueprints visual and feedback polish"
(https://claude.ai/artifact/GsmVb86ewSYxPuMvz4mprB). On 2026-12-13 the owner
agreed rows 1 and 2 and dropped row 3 (doc rev 24), and #38 was narrowed to
those two rows.

## Goal

Make the plan canvas do what you expect when you press or double-click a
machine. Ports start wires only from the parts that look like ports, and
double-clicking a machine takes you to the thing you clicked in the
inspector instead of dropping a new machine on top of it. No new capability.

## Decisions

- **In scope: design-doc rows 1 and 2, nothing else** (owner, 2026-12-13).
  The issue's other surfaces (save state, counts line, announcements, error
  and empty states, the add-machine box, the inspector) had no "What it
  should do" in the doc; they leave #38 and get their own issue once the doc
  specifies them. Not chosen: adding feedback rows before this build, or
  keeping #38 open for them after it.
  - Row 1: only a port's dot (its 2.75u round target) and its name and type
    text start a wire (owner chose this over the doc's dot-only fallback). The rest of the row selects and drags the machine,
    like the header. A dropped wire still snaps to the nearest port.
  - Row 2: a single click anywhere on a machine selects it. A double-click on
    a machine never adds one. It selects the machine and puts the cursor in
    the matching Inspect field with the text selected: title → Name, a port's
    name → that port's name field, a port's type → its type field, a note
    line → Note, anywhere else → Name. A double-click on empty grid still
    adds a machine.
- **Out: row 3 (frames).** It adds capability; it is now #46, and the row
  reads Dropped in the doc (owner, 2026-12-13).
- **A press on a port only becomes a wire once it moves; a click on a port
  selects the machine** (owner, 2026-12-13; not chosen: the click doing
  nothing). Today a press and release on a port without moving goes down the
  wire path, finds no target (the model skips the wire's own machine) and
  opens the add-machine box. Under row 1 that would make the first click of
  a double-click on a port name open the box, so row 2 could never reach the
  port's field. The press now waits for 0.25u of movement before it becomes
  a wire, the same threshold a right-drag and a box select already use.
  Released before that, it is a click on the machine: it selects it and
  opens nothing. Not chosen: leaving the no-move click opening the box.
- **The crosshair shows only where a wire starts, and only in edit mode.**
  It moves off the whole `.bp-port` row and onto the dot, name and type,
  under `[data-mode="edit"]`. In the demo and the read view nothing starts a
  wire, so visitors get no crosshair. Row 1's fallback, the dot alone, is
  only a selector change in the CSS and the hit test.
- **The double-click is hit-tested where the pointer is.** The first press
  puts pointer capture on the viewport, so the `dblclick` arrives with the
  viewport as its target and the "not on a node" check never matches. That
  is why a double-click on a machine adds one today. `onDouble` asks
  `document.elementFromPoint` instead, and still returns first when the
  editor is not editable (demo, read, paused behind the banner).
- **The inspector owns its field keys.** A new inspector method takes what
  was hit (part, side, port name) and turns it into its own `data-key`
  (`name`, `port-<side>-<i>-name|type`, `note`), so the key format stays in
  `blueprint-inspector.js`. It switches to the Inspect tab, and focuses and
  selects the field after the pending build, because the inspector builds a
  turn late (`setTimeout 0`).
- **No server change, no migration, no new element id.**

## Guidelines

- **Read first:** `static/blueprint-app.js` §Pointer (`onDown`, `tick`,
  `endDrag`, `onDouble`), `static/blueprint-inspector.js` (`build`, `show`,
  `focusNext`), `static/blueprint-view.js` (`buildNode`: the port row's
  dot / name / type spans), `static/style.css` around `.bp-port`.
- Demo, read and paused modes keep sending nothing. Every new path sits
  behind the same `editable` checks the existing handlers use.
- The keyboard path (`]` / `[` to walk ports, Enter to wire) is unchanged.
- Copy that names the old gestures changes with them:
  `templates/blueprint/partials/keys.html` ("double-click add" becomes
  double-click the grid, plus double-click a machine to edit it) and the
  empty state in `templates/blueprint/plan.html` ("drag from any port").
- CSS follows the section's `body.site-dark .bp-…` scoping; no `<style>`
  blocks; `?v=` busting is automatic.
- **Base:** the repo integrates on `dev` (`docs/WORKTREES.md`). `origin/dev`
  is an ancestor of `origin/master` today, so the branch needs no rebase.
  The merge target moves to `dev` before the first commit, and `dev → master`
  is the release.
- Quick gate `./scripts/check.sh` before each commit; full gate
  `./scripts/verify.sh` once at the end.

## Done when

- A press on the empty middle of a port row selects and drags the machine.
- A drag from a port's dot, name or type draws a wire, and dropping it near
  a port connects it as before.
- A click on a port without moving selects the machine and opens no
  add-machine box. A drag from a port into empty grid still opens it.
- Double-clicking a machine's title, a port's name or type, a note line, or
  anywhere else on it lands in the matching Inspect field with its text
  selected, and adds no machine. Double-clicking empty grid still adds one.
- In the demo and the read view: no crosshair over ports, and a
  double-click does nothing.
- The keys panel and the empty-plan text describe the new gestures.
- No console errors on `/blueprints`, a project page and a plan page.

## Test it yourself

1. In this worktree: `cp .env.example .env` (fill in as it documents), then
   load the made-up projects into the local dev DB:
   `python3 -c "import sqlite3; c=sqlite3.connect('portfolio.db'); c.executescript(open('scripts/seed-blueprints.sql').read()); c.commit()"`
   (run the server once first so the migrations exist), then
   `cargo run` and sign in as the owner.
2. Open a seeded plan. Hover a port row: the crosshair shows only on the dot
   and the name and type text. Press the empty middle of the row and drag:
   the machine moves.
3. Drag from a port name to another machine's port: they wire. Drag from a
   port dot into empty grid: the add-machine box opens.
4. Click a port name without moving: the machine is selected, no box.
5. Double-click a machine's title: the Inspect tab shows, Name has the
   cursor with its text selected, and no new machine appears. Repeat on a
   port name, a port type and a note line; each lands in its own field.
   Switch to the Outline tab first once: the double-click brings Inspect
   back.
6. Double-click empty grid: a new machine appears.
7. Open `/blueprints?visitor=1` (the demo): no crosshair on ports, a
   double-click changes nothing.

## Built

(written at handover)
