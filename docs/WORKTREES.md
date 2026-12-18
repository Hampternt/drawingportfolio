# Worktrees, branches and work streams

The live index. **This file lives on `master` so it is always reachable.**
Update it when a stream starts, lands or is abandoned. Dated forensic records
(what happened during a cleanup or merge) go in `docs/HANDOFF-<date>.md`
files, not here — the detailed histories of the 2026-08 streams were trimmed
from this file on 2026-08-12; `git log docs/WORKTREES.md` recovers them.

## Conventions

- **Worktrees live outside the repo**, as siblings under
  `~/projects/drawingportfolio.worktrees/<name>`. Not in `.claude/worktrees/`
  — that is for short-lived session worktrees the harness offers to delete.
- **`dev` is the staging branch** (decision 2026-08-13): it tracks `master`
  and is where changes accumulate before merging into `master`. Merge
  `dev → master` locally to release; `dev` is never deleted after a merge.
  **Exception:** the Hub/Admin/CV/docs container (`feat/portfolio-review`)
  merges straight into `master` (its ruling D11, 2026-10-05), as #20 and #24
  did.
- **Branch names say what the work is**: `feat/<stream>` for feature streams,
  `fix/<thing>` for single fixes.
- **The worktree directory is named after the branch** minus the `feat/`
  prefix, so `git worktree list` and `git branch` line up by eye.
- Before deleting a branch that looks stale: `git diff master...<branch>`,
  then check the files it names exist on `master`. Commit counts measure
  divergence; only content measures loss.

## Streams

