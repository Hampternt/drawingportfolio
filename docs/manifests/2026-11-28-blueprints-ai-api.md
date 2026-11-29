# Blueprints part 2 — S4–S6: AI read, AI write and revisions

**Status:** merged 2026-11-29 (owner's go, released `dev → master`), with the review's fixes (see Built). Tracking issues: #31 (part 2), with #32 (S4), #33 (S5) and #34 (S6); epic #29.
Branch: `kepler/29-feat/blueprint-planner-2` (the Kepler task worktree's branch, standing in for `feat/blueprints-ai-api`; it carries every commit of `kepler/29-feat/blueprint-planner` up to `c6cb152`, then the review's fixes). `dev` was recreated from `origin/master` for the release.

## Goal

Claude Code, working in another repo, can **read a plan as context** and
**edit it so it matches what was built**. It authenticates with a token the
owner mints on the Blueprints page. An open browser tab notices an AI edit.
Every accepted write, from the browser or the AI, is kept as a **revision**,
so a bad AI edit is a one-click revert, and the history names the token that
made it.

These are slices S4, S5 and S6 of `docs/design/blueprint-planner/README.md`.

## Decisions

Made by the owner:

- **Token model** (open issue 4, 2026-11-20): minted on the page, shown once,
  `bp_` prefix, stored as a SHA-256 hash, scoped read or write and optionally
  to one plan, revocable. Not chosen: one token in an env var, which only
  rotates on a redeploy.
- **What a revision is** (2026-11-28): consecutive **browser** saves within
  10 minutes of each other update one revision row, because the editor
  autosaves about 700 ms after every edit. Every AI write and every revert
  gets its own row and starts a new run. No cap and no pruning. Not chosen:
  a row per write (hundreds per editing session, at up to 1 MB each), or
  capping at the newest N per plan.
- **The rest of this plan's recommendations, taken as proposed**
  (2026-11-28). They follow.

Taken as recommended:

- **The AI addresses projects and plans by name**, under a prefix of its own:
  `/api/blueprints/ai/…`. Migration 025 made names unique for this reason, and
  the AI-view board uses names. A rename therefore changes the AI's URL, and
  the snippet says so. The browser's routes keep numeric ids. Not chosen: ids
  (an AI would need a lookup first), or sharing `/api/blueprints/{id}/{id}`
  (nginx could not rate-limit the AI without also throttling the editor's
  autosave).
- **Routes** (every one behind a token):
  - `GET /api/blueprints/ai/`: the projects and plans this token reaches.
  - `GET /api/blueprints/ai/{project}/outline.md`: every plan in the project
    that the token reaches.
  - `GET /api/blueprints/ai/{project}/{plan}/outline.md`: one plan.
  - `GET /api/blueprints/ai/{project}/{plan}.json`: the document without
    `layout`, with `ETag: "<rev>"`.
  - `PUT /api/blueprints/ai/{project}/{plan}.json`: needs write scope.
- **Refusals:**
  - `401` for a missing, malformed, unknown or revoked token. It is decided
    before any plan lookup, so it says nothing about what exists. The repo is
    public, so the routes are no secret, and a `404` would send Claude Code
    hunting for a wrong URL.
  - `403` for a read token that tries to write. The holder already knows the
    plan exists.
  - `404` for a plan or project the token does not reach, or that does not
    exist.
  - A session cookie never satisfies these routes: an owner cookie alone gets
    `401`. A bearer token never opens a page: the pages keep answering `404`
    to anyone but the owner's cookie. Issue #32's "404 for everyone else"
    reads as that second case.
- **A plan-scoped token** sees only its plan, in the index and in the project
  outline. If that plan is deleted, the token reaches nothing, and the panel
  says so.
- **The token itself:** `bp_` plus 32 base62 characters from `OsRng` (about
  190 bits). The panel shows the first 8 characters as its prefix. It is
  looked up by its SHA-256 hash under a UNIQUE index. Using a token sets
  `last_used_at`. Revoking sets `revoked_at`, and the row is kept, so history
  and the panel can still name it.
- **The token panel** is its own page, `GET /blueprints/tokens`, following the
  Tokens board. Mint and revoke are `RequireOwner` POSTs; everyone else gets
  a `404`. The mint answers with the page itself, the token shown once,
  `Cache-Control: no-store`. It is never a redirect, whose URL would put the
  secret in history and in access logs.
- **The JSON export keeps key order:** a port's place among its keys is its
  row. The top level is parsed as `IndexMap<String, Box<RawValue>>`, `layout`
  is dropped, and the rest is written back unchanged, byte for byte inside.
  Not chosen: turning on `serde_json`'s `preserve_order` for the whole crate.
- **The AI's PUT** goes through the same compare-and-set as the browser's save
  (`db::save_blueprint_plan`), with the same `428`, `412`, `400` and `413`.
  - It answers with the design's validation shape (`Plan.dc.html`,
    `validation()`): `{ rev, nodes, wires, dangling, mismatches, problems }`.
    Each problem names its graph, the wire, and why it dangles or which types
    differ.
