# Blueprints part 2 — review fixes, and JSON input hardening

**Status:** built 2026-11-29; every check passed. The hotfix is merged and
deployed (#39, its follow-up #40) and merged back here; part 2 merged
2026-11-29 with the owner's go (`dev → master`).

## Goal

Ship S4–S6 with every problem the review confirmed fixed and proved fixed,
and close the one problem that is already live in production first, on its
own, without waiting for part 2.

## Decisions

Made by the owner (2026-11-29):

- **The JSON input hardening ships as a hotfix to `master`**, on its own
  branch cut from `origin/master`, carrying only that fix and its tests. It
  merges straight to `master` after the owner's go, which deploys it, and
  `master` is then merged back into the Blueprints branch. Not chosen: riding
  with part 2, which leaves production exposed until part 2 merges.
- **The six older read-then-write transactions are fixed in this plan**:
  `set_post_tags`, `delete_post_and_get_urls`, `take_challenge`,
  `delete_food_item`, `create_recipe_from_slot` and `delete_task_image` open
  with `BEGIN IMMEDIATE`, so they wait for SQLite's lock instead of failing at
  once. They go on the Blueprints branch, because part 2's AI traffic is what
  makes a second writer likely. Not chosen: a later fix of its own, or leaving
  them.
- **The first public hotfix commit is neutral.** It carries the fix, a short
  comment on why, and tests on ordinary and refused input, worded as "JSON
  input hardening". Once the deploy is live, a follow-up commit adds the full
  explanation and the deep-input test that reproduces the old behaviour. Not
  chosen: deploying by hand before pushing, or one complete commit with a few
  minutes' window while CI deploys.

Taken as recommended (the fix is clear):

- **JSON from a request is read through one module, `src/safe_json.rs`, and
  a document using the key the JSON library reserves for itself is refused
  everywhere**, not only read safely. Refusing at the door means no stored
  text can carry it, so nothing that re-reads stored text later, and no
  library that converts the value onward, can be caught by it. Every reader
  of stored JSON goes through the module too.
- **A database error is a `503` with `Retry-After`**, never the `404` ("plan
  gone") or `401` ("token revoked") it reads as today. The token gate decides
  it before any plan lookup, so it still says nothing about what exists. The
  snippet gains one line: a `503` means try again shortly.
- **The token check is a read.** `last_used_at` is written in a separate
  best-effort statement, at most once a minute per token, so an unknown or
  revoked token never writes and an AI's read loop barely does. The panel's
  "last used" is therefore accurate to the minute.
- **`outline.md` is always one line per node.** Line breaks and other control
  characters in notes and type labels are folded to a space in `outline.md`
  only; the stored plan, the JSON export and the HTML outline keep them.
- **Every path under `/api/blueprints/ai/` answers through the token gate**:
  a shape the AI router does not know is the gate's `401` or a `404`, never
  the browser routes' login redirect or `405`. A path with a `.` or `..`
  segment is refused by the gate before its lookup, so it cannot reach the
  database outside nginx's rate limit.
- **Mint and revoke report a database failure** ("Could not save that.
  Nothing changed") instead of a silent `404` or a misleading "that plan is
  not one of yours", and a token is shown only once its row is known to be
  committed.
- **Migration 027 is edited in place** (it has not shipped): its backfill
  fills in a plan with no revision *at its current rev*, not only a plan with
  no revision at all. The seed script uses the same guard.
- **A stored position beyond ±100 000 grid units, or not a finite number, is
  treated as missing** and the node is placed again. The new column is
  computed from the trusted positions only.
- **`node_size` wraps on exactly the characters JavaScript's `\s` matches**,
  pinned by new cases in the shared size fixture.
- **`outline()` indexes the wires once** instead of scanning them per port.
- **The shown-once token leaves the page when the owner does.** The minted
  block is removed on `pagehide`, and `GET /blueprints/tokens` is
  `Cache-Control: no-store` as well, so the browser's back/forward cache
  cannot bring it back.
- **The editor tears itself down when htmx restores a page from history**,
  and "the app's root is still in the document" becomes part of the poll's
  pure rule in `blueprint-model.js`.
- **The editor's navigation hook re-issues a request without skipping its
  `hx-confirm`**, so a delete or a revoke always asks (S3 code, fixed here
  because part 2's surviving-app path reaches it).
- **A revert whose answer is lost asks `/rev` before saying anything**: a
  newer rev means it landed and the page reloads; only an unchanged rev says
  "nothing changed". Every path that ends a revert wakes the navigations
  waiting on it.
- **Text still being typed in the Inspect tab is committed before the poll
  decides "nothing is lost"**, so the banner never claims that while
  discarding it.
- **`CLAUDE.md`'s false sentences are corrected** (`by: null` until S6; every
  AI read taking `PlanReach`), and the project listing gets a reach-taking
  form so the second claim is true in code, not just in prose.
- **The log guard test sweeps whole macro calls**, covers the mint module and
  `blueprint_token.rs`, and is shown to fail for a structured field, a wrapped
  macro and `println!`/`dbg!`.

## Guidelines

- **Read first:** the S4–S6 plan and its Progress section; the repo's
  `CLAUDE.md` (session extractors, Blueprints notes); the S3 review findings in
  `docs/manifests/2026-11-10-blueprints-editor.md` before touching the
  editor's state machine.
- **The findings themselves** (claims, reproductions, the skeptics' verdicts
  and fix notes) are kept **outside the repo**, in this worktree's private git
  directory:
  `/home/hampter/projects/drawingportfolio/.git/worktrees/drawingportfolio-29-feat-blueprint-planner-bd71b17d/review-fixes-wip/`
  (`findings-json-and-doc.json`, `findings-db-and-routes.json`,
  `findings-editor-js.json`). The repo is public: never copy a reproduction
  into a commit, a comment, a test name or this file. Tests build the input
  they need; messages say what the code now does.
- **Until the hotfix is deployed**, nothing pushed (this file, `INVENTORY`,
  any commit) names what the hardening protects against. It is "JSON input
  hardening".
- **The interrupted work is a draft, not a result.** A first pass at
  `safe_json` sits uncommitted in this worktree (copy:
  `review-fixes-wip/wip.patch` and `safe_json.rs` in the directory above). It
  reads the reserved key as an ordinary key except in passkey client data; it
  must change to refuse it everywhere (Decisions). Its tests have not been
  run. It moves to the hotfix branch and gets the same independent check as
  everything else.
- **Order:**
  1. The hotfix is built, checked, merged to `master` and deployed.
  2. `master` is merged back into the Blueprints branch, bringing
     `safe_json` with it.
  3. Only then do the part 2 fixes start, on top of that merge.

  The draft is removed from this worktree once the saved patch applies
  cleanly on the hotfix branch, and docs here are committed by explicit path
  so the draft never rides along.
- **Where the hotfix is built:** a worktree from Kepler's `worktree_create`
  (repo `drawingportfolio`, from `origin/master`), attached to this task so
  this session can write there. Both
  `~/projects/drawingportfolio.worktrees/` and `~/kepler/` were writable from
  this session on 2026-11-29, so a plain `git worktree add` is the fallback.
- **The hotfix branch** is cut from `origin/master` as a worktree beside the
  others (`docs/WORKTREES.md`). It covers every place on `master` where request
  text becomes a JSON value: passkey login and registration, the sorting
  paste and its two saved fields, and the plan validator (S1–S3 is on
  `master`). The sweep covers `src/` and `drinkinggame/src/`, and the report
  lists each place found, including the ones judged safe and why. Its tests
  must fail on `origin/master` without the fix; that run is quoted, as the
  evidence that `master` was affected. The held-back tests are run on
  `origin/master` one at a time, filtered, and quoted outside the repo.
- **Findings by area**, for the builders (ids as in the files above):
  - JSON and the plan document: F0 (hardening), F5 (validator and editor
    agree), F1 and F7 (`outline.md` one line per node), F17 (outline speed),
    F15 (wrap characters), F16 (position bound).
  - Database and routes: F2 (token check is a read), F4 and F10 (`503`), F12
    and F13 (mint and revoke failures), F14 (backfill guard), F9 and F24 (every
    AI path through the gate), F11 and F22 (dot segments), F23 and F26
    (`CLAUDE.md`), F25 (log guard test), plus the six transactions above.
  - The editor: F8 and F18 (Back tears down the app), F6 (`hx-confirm`), F19
    and F21 (revert edge cases), F20 (text being typed), F3 (back/forward
    cache).
- **Every fix** reproduces the problem first, fixes the cause, adds a test
  that fails without the fix, and re-runs the reproduction. Then an
  independent check re-runs each reproduction against the result, and a
  separate pass looks only for what the fixes broke.
- **Match:** S3's one-save-in-flight rule; SQL in `db.rs` only, owner-scoped;
  rem-only CSS under `body.site-dark`; `?v=` on assets; `.sqlx` regenerated if
  a query changes.
- **Gates:** quick gate before each commit. The full gate
  (`./scripts/verify.sh`) once on the hotfix branch before its merge, and once
  on the Blueprints branch after `master` is merged back in and every fix has
  passed its check. The test counts in `CLAUDE.md` and `/docs`'
  `WORKSPACE_TESTS` are updated from that run.
- **Deploying:** the hotfix deploys itself when it reaches `master`.
  `deploy/nginx.conf` changes ship with part 2's release, by hand, through the
  `deploying` skill.

## Done when

**The hotfix:**

- The server keeps answering whatever JSON is sent to the passkey login, the
  sorting paste or a plan save. Hostile input gets an ordinary refusal.
- Passkey login, the sorting board and the plan editor work exactly as
  before.
- The new tests fail on `origin/master` and pass on the branch.
- It is on `master`, deployed, and merged back into the Blueprints branch.

**Part 2:**

- `outline.md` is one line per node, whatever a note contains.
- A database that is busy reads as "try again" to the editor and to the AI,
  never as "plan gone" or "token revoked".
- A minted token is gone once the owner leaves the page, Back included.
- Leaving a plan with Back stops its poll.
- Delete and Revoke always ask first, even after leaving a plan with unsaved
  edits.
- A revert never claims "nothing changed" when it did change something.
- Text being typed in the Inspect tab is never discarded under a "nothing is
  lost" banner.
- Posting tags, logging in with a passkey or deleting a post while an AI is
  writing waits a moment instead of failing.
- Every finding is fixed and passed its independent check, or this plan says
  why not. The full gate is green, quoted in the S4–S6 plan's Built with the
  review's findings and fixes, as that plan asks.

## Test it yourself

**The hotfix** (before its merge, in its worktree, with a fresh `.env` and
`portfolio.db` set up as the S4–S6 plan describes):

1. Sign in with your passkey: it works.
2. Open `/sorting`, paste a plan, mark a few steps, reload: the board is as
   you left it.
3. Open a Blueprints plan, add and wire two machines, reload: they are there.
4. The hostile inputs are covered by the tests; their output is quoted in
   the hotfix's commit and the handover, not something to click.

**Part 2** (after the fixes, before the merge; the S4–S6 plan's steps 1–9
still apply, and these cover what changed):

1. Mint a token, copy it, click the header's settings gear (a full page
   load), then press Back: the token is not on the page.
2. Open a plan, add a machine, press Back within a second, and on the
   project page click Delete on a plan: it asks first.
3. Leave a plan with Back and wait 30 s with the browser's network panel
   open: no requests to `…/rev`.
4. Give a machine a two-line note, then fetch the project's `outline.md`
   with a read token: the node is still one line, the note on it.
5. Type in a note without leaving the field while an AI token PUTs the same
   plan: the banner says this tab has changes it can no longer save (not
   "nothing is lost"), and your text is still in the field to copy before
   you reload.
6. With a write token, PUT a plan, then revert it from History, then revert
   the revert: the plan is back each time, and History lists all three.

## Built

*Written 2026-11-29, at handover.* One builder (this session), each part then
checked by independent agents that had not written it. Nothing is pushed;
nothing is merged into `master`.

### The hotfix: `fix/json-input-hardening`

Two commits on `origin/master` (`c1fa2d2`), worded as "JSON input hardening"
as decided:

- `6b2f632`: `src/safe_json.rs`; the passkey routes, the sorting paste, its
  order numbers, saved state and rules, and the plan validator read through
  it; route tests for a document using the reserved key; the guard
  `tests/json_input.rs`; the rule in `CLAUDE.md`.
- `6597c7d`: from the checks. The guard reads statements rather than lines
  (it had missed sqlx's `JsonValue` alias, attributes rustfmt wraps, and a
  few other reader shapes), and `/docs` was dated 2026-11-19 beside the new
  count.

**Evidence that `master` was affected**, run before the fix with the tests
written first: the nine reserved-key route tests failed on unfixed code, and
so did each held-back test (see below). The runs are saved outside the repo
with the findings.

**Checks** (each passed): the reproductions on a debug and a release build
at every entry point, and on stored rows written before the fix; an
independent sweep of `src/`, `drinkinggame/src/` and webauthn-rs for any way
in (webauthn-rs reads a passkey's client data into a `Value` itself, which
the check before the ceremony covers; CBOR has no such reading); and a
regression pass: a differential of 20 031 documents against serde_json's own
reader with no difference, passkey register and login with a virtual
authenticator, the sorting board, and the Blueprints editor in headless
Chrome.

**Held back until the deploy is live:** the full explanation and the tests
that show it. They are a patch outside the repo
(`review-fixes-wip/hotfix/0002-followup.patch` in this worktree's git
directory) and a local-only branch,
`local/json-hardening-followup-2-DO-NOT-PUSH` (the one without `-2` is
superseded). The patch applies to `6597c7d` and gives 1398 tests.

**Full gate** on `6597c7d` (`./scripts/verify.sh`; 20 clippy `warning:`
lines, as before):

```
=== cargo fmt --check
=== cargo clippy
=== cargo test
test result: ok. 418 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 5.37s
test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.32s
test result: ok. 8 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
test result: ok. 709 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.99s
test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
test result: ok. 255 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 19.36s
test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
=== node --check (static JS)
=== node (the board suites)
ok   docs/design/sorting-live/src/model.test.js — passed 265/265 checks
ok   docs/design/sorting-live/src/board.test.js — passed 193/193 checks
ok   tests/js/blueprint-model.test.js — 413 checks, all passed
VERIFY OK — fmt, clippy, tests, JS syntax, board suites all clean.
```

That is 1392 tests.

**Shipped 2026-11-29**, at the owner's go: PR #39 merged as a merge commit
(`f7c3ac1`) and deployed (the Deploy run succeeded at 07:29 UTC; the live
`/docs` then showed the hotfix's date). The follow-up went out once the
deploy was live, as PR #40 (`21c8684`, 1398 tests), and `master` was merged
back into this branch.

### Part 2: `kepler/29-feat/blueprint-planner-2`

Fast-forwarded from `kepler/29-feat/blueprint-planner` at `c6cb152`, with the
hotfix merged in twice (`fb57825`, `31fcd18`). Every finding was fixed at its
cause with a test that fails without the fix.

| Findings | Commit | What |
|---|---|---|
| F0, F5 | `9cc86ce` | `safe_json::top_level` for the export, the AI body and the stored layout; an AI write using the reserved key is a 400; the editor's `validate()` refuses it too (shared fixture, carried as JSON text) |
| F1, F7, F15, F16, F17 | `1a65d65` | `outline.md` one line per node; `node_size` splits on JavaScript's `\s`; positions past ±100 000 u placed again; outline indexes its wires |
| F2, F4, F10, F12, F13, F26 | `35dc5e9` | the token check is a read; a database error is a 503 with `Retry-After`; mint and revoke say when they fail; every AI read takes the reach |
| F9, F24, F11, F22, F25 | `6dfec6f` | every path under the prefix is the gate's; dot segments and escapes refused before the lookup; the log guard reads whole macro calls |
| F14, the six transactions | `bce942e` | the backfill heals a plan with no revision at its rev; `begin_immediate` |
| F8, F18, F6, F19, F20, F21, F3 | `6544624` | teardown on a history restore; `issueRequest(false)`; reverts end cleanly; typed text survives a pause; the token leaves the bfcache |
| F23, F26 (docs) | `97dd609` | `CLAUDE.md` |

**Found by the independent checks, and fixed:**

- `573ea47` (high): checking a plan cost wires × type-label length, so one
  stored plan well under 1 MB took minutes and gigabytes on every save, AI
  write, `outline.md` and plan page (5 000 wires on two 50 000-character
  labels: 139 s and a 500 MB answer). Now 0.2 s and under 2 MB; at the 1 MB
  cap under a second. Labels in the lines that repeat them per wire are cut
  at 120 characters. `288c42e` does the same for the editor, where the same
  plan took 32.5 s per check (now 14 ms).
- `9aa6556`: the teardown on Back had let a navigation straight back into
  the same plan go before its save was answered; and two revert endings
  (a waiting navigation that fails; neither answer arriving).
- `580ad00`, `bb60979`, `38340de`: "last used" never stamped after a revoke;
  the bare `/api/blueprints/ai`, outside nginx's limit, looks no token up;
  the touch does not hold the request, and only one is out at a time, so a
  busy database cannot fill the pool with them.
- `fa3425f`: a revert that lands after the page has gone releases the
  requests waiting on it.
- The last check of `288c42e` passed (the 170 KB case draws in 1.35 s, was
  69 s; colours, tags and the inspector unchanged against the old model on
  3 000 random plans). It found a long label overflowing the "wired to"
  chooser, cut there too in the commit that records this.

**Checks** (all four passed on their last run; each new problem above was
rechecked after its fix):

- **The editor, in headless Chrome**, before and after each finding: Back
  stops the poll; Delete asks; a lost revert reloads onto the restored plan;
  a navigation during a revert goes at once; typed text survives a pause;
  the token is gone after Back from a full navigation.
- **The database and the routes**: under a held write lock, AI reads answer
  at once (were 401 after 5 s) and writes are 503 (were 404/401); a tag save
  under a concurrent writer lost 34 of 2 629 before and none of 2 125 after;
  a sweep of 21 paths × 8 methods × 6 credentials has no redirect or 405
  left; the rollback scenario's history heals.
- **The plan document**: a fuzz of control characters keeps `outline.md` one
  line per node; 16 400 nodes of `node_size` against `measure()` with no
  difference; the outline is byte-identical for the seed and demo plans.
- **What the fixes broke**: 42 requests answered byte-identically before
  and after, apart from what this plan decided; the S4–S6 walkthrough steps
  1–9 pass; the six transactions behave as before.

**Full gate** on `38340de`:

```
=== cargo fmt --check
=== cargo clippy
=== cargo test
test result: ok. 536 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 8.15s
test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.26s
test result: ok. 8 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
test result: ok. 709 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 1.09s
test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
test result: ok. 255 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 21.53s
test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
=== node --check (static JS)
=== node (the board suites)
ok   docs/design/sorting-live/src/model.test.js — passed 265/265 checks
ok   docs/design/sorting-live/src/board.test.js — passed 193/193 checks
ok   tests/js/blueprint-model.test.js — 486 checks, all passed
VERIFY OK — fmt, clippy, tests, JS syntax, board suites all clean.
```

That is 1510 tests (1468 before the fixes). Clippy: 20 `warning:` lines,
the same 18 distinct warnings. With `master` merged back in (the follow-up's
six tests) the branch has 1516, which `CLAUDE.md` and `WORKSPACE_TESTS` say;
the gate run on that merge is below.

**Full gate** on the merge of `master` (`cd1c23b`; 20 clippy `warning:`
lines):

```
=== cargo fmt --check
=== cargo clippy
=== cargo test
test result: ok. 542 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 7.91s
test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.25s
test result: ok. 8 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
test result: ok. 709 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.99s
test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
test result: ok. 255 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 19.61s
test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
=== node --check (static JS)
=== node (the board suites)
ok   docs/design/sorting-live/src/model.test.js — passed 265/265 checks
ok   docs/design/sorting-live/src/board.test.js — passed 193/193 checks
ok   tests/js/blueprint-model.test.js — 486 checks, all passed
VERIFY OK — fmt, clippy, tests, JS syntax, board suites all clean.
```

**Done differently from the plan:**

- **One builder, not a workflow.** The multi-agent build was refused by the
  permission classifier; the owner chose one builder with independent
  checker agents.
- **The follow-up is held on a local branch.** The plan had the follow-up
  commit removed by a hard reset; that was refused, so the commit is kept on
  a local-only branch and the hotfix branch was moved back to the fix.
- **The six transactions' race** cannot be reproduced through the functions
  deterministically. A test shows SQLite failing the deferred form and both
  landing with the immediate one, and a source check pins all six; the
  database checker then reproduced lost tag saves before and none after.
- **The bare prefix is not the gate's.** The plan said every path "under
  `/api/blueprints/ai/`"; the bare prefix, outside nginx's limit, is a
  plain 404 that looks no token up.

**Known limits, left as they are (all low):**

- The layout merge can place a new node just past its own ±100 000 u bound,
  so the next AI write places it again. It needs a layout far beyond what the
  editor draws.
- The log guard reads words: a token copied into another variable first, or
  formatted by `panic!`, gets past it in the mint (the extractor's own sweep
  allows fixed sentences only).
- Under an EXCLUSIVE lock (a `VACUUM`) the session lookup reads as "no
  session", so the editor briefly says signed out; it keeps retrying and
  nothing is lost. Older than this work.
- A plan stored before the hotfix that uses the reserved key still reaches
  the canvas as raw text, and its next save is refused.
- `master`'s S1–S3 editor has the same slow check of long labels, reachable
  only by the owner's own save there; merging part 2 brings the fix.
- Thousands of duplicate mismatched wires between the same two ports stall
  Chrome's first frame (about 2.6 ms a wire: 10 000 take 26 s), from the
  stacked tags, whatever the labels. Older than this work, and only the
  owner's tab. The fix is a call for the owner: draw one tag per pair, or
  refuse duplicate wires in both validators.
- `deploy/nginx.conf` has not been through `nginx -t`.
