-- Made-up test data for /blueprints — local dev database only. Never load it
-- into production: the visitor demo is a committed file (include_str!), not a
-- row, and nothing here is real.
--
-- Load it with python3's sqlite3 module (there may be no sqlite3 CLI):
--   python3 -c "import sqlite3; sqlite3.connect('portfolio.db').executescript(open('scripts/seed-blueprints.sql').read())"
-- or, where the CLI exists:
--   sqlite3 portfolio.db < scripts/seed-blueprints.sql
--
-- Everything belongs to the owner (the one users row with is_owner = 1). It
-- makes two projects, the ones the design canvas's boards show:
--   drawingportfolio  five plans: request-flow (the demo's request flow),
--                     blueprint-planner (one dangling wire, a folded type
--                     label), sorting-board, scratch (empty), and csv-import
--                     (twelve boxes in one tall column, as an AI's write from
--                     scratch lands today, with a cycle and two unwired
--                     boxes: the plan to press Arrange on)
--   garden-sensor     no plans: the empty-project state
-- Re-running replaces the previous seed: it deletes the owner's projects of
-- those two names, their plans and those plans' revisions first.
--
-- Every seeded plan ends with one revision, its rev 1, as a plan made in the
-- app has (migration 027). The last statement here is that migration's own
-- backfill: plain SQL cannot count a document, so the counts are left NULL
-- and the History tab counts them when it reads the row.
BEGIN;
DELETE FROM blueprint_revisions WHERE plan_id IN (
  SELECT pl.id FROM blueprint_plans pl JOIN blueprint_projects p ON p.id = pl.project_id
  WHERE p.name IN ('drawingportfolio', 'garden-sensor') AND p.user_id = (SELECT id FROM users WHERE is_owner = 1));
DELETE FROM blueprint_plans WHERE project_id IN (
  SELECT id FROM blueprint_projects
  WHERE name IN ('drawingportfolio', 'garden-sensor') AND user_id = (SELECT id FROM users WHERE is_owner = 1));
DELETE FROM blueprint_projects
  WHERE name IN ('drawingportfolio', 'garden-sensor') AND user_id = (SELECT id FROM users WHERE is_owner = 1);
INSERT INTO blueprint_projects (user_id, name) SELECT id, 'drawingportfolio' FROM users WHERE is_owner = 1;
INSERT INTO blueprint_projects (user_id, name) SELECT id, 'garden-sensor' FROM users WHERE is_owner = 1;
INSERT INTO blueprint_plans (project_id, name, payload, rev)
  SELECT id, 'request-flow', '{"v":1,"root":"main","graphs":{"main":{"nodes":{"nginx":{"kind":"machine","status":"done","note":"TLS, static cache, body limit","in":{"https":"Request"},"out":{"req":"Request","static":"File"}},"router":{"kind":"machine","status":"done","note":"axum Router; ai routes to add","in":{"req":"Request"},"out":{"page":"Request","api":"Request","ai":"Request"}},"session":{"kind":"machine","status":"done","note":"AuthSession, RequireOwner","in":{"req":"Request"},"out":{"viewer":"Viewer"}},"token_gate":{"kind":"machine","status":"planned","note":"bp_ token to scope; never a cookie","in":{"bearer":"Header"},"out":{"scope":"Scope"}},"handler":{"kind":"machine","status":"done","note":"one effective viewer","in":{"req":"Request","viewer":"Viewer"},"out":{"query":"Filter","view":"Page"}},"db":{"kind":"blueprint","status":"done","graph":"db","note":"SQLite via sqlx","in":{"query":"Filter"},"out":{"rows":"Vec<Post>","plan":"PlanDoc"}},"render":{"kind":"machine","status":"done","note":"Askama, htmx fragments","in":{"rows":"Vec<Post>","view":"Page"},"out":{"html":"Html"}},"exporter":{"kind":"machine","status":"idea","note":"outline.md + JSON, no layout","in":{"plan":"PlanDoc","scope":"Scope"},"out":{"outline":"Markdown"}}},"wires":[["nginx.req","router.req"],["router.page","session.req"],["router.api","session.req"],["router.page","handler.req"],["session.viewer","handler.viewer"],["handler.query","db.query"],["handler.view","render.view"],["db.rows","render.rows"],["router.ai","token_gate.bearer"],["token_gate.scope","exporter.scope"],["db.plan","exporter.plan"],["exporter.outline","claude.context"]]},"db":{"nodes":{"pool":{"kind":"machine","status":"done","note":"one pool in AppState","in":{},"out":{"conn":"Pool"}},"posts":{"kind":"machine","status":"done","note":"posts, tags, collections","in":{"conn":"Pool"},"out":{"rows":"Vec<Post>"}},"plans":{"kind":"machine","status":"planned","note":"payload stored whole","in":{"conn":"Pool"},"out":{"plan":"PlanDoc"}}},"wires":[["pool.conn","posts.conn"],["pool.conn","plans.conn"]]}},"layout":{"main/nginx":[1,6],"main/router":[13,5],"main/session":[25,12],"main/token_gate":[25,22],"main/handler":[39,3],"main/db":[52,10],"main/render":[69,2],"main/exporter":[69,19],"db/pool":[1,2],"db/posts":[13,1],"db/plans":[13,9]}}', 1
  FROM blueprint_projects WHERE name = 'drawingportfolio' AND user_id = (SELECT id FROM users WHERE is_owner = 1);
INSERT INTO blueprint_plans (project_id, name, payload, rev)
  SELECT id, 'blueprint-planner', '{"v":1,"root":"main","graphs":{"main":{"nodes":{"editor":{"kind":"machine","status":"building","in":{"doc":"PlanDoc","rev":"Rev"},"out":{"save":"PlanDoc"},"note":"the canvas, undo, autosave"},"model":{"kind":"machine","status":"done","in":{"doc":"PlanDoc"},"out":{"checked":"PlanDoc","counts":"Summary"},"note":"blueprint-model.js, node-tested"},"save_api":{"kind":"machine","status":"building","in":{"doc":"PlanDoc","if_match":"Rev"},"out":{"rev":"Rev","counts":"Summary"},"note":"PUT with If-Match; 412 when stale"},"store":{"kind":"machine","status":"done","in":{"doc":"PlanDoc"},"out":{"doc":"PlanDoc","rev":"Rev"},"note":"payload stored whole"},"outline":{"kind":"machine","status":"done","in":{"doc":"plandoc"},"out":{"html":"Html"},"note":"Askama, beside the canvas"},"ai_read":{"kind":"machine","status":"idea","in":{"doc":"PlanDoc","token":"Token"},"out":{"md":"Markdown"},"note":"outline.md behind a token"}},"wires":[["editor.save","model.doc"],["model.checked","save_api.doc"],["store.doc","outline.doc"],["store.doc","ai_read.doc"],["store.rev","save_api.if_match"],["tokens.scope","ai_read.token"]]}},"layout":{"main/editor":[1,2],"main/model":[20,2],"main/save_api":[42,2],"main/store":[20,16],"main/outline":[64,4],"main/ai_read":[64,18]}}', 1
  FROM blueprint_projects WHERE name = 'drawingportfolio' AND user_id = (SELECT id FROM users WHERE is_owner = 1);
INSERT INTO blueprint_plans (project_id, name, payload, rev)
  SELECT id, 'sorting-board', '{"v":1,"root":"main","graphs":{"main":{"nodes":{"paste":{"kind":"machine","status":"done","in":{},"out":{"plan":"SortPlan"},"note":"the generated JSON, pasted in"},"board":{"kind":"machine","status":"done","in":{"plan":"SortPlan","rules":"VanRules"},"out":{"action":"Action"}},"log":{"kind":"machine","status":"done","in":{"action":"Action"},"out":{"board":"BoardState"},"note":"append-only, (session, seq)"},"rules":{"kind":"machine","status":"planned","in":{},"out":{"rules":"VanRules"}}},"wires":[["paste.plan","board.plan"],["rules.rules","board.rules"],["board.action","log.action"]]}},"layout":{"main/paste":[1,2],"main/rules":[1,14],"main/board":[22,6],"main/log":[44,6]}}', 1
  FROM blueprint_projects WHERE name = 'drawingportfolio' AND user_id = (SELECT id FROM users WHERE is_owner = 1);
INSERT INTO blueprint_plans (project_id, name, payload, rev)
  SELECT id, 'scratch', '{"v":1,"root":"main","graphs":{"main":{"nodes":{},"wires":[]}},"layout":{}}', 1
  FROM blueprint_projects WHERE name = 'drawingportfolio' AND user_id = (SELECT id FROM users WHERE is_owner = 1);
INSERT INTO blueprint_plans (project_id, name, payload, rev)
  SELECT id, 'csv-import', '{"v":1,"root":"main","graphs":{"main":{"nodes":{"summary":{"kind":"machine","status":"planned","note":"what landed, what was skipped","in":{"saved":"Count","errors":"Vec<ParseError>"},"out":{"html":"Html"}},"upload":{"kind":"machine","status":"done","note":"file picker, 2 MB cap","in":{},"out":{"file":"Csv"}},"writer":{"kind":"machine","status":"planned","note":"one transaction per import","in":{"entries":"Vec<Entry>"},"out":{"saved":"Count"}},"catalog":{"kind":"machine","status":"done","note":"the shared food catalog","in":{},"out":{"foods":"Catalog"}},"parse":{"kind":"machine","status":"building","note":"csv crate, header row required","in":{"csv":"Csv"},"out":{"rows":"Vec<Row>","errors":"Vec<ParseError>"}},"toast":{"kind":"machine","status":"idea","note":"","in":{"html":"Html"},"out":{}},"review":{"kind":"machine","status":"idea","note":"rows a person has to look at","in":{"bad":"Vec<Row>","unknown":"Vec<Row>","errors":"Vec<ParseError>"},"out":{"fixed":"Vec<Row>"}},"validate":{"kind":"machine","status":"building","note":"dates, grams, slot names","in":{"rows":"Vec<Row>","fixed":"Vec<Row>"},"out":{"ok":"Vec<Row>","bad":"Vec<Row>"}},"dedupe":{"kind":"machine","status":"planned","note":"same day + food + grams","in":{"rows":"Vec<Row>"},"out":{"rows":"Vec<Row>"}},"match_foods":{"kind":"machine","status":"planned","note":"name to catalog id, fuzzy","in":{"rows":"Vec<Row>","foods":"Catalog"},"out":{"entries":"Vec<Entry>","unknown":"Vec<Row>"}},"rate_limit":{"kind":"machine","status":"idea","note":"one import a minute per user","in":{},"out":{}},"undo_import":{"kind":"machine","status":"idea","note":"delete by import id","in":{},"out":{}}},"wires":[["upload.file","parse.csv"],["parse.rows","validate.rows"],["parse.errors","review.errors"],["validate.ok","dedupe.rows"],["validate.bad","review.bad"],["dedupe.rows","match_foods.rows"],["catalog.foods","match_foods.foods"],["match_foods.entries","writer.entries"],["match_foods.unknown","review.unknown"],["review.fixed","validate.fixed"],["writer.saved","summary.saved"],["parse.errors","summary.errors"],["summary.html","toast.html"]]}},"layout":{"main/summary":[0,0],"main/upload":[0,11],"main/writer":[0,22],"main/catalog":[0,33],"main/parse":[0,44],"main/toast":[0,55],"main/review":[0,66],"main/validate":[0,77],"main/dedupe":[0,88],"main/match_foods":[0,99],"main/rate_limit":[0,110],"main/undo_import":[0,121]}}', 1
  FROM blueprint_projects WHERE name = 'drawingportfolio' AND user_id = (SELECT id FROM users WHERE is_owner = 1);
INSERT INTO blueprint_revisions (plan_id, rev, payload, author, created_at, updated_at)
  SELECT pl.id, pl.rev, pl.payload, 'browser', pl.updated_at, pl.updated_at
  FROM blueprint_plans pl
  WHERE NOT EXISTS (SELECT 1 FROM blueprint_revisions r WHERE r.plan_id = pl.id AND r.rev = pl.rev);
COMMIT;