- **Blueprints S7, the arranger** (`kepler/43-feat/research-task-approach`,
  Kepler worktree
  `~/kepler/drawingportfolio-43-feat-research-task-approach-bd71b17d`;
  merges → `dev`) — **LANDED** in `dev` 2026-12-14 (#48) on the owner's go;
  `dev → master` is the release.
  Plan: `docs/manifests/2026-12-06-blueprints-auto-arrange.md`.
- **Blueprints S8 + S9, AI placement and groups**
  (`kepler/42-feat/auto-arrange-graph-boxes`, Kepler worktree
  `~/kepler/drawingportfolio-42-feat-auto-arrange-graph-boxes-bd71b17d`;
  merges → `dev`) — **LANDED** in `dev` 2026-12-14 (#49) on the owner's go;
  `dev → master` is the release. One branch
  for both slices (the owner's go, 2026-12-13); the sub-issue worktrees for
  #43–#45 are not used. Same plan.
- **Blueprints #38, port presses and machine double-click**
  (`kepler/38-feat/blueprint-presses-double-click`, Kepler worktree
  `~/kepler/drawingportfolio-38-feat-blueprint-presses-double-click-bd71b17d`;
  merges → `dev`) — **LANDED** in `dev` 2026-12-13 (#47), on the owner's go
  before their walkthrough; `dev → master` is the release.
  Plan: `docs/manifests/2026-12-13-blueprints-polish.md`. The sibling
  `kepler/38-feat/blueprint-visual-feedback-polish` holds nothing of its own.
- **Blueprints part 2** (`kepler/29-feat/blueprint-planner-2`, the Kepler
  task worktree's branch, standing in for the planned `feat/blueprints-ai-api`)
  — S4–S6 **LANDED** 2026-11-29 (`dev → master`, after the owner's go): the AI
  read and write API behind minted tokens, and revisions. Plans:
  `docs/manifests/2026-11-28-blueprints-ai-api.md` and
  `docs/manifests/2026-11-29-blueprints-review-fixes.md`; tracking issue #31.
  `dev` was recreated from `origin/master` for this release (it had been
  deleted by hand after #37); keep it.
- **Blueprints part 1** (`kepler/feat/blueprints-editor`) — S0–S3 **LANDED**
  via #37 (`dev → master`, 2026-11-21). Plan:
  `docs/manifests/2026-11-10-blueprints-editor.md`; epic #29.
- **`feat/portfolio-review`** (worktree
  `~/projects/drawingportfolio.worktrees/portfolio-review`; merges → `master`):
  the live continuation of `feat/hub-admin-cv-docs`, working from the review
  mapped in `docs/handoffs/2026-09-27-portfolio-review.md`. Steps 1–2 —
  rulings 2–4 recorded and Pack 2b (the hub follow-up) — **LANDED** via
  Hampternt/drawingportfolio#24 (2026-10-04). Pack 7 (`/docs` and the README)
  **LANDED** via #26 (2026-10-05). The stream stays open for the
  handoff's later steps. Ledger: `docs/manifests/2026-09-08-hub-admin-cv-docs.md`.
- **`feat/hub-admin-cv-docs`** — Packs 1 (shared shell), 2 (Hub) and 6 (CV)
  **LANDED** via Hampternt/drawingportfolio#20 (squashed). Packs 3, 4, 5 and 7
  not started; the work continues on `feat/portfolio-review` above. The
  pre-squash history is kept in the **local-only** tag
  `archive/hub-admin-cv-docs` — never push it (public repo; a pushed tag
  re-published scrubbed history once).
- **`claude/last-call-game-overhaul-2laeqa`** — Last Call engine overhaul
  (real decks, five non-numeric effect systems, the round resolution report)
  **LANDED** via Hampternt/drawingportfolio#13 (2026-10-31), ahead of the
  owner's walkthrough — its *Test it yourself* section is the to-do. Manifest:
  `docs/manifests/2026-08-23-last-call-engine-overhaul.md`. The new cards
  stay at `copies: 0` until their pickers exist — `drinkinggame/ENGINE.md`
  lists what is left.
- **Backroom** (`claude/secret-hitler-game-jg8xqs`) — **LANDED** via
  Hampternt/drawingportfolio#15. Manifest: `docs/manifests/2026-09-07-backroom.md`.
  The drinking variant ("Secret Sippler") remains a later mode, constrained by
  the leaderboard role-oracle finding in the manifest and in `sh_theme.rs`.
  Branch deleted 2026-10-03.
- **Sorting & Loading Assistant** (`claude/crate-counting-android-app-ewwc19`)
  — **LANDED** via Hampternt/drawingportfolio#14: the `/sorting` section.
  The loading rules are one copy with three consumers —
  `static/sorting-{runtime,model,board}.js` and `templates/sorting/markup/` are
  the app's; `docs/design/sorting-live/` and `docs/design/van-loading-board/`
  are built from them, and `./scripts/verify.sh` runs their checks. Branch
  deleted 2026-10-03.
- **`feat/last-call-refinement`** — **CLOSED 2026-08-29**, branch deleted
  (fully merged; first batch — clock removal, beat restructure, test play
  mode, screen declutter + installable app — hit `master` 2026-08-13).
  The Reveal/Resolve visual passes and the table-screen card-play design
  remain unstarted; recreate a branch from `dev` when they resume.
- **`feat/lc-challenge-cards`** — Pack 1 (engine, vote flow, bare UI)
  **merged**; branch deleted 2026-10-03 with nothing unmerged. The rest of the container is in the manifest — recreate
  a branch from `dev` when it resumes. Manifest: `docs/manifests/2026-08-14-lc-challenge-cards.md`.
- **`feat/fitness-today-overhaul`** — **LANDED** (merged to `dev` 2026-08-18,
  since released to `master`). Rebuilt the `/fitness` Today screen from the
  design handoff in `docs/design/fitness-today-overhaul/`: one-tap quantity
  fractions on the logged row, one-tap re-logging and batch meals, day-level
  macro composition, phone layout with a bottom action bar. Manifest with
  ledgers, walkthroughs and four recorded deviations:
  `docs/manifests/2026-08-17-fitness-today-overhaul.md`. Branch and worktree
  removed 2026-08-29; the decoy harness session worktree
  (`claude/fitness-tracker-multi-user-54fb9b`, cherry-picked older copies of
  the docs commits) was verified superseded and deleted with its branch.
- **`feat/multi-user-fitness`** — **LANDED 2026-08-17**, merged `dev → master`
  and deployed. Multi-user container: several people each with their own
  fitness log over a shared food catalog, logging in by name + PIN alongside
  the owner's passkeys; art-portfolio admin became a grantable permission
  rather than a synonym for "logged in". All four packs complete; the manifest
  `docs/manifests/2026-08-16-multi-user-fitness.md` holds the ledgers, the
  populated-database upgrade test and the no-rollback note. Branch and
  worktree removed 2026-08-29.
  Deploy-time discovery worth carrying forward: the server's nginx config was
  still the 2026-07-28 file and carried `listen [::]` lines the repo had
  dropped in April — read the `deploying` skill before copying `nginx.conf`.

## Reminders

- **Artportfolio slices 4–5 remain scoped** in the slice-1 spec
  (`docs/superpowers/specs/2026-08-09-artportfolio-visual-layer-design.md`):
  slice 4 is the multi-upload tray (must return the `#art-head-label` OOB
  fragment alongside each new card, fixing the stale-head debt), slice 5 is
  select mode + batch actions. A fresh worktree has no `.env` — sqlx macros
  need `export DATABASE_URL=sqlite:portfolio.db` whenever queries change.
- **Rail counts going stale after a card edit** is slice 3's accepted
  trade-off, not slice-4 debt. Residual slice-3 minors (parked with rulings):
  OOB swap resets a half-typed new-collection input; keyboard focus lost to
  `<body>` when a rail pill's own swap destroys it; collection create/delete
  responses render the rail with `PostFilter::default()`; `patch_post` runs
  caption+tags non-atomically; one tie-order-dependent test; no unknown-id
  404 test on the two GET fragment routes.
- ~~Two orphaned stashes need a human decision.~~ **Resolved 2026-08-12** —
  both inspected and dropped. `stash@{1}` was a 7-line pre-dependency
  `Cargo.lock`. `stash@{0}`'s 1109 insertions were an uncommitted `cargo fmt`
  pass (verified by reproducing it: base commit + `cargo fmt` matched 10 of
  11 files exactly) plus one rejected experiment — making the nutrition
  routes public via `OptionalAuth`, the opposite of the 2026-08-01
  session-gating decision that shipped.
- **`.superpowers/sdd/` destroys its own ledgers**: its `.gitignore` is `*`,
  so SDD progress files are worktree-local and die with worktree cleanup —
  no ledger survives for any completed plan. Commit ledgers or store them
  outside the repo before the next SDD run.
- **One manual browser check owed** (Last Call, plan A-vis checkpoint 2):
  open `/lastcall/preview`, press every REPLAY, watch a flight travel, then
  repeat under emulated `prefers-reduced-motion: reduce`. Needs human eyes —
  automation tabs background and freeze animations. Five minutes.
- **Never accept a bare `cargo test`** — it runs 219 of 744 tests (root
  `Cargo.toml` is both package and workspace root). `./scripts/verify.sh`
  is the gate; details in CLAUDE.md.