- **Layout belongs to the server on an AI write:**
  - A `layout` in the AI's body is ignored, and the answer says so
    (`"notes"`).
  - The stored layout is spliced back in.
  - Positions of nodes that are gone are dropped.
  - Nodes the AI added get positions, in a column to the right of the
    existing ones.
  - An AI rename loses that node's position, because layout is keyed by
    name. The node lands in the new-node column.
  - The browser never places nodes when it loads a plan. That would be a save
    of its own, and the AI's next PUT would get a `412`.
- **The open tab notices by polling**, not SSE. A cookie-auth
  `GET /blueprints/{project}/{plan}/rev` (`OptionalOwner`, `404` to anyone
  else) answers `{ rev, by }`.
  - The tab asks when it gains focus, when it becomes visible, and every 15 s
    while it is visible.
  - It never asks while its own save is in flight.
  - A newer rev shows the existing "changed elsewhere" banner, with a variant
    for a tab that lost nothing, naming who saved it (from S6's history).
  - Its only action is still Reload.
- **nginx:** a `limit_req` zone on `/api/blueprints/ai/` only. The rate is
  set while building, loose enough for an AI's read, edit, write loop.
- **The `CLAUDE.md` snippet for other repos** is one committed file, which
  the token panel shows (`include_str!`). It covers:
  - the env var holding the token
  - read the outline first, and fetch the JSON only to edit
  - PUT with `If-Match`
  - on a `412`, re-fetch and redo the edit
  - names, not indexes
  - a rename changes the URL
- **Migrations:** `026` adds `blueprint_tokens` (S4) and `027` adds
  `blueprint_revisions` (S6). Both are `CREATE … IF NOT EXISTS`.
- **A revision row** holds:
  - the plan
  - the rev it reached
  - the payload
  - who wrote it: `browser`, a token (its id, *and its label copied onto the
    row*, so the history reads the same after a revoke), or `revert of rev N`
  - the counts
  - created and updated times
- **Revisions are written atomically:** the compare-and-set and the revision
  write are one transaction. Migration 027 backfills each existing plan's
  current state as its first revision, idempotently (`WHERE NOT EXISTS`), so
  the first AI edit after S6 still has a "before" to revert to. A new plan
  starts with a revision for rev 1. Deleting a plan or a project deletes its
  revisions in the same transaction.
- **Revert is an ordinary write.** It sends `If-Match` with the tab's rev,
  lands as a new rev whose payload is the old one, and can itself be
  reverted. It reloads the page after.
- **History is a third tab** on the plan page, beside Inspect and Outline. It
  is an Askama fragment, refreshed after each save as the outline is. Each
  row shows when, who, the counts, and "Revert to this".

## Guidelines

- **Read first:**
  - the repo's `CLAUDE.md`, especially the Blueprints route notes and the
    session extractors, where picking one is a security decision
  - `docs/design/blueprint-planner/README.md`: Storage and API, and Avoid
  - the boards `Tokens`, `AI-view` and `Changed-elsewhere` in
    `docs/design/blueprint-planner/canvas/`
  - `Plan.dc.html`'s `outlineMd()` and `validation()`: the exact outline.md
    format and the write answer's shape
  - `docs/manifests/2026-11-10-blueprints-editor.md`: what S1–S3 built, and
    its review findings on the autosave state machine
- **Set up the branch first.**
  - `dev` was deleted after #37. GitHub's delete-on-merge is off, so this was
    done by hand, against the convention in `docs/WORKTREES.md`.
  - Recreate `dev` from `origin/master`, then cut `feat/blueprints-ai-api`
    from `dev`.
  - Merge `origin/master` in first, if it has moved.
- **Match:**
  - the extractor pattern in `src/middleware.rs`
  - SQL in `db.rs` only, owner-scoped
  - Askama for the panel, the history and outline.md (from the same
    `Outline` that the HTML outline renders)
  - `hx-history="false"` on the token page, so htmx never snapshots a shown
    token into `localStorage`
  - `?v=` on assets
  - rem-only CSS under `body.site-dark`
  - S3's one-save-in-flight rule, and teardown on `htmx:beforeSwap`, which
    clears the poll timer too
- **New dependency:** `sha2`, already in `Cargo.lock` through other crates.
  The randomness is the `OsRng` that `pin.rs` reaches through argon2.
- **Avoid:**
  - a token in a query string
  - reading cookies in the token extractor
  - CORS headers on the AI routes
  - logging the `Authorization` header
  - a read-then-write anywhere on the save path
  - JSON Patch
  - letting the browser write layout on load
- **Review before the full gate**, scoped to what changed. This is new
  internet-facing auth and saved data. Check:
  - the extractor, and that a cookie can never satisfy it nor a token open a
    page
  - scope checks on every route, plan scope included
  - a token outlives its owner flag: the lookup joins `users` and requires
    `is_owner`
  - the shown-once paths: the response, history, cache, logs and the
    `TraceLayer` in `main.rs`
  - the transaction and its race test, which must show exactly one revision
    per save that lands
  - the layout merge's key order
  - the poll's race with the tab's own save

  The findings and their fixes go in Built.
- **Repo ritual:**
  - `.sqlx` regenerated after each migration
  - `CLAUDE.md`: the migration list, the Blueprints route notes, the new
    extractor and the test count
  - `/docs`' `SITE_MIGRATIONS` and `WORKSPACE_TESTS`
  - `docs/INVENTORY.md` 🚧 when the build starts
  - `docs/WORKTREES.md`'s Blueprints stream
- **Deploying:** the rate limit lives in `deploy/nginx.conf`, which is copied
  to the server by hand. The `deploying` skill covers the diff and copy. It is
  part of the release, not of the merge.

## Done when

- The owner mints a read token and a write token on `/blueprints/tokens`.
  Each is shown once. The list shows label, prefix, scope, plans, last used
  and created. Revoke works on the next request.
- With a read token, `curl` gets a project's `outline.md` and a plan's JSON
  with no layout and an `ETag`. A revoked token, a garbage token, an owner
  cookie alone, or a plan outside a token's scope is refused.
- With a write token, a PUT at the current rev lands and answers with the
  counts and problems. A stale rev gets `412` and changes nothing. A read
  token gets `403`.
- After an AI write, the canvas keeps every box where it was, and the new
  nodes sit in a column beside them.
- An open editor tab on that plan shows the "changed elsewhere" banner within
  about 15 s, or straight away when it gets focus. Reload shows the AI's
  version.
- The plan's History tab lists the AI's write under its token's label, and
  the browser's editing as runs. "Revert to this" restores an earlier state
  as a new rev, and that revert can be reverted.
- The snippet is on the token panel, ready to paste into another repo's
  `CLAUDE.md`.
- The nginx rate limit is in `deploy/nginx.conf`, and the security review is
  recorded in Built.

## Test it yourself

One round at the end, unless the owner asks for a midpoint after S4.

**Setup.** In the build's worktree:

1. `cp .env.example .env` and set a free port.
2. `cargo run` once, so the migrations create `portfolio.db`, then stop it.
3. Load the seed:
   `python3 -c "import sqlite3; sqlite3.connect('portfolio.db').executescript(open('scripts/seed-blueprints.sql').read())"`
   (there is no `sqlite3` CLI on this machine).
4. `cargo run` again.
5. Sign in as the owner: register a passkey at `/admin/register` from
   localhost, then `/admin/login`.

**Steps.** The exact `curl` lines go in Built.

1. Open `/blueprints/tokens`.
   - Mint `test-read` (read, all plans) and `test-write` (write, only
     `drawingportfolio / scratch`).
   - Each token shows once. Reload the page: it is gone, and only its prefix
     is listed.
2. `curl -H "Authorization: Bearer <test-read>" …/api/blueprints/ai/drawingportfolio/outline.md`
   - It returns the four plans.
   - `request-flow` reads "1 dangling · 1 mismatch", matching its page's
     outline.
3. Fetch `…/drawingportfolio/request-flow.json` with the read token.
   - There is no `layout`.
   - The `ETag` is the plan's rev.
   - Ports are in the same order as on the canvas.
4. Each of these is refused:
   - no header
   - `Bearer bp_nonsense`
   - the owner's session cookie with no bearer header
   - `test-write` on `request-flow`, which it does not reach
5. Open `scratch` in the browser and leave the tab open. PUT a document with
   two wired machines to `…/drawingportfolio/scratch.json` with `test-write`
   and `If-Match` set to the rev from a GET.
   - The answer shows the new rev, the counts and the problems.
   - The same PUT again gets `412`.
   - The read token gets `403`.
6. Back in the tab, within about 15 s or on focus, the banner says the plan
   changed elsewhere.
   - Reload shows the two machines placed beside each other, not stacked at
     the origin.
   - The boxes that were already there have not moved.
7. Open the History tab.
   - The AI's write is listed as `test-write`.
   - Revert to the revision before it: the plan is back.
   - Revert the revert: the AI's version is back.
8. Revoke `test-read` and repeat step 2: refused.
9. In a private window (signed out), or as a non-owner, `/blueprints/tokens`
   and the History fragment are `404`.

All test data is made up and lives in the local dev DB only.

## Built

*Written 2026-11-29, at handover.*

**What changed.** Branch `kepler/29-feat/blueprint-planner-2` (cut from
`kepler/29-feat/blueprint-planner` at `c6cb152`). Nothing is pushed.

- **S4, AI read** (`7ef8593`, `effef09`): migration 026 `blueprint_tokens`;
  `src/blueprint_token.rs` (mint and hash); the `BlueprintToken` extractor;
  the token panel at `/blueprints/tokens`; the AI routes under
  `/api/blueprints/ai/` in `src/routes/blueprint_ai.rs`.
- **S5, AI write** (`b97422e`, `1bdefd3`, `464bd5a`, `d1459e0`): the AI's PUT,
  `merge_layout`, `GET …/{plan}/rev`, the tab's poll (`mayPoll`,
  `pollVerdict`), the nginx `limit_req` zone (60r/m, burst 20, 429), and the
  snippet `docs/design/blueprint-planner/claude-md-snippet.md`.
