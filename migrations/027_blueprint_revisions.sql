-- Migration 027: Blueprints — every accepted write, kept as a revision.
--
-- A plan has two writers, the browser's editor and an AI holding a token, and
-- the AI's edit arrives while nobody is looking. This table is what makes a
-- bad one a one-click revert: each row is the whole document as it stood at
-- one rev, with who wrote it.
--
-- `author` says who:
--   'browser'  the editor in a signed-in tab
--   'token'    an AI's PUT. `token_id` is the blueprint_tokens row, and
--              `token_label` is that token's label COPIED here, so the history
--              reads the same after the token is revoked or relabelled.
--   'revert'   "Revert to this" in the History tab. `reverted_rev` is the rev
--              whose payload was put back.
--
-- The editor autosaves about 700 ms after every edit, so a row per browser
-- save would be hundreds of rows a session, each up to 1 MB. Consecutive
-- browser saves within 10 minutes of each other therefore share ONE row: the
-- save moves that row's `rev`, `payload`, counts and `updated_at` forward.
-- `created_at` stays where the run began. Every AI write and every revert
-- gets a row of its own, which also ends the browser's run. There is no cap
-- and no pruning.
--
-- The row is written in the same transaction as the compare-and-set on
-- `blueprint_plans` (db::save_blueprint_plan), so a save that lands has
-- exactly one revision at its rev and a stale save has none. UNIQUE
-- (plan_id, rev) states that in the schema as well.
--
-- The counts (`nodes`, `wires`, `dangling`, `mismatches`) are what the
-- History tab shows beside each row. They are NULL only on rows written by
-- plain SQL (the backfill below, scripts/seed-blueprints.sql), which cannot
-- count a document; the history counts those from the payload when it reads
-- them.
--
-- No foreign keys, as in 025: deleting a plan or a project deletes its
-- revisions in the same transaction (db::delete_blueprint_plan / _project).
--
-- CREATE ... IF NOT EXISTS, and the backfill is guarded by NOT EXISTS, so
-- this file is self-idempotent and run_migrations() calls it with .expect().

CREATE TABLE IF NOT EXISTS blueprint_revisions (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    plan_id INTEGER NOT NULL,
    rev INTEGER NOT NULL,
    payload TEXT NOT NULL,
    author TEXT NOT NULL CHECK (author IN ('browser', 'token', 'revert')),
    token_id INTEGER,
    token_label TEXT,
    reverted_rev INTEGER,
    nodes INTEGER,
    wires INTEGER,
    dangling INTEGER,
    mismatches INTEGER,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at TEXT NOT NULL DEFAULT (datetime('now')),
    UNIQUE (plan_id, rev)
);

-- The backfill: a plan with no revision at its current rev gets its current
-- state as one, so the next AI edit still has a "before" to revert to. That
-- is every plan from before this migration, and also a plan saved by an
-- older binary after it ran (a rollback): it has revisions, but none of its
-- current state. It is dated by the plan's own last save. In normal running
-- every save writes its revision in its own transaction, so on every boot
-- after the first this inserts nothing.
INSERT INTO blueprint_revisions (plan_id, rev, payload, author, created_at, updated_at)
SELECT pl.id, pl.rev, pl.payload, 'browser', pl.updated_at, pl.updated_at
FROM blueprint_plans pl
WHERE NOT EXISTS (
    SELECT 1 FROM blueprint_revisions r WHERE r.plan_id = pl.id AND r.rev = pl.rev
);
