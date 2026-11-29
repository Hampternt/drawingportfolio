-- Migration 026: Blueprints — the tokens an AI reads and edits plans with.
--
-- The owner mints a token on /blueprints/tokens and pastes it into another
-- repo's .env. Claude Code then sends it as `Authorization: Bearer bp_…` to
-- the routes under /api/blueprints/ai/. Those routes take nothing else: a
-- session cookie never satisfies them, and a token never opens a page.
--
-- The token itself is never stored. `token_hash` is its SHA-256 in hex, and
-- the lookup is by that hash under the UNIQUE index. A token is 32 random
-- base62 characters (about 190 bits), so a plain fast hash is enough: there
-- is no short secret here for a slow hash to protect. `prefix` is the first
-- 8 characters, kept readable so the panel can tell tokens apart.
--
-- `scope` is 'read' or 'write'; write also allows the PUT (slice S5).
-- `plan_id` NULL means every plan of the owner; otherwise the one
-- `blueprint_plans.id` this token reaches. Plan ids are AUTOINCREMENT and so
-- never reused: a token scoped to a deleted plan reaches nothing, and its
-- row is kept so the panel can say so.
--
-- `user_id` is who minted it. The lookup joins `users` and requires
-- `is_owner`, so a token stops working the moment its user is not the owner.
--
-- `revoked_at` is set rather than the row deleted, so the panel (and the
-- revision history of slice S6) can still name a token after it is revoked.
-- No foreign keys, as in 025: the pool does not turn `PRAGMA foreign_keys` on.
--
-- CREATE ... IF NOT EXISTS, so this file is self-idempotent and
-- run_migrations() calls it with .expect().

CREATE TABLE IF NOT EXISTS blueprint_tokens (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id INTEGER NOT NULL,
    label TEXT NOT NULL,
    prefix TEXT NOT NULL,
    token_hash TEXT NOT NULL UNIQUE,
    scope TEXT NOT NULL CHECK (scope IN ('read', 'write')),
    plan_id INTEGER,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    last_used_at TEXT,
    revoked_at TEXT
);