- **S6, revisions** (`c4e8142`, `0136d08`, `18105c5`): migration 027
  `blueprint_revisions` and its backfill, the save and its revision in one
  transaction, the History tab, revert.
- `c6cb152`: the token list no longer widens the page on a phone (found by
  the smoke load).

**The review this plan requires** ran on 2026-11-29: nine reviewers, each
finding attacked by skeptics. It confirmed 27 findings (1 high, 8 medium, 18
low) and refuted one. One predated this branch and was live on `master`; it
ships first, as its own hotfix. The fixes have their own plan,
`docs/manifests/2026-11-29-blueprints-review-fixes.md`, whose Built lists
every finding, its fix and its independent check. The findings themselves
are kept outside the repo (the repo is public, and they hold working
reproductions).

**Smoke load** (headless Chrome, seeded dev DB): the token panel (shown once,
Copy, gone after Back and Reload), an AI write, the open tab's banner (14 s,
naming the token), new nodes in their own column, History and both reverts,
and the signed-out 404s. Re-run on the fixed branch by the independent
checkers (see the fixes plan).

**Full gate**, `./scripts/verify.sh` on `38340de`, after every fix (the
whole output is quoted in the fixes plan's Built): `VERIFY OK`, 1510 tests,
the board's 458 checks and the model's 486, and clippy's 20 `warning:`
lines, the same 18 distinct warnings as before. With `master`'s hotfix
follow-up merged back in, the branch has 1516 tests, which `CLAUDE.md` and
`/docs`' `WORKSPACE_TESTS` say.

**Done differently from the plan** (for the owner to confirm):

- The mint form defaults to **read** scope; the Tokens board has write
  checked.
- The token panel sits beside the rail, like the other owner pages, not
  full-width as on the board.
- On the AI's PUT a plan the token does not reach is a `404` before a read
  token's `403`, and a body whose merged text passes 1 MB is a `413`.
- A run of browser saves keeps only its **latest** state; a new plan's empty
  rev-1 row is moved forward by the first save within 10 minutes.
- Revisions written by SQL (the backfill, the seed) hold no counts; History
  counts them on read.
- The banner has four wordings (a refused save; unsent edits when the poll
  found a newer rev; nothing lost; a revert whose outcome is unknown) where
  the board draws one.
- The snippet names the env var `BLUEPRINTS_TOKEN` and the host
  `https://portfolio.dblo.net`.
- From the review fixes: a busy database is a `503` (the plan said nothing of
  it), the bare `/api/blueprints/ai` is a plain 404, and the write's problem
  lines show at most 120 characters of a type label.

**Noted and not acted on:**

- Each AI write puts its new nodes in a new column right of everything, so
  repeated one-node writes move the canvas rightwards.
- `deploy/nginx.conf` has not been through `nginx -t` (no nginx on the dev
  machine). It is copied to the server by hand at release, through the
  `deploying` skill.

**`curl` lines for Test it yourself.** With the server on `$P`, the read
token in `$READ` and the write token in `$WRITE`:

```sh
B=http://localhost:$P/api/blueprints/ai
# 2. the project's outline
curl -s -H "Authorization: Bearer $READ" $B/drawingportfolio/outline.md
# 3. a plan's JSON, headers included (ETag is the rev)
curl -si -H "Authorization: Bearer $READ" $B/drawingportfolio/request-flow.json
# 4. refused: no header, nonsense, a cookie alone, out of the token's reach
curl -si $B/drawingportfolio/outline.md | head -1
curl -si -H "Authorization: Bearer bp_nonsense" $B/drawingportfolio/outline.md | head -1
curl -si -b "session=<your session cookie>" $B/drawingportfolio/outline.md | head -1
curl -si -H "Authorization: Bearer $WRITE" $B/drawingportfolio/request-flow.json | head -1
# 5. the write: get the rev, PUT two wired machines, then the same PUT again
REV=$(curl -sI -H "Authorization: Bearer $WRITE" $B/drawingportfolio/scratch.json | tr -d '\r"' | awk -F': ' 'tolower($1)=="etag"{print $2}')
DOC='{"v":1,"root":"main","graphs":{"main":{"nodes":{"fetch":{"kind":"machine","out":{"rows":"Vec<Row>"}},"render":{"kind":"machine","in":{"rows":"Vec<Row>"}}},"wires":[["fetch.rows","render.rows"]]}}}'
curl -s -X PUT -H "Authorization: Bearer $WRITE" -H "If-Match: \"$REV\"" -H 'Content-Type: application/json' -d "$DOC" $B/drawingportfolio/scratch.json
curl -si -X PUT -H "Authorization: Bearer $WRITE" -H "If-Match: \"$REV\"" -H 'Content-Type: application/json' -d "$DOC" $B/drawingportfolio/scratch.json | head -1
curl -si -X PUT -H "Authorization: Bearer $READ" -H "If-Match: \"$REV\"" -H 'Content-Type: application/json' -d "$DOC" $B/drawingportfolio/scratch.json | head -1
```

(`test-write` is scoped to `scratch` only, so step 4's last line is its 404.)
