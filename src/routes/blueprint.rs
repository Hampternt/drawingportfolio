//! Blueprints (`/blueprints`): a factory-game-style canvas for planning code.
//!
//! The owner keeps projects, each project holds plans, and a plan is a graph
//! of machines with typed ports joined by wires. Everyone else gets one
//! read-only demo plan, the site's own request flow. Plan and decisions:
//! `docs/manifests/2026-11-10-blueprints-editor.md`; design:
//! `docs/design/blueprint-planner/README.md`.
//!
//! **Who reaches what.** This is the security-relevant part:
//!
//! - `GET /blueprints` asks [`OptionalOwner`]: the owner gets their projects,
//!   everyone else (signed out, a plain member, a *granted admin*) gets the
//!   demo. Never [`crate::middleware::OptionalAdmin`], which says yes to any
//!   granted admin.
//! - Every other page names a project or plan id, and answers `404` to anyone
//!   but the owner, signed in or not. Never `403`, never a login redirect:
//!   both would confirm the id exists.
//! - Every write is [`RequireOwner`]. A signed-out write is sent to log in,
//!   a signed-in non-owner gets `404`.
//! - Ids come from the path, and every query in `db.rs` is scoped to the
//!   owner's user id as well, so an id that is not theirs behaves exactly like
//!   one that does not exist.
//!
//! Every accepted save is kept as a revision (`blueprint_revisions`, written
//! by `db::save_blueprint_plan` in the save's own transaction). The History
//! tab lists them, and a revert is one more save: the owner's, with
//! `If-Match`, landing as a new rev.
//!
//! The demo is a committed file loaded with `include_str!`. It is never
//! seeded into the database, so it cannot be edited by anyone.
//!
//! Two neighbours share this section. [`super::blueprint_tokens`] is the
//! owner's token panel at `/blueprints/tokens`, and [`super::blueprint_ai`]
//! is what those tokens open, under `/api/blueprints/ai/`. Nothing in this
//! file accepts a token: every extractor here reads the session cookie.

use crate::{
    blueprint_doc::{self, Outline, Summary},
    blueprint_layout, db,
    middleware::{db_unavailable, OptionalAdmin, OptionalOwner, RequireOwner},
    models::{
        BlueprintAuthor, BlueprintNameOutcome, BlueprintPlanSummary, BlueprintProject,
        BlueprintRevision, BlueprintSaveOutcome, UserId,
    },
    AppState,
};
use askama::Template;
use axum::{
    body::Bytes,
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post, put},
    Form, Json, Router,
};
use serde::Deserialize;
use std::sync::Arc;

/// The visitor demo: the site's own request flow. Committed once and never
/// seeded, so nothing can write to it.
pub(super) const DEMO_PLAN: &str =
    include_str!("../../docs/design/blueprint-planner/demo-plan.json");

/// Makes JSON safe inside `<script type="application/json">`. The browser
/// never runs it, but it does look for `</script` to end the element, and port
/// types are full of angle brackets (`Vec<Post>`). The escapes are still the
/// same string once `JSON.parse` reads them.
fn script_safe(json: &str) -> String {
    json.replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
}

pub(super) fn not_found() -> Response {
    StatusCode::NOT_FOUND.into_response()
}

/// A path id. Anything that is not a positive number is a 404 like any other
/// id that does not exist, rather than the 400 a typed `Path<i64>` would give.
pub(super) fn path_id(s: &str) -> Option<i64> {
    s.parse::<i64>().ok().filter(|n| *n > 0)
}

// ── The rail ────────────────────────────────────────────────────────────────

/// One project in the left rail, with its plans when it is the open one.
pub struct RailProject {
    pub id: i64,
    pub name: String,
    pub count: i64,
    pub open: bool,
    /// The project's own page is the one showing (not one of its plans).
    pub current: bool,
    pub plans: Vec<RailPlan>,
}

pub struct RailPlan {
    pub id: i64,
    pub name: String,
    pub rev: i64,
    pub current: bool,
}

pub(super) async fn rail(
    state: &AppState,
    owner: UserId,
    open_project: Option<i64>,
    current_plan: Option<i64>,
) -> Vec<RailProject> {
    let projects = db::list_blueprint_projects(&state.pool, owner).await;
    let plans = db::list_blueprint_plans(&state.pool, owner).await;
    projects
        .into_iter()
        .map(|p| {
            let open = Some(p.id) == open_project;
            RailProject {
                plans: plans
                    .iter()
                    .filter(|pl| open && pl.project_id == p.id)
                    .map(|pl| RailPlan {
                        id: pl.id,
                        name: pl.name.clone(),
                        rev: pl.rev,
                        current: Some(pl.id) == current_plan,
                    })
                    .collect(),
                id: p.id,
                name: p.name,
                count: p.plans,
                current: open && current_plan.is_none(),
                open,
            }
        })
        .collect()
}

/// What a create or rename that went wrong says, picked by the `?error=`
/// code the redirect carries. A code, not the sentence, so the URL cannot be
/// made to print arbitrary text on the page.
fn error_text(code: Option<&str>) -> &'static str {
    match code {
        Some("name") => "A name is lower case letters, digits and dashes, up to 64 characters.",
        Some("taken") => "That name is already taken here.",
        _ => "",
    }
}

#[derive(Deserialize, Default)]
pub struct PageQuery {
    /// `?visitor=1`: the owner previews what everyone else sees.
    visitor: Option<String>,
    error: Option<String>,
}

// ── Templates ───────────────────────────────────────────────────────────────

/// The read-only demo every visitor gets.
#[derive(Template)]
#[template(path = "blueprint/demo.html")]
struct DemoTemplate {
    /// base.html reads this for the header's admin button.
    is_admin: bool,
    /// The owner is previewing the demo: offer the way back.
    preview: bool,
    /// Always false: the keys help lists only what the demo can do.
    editable: bool,
    doc_json: String,
    outline: Outline,
}

/// The owner's landing page: the rail and the new-project form.
#[derive(Template)]
#[template(path = "blueprint/home.html")]
struct HomeTemplate {
    is_admin: bool,
    rail: Vec<RailProject>,
    error: &'static str,
}

#[derive(Template)]
#[template(path = "blueprint/project.html")]
struct ProjectTemplate {
    is_admin: bool,
    rail: Vec<RailProject>,
    project: BlueprintProject,
    plans: Vec<BlueprintPlanSummary>,
    error: &'static str,
}

#[derive(Template)]
#[template(path = "blueprint/plan.html")]
struct PlanTemplate {
    is_admin: bool,
    rail: Vec<RailProject>,
    project: BlueprintProject,
    plan_name: String,
    rev: i64,
    /// Whether the canvas edits and saves: always, for the owner's own plan.
    /// The template keeps the flag so the keys help and the toolbar can say
    /// what this page can do.
    editable: bool,
    /// Where the editor PUTs the document.
    save_url: String,
    /// Where the editor fetches the outline from after a save.
    outline_url: String,
    /// Where the open tab asks whether the plan changed elsewhere.
    rev_url: String,
    /// Where the editor fetches the History tab from after a save.
    history_url: String,
    /// Where the Arrange button posts the document to be laid out.
    arrange_url: String,
    history: HistoryTemplate,
    summary: Summary,
    doc_json: String,
    outline: Outline,
}

// ── Pages ───────────────────────────────────────────────────────────────────

fn demo_page(is_admin: bool, preview: bool) -> Response {
    let doc = blueprint_doc::parse(DEMO_PLAN).expect("the committed demo plan is valid");
    Html(
        DemoTemplate {
            is_admin,
            preview,
            editable: false,
            doc_json: script_safe(DEMO_PLAN),
            outline: blueprint_doc::outline(&doc),
        }
        .render()
        .unwrap(),
    )
    .into_response()
}

async fn index(
    OptionalOwner(owner): OptionalOwner,
    OptionalAdmin(is_admin): OptionalAdmin,
    State(state): State<Arc<AppState>>,
    Query(q): Query<PageQuery>,
) -> Response {
    let Some(owner) = owner.filter(|_| q.visitor.is_none()) else {
        return demo_page(is_admin, owner.is_some());
    };
    Html(
        HomeTemplate {
            is_admin: true,
            rail: rail(&state, owner, None, None).await,
            error: error_text(q.error.as_deref()),
        }
        .render()
        .unwrap(),
    )
    .into_response()
}

async fn project_page(
    OptionalOwner(owner): OptionalOwner,
    State(state): State<Arc<AppState>>,
    Path(project): Path<String>,
    Query(q): Query<PageQuery>,
) -> Response {
    let (Some(owner), Some(pid)) = (owner, path_id(&project)) else {
        return not_found();
    };
    let Some(project) = db::get_blueprint_project(&state.pool, pid, owner).await else {
        return not_found();
    };
    let plans = db::list_blueprint_plans(&state.pool, owner)
        .await
        .into_iter()
        .filter(|p| p.project_id == pid)
        .collect();
    Html(
        ProjectTemplate {
            is_admin: true,
            rail: rail(&state, owner, Some(pid), None).await,
            project,
            plans,
            error: error_text(q.error.as_deref()),
        }
        .render()
        .unwrap(),
    )
    .into_response()
}

async fn plan_page(
    OptionalOwner(owner): OptionalOwner,
    State(state): State<Arc<AppState>>,
    Path((project, plan)): Path<(String, String)>,
) -> Response {
    let (Some(owner), Some(pid), Some(plid)) = (owner, path_id(&project), path_id(&plan)) else {
        return not_found();
    };
    let (Some(project), Some(plan)) = (
        db::get_blueprint_project(&state.pool, pid, owner).await,
        db::get_blueprint_plan(&state.pool, pid, plid, owner).await,
    ) else {
        return not_found();
    };
    // A stored plan always passed validation on its way in. If one somehow
    // does not parse, the page still opens on an empty outline rather than
    // failing, and the canvas shows what the model makes of it.
    let doc = blueprint_doc::parse(&plan.payload)
        .or_else(|_| blueprint_doc::parse(blueprint_doc::EMPTY_PLAN))
        .expect("the empty plan is valid");
    let outline = blueprint_doc::outline(&doc);
    Html(
        PlanTemplate {
            is_admin: true,
            rail: rail(&state, owner, Some(pid), Some(plid)).await,
            project,
            plan_name: plan.name,
            rev: plan.rev,
            editable: true,
            save_url: format!("/api/blueprints/{pid}/{plid}"),
            outline_url: format!("/blueprints/{pid}/{plid}/outline"),
            rev_url: format!("/blueprints/{pid}/{plid}/rev"),
            history_url: format!("/blueprints/{pid}/{plid}/history"),
            arrange_url: format!("/api/blueprints/{pid}/{plid}/arrange"),
            history: history(&state, pid, plid, owner).await,
            summary: outline.summary,
            doc_json: script_safe(&plan.payload),
            outline,
        }
        .render()
        .unwrap(),
    )
    .into_response()
}

// ── Writes: projects and plans ──────────────────────────────────────────────
//
// Plain forms, answered with a 303 to the page that shows the result. A
// boosted form follows that like a link. A name that is refused goes back to
// the form's page with an `?error=` code, never a 4xx: htmx does not swap a
// 4xx, so the owner would see nothing happen.

#[derive(Deserialize)]
pub struct NameForm {
    name: String,
}

fn back(to: &str, outcome: BlueprintNameOutcome, ok: impl FnOnce(i64) -> String) -> Response {
    match outcome {
        BlueprintNameOutcome::Done(id) => Redirect::to(&ok(id)).into_response(),
        BlueprintNameOutcome::Taken => Redirect::to(&format!("{to}?error=taken")).into_response(),
        BlueprintNameOutcome::Missing => not_found(),
    }
}

async fn create_project(
    RequireOwner(owner): RequireOwner,
    State(state): State<Arc<AppState>>,
    Form(form): Form<NameForm>,
) -> Response {
    let name = form.name.trim();
    if !blueprint_doc::is_slug(name) {
        return Redirect::to("/blueprints?error=name").into_response();
    }
    let outcome = db::create_blueprint_project(&state.pool, owner, name).await;
    back("/blueprints", outcome, |id| format!("/blueprints/{id}"))
}

async fn rename_project(
    RequireOwner(owner): RequireOwner,
    State(state): State<Arc<AppState>>,
    Path(project): Path<String>,
    Form(form): Form<NameForm>,
) -> Response {
    let Some(pid) = path_id(&project) else {
        return not_found();
    };
    let here = format!("/blueprints/{pid}");
    let name = form.name.trim();
    if !blueprint_doc::is_slug(name) {
        // Only a project that is the owner's gets a page to go back to.
        return match db::get_blueprint_project(&state.pool, pid, owner).await {
            Some(_) => Redirect::to(&format!("{here}?error=name")).into_response(),
            None => not_found(),
        };
    }
    let outcome = db::rename_blueprint_project(&state.pool, pid, owner, name).await;
    back(&here, outcome, |_| here.clone())
}

async fn delete_project(
    RequireOwner(owner): RequireOwner,
    State(state): State<Arc<AppState>>,
    Path(project): Path<String>,
) -> Response {
    let Some(pid) = path_id(&project) else {
        return not_found();
    };
    if db::delete_blueprint_project(&state.pool, pid, owner).await {
        Redirect::to("/blueprints").into_response()
    } else {
        not_found()
    }
}

async fn create_plan(
    RequireOwner(owner): RequireOwner,
    State(state): State<Arc<AppState>>,
    Path(project): Path<String>,
    Form(form): Form<NameForm>,
) -> Response {
    let Some(pid) = path_id(&project) else {
        return not_found();
    };
    let here = format!("/blueprints/{pid}");
    let name = form.name.trim();
    if !blueprint_doc::is_slug(name) {
        return match db::get_blueprint_project(&state.pool, pid, owner).await {
            Some(_) => Redirect::to(&format!("{here}?error=name")).into_response(),
            None => not_found(),
        };
    }
    let outcome =
        db::create_blueprint_plan(&state.pool, pid, owner, name, blueprint_doc::EMPTY_PLAN).await;
    back(&here, outcome, |id| format!("/blueprints/{pid}/{id}"))
}

async fn rename_plan(
    RequireOwner(owner): RequireOwner,
    State(state): State<Arc<AppState>>,
    Path((project, plan)): Path<(String, String)>,
    Form(form): Form<NameForm>,
) -> Response {
    let (Some(pid), Some(plid)) = (path_id(&project), path_id(&plan)) else {
        return not_found();
    };
    let list = format!("/blueprints/{pid}");
    let name = form.name.trim();
    if !blueprint_doc::is_slug(name) {
        return match db::get_blueprint_plan(&state.pool, pid, plid, owner).await {
            Some(_) => Redirect::to(&format!("{list}?error=name")).into_response(),
            None => not_found(),
        };
    }
    let outcome = db::rename_blueprint_plan(&state.pool, pid, plid, owner, name).await;
    back(&list, outcome, |_| list.clone())
}

async fn delete_plan(
    RequireOwner(owner): RequireOwner,
    State(state): State<Arc<AppState>>,
    Path((project, plan)): Path<(String, String)>,
) -> Response {
    let (Some(pid), Some(plid)) = (path_id(&project), path_id(&plan)) else {
        return not_found();
    };
    if db::delete_blueprint_plan(&state.pool, pid, plid, owner).await {
        Redirect::to(&format!("/blueprints/{pid}")).into_response()
    } else {
        not_found()
    }
}

// ── The editor: the outline fragment and the save ───────────────────────────

/// The outline on its own, for the editor to swap in after a save.
#[derive(Template)]
#[template(path = "blueprint/partials/outline.html")]
struct OutlineTemplate {
    outline: Outline,
}

async fn outline_fragment(
    OptionalOwner(owner): OptionalOwner,
    State(state): State<Arc<AppState>>,
    Path((project, plan)): Path<(String, String)>,
) -> Response {
    let (Some(owner), Some(pid), Some(plid)) = (owner, path_id(&project), path_id(&plan)) else {
        return not_found();
    };
    let Some(plan) = db::get_blueprint_plan(&state.pool, pid, plid, owner).await else {
        return not_found();
    };
    let Ok(doc) = blueprint_doc::parse(&plan.payload) else {
        return not_found();
    };
    Html(
        OutlineTemplate {
            outline: blueprint_doc::outline(&doc),
        }
        .render()
        .unwrap(),
    )
    .into_response()
}

/// `GET /blueprints/{project}/{plan}/rev`: the plan's rev right now, for the
/// open tab's poll. It is how a tab learns that an AI (or another tab) saved
/// this plan: a rev newer than its own shows the "changed elsewhere" banner.
///
/// Cookie auth like every page here, and a `404` to anyone but the owner. A
/// bearer token does not open it. `by` is who wrote the newest revision, in
/// the words the banner prints after "was saved by"; `null` only for a plan
/// with no revision at all, which the migration's backfill rules out.
///
/// `no-store`: an answer from a cache would be a rev from the past, which is
/// the one thing this route must never say.
async fn plan_rev(
    OptionalOwner(owner): OptionalOwner,
    State(state): State<Arc<AppState>>,
    Path((project, plan)): Path<(String, String)>,
) -> Response {
    let (Some(owner), Some(pid), Some(plid)) = (owner, path_id(&project), path_id(&plan)) else {
        return not_found();
    };
    let plan = match db::try_get_blueprint_plan(&state.pool, pid, plid, owner).await {
        Ok(Some(plan)) => plan,
        Ok(None) => return not_found(),
        Err(e) => {
            tracing::error!("plan_rev: {e}");
            return db_unavailable();
        }
    };
    let by = saved_by(&state, pid, plid, owner).await;
    (
        [(header::CACHE_CONTROL, "no-store")],
        Json(serde_json::json!({ "rev": plan.rev, "by": by })),
    )
        .into_response()
}

/// Who wrote the plan's newest revision, as the banner words it.
async fn saved_by(state: &AppState, pid: i64, plid: i64, owner: UserId) -> Option<String> {
    db::latest_blueprint_author(&state.pool, pid, plid, owner)
        .await
        .map(|a| a.by())
}

/// The rev an `If-Match` header names: `14`, `"14"` or `W/"14"`. Anything
/// else, `*` included, is no rev at all, and the save is refused with 428.
pub(super) fn if_match(headers: &HeaderMap) -> Option<i64> {
    let raw = headers.get(header::IF_MATCH)?.to_str().ok()?.trim();
    let raw = raw.strip_prefix("W/").unwrap_or(raw);
    let raw = raw
        .strip_prefix('"')
        .and_then(|r| r.strip_suffix('"'))
        .unwrap_or(raw);
    raw.parse::<i64>().ok().filter(|n| *n > 0)
}

pub(super) fn json_error(status: StatusCode, errors: Vec<String>) -> Response {
    (status, Json(serde_json::json!({ "errors": errors }))).into_response()
}

pub(super) fn with_etag(status: StatusCode, rev: i64, body: serde_json::Value) -> Response {
    (status, [(header::ETAG, format!("\"{rev}\""))], Json(body)).into_response()
}

/// `PUT /api/blueprints/{project}/{plan}`: the whole document, as text.
///
/// - `If-Match: <rev>` is required (428 without it). The save is one
///   compare-and-set in `db::save_blueprint_plan`: a stale rev changes nothing
///   and gets `412` with the current rev, and the page shows its "changed
///   elsewhere" banner. There is no last-write-wins.
/// - A document that cannot be read is refused with `400` and every problem.
///   Dangling wires and mismatches are counted in the answer, never refused.
/// - The text is stored exactly as sent: key order is a port's row.
async fn save_plan(
    RequireOwner(owner): RequireOwner,
    State(state): State<Arc<AppState>>,
    Path((project, plan)): Path<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let (Some(pid), Some(plid)) = (path_id(&project), path_id(&plan)) else {
        return not_found();
    };
    if body.len() > blueprint_doc::MAX_PAYLOAD {
        return json_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            vec!["the plan is larger than 1 MB".into()],
        );
    }
    let Some(if_rev) = if_match(&headers) else {
        return json_error(
            StatusCode::PRECONDITION_REQUIRED,
            vec!["send If-Match with the rev this edit started from".into()],
        );
    };
    let Ok(text) = std::str::from_utf8(&body) else {
        return json_error(
            StatusCode::BAD_REQUEST,
            vec!["the plan is not UTF-8".into()],
        );
    };
    let doc = match blueprint_doc::parse(text) {
        Ok(doc) => doc,
        Err(errors) => return json_error(StatusCode::BAD_REQUEST, errors),
    };
    let summary = blueprint_doc::summarize(&doc);
    let saved = db::save_blueprint_plan(
        &state.pool,
        pid,
        plid,
        owner,
        text,
        if_rev,
        &BlueprintAuthor::Browser,
    )
    .await;
    match saved {
        BlueprintSaveOutcome::Saved(rev) => with_etag(
            StatusCode::OK,
            rev,
            serde_json::json!({ "rev": rev, "summary": summary }),
        ),
        BlueprintSaveOutcome::Stale(rev) => stale(&state, pid, plid, owner, rev).await,
        BlueprintSaveOutcome::Missing => not_found(),
        BlueprintSaveOutcome::Failed => db_unavailable(),
    }
}

/// The `412` of a save or a revert that started from an old rev: the current
/// rev, and who saved it, for the banner.
async fn stale(state: &AppState, pid: i64, plid: i64, owner: UserId, rev: i64) -> Response {
    let by = saved_by(state, pid, plid, owner).await;
    with_etag(
        StatusCode::PRECONDITION_FAILED,
        rev,
        serde_json::json!({ "rev": rev, "by": by, "errors": ["this plan changed elsewhere"] }),
    )
}

// ── History: the revisions fragment and the revert ──────────────────────────

/// The History tab: every revision of the plan, newest first. Rendered into
/// the plan page, and on its own for the editor to swap in after a save.
#[derive(Template)]
#[template(path = "blueprint/partials/history.html")]
struct HistoryTemplate {
    rows: Vec<HistoryRow>,
}

struct HistoryRow {
    rev: i64,
    /// `browser`, the token's label, or `revert of rev 3`.
    who: String,
    /// An AI wrote it: the row carries the "AI" mark.
    is_token: bool,
    /// The newest row is the plan as it stands; there is nothing to revert to.
    is_current: bool,
    /// "14:02", or "13:40 – 14:02" for a run of browser saves, in UTC.
    when: String,
    counts: String,
    has_problems: bool,
    /// Where "Revert to this" POSTs.
    revert_url: String,
}

/// `2026-11-28 14:02:11` as `2026-11-28 14:02`, and a run that spans more
/// than a minute as `2026-11-28 13:40 – 14:02` (the second date is written
/// out only when it differs). The stored times are UTC, and the page says so.
fn history_when(created: &str, updated: &str) -> String {
    let minute = |t: &str| t.get(..16).unwrap_or(t).to_string();
    let (from, to) = (minute(created), minute(updated));
    if from == to {
        return to;
    }
    match (from.split_once(' '), to.split_once(' ')) {
        (Some((d1, _)), Some((d2, t2))) if d1 == d2 => format!("{from} – {t2}"),
        _ => format!("{from} – {to}"),
    }
}

fn history_rows(pid: i64, plid: i64, revisions: Vec<BlueprintRevision>) -> Vec<HistoryRow> {
    revisions
        .into_iter()
        .enumerate()
        .map(|(i, r)| HistoryRow {
            rev: r.rev,
            who: r.author.label(),
            is_token: r.author.is_token(),
            is_current: i == 0,
            when: history_when(&r.created_at, &r.updated_at),
            counts: r.summary.line(),
            has_problems: r.summary.dangling > 0 || r.summary.mismatch > 0,
            revert_url: format!("/api/blueprints/{pid}/{plid}/revert/{}", r.rev),
        })
        .collect()
}

async fn history(state: &AppState, pid: i64, plid: i64, owner: UserId) -> HistoryTemplate {
    HistoryTemplate {
        rows: history_rows(
            pid,
            plid,
            db::list_blueprint_revisions(&state.pool, pid, plid, owner).await,
        ),
    }
}

/// `GET /blueprints/{project}/{plan}/history`: the History tab on its own.
/// A `404` to anyone but the owner, like the outline beside it.
async fn history_fragment(
    OptionalOwner(owner): OptionalOwner,
    State(state): State<Arc<AppState>>,
    Path((project, plan)): Path<(String, String)>,
) -> Response {
    let (Some(owner), Some(pid), Some(plid)) = (owner, path_id(&project), path_id(&plan)) else {
        return not_found();
    };
    // The plan is looked up first: a plan with no revisions and a plan that
    // is not the owner's must not both come back as an empty list.
    if db::get_blueprint_plan(&state.pool, pid, plid, owner)
        .await
        .is_none()
    {
        return not_found();
    }
    Html(history(&state, pid, plid, owner).await.render().unwrap()).into_response()
}

/// `POST /api/blueprints/{project}/{plan}/revert/{rev}`: put an earlier
/// revision's document back.
///
/// A revert is an ordinary write. It needs `If-Match` with the rev the tab is
/// on (428 without), goes through the same compare-and-set as a save (412
/// when the plan has moved, and nothing is written), and lands as a NEW rev
/// whose payload is the old one. Nothing is rewound or deleted, so a revert
/// is itself a revision and can be reverted.
///
/// The old payload is stored as it is, layout included: it was a valid plan
/// when it was saved, and putting back exactly that is the point.
async fn revert_plan(
    RequireOwner(owner): RequireOwner,
    State(state): State<Arc<AppState>>,
    Path((project, plan, rev)): Path<(String, String, String)>,
    headers: HeaderMap,
) -> Response {
    let (Some(pid), Some(plid), Some(of_rev)) = (path_id(&project), path_id(&plan), path_id(&rev))
    else {
        return not_found();
    };
    let payload =
        match db::get_blueprint_revision_payload(&state.pool, pid, plid, owner, of_rev).await {
            Ok(Some(payload)) => payload,
            Ok(None) => return not_found(),
            Err(e) => {
                tracing::error!("revert_plan: {e}");
                return db_unavailable();
            }
        };
    let Some(if_rev) = if_match(&headers) else {
        return json_error(
            StatusCode::PRECONDITION_REQUIRED,
            vec!["send If-Match with the rev this tab is on".into()],
        );
    };
    let saved = db::save_blueprint_plan(
        &state.pool,
        pid,
        plid,
        owner,
        &payload,
        if_rev,
        &BlueprintAuthor::Revert { of_rev },
    )
    .await;
    match saved {
        BlueprintSaveOutcome::Saved(rev) => with_etag(
            StatusCode::OK,
            rev,
            serde_json::json!({ "rev": rev, "reverted": of_rev }),
        ),
        BlueprintSaveOutcome::Stale(rev) => stale(&state, pid, plid, owner, rev).await,
        BlueprintSaveOutcome::Missing => not_found(),
        BlueprintSaveOutcome::Failed => db_unavailable(),
    }
}

#[derive(Deserialize)]
struct ArrangeQuery {
    graph: Option<String>,
    /// The selection, as node names joined by commas (a name holds no comma,
    /// [`blueprint_doc::is_name`]). Absent, empty, or naming every node: the
    /// whole graph.
    nodes: Option<String>,
}

/// The arrange route's answer. Serialized straight from the `IndexMap`, so
/// the positions come in document order (a `serde_json::Map` would sort
/// them, and the editor would add new layout keys in that order).
#[derive(serde::Serialize)]
struct Arranged {
    graph: String,
    layout: indexmap::IndexMap<String, [i64; 2]>,
}

/// `POST /api/blueprints/{project}/{plan}/arrange?graph=<g>&nodes=<a,b>`: the
/// editor's **Arrange** button. The body is the editor's current document;
/// the answer is graph `g`'s positions laid out by its wires and groups
/// ([`blueprint_layout`]), `{ "graph": g, "layout": { "g/name": [x, y] } }`,
/// keyed as the document's own `layout` is so the editor applies it with a
/// plain assign. With `nodes` (the selection) only those are laid out, as one
/// block beside the rest, which stays put; a name the graph does not have is
/// a `400`.
///
/// It computes and writes nothing: no rev moves, no revision is written, and
/// there is no `If-Match`. The editor applies the answer as one edit, and its
/// own save carries it. `graph` defaults to the root; one the document does
/// not have is a `400`. The block keeps the top-left corner the graph's boxes
/// already had, so pressing Arrange does not throw the plan off the screen.
///
/// The refusals are the save's: the owner only, a plan that is not theirs a
/// `404`, over 1 MB a `413`, a document that cannot be read a `400` naming
/// every problem. The layout runs on the blocking pool: it is linear-ish in
/// the plan, but a 1 MB plan is still real work for an async worker.
async fn arrange_plan(
    RequireOwner(owner): RequireOwner,
    State(state): State<Arc<AppState>>,
    Path((project, plan)): Path<(String, String)>,
    Query(query): Query<ArrangeQuery>,
    body: Bytes,
) -> Response {
    let (Some(pid), Some(plid)) = (path_id(&project), path_id(&plan)) else {
        return not_found();
    };
    if body.len() > blueprint_doc::MAX_PAYLOAD {
        return json_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            vec!["the plan is larger than 1 MB".into()],
        );
    }
    match db::try_get_blueprint_plan(&state.pool, pid, plid, owner).await {
        Ok(Some(_)) => {}
        Ok(None) => return not_found(),
        Err(e) => {
            tracing::error!("arrange_plan: {e}");
            return db_unavailable();
        }
    }
    let Ok(text) = String::from_utf8(body.to_vec()) else {
        return json_error(
            StatusCode::BAD_REQUEST,
            vec!["the plan is not UTF-8".into()],
        );
    };
    let doc = match blueprint_doc::parse(&text) {
        Ok(doc) => doc,
        Err(errors) => return json_error(StatusCode::BAD_REQUEST, errors),
    };
    let graph = query.graph.unwrap_or_else(|| doc.root.clone());
    if !doc.graphs.contains_key(&graph) {
        return json_error(
            StatusCode::BAD_REQUEST,
            vec![format!("the plan has no graph \"{graph}\"")],
        );
    }
    let chosen: Vec<String> = query
        .nodes
        .as_deref()
        .unwrap_or("")
        .split(',')
        .filter(|n| !n.is_empty())
        .map(str::to_string)
        .collect();
    let nodes = &doc.graphs[&graph].nodes;
    if let Some(stray) = chosen.iter().find(|n| !nodes.contains_key(n.as_str())) {
        return json_error(
            StatusCode::BAD_REQUEST,
            vec![format!("graph \"{graph}\" has no node \"{stray}\"")],
        );
    }
    let laid_out = tokio::task::spawn_blocking(move || {
        let current = blueprint_doc::graph_positions(&text, &graph, &doc);
        let chosen: std::collections::HashSet<&str> = chosen.iter().map(String::as_str).collect();
        let all = &doc.graphs[&graph].nodes;
        let arranged = if chosen.is_empty() || chosen.len() == all.len() {
            blueprint_layout::arrange_whole(&doc, &graph, &current)
        } else {
            // Everything not chosen stays where the canvas draws it: its
            // position, or the origin for a node that has none.
            let rest: indexmap::IndexMap<String, (f64, f64)> = all
                .keys()
                .filter(|n| !chosen.contains(n.as_str()))
                .map(|n| (n.clone(), current.get(n).copied().unwrap_or((0.0, 0.0))))
                .collect();
            blueprint_layout::arrange(&doc, &graph, &rest)
        };
        let layout = arranged
            .into_iter()
            .map(|(name, (x, y))| (format!("{graph}/{name}"), [x, y]))
            .collect();
        Arranged { graph, layout }
    })
    .await;
    match laid_out {
        Ok(answer) => (StatusCode::OK, Json(answer)).into_response(),
        Err(e) => {
            tracing::error!("arrange_plan: the layout did not finish: {e}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/blueprints", get(index).post(create_project))
        .route("/blueprints/{project}", get(project_page))
        .route("/blueprints/{project}/rename", post(rename_project))
        .route("/blueprints/{project}/delete", post(delete_project))
        .route("/blueprints/{project}/plans", post(create_plan))
        .route("/blueprints/{project}/{plan}", get(plan_page))
        .route("/blueprints/{project}/{plan}/rename", post(rename_plan))
        .route("/blueprints/{project}/{plan}/delete", post(delete_plan))
        .route(
            "/blueprints/{project}/{plan}/outline",
            get(outline_fragment),
        )
        .route("/blueprints/{project}/{plan}/rev", get(plan_rev))
        .route(
            "/blueprints/{project}/{plan}/history",
            get(history_fragment),
        )
        .route(
            "/api/blueprints/{project}/{plan}/revert/{rev}",
            post(revert_plan),
        )
        .route(
            "/api/blueprints/{project}/{plan}/arrange",
            // As the save: a little over the cap, for the JSON 413.
            post(arrange_plan).layer(DefaultBodyLimit::max(blueprint_doc::MAX_PAYLOAD + 1024)),
        )
        .route(
            "/api/blueprints/{project}/{plan}",
            // A little over the cap, so an oversized plan reaches the handler
            // and gets its JSON 413 rather than the extractor's plain one.
            put(save_plan).layer(DefaultBodyLimit::max(blueprint_doc::MAX_PAYLOAD + 1024)),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use sqlx::sqlite::SqlitePoolOptions;
    use tower::ServiceExt;

    async fn app_with_pool() -> (Router, crate::db::DbPool) {
        let pool = SqlitePoolOptions::new()
            .connect("sqlite::memory:")
            .await
            .unwrap();
        crate::db::run_migrations(&pool).await;
        let storage = crate::storage::ObjectStorage::from_env().await;
        let rp_origin = url::Url::parse("http://localhost:3000").unwrap();
        let webauthn = webauthn_rs::prelude::WebauthnBuilder::new("localhost", &rp_origin)
            .unwrap()
            .build()
            .unwrap();
        let state = Arc::new(crate::AppState {
            pool: pool.clone(),
            storage,
            webauthn,
        });
        (router().with_state(state), pool)
    }

    /// The owner, a granted admin and a plain member, each signed in, plus a
    /// project with one plan that belongs to the owner.
    struct World {
        app: Router,
        pool: crate::db::DbPool,
        owner: UserId,
        pid: i64,
        plid: i64,
    }

    const OWNER: &str = "session=owner-sess";
    const ADMIN: &str = "session=admin-sess";
    const MEMBER: &str = "session=member-sess";

    async fn world() -> World {
        let (app, pool) = app_with_pool().await;
        let owner = UserId(db::get_owner_user_id(&pool).await.unwrap());
        db::create_session(&pool, "owner-sess", "2099-01-01 00:00:00", owner.get()).await;
        let alex = db::create_user(&pool, "alex", "hash").await.unwrap();
        db::set_user_admin(&pool, alex, true).await;
        db::create_session(&pool, "admin-sess", "2099-01-01 00:00:00", alex).await;
        let sam = db::create_user(&pool, "sam", "hash").await.unwrap();
        db::create_session(&pool, "member-sess", "2099-01-01 00:00:00", sam).await;
        let BlueprintNameOutcome::Done(pid) =
            db::create_blueprint_project(&pool, owner, "drawingportfolio").await
        else {
            panic!("no project")
        };
        let BlueprintNameOutcome::Done(plid) =
            db::create_blueprint_plan(&pool, pid, owner, "request-flow", DEMO_PLAN).await
        else {
            panic!("no plan")
        };
        World {
            app,
            pool,
            owner,
            pid,
            plid,
        }
    }

    fn get(uri: &str, cookie: Option<&str>) -> Request<Body> {
        let mut b = Request::builder().method("GET").uri(uri);
        if let Some(c) = cookie {
            b = b.header("cookie", c);
        }
        b.body(Body::empty()).unwrap()
    }

    fn post(uri: &str, cookie: Option<&str>, form: &str) -> Request<Body> {
        let mut b = Request::builder()
            .method("POST")
            .uri(uri)
            .header("content-type", "application/x-www-form-urlencoded");
        if let Some(c) = cookie {
            b = b.header("cookie", c);
        }
        b.body(Body::from(form.to_string())).unwrap()
    }

    async fn send(app: &Router, req: Request<Body>) -> (StatusCode, String, String) {
        let resp = app.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let location = resp
            .headers()
            .get("location")
            .map(|v| v.to_str().unwrap().to_string())
            .unwrap_or_default();
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, location, String::from_utf8(bytes.to_vec()).unwrap())
    }

    // ── The demo and its template ───────────────────────────────────────────

    #[test]
    fn test_demo_plan_is_the_documented_shape() {
        let doc: serde_json::Value = serde_json::from_str(DEMO_PLAN).expect("demo plan is JSON");
        assert_eq!(doc["v"], 1);
        assert_eq!(doc["root"], "main");
        let main = &doc["graphs"]["main"];
        assert_eq!(main["nodes"].as_object().unwrap().len(), 8);
        assert_eq!(main["wires"].as_array().unwrap().len(), 12);
        assert_eq!(main["nodes"]["db"]["kind"], "blueprint");
        assert!(doc["graphs"]["db"]["nodes"].is_object());
        let layout = doc["layout"].as_object().unwrap();
        for (g, graph) in doc["graphs"].as_object().unwrap() {
            for name in graph["nodes"].as_object().unwrap().keys() {
                assert!(
                    layout.contains_key(&format!("{g}/{name}")),
                    "{g}/{name} has no position"
                );
            }
        }
        // It must pass the server's own validator, dangling wire and all.
        assert!(blueprint_doc::parse(DEMO_PLAN).is_ok());
    }

    #[test]
    fn test_script_safe_leaves_no_angle_bracket_and_round_trips() {
        let safe = script_safe(DEMO_PLAN);
        assert!(!safe.contains('<') && !safe.contains('>'));
        assert!(DEMO_PLAN.contains("Vec<Post>"), "positive control");
        let a: serde_json::Value = serde_json::from_str(DEMO_PLAN).unwrap();
        let b: serde_json::Value = serde_json::from_str(&safe).unwrap();
        assert_eq!(a, b, "escaping changed what the plan says");
    }

    /// A plan name or note that tries to end the script element cannot.
    #[test]
    fn test_script_safe_holds_against_a_closing_tag_in_the_plan() {
        let hostile = r#"{"note":"</script><script>alert(1)</script>"}"#;
        assert!(!script_safe(hostile).to_lowercase().contains("</script"));
    }

    /// The element ids the scripts look up, against the templates that carry
    /// them. A renamed id does not throw: the canvas just stays blank.
    #[test]
    fn test_templates_and_scripts_agree_on_their_ids() {
        const APP: &str = include_str!("../../static/blueprint-app.js");
        const CANVAS: &str = include_str!("../../templates/blueprint/partials/canvas.html");
        const DEMO: &str = include_str!("../../templates/blueprint/demo.html");
        const PLAN: &str = include_str!("../../templates/blueprint/plan.html");
        for id in ["bp-app", "bp-doc", "bp-counts", "bp-zoom", "bp-live"] {
            assert!(
                APP.contains(&format!("'#{id}'")) || APP.contains(&format!("'{id}'")),
                "app.js no longer reads #{id}"
            );
            let in_page = |t: &str| t.contains(&format!(r#"id="{id}""#));
            assert!(in_page(DEMO) || in_page(CANVAS), "the demo lost #{id}");
            assert!(in_page(PLAN) || in_page(CANVAS), "the plan page lost #{id}");
        }
        // The editor's own ids, read by blueprint-app.js or blueprint-inspector.js.
        const INSPECTOR: &str = include_str!("../../static/blueprint-inspector.js");
        for id in [
            "bp-save",
            "bp-save-text",
            "bp-empty",
            "bp-banner",
            "bp-banner-detail",
            "bp-reload",
            "bp-inspector",
            "bp-outline-wrap",
            "bp-history-wrap",
            "bp-history-msg",
            "bp-pop",
            "bp-pop-name",
            "bp-pop-label",
            "bp-pop-items",
            "bp-pop-error",
        ] {
            assert!(
                APP.contains(&format!("'#{id}'")) || INSPECTOR.contains(&format!("'#{id}'")),
                "no script reads #{id}"
            );
            assert!(
                PLAN.contains(&format!(r#"id="{id}""#)),
                "the plan page lost #{id}"
            );
        }
        // The two fragments the editor fetches again after a save, each
        // replaced by id, and the hooks the History tab's script reads.
        const OUTLINE: &str = include_str!("../../templates/blueprint/partials/outline.html");
        const HISTORY: &str = include_str!("../../templates/blueprint/partials/history.html");
        for (id, fragment) in [("bp-outline", OUTLINE), ("bp-history", HISTORY)] {
            assert!(APP.contains(&format!("'{id}'")), "app.js lost {id}");
            assert!(fragment.contains(&format!(r#"id="{id}""#)), "no #{id}");
        }
        for (attr, read) in [
            ("data-bp-revert=", "[data-bp-revert]"),
            ("data-bp-revert-rev=", "dataset.bpRevertRev"),
        ] {
            assert!(HISTORY.contains(attr), "the history lost {attr}");
            assert!(APP.contains(read), "app.js no longer reads {read}");
        }
        assert!(PLAN.contains(r#"data-bp-tab="history""#));
        assert!(PLAN.contains("data-history="));
        assert!(APP.contains("dataset.history"));
        for class in [
            "bp-viewport",
            "bp-stage",
            "bp-wires",
            "bp-nodes",
            "bp-ghost",
            "bp-box",
        ] {
            assert!(CANVAS.contains(class), "the canvas lost .{class}");
        }
    }

    // ── Who gets what at /blueprints ────────────────────────────────────────

    #[tokio::test]
    async fn test_a_visitor_gets_the_read_only_demo() {
        let w = world().await;
        let (status, _, html) = send(&w.app, get("/blueprints", None)).await;
        assert_eq!(status, StatusCode::OK);
        // base.html derives body.site-dark from this marker; it must be the
        // outermost element of the content block.
        assert!(html.contains(
            r#"<div class="site-page bp-page bp-page--demo" id="bp-app" data-mode="demo""#
        ));
        assert!(html.contains(r#"<script type="application/json" id="bp-doc">"#));
        assert!(html.contains("token_gate"), "the demo plan is in the page");
        // The outline is server-rendered: it is there without JavaScript.
        assert!(html.contains(r#"id="bp-outline""#));
        assert!(html.contains("11 machines · 14 wires · 1 dangling · 1 mismatch"));
        assert!(html.contains("mismatch: Request ≠ Header"));
        // Read-only: no form, no edit control, no owner data.
        assert!(!html.contains("<form"), "the demo carries a form");
        assert!(!html.contains("data-bp-action=\"add\""));
        assert!(!html.contains("data-bp-action=\"arrange\""));
        assert!(
            !html.contains("data-arrange="),
            "the demo has nowhere to arrange"
        );
        assert!(!html.contains("bp-rail"));
        assert!(
            !html.contains("drawingportfolio</"),
            "an owner project name leaked"
        );
        for js in [
            "blueprint-model.js",
            "blueprint-view.js",
            "blueprint-app.js",
        ] {
            assert!(
                html.contains(&format!("/static/{js}?v=")),
                "{js} is not loaded"
            );
        }
    }

    /// The case `OptionalOwner` exists for: a granted admin is not the owner
    /// and must get the demo, not the owner's projects.
    #[tokio::test]
    async fn test_an_admin_and_a_member_get_the_demo_not_the_projects() {
        let w = world().await;
        for cookie in [ADMIN, MEMBER] {
            let (status, _, html) = send(&w.app, get("/blueprints", Some(cookie))).await;
            assert_eq!(status, StatusCode::OK, "{cookie}");
            assert!(
                html.contains(r#"data-mode="demo""#),
                "{cookie} did not get the demo"
            );
            assert!(!html.contains("bp-rail"), "{cookie} got the projects rail");
            assert!(
                !html.contains("/blueprints/"),
                "{cookie} got a link to a project"
            );
        }
    }

    #[tokio::test]
    async fn test_the_owner_gets_their_projects() {
        let w = world().await;
        let (status, _, html) = send(&w.app, get("/blueprints", Some(OWNER))).await;
        assert_eq!(status, StatusCode::OK);
        assert!(html.contains(r#"class="site-page bp-page bp-page--owner""#));
        assert!(html.contains("drawingportfolio"));
        assert!(html.contains(&format!(r#"href="/blueprints/{}""#, w.pid)));
        assert!(
            html.contains(r#"action="/blueprints""#),
            "the new-project form"
        );
        assert!(!html.contains(r#"data-mode="demo""#));
    }

    #[tokio::test]
    async fn test_the_owner_can_preview_the_visitor_demo() {
        let w = world().await;
        let (_, _, html) = send(&w.app, get("/blueprints?visitor=1", Some(OWNER))).await;
        assert!(html.contains(r#"data-mode="demo""#));
        assert!(html.contains("Back to your projects"));
        // A visitor asking for the preview gets the plain demo, no back link.
        let (_, _, html) = send(&w.app, get("/blueprints?visitor=1", None)).await;
        assert!(!html.contains("Back to your projects"));
    }

    // ── Any id: a 404 for everyone but the owner ────────────────────────────

    #[tokio::test]
    async fn test_project_and_plan_pages_are_404_for_everyone_but_the_owner() {
        let w = world().await;
        let project = format!("/blueprints/{}", w.pid);
        let plan = format!("/blueprints/{}/{}", w.pid, w.plid);
        for uri in [&project, &plan] {
            for cookie in [None, Some(ADMIN), Some(MEMBER), Some("session=nonsense")] {
                let (status, location, body) = send(&w.app, get(uri, cookie)).await;
                assert_eq!(status, StatusCode::NOT_FOUND, "{uri} as {cookie:?}");
                assert!(location.is_empty(), "{uri} as {cookie:?} redirected");
                assert!(
                    !body.contains("request-flow"),
                    "{uri} as {cookie:?} leaked the plan"
                );
            }
            // Positive control: the owner does reach it.
            let (status, _, _) = send(&w.app, get(uri, Some(OWNER))).await;
            assert_eq!(status, StatusCode::OK, "{uri} as the owner");
        }
    }

    #[tokio::test]
    async fn test_ids_that_are_not_the_owners_are_404_even_for_the_owner() {
        let w = world().await;
        // Another user's project, written straight to the database.
        let sam = UserId(2 + w.owner.get()); // not the owner; the row needs no user
        let BlueprintNameOutcome::Done(theirs) =
            db::create_blueprint_project(&w.pool, sam, "theirs").await
        else {
            panic!()
        };
        let BlueprintNameOutcome::Done(their_plan) =
            db::create_blueprint_plan(&w.pool, theirs, sam, "secret", DEMO_PLAN).await
        else {
            panic!()
        };
        let other = db::create_blueprint_project(&w.pool, w.owner, "other").await;
        let BlueprintNameOutcome::Done(other) = other else {
            panic!()
        };
        for uri in [
            format!("/blueprints/{theirs}"),
            format!("/blueprints/{theirs}/{their_plan}"),
            // The owner's plan under the owner's other project.
            format!("/blueprints/{other}/{}", w.plid),
            "/blueprints/999999".to_string(),
            format!("/blueprints/{}/999999", w.pid),
            "/blueprints/abc".to_string(),
            "/blueprints/0".to_string(),
            "/blueprints/-1".to_string(),
            format!("/blueprints/{}/1e3", w.pid),
        ] {
            let (status, _, _) = send(&w.app, get(&uri, Some(OWNER))).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
        }
        // The rail never lists another user's project either.
        let (_, _, html) = send(&w.app, get("/blueprints", Some(OWNER))).await;
        assert!(!html.contains("theirs"));
    }

    #[tokio::test]
    async fn test_the_plan_page_carries_the_plan_and_its_outline() {
        let w = world().await;
        let (status, _, html) = send(
            &w.app,
            get(&format!("/blueprints/{}/{}", w.pid, w.plid), Some(OWNER)),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(html.contains(&format!(
            r#"id="bp-app" data-mode="edit" data-rev="1" data-save="/api/blueprints/{0}/{1}" data-outline="/blueprints/{0}/{1}/outline""#,
            w.pid, w.plid
        )));
        // The editor's pieces, and the banner, which starts hidden.
        assert!(html.contains(r#"id="bp-banner" role="alert" hidden"#));
        assert!(html.contains(r#"id="bp-inspector""#));
        assert!(html.contains("/static/blueprint-inspector.js?v="));
        assert!(html.contains(r#"<script type="application/json" id="bp-doc">"#));
        assert!(html.contains("11 machines · 14 wires · 1 dangling · 1 mismatch"));
        assert!(
            html.contains(r#"aria-current="page""#),
            "the rail marks the open plan"
        );
        assert!(html.contains("<title>request-flow · Blueprints</title>"));
        // The Arrange button, the URL it posts to, and the script that reads
        // both.
        assert!(html.contains(r#"data-bp-action="arrange""#));
        assert!(html.contains(&format!(
            r#"data-arrange="/api/blueprints/{}/{}/arrange""#,
            w.pid, w.plid
        )));
        const APP: &str = include_str!("../../static/blueprint-app.js");
        assert!(APP.contains("dataset.arrange") && APP.contains(r#"[data-bp-action="arrange"]"#));
    }

    // ── Writes ──────────────────────────────────────────────────────────────

    async fn names(pool: &crate::db::DbPool, owner: UserId) -> Vec<String> {
        db::list_blueprint_projects(pool, owner)
            .await
            .into_iter()
            .map(|p| p.name)
            .collect()
    }

    #[tokio::test]
    async fn test_writes_send_a_visitor_to_log_in_and_404_everyone_else() {
        let w = world().await;
        let writes = [
            "/blueprints".to_string(),
            format!("/blueprints/{}/rename", w.pid),
            format!("/blueprints/{}/delete", w.pid),
            format!("/blueprints/{}/plans", w.pid),
            format!("/blueprints/{}/{}/rename", w.pid, w.plid),
            format!("/blueprints/{}/{}/delete", w.pid, w.plid),
        ];
        for uri in &writes {
            let (status, location, _) = send(&w.app, post(uri, None, "name=hacked")).await;
            assert_eq!(status, StatusCode::SEE_OTHER, "{uri}");
            assert_eq!(location, "/admin/login", "{uri}");
            for cookie in [ADMIN, MEMBER] {
                let (status, _, _) = send(&w.app, post(uri, Some(cookie), "name=hacked")).await;
                assert_eq!(status, StatusCode::NOT_FOUND, "{uri} as {cookie}");
            }
        }
        // Nothing changed.
        assert_eq!(names(&w.pool, w.owner).await, ["drawingportfolio"]);
        let plan = db::get_blueprint_plan(&w.pool, w.pid, w.plid, w.owner)
            .await
            .unwrap();
        assert_eq!(plan.name, "request-flow");
    }

    #[tokio::test]
    async fn test_the_owner_creates_renames_and_deletes_projects() {
        let w = world().await;
        let (status, location, _) = send(
            &w.app,
            post("/blueprints", Some(OWNER), "name=garden-sensor"),
        )
        .await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        let id: i64 = location.trim_start_matches("/blueprints/").parse().unwrap();
        assert_eq!(
            names(&w.pool, w.owner).await,
            ["drawingportfolio", "garden-sensor"]
        );

        // Names: refused shapes and duplicates go back to the form with a code.
        for (form, want) in [
            ("name=Garden", "/blueprints?error=name"),
            ("name=a_b", "/blueprints?error=name"),
            ("name=", "/blueprints?error=name"),
            ("name=garden-sensor", "/blueprints?error=taken"),
        ] {
            let (status, location, _) = send(&w.app, post("/blueprints", Some(OWNER), form)).await;
            assert_eq!(
                (status, location.as_str()),
                (StatusCode::SEE_OTHER, want),
                "{form}"
            );
        }
        let (_, _, html) = send(&w.app, get("/blueprints?error=taken", Some(OWNER))).await;
        assert!(html.contains("already taken"));
        let (_, _, html) = send(
            &w.app,
            get("/blueprints?error=%3Cb%3Ex%3C%2Fb%3E", Some(OWNER)),
        )
        .await;
        assert!(!html.contains("<b>x</b>"), "an unknown code prints nothing");

        let rename = format!("/blueprints/{id}/rename");
        let (_, location, _) = send(&w.app, post(&rename, Some(OWNER), "name=greenhouse")).await;
        assert_eq!(location, format!("/blueprints/{id}"));
        assert_eq!(
            names(&w.pool, w.owner).await,
            ["drawingportfolio", "greenhouse"]
        );
        let (_, location, _) =
            send(&w.app, post(&rename, Some(OWNER), "name=drawingportfolio")).await;
        assert_eq!(location, format!("/blueprints/{id}?error=taken"));

        // Deleting a project takes its plans with it.
        let delete = format!("/blueprints/{}/delete", w.pid);
        let (status, location, _) = send(&w.app, post(&delete, Some(OWNER), "")).await;
        assert_eq!(
            (status, location.as_str()),
            (StatusCode::SEE_OTHER, "/blueprints")
        );
        assert_eq!(names(&w.pool, w.owner).await, ["greenhouse"]);
        assert!(db::list_blueprint_plans(&w.pool, w.owner).await.is_empty());
        let (status, _, _) = send(&w.app, post(&delete, Some(OWNER), "")).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "deleting it twice");
    }

    #[tokio::test]
    async fn test_the_owner_creates_renames_and_deletes_plans() {
        let w = world().await;
        let create = format!("/blueprints/{}/plans", w.pid);
        let (status, location, _) =
            send(&w.app, post(&create, Some(OWNER), "name=reading-pipeline")).await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        let prefix = format!("/blueprints/{}/", w.pid);
        let id: i64 = location.trim_start_matches(&prefix).parse().unwrap();
        let plan = db::get_blueprint_plan(&w.pool, w.pid, id, w.owner)
            .await
            .unwrap();
        assert_eq!(
            (plan.payload.as_str(), plan.rev),
            (blueprint_doc::EMPTY_PLAN, 1)
        );

        // The empty plan opens.
        let (status, _, html) = send(&w.app, get(&location, Some(OWNER))).await;
        assert_eq!(status, StatusCode::OK);
        assert!(html.contains("0 machines · 0 wires"));

        let (_, location, _) = send(&w.app, post(&create, Some(OWNER), "name=request-flow")).await;
        assert_eq!(location, format!("/blueprints/{}?error=taken", w.pid));
        let (_, location, _) = send(&w.app, post(&create, Some(OWNER), "name=Bad Name")).await;
        assert_eq!(location, format!("/blueprints/{}?error=name", w.pid));

        let rename = format!("/blueprints/{}/{id}/rename", w.pid);
        send(&w.app, post(&rename, Some(OWNER), "name=ingest")).await;
        let plan = db::get_blueprint_plan(&w.pool, w.pid, id, w.owner)
            .await
            .unwrap();
        assert_eq!(
            (plan.name.as_str(), plan.rev),
            ("ingest", 1),
            "a rename leaves the rev alone"
        );

        let delete = format!("/blueprints/{}/{id}/delete", w.pid);
        let (_, location, _) = send(&w.app, post(&delete, Some(OWNER), "")).await;
        assert_eq!(location, format!("/blueprints/{}", w.pid));
        assert!(db::get_blueprint_plan(&w.pool, w.pid, id, w.owner)
            .await
            .is_none());

        // A plan in a project that is not the owner's cannot be made.
        let (status, _, _) = send(
            &w.app,
            post("/blueprints/999999/plans", Some(OWNER), "name=x"),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn test_an_empty_project_shows_its_empty_state() {
        let w = world().await;
        let BlueprintNameOutcome::Done(id) =
            db::create_blueprint_project(&w.pool, w.owner, "garden-sensor").await
        else {
            panic!()
        };
        let (_, _, html) = send(&w.app, get(&format!("/blueprints/{id}"), Some(OWNER))).await;
        assert!(html.contains("No plans in this project yet."));
        assert!(html.contains(&format!(r#"action="/blueprints/{id}/plans""#)));
    }

    // ── The save ────────────────────────────────────────────────────────────

    fn put(uri: &str, cookie: Option<&str>, if_match: Option<&str>, body: &str) -> Request<Body> {
        let mut b = Request::builder()
            .method("PUT")
            .uri(uri)
            .header("content-type", "application/json");
        if let Some(c) = cookie {
            b = b.header("cookie", c);
        }
        if let Some(m) = if_match {
            b = b.header("if-match", m);
        }
        b.body(Body::from(body.to_string())).unwrap()
    }

    fn json(body: &str) -> serde_json::Value {
        serde_json::from_str(body).unwrap_or_else(|_| panic!("not JSON: {body}"))
    }

    #[tokio::test]
    async fn test_a_save_stores_the_text_and_answers_with_the_new_rev() {
        let w = world().await;
        let uri = format!("/api/blueprints/{}/{}", w.pid, w.plid);
        // Ports in an order serde_json's own map would sort: z before a.
        let doc = r#"{"v":1,"root":"main","graphs":{"main":{"nodes":{"m":{"kind":"machine","out":{"z":"T","a":"T"}}},"wires":[["m.z","gone.x"]]}},"layout":{"main/m":[2,3]}}"#;
        let resp = w
            .app
            .clone()
            .oneshot(put(&uri, Some(OWNER), Some(r#""1""#), doc))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(resp.headers()["etag"], r#""2""#);
        let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let j = json(std::str::from_utf8(&body).unwrap());
        assert_eq!(j["rev"], 2);
        // The dangling wire is counted and the save still lands.
        assert_eq!(
            j["summary"],
            serde_json::json!({"nodes":1,"wires":1,"dangling":1,"mismatch":0})
        );
        let plan = db::get_blueprint_plan(&w.pool, w.pid, w.plid, w.owner)
            .await
            .unwrap();
        assert_eq!(
            (plan.payload.as_str(), plan.rev),
            (doc, 2),
            "stored byte for byte"
        );

        // A bare rev works as well as a quoted one, and so does a weak one.
        let (status, _, _) = send(&w.app, put(&uri, Some(OWNER), Some("2"), doc)).await;
        assert_eq!(status, StatusCode::OK);
        let (status, _, _) = send(&w.app, put(&uri, Some(OWNER), Some(r#"W/"3""#), doc)).await;
        assert_eq!(status, StatusCode::OK);

        // The outline fragment shows the saved plan, in its own key order.
        let (status, _, html) = send(
            &w.app,
            get(
                &format!("/blueprints/{}/{}/outline", w.pid, w.plid),
                Some(OWNER),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(
            html.contains(r#"<div class="bp-outline" id="bp-outline""#),
            "{html}"
        );
        assert!(html.contains("out: z: T → gone.x; a: T"), "{html}");
        assert!(!html.contains("<html"), "a fragment, not a page");
    }

    /// The rule that keeps last-write-wins out: a save from an old rev is
    /// refused with the current rev, and changes nothing.
    #[tokio::test]
    async fn test_a_stale_save_is_refused_with_412_and_changes_nothing() {
        let w = world().await;
        let uri = format!("/api/blueprints/{}/{}", w.pid, w.plid);
        let (status, _, _) = send(
            &w.app,
            put(&uri, Some(OWNER), Some("1"), blueprint_doc::EMPTY_PLAN),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let resp = w
            .app
            .clone()
            .oneshot(put(&uri, Some(OWNER), Some("1"), DEMO_PLAN))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::PRECONDITION_FAILED);
        assert_eq!(resp.headers()["etag"], r#""2""#);
        let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(json(std::str::from_utf8(&body).unwrap())["rev"], 2);
        let plan = db::get_blueprint_plan(&w.pool, w.pid, w.plid, w.owner)
            .await
            .unwrap();
        assert_eq!(
            (plan.payload.as_str(), plan.rev),
            (blueprint_doc::EMPTY_PLAN, 2)
        );
    }

    #[tokio::test]
    async fn test_a_save_without_a_usable_if_match_is_refused_with_428() {
        let w = world().await;
        let uri = format!("/api/blueprints/{}/{}", w.pid, w.plid);
        for m in [
            None,
            Some("*"),
            Some(""),
            Some("abc"),
            Some("0"),
            Some("-1"),
            Some(r#""1"#),
        ] {
            let (status, _, body) =
                send(&w.app, put(&uri, Some(OWNER), m, blueprint_doc::EMPTY_PLAN)).await;
            assert_eq!(status, StatusCode::PRECONDITION_REQUIRED, "{m:?}");
            assert!(json(&body)["errors"][0]
                .as_str()
                .unwrap()
                .contains("If-Match"));
        }
        let plan = db::get_blueprint_plan(&w.pool, w.pid, w.plid, w.owner)
            .await
            .unwrap();
        assert_eq!(plan.rev, 1, "nothing was written");
    }

    #[tokio::test]
    async fn test_a_plan_that_cannot_be_read_is_refused_with_every_problem() {
        let w = world().await;
        let uri = format!("/api/blueprints/{}/{}", w.pid, w.plid);
        let bad = r#"{"v":1,"root":"main","graphs":{"main":{"nodes":{"a":{"kind":"source"},"b":{"kind":"machine","status":"blocked"}},"wires":[["a","b.x"]]}}}"#;
        let (status, _, body) = send(&w.app, put(&uri, Some(OWNER), Some("1"), bad)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(json(&body)["errors"].as_array().unwrap().len(), 3, "{body}");
        let (status, _, _) = send(&w.app, put(&uri, Some(OWNER), Some("1"), "{ not json")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        // Too large: refused before it is parsed.
        let huge = format!(r#"{{"pad":"{}"}}"#, "x".repeat(blueprint_doc::MAX_PAYLOAD));
        let (status, _, body) = send(&w.app, put(&uri, Some(OWNER), Some("1"), &huge)).await;
        assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
        assert!(json(&body)["errors"][0].as_str().unwrap().contains("1 MB"));
        let plan = db::get_blueprint_plan(&w.pool, w.pid, w.plid, w.owner)
            .await
            .unwrap();
        assert_eq!(plan.rev, 1, "nothing was written");
    }

    #[tokio::test]
    async fn test_saves_and_the_outline_are_refused_to_everyone_but_the_owner() {
        let w = world().await;
        let uri = format!("/api/blueprints/{}/{}", w.pid, w.plid);
        let outline = format!("/blueprints/{}/{}/outline", w.pid, w.plid);
        // No session: the login answer, never the handler.
        let (status, location, _) = send(
            &w.app,
            put(&uri, None, Some("1"), blueprint_doc::EMPTY_PLAN),
        )
        .await;
        assert_eq!(
            (status, location.as_str()),
            (StatusCode::SEE_OTHER, "/admin/login")
        );
        let (status, _, _) = send(&w.app, get(&outline, None)).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        for cookie in [ADMIN, MEMBER] {
            let (status, _, _) = send(
                &w.app,
                put(&uri, Some(cookie), Some("1"), blueprint_doc::EMPTY_PLAN),
            )
            .await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{cookie}");
            let (status, _, body) = send(&w.app, get(&outline, Some(cookie))).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{cookie}");
            assert!(!body.contains("token_gate"), "{cookie} read the outline");
        }
        // The owner, at a plan that is not there or not under that project.
        let BlueprintNameOutcome::Done(other) =
            db::create_blueprint_project(&w.pool, w.owner, "other").await
        else {
            panic!()
        };
        for wrong in [
            format!("/api/blueprints/{}/999999", w.pid),
            format!("/api/blueprints/{other}/{}", w.plid),
            "/api/blueprints/abc/1".to_string(),
        ] {
            let (status, _, _) = send(
                &w.app,
                put(&wrong, Some(OWNER), Some("1"), blueprint_doc::EMPTY_PLAN),
            )
            .await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{wrong}");
        }
        let plan = db::get_blueprint_plan(&w.pool, w.pid, w.plid, w.owner)
            .await
            .unwrap();
        assert_eq!(
            (plan.rev, plan.payload.as_str()),
            (1, DEMO_PLAN),
            "nothing was written"
        );
    }

    /// The open tab's poll. It is a page route: the owner's cookie or a 404.
    #[tokio::test]
    async fn test_the_rev_route_answers_the_owner_and_is_404_to_everyone_else() {
        let w = world().await;
        let uri = format!("/blueprints/{}/{}/rev", w.pid, w.plid);
        let resp = w.app.clone().oneshot(get(&uri, Some(OWNER))).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        // An answer from a cache would be a rev from the past.
        assert_eq!(resp.headers()["cache-control"], "no-store");
        let (_, _, body) = send(&w.app, get(&uri, Some(OWNER))).await;
        // `by` is who wrote the newest revision: the plan was made in the
        // browser, so that is the editor.
        assert_eq!(
            json(&body),
            serde_json::json!({ "rev": 1, "by": "the editor in another tab" })
        );

        // It follows a save.
        let save = format!("/api/blueprints/{}/{}", w.pid, w.plid);
        let (status, _, _) = send(
            &w.app,
            put(&save, Some(OWNER), Some("1"), blueprint_doc::EMPTY_PLAN),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (_, _, body) = send(&w.app, get(&uri, Some(OWNER))).await;
        assert_eq!(json(&body)["rev"], 2);
        // An AI's write and a revert are each named for what they are.
        let ai = BlueprintAuthor::Token {
            id: 1,
            label: "claude-laptop".into(),
        };
        db::save_blueprint_plan(&w.pool, w.pid, w.plid, w.owner, DEMO_PLAN, 2, &ai).await;
        let (_, _, body) = send(&w.app, get(&uri, Some(OWNER))).await;
        assert_eq!(
            json(&body),
            serde_json::json!({ "rev": 3, "by": "the AI token claude-laptop" })
        );
        let revert = BlueprintAuthor::Revert { of_rev: 2 };
        db::save_blueprint_plan(&w.pool, w.pid, w.plid, w.owner, DEMO_PLAN, 3, &revert).await;
        let (_, _, body) = send(&w.app, get(&uri, Some(OWNER))).await;
        assert_eq!(json(&body)["by"], "a revert to rev 2");

        // Signed out, a granted admin, a member: a 404 with nothing in it,
        // never a redirect to the login page.
        for cookie in [None, Some(ADMIN), Some(MEMBER)] {
            let (status, location, body) = send(&w.app, get(&uri, cookie)).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{cookie:?}");
            assert_eq!((location.as_str(), body.as_str()), ("", ""), "{cookie:?}");
        }
        // The owner, at a plan that is not there, or an id that is no id.
        for wrong in [
            format!("/blueprints/{}/999999/rev", w.pid),
            format!("/blueprints/999999/{}/rev", w.plid),
            "/blueprints/abc/1/rev".to_string(),
        ] {
            let (status, _, _) = send(&w.app, get(&wrong, Some(OWNER))).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{wrong}");
        }
        // The plan page tells the editor where to ask.
        let page = format!("/blueprints/{}/{}", w.pid, w.plid);
        let (_, _, body) = send(&w.app, get(&page, Some(OWNER))).await;
        assert!(body.contains(&format!(r#"data-rev-url="{uri}""#)));
    }

    // ── History and revert ──────────────────────────────────────────────────

    /// A world whose plan has three revisions: made in the browser (rev 1,
    /// the demo), then an AI's write (rev 2, empty), then another (rev 3).
    async fn world_with_history() -> World {
        let w = world().await;
        let ai = BlueprintAuthor::Token {
            id: 1,
            label: "claude-laptop".into(),
        };
        for (rev, text) in [(1, blueprint_doc::EMPTY_PLAN), (2, ONE_MACHINE)] {
            let saved =
                db::save_blueprint_plan(&w.pool, w.pid, w.plid, w.owner, text, rev, &ai).await;
            assert_eq!(saved, BlueprintSaveOutcome::Saved(rev + 1));
        }
        w
    }

    const ONE_MACHINE: &str = r#"{"v":1,"root":"main","graphs":{"main":{"nodes":{"m":{"kind":"machine","out":{"z":"T"}}},"wires":[]}},"layout":{"main/m":[2,3]}}"#;

    fn revert(w: &World, rev: i64, cookie: Option<&str>, if_match: Option<&str>) -> Request<Body> {
        let uri = format!("/api/blueprints/{}/{}/revert/{rev}", w.pid, w.plid);
        let mut b = Request::builder().method("POST").uri(uri);
        if let Some(c) = cookie {
            b = b.header("cookie", c);
        }
        if let Some(m) = if_match {
            b = b.header("if-match", m);
        }
        b.body(Body::empty()).unwrap()
    }

    async fn stored(w: &World) -> (i64, String) {
        let plan = db::get_blueprint_plan(&w.pool, w.pid, w.plid, w.owner)
            .await
            .unwrap();
        (plan.rev, plan.payload)
    }

    /// The History tab: each revision with when, who, its counts and a way
    /// back to it. The newest row is the plan as it stands and has no button.
    #[tokio::test]
    async fn test_the_history_lists_every_revision_newest_first() {
        let w = world_with_history().await;
        let uri = format!("/blueprints/{}/{}/history", w.pid, w.plid);
        let (status, _, html) = send(&w.app, get(&uri, Some(OWNER))).await;
        assert_eq!(status, StatusCode::OK);
        assert!(html.contains(r#"id="bp-history""#));
        assert!(html.contains("3 revisions"));
        let at = |needle: &str| html.find(needle).unwrap_or_else(|| panic!("no {needle}"));
        assert!(at("rev 3") < at("rev 2") && at("rev 2") < at("rev 1"));
        assert_eq!(html.matches("claude-laptop").count(), 2);
        assert!(html.contains(">browser<"));
        assert!(html.contains("1 machine · 0 wires · 0 dangling · 0 mismatch"));
        assert!(html.contains("11 machines · 14 wires · 1 dangling · 1 mismatch"));
        // Revert buttons for the two earlier revisions, none for the current.
        assert_eq!(html.matches("Revert to this").count(), 2);
        assert!(html.contains("the plan as it stands"));
        for rev in [1, 2] {
            let url = format!(
                r#"data-bp-revert="/api/blueprints/{}/{}/revert/{rev}""#,
                w.pid, w.plid
            );
            assert!(html.contains(&url), "{url}");
        }
        assert!(!html.contains("/revert/3\""));

        // The plan page carries the same list in its third tab, and tells the
        // editor where to fetch it again.
        let page = format!("/blueprints/{}/{}", w.pid, w.plid);
        let (_, _, body) = send(&w.app, get(&page, Some(OWNER))).await;
        assert!(body.contains(r#"data-bp-tab="history""#));
        assert!(body.contains(&format!(r#"data-history="{uri}""#)));
        assert!(body.contains("3 revisions"));
        assert_eq!(body.matches("Revert to this").count(), 2);
    }

    /// A token's label is free text the owner typed; the history escapes it.
    #[tokio::test]
    async fn test_a_token_label_is_escaped_in_the_history() {
        let w = world().await;
        let ai = BlueprintAuthor::Token {
            id: 1,
            label: "<script>alert(1)</script>".into(),
        };
        db::save_blueprint_plan(&w.pool, w.pid, w.plid, w.owner, DEMO_PLAN, 1, &ai).await;
        let uri = format!("/blueprints/{}/{}/history", w.pid, w.plid);
        let (_, _, html) = send(&w.app, get(&uri, Some(OWNER))).await;
        assert!(html.contains("&lt;script&gt;") || html.contains("&#60;script&#62;"));
        assert!(!html.contains("<script>alert"));
    }

    /// The history is a page route: the owner's cookie or a 404, and a plan
    /// that is not the owner's has no history to show.
    #[tokio::test]
    async fn test_the_history_is_404_to_everyone_but_the_owner() {
        let w = world_with_history().await;
        let uri = format!("/blueprints/{}/{}/history", w.pid, w.plid);
        let (status, _, _) = send(&w.app, get(&uri, Some(OWNER))).await;
        assert_eq!(status, StatusCode::OK, "the positive control");

        for cookie in [None, Some(ADMIN), Some(MEMBER)] {
            let (status, location, body) = send(&w.app, get(&uri, cookie)).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{cookie:?}");
            assert_eq!((location.as_str(), body.as_str()), ("", ""), "{cookie:?}");
        }
        // Another user's plan, even to the owner: not an empty list, a 404.
        let sam = db::get_session(&w.pool, "member-sess").await.unwrap();
        let sam = UserId(sam.user_id);
        let BlueprintNameOutcome::Done(theirs) =
            db::create_blueprint_project(&w.pool, sam, "theirs").await
        else {
            panic!()
        };
        let BlueprintNameOutcome::Done(their_plan) =
            db::create_blueprint_plan(&w.pool, theirs, sam, "secret", DEMO_PLAN).await
        else {
            panic!()
        };
        for wrong in [
            format!("/blueprints/{theirs}/{their_plan}/history"),
            format!("/blueprints/{}/{their_plan}/history", w.pid),
            format!("/blueprints/{}/999999/history", w.pid),
            format!("/blueprints/999999/{}/history", w.plid),
            "/blueprints/abc/1/history".to_string(),
        ] {
            let (status, _, body) = send(&w.app, get(&wrong, Some(OWNER))).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{wrong}");
            assert_eq!(body, "", "{wrong}");
        }
    }

    /// Revert is an ordinary write: it lands as a new rev holding the old
    /// payload byte for byte, the history names it, and it can be reverted.
    #[tokio::test]
    async fn test_a_revert_lands_as_a_new_rev_and_can_itself_be_reverted() {
        let w = world_with_history().await;
        assert_eq!(stored(&w).await, (3, ONE_MACHINE.to_string()));

        // Back to rev 1, the demo.
        let resp = w
            .app
            .clone()
            .oneshot(revert(&w, 1, Some(OWNER), Some(r#""3""#)))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(resp.headers()["etag"], r#""4""#);
        assert_eq!(stored(&w).await, (4, DEMO_PLAN.to_string()));
        let history = format!("/blueprints/{}/{}/history", w.pid, w.plid);
        let (_, _, html) = send(&w.app, get(&history, Some(OWNER))).await;
        assert!(html.contains("4 revisions"));
        assert!(html.contains("revert of rev 1"));
        // Nothing was rewound: revs 1 to 3 are all still there to go back to.
        assert_eq!(html.matches("Revert to this").count(), 3);

        // Revert the revert: back to what rev 3 held.
        let (status, _, body) = send(&w.app, revert(&w, 3, Some(OWNER), Some("4"))).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json(&body), serde_json::json!({ "rev": 5, "reverted": 3 }));
        assert_eq!(stored(&w).await, (5, ONE_MACHINE.to_string()));
        let (_, _, html) = send(&w.app, get(&history, Some(OWNER))).await;
        assert!(html.contains("revert of rev 3") && html.contains("revert of rev 1"));
        // And the poll names it.
        let rev_uri = format!("/blueprints/{}/{}/rev", w.pid, w.plid);
        let (_, _, body) = send(&w.app, get(&rev_uri, Some(OWNER))).await;
        assert_eq!(
            json(&body),
            serde_json::json!({ "rev": 5, "by": "a revert to rev 3" })
        );
    }

    /// A revert needs `If-Match` (428), is refused on a stale rev (412, with
    /// the current rev and who saved it), and an unknown revision is a 404.
    /// None of them writes anything.
    #[tokio::test]
    async fn test_a_revert_without_the_current_rev_is_refused_and_changes_nothing() {
        let w = world_with_history().await;
        let before = db::list_blueprint_revisions(&w.pool, w.pid, w.plid, w.owner)
            .await
            .len();

        for missing in [None, Some("*"), Some("abc")] {
            let (status, _, _) = send(&w.app, revert(&w, 1, Some(OWNER), missing)).await;
            assert_eq!(status, StatusCode::PRECONDITION_REQUIRED, "{missing:?}");
        }
        let resp = w
            .app
            .clone()
            .oneshot(revert(&w, 1, Some(OWNER), Some("2")))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::PRECONDITION_FAILED);
        assert_eq!(resp.headers()["etag"], r#""3""#);
        let (_, _, body) = send(&w.app, revert(&w, 1, Some(OWNER), Some("2"))).await;
        assert_eq!(json(&body)["rev"], 3);
        assert_eq!(json(&body)["by"], "the AI token claude-laptop");
        // A rev the plan has no revision at, an id that is no id, a plan that
        // is not there.
        for (rev, plan) in [(9, w.plid), (0, w.plid), (1, 999_999)] {
            let uri = format!("/api/blueprints/{}/{plan}/revert/{rev}", w.pid);
            let req = Request::builder()
                .method("POST")
                .uri(&uri)
                .header("cookie", OWNER)
                .header("if-match", "3")
                .body(Body::empty())
                .unwrap();
            let (status, _, _) = send(&w.app, req).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
        }

        assert_eq!(stored(&w).await, (3, ONE_MACHINE.to_string()));
        let after = db::list_blueprint_revisions(&w.pool, w.pid, w.plid, w.owner)
            .await
            .len();
        assert_eq!(after, before);
    }

    /// The browser's own stale save names who got there first, for the banner.
    #[tokio::test]
    async fn test_a_stale_save_says_who_saved_first() {
        let w = world_with_history().await;
        let uri = format!("/api/blueprints/{}/{}", w.pid, w.plid);
        let (status, _, body) = send(
            &w.app,
            put(&uri, Some(OWNER), Some("1"), blueprint_doc::EMPTY_PLAN),
        )
        .await;
        assert_eq!(status, StatusCode::PRECONDITION_FAILED);
        assert_eq!(json(&body)["rev"], 3);
        assert_eq!(json(&body)["by"], "the AI token claude-laptop");
    }

    /// Revert is the owner's alone: signed out is sent to log in, a member
    /// and a granted admin get the 404, and the plan is untouched.
    #[tokio::test]
    async fn test_a_revert_is_refused_to_everyone_but_the_owner() {
        let w = world_with_history().await;
        let (status, location, _) = send(&w.app, revert(&w, 1, None, Some("3"))).await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        assert_eq!(location, "/admin/login");
        for cookie in [ADMIN, MEMBER] {
            let (status, _, _) = send(&w.app, revert(&w, 1, Some(cookie), Some("3"))).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{cookie}");
        }
        assert_eq!(stored(&w).await, (3, ONE_MACHINE.to_string()));

        // The positive control: the same request, as the owner, lands.
        let (status, _, _) = send(&w.app, revert(&w, 1, Some(OWNER), Some("3"))).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(stored(&w).await.0, 4);
    }

    #[test]
    fn test_history_when_shows_a_moment_or_a_run() {
        let at = "2026-11-28 14:02:11";
        assert_eq!(history_when(at, at), "2026-11-28 14:02");
        assert_eq!(history_when(at, "2026-11-28 14:02:55"), "2026-11-28 14:02");
        assert_eq!(
            history_when("2026-11-28 13:40:00", at),
            "2026-11-28 13:40 – 14:02"
        );
        assert_eq!(
            history_when("2026-11-27 23:58:00", "2026-11-28 00:03:00"),
            "2026-11-27 23:58 – 2026-11-28 00:03"
        );
    }

    #[test]
    fn test_if_match_reads_bare_quoted_and_weak_revs() {
        let h = |v: &str| {
            let mut m = HeaderMap::new();
            m.insert(header::IF_MATCH, v.parse().unwrap());
            if_match(&m)
        };
        assert_eq!(h("14"), Some(14));
        assert_eq!(h(r#""14""#), Some(14));
        assert_eq!(h(r#"W/"14""#), Some(14));
        assert_eq!(h(" 14 "), Some(14));
        for bad in ["*", "", "x", "0", "-3", r#""14"#, r#""1", "2""#] {
            assert_eq!(h(bad), None, "{bad}");
        }
        assert_eq!(if_match(&HeaderMap::new()), None);
    }

    // ── JSON input ──────────────────────────────────────────────────────────

    /// Plans that use the reserved key, each somewhere the validator or the
    /// typed read would otherwise take at face value.
    fn plans_using_the_reserved_key() -> Vec<String> {
        use crate::safe_json::testkit::wrapped;
        vec![
            format!(
                r#"{{"v":{},"root":"main","graphs":{{"main":{{"nodes":{{}},"wires":[]}}}}}}"#,
                wrapped("1")
            ),
            format!(
                r#"{{"v":1,"root":"main","graphs":{{"main":{{"nodes":{{"a":{{"kind":"machine","in":{}}}}},"wires":[]}}}}}}"#,
                wrapped("{}")
            ),
            format!(
                r#"{{"v":1,"root":"main","graphs":{{"main":{{"nodes":{{"s":{{"kind":"blueprint","graph":{}}}}},"wires":[]}}}}}}"#,
                wrapped(r#""main""#)
            ),
            format!(
                r#"{{"v":1,"root":"main","graphs":{{"main":{{"nodes":{{}},"wires":[]}}}},"x":{}}}"#,
                wrapped("1")
            ),
        ]
    }

    #[tokio::test]
    async fn test_a_save_using_the_reserved_key_is_refused_and_changes_nothing() {
        let w = world().await;
        let uri = format!("/api/blueprints/{}/{}", w.pid, w.plid);
        for doc in plans_using_the_reserved_key() {
            let (status, _, body) = send(&w.app, put(&uri, Some(OWNER), Some("1"), &doc)).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{doc}: {body}");
            assert!(body.contains("not valid JSON"), "{body}");
        }
        let plan = db::get_blueprint_plan(&w.pool, w.pid, w.plid, w.owner)
            .await
            .unwrap();
        assert_eq!(plan.rev, 1);
        assert_eq!(plan.payload, DEMO_PLAN);

        // The control: an ordinary save at the same rev lands.
        let (status, _, _) = send(
            &w.app,
            put(&uri, Some(OWNER), Some("1"), blueprint_doc::EMPTY_PLAN),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
    }

    /// A plan stored before the module existed, holding the key, is read as
    /// any other unreadable plan: the page opens on an empty plan and the
    /// outline is a 404.
    #[tokio::test]
    async fn test_a_stored_plan_using_the_reserved_key_is_not_read() {
        let w = world().await;
        let stored = plans_using_the_reserved_key().remove(1);
        sqlx::query("UPDATE blueprint_plans SET payload = ? WHERE id = ?")
            .bind(&stored)
            .bind(w.plid)
            .execute(&w.pool)
            .await
            .unwrap();
        let page = format!("/blueprints/{}/{}", w.pid, w.plid);
        let (status, _, html) = send(&w.app, get(&page, Some(OWNER))).await;
        assert_eq!(status, StatusCode::OK);
        assert!(
            html.contains("No machines yet."),
            "the stored plan was read"
        );
        let (status, _, _) = send(&w.app, get(&format!("{page}/outline"), Some(OWNER))).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    /// A save or a revert the database refuses is `503`, "try again", which
    /// the editor retries. Never the `404` that reads as "the plan is gone".
    #[tokio::test]
    async fn test_a_save_or_revert_the_database_refuses_is_a_503() {
        let w = world().await;
        let uri = format!("/api/blueprints/{}/{}", w.pid, w.plid);
        // A browser save may update its run's revision row rather than add
        // one, so both are refused.
        for on in ["INSERT", "UPDATE"] {
            sqlx::query(&format!(
                "CREATE TRIGGER no_revision_{on} BEFORE {on} ON blueprint_revisions
                 BEGIN SELECT RAISE(ABORT, 'refused for the test'); END"
            ))
            .execute(&w.pool)
            .await
            .unwrap();
        }
        let resp = w
            .app
            .clone()
            .oneshot(put(&uri, Some(OWNER), Some("1"), blueprint_doc::EMPTY_PLAN))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(resp.headers()["retry-after"], "5");
        let revert = Request::builder()
            .method("POST")
            .uri(format!("{uri}/revert/1"))
            .header("cookie", OWNER)
            .header("if-match", "1")
            .body(Body::empty())
            .unwrap();
        let (status, _, _) = send(&w.app, revert).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        let plan = db::get_blueprint_plan(&w.pool, w.pid, w.plid, w.owner)
            .await
            .unwrap();
        assert_eq!(plan.rev, 1, "nothing was written");
    }

    // ── Deeply nested input ─────────────────────────────────────────────────

    #[tokio::test]
    async fn test_a_deeply_nested_save_is_refused_and_a_stored_one_is_not_read() {
        use crate::safe_json::testkit::{deep, nested_reserved};
        let w = world().await;
        let uri = format!("/api/blueprints/{}/{}", w.pid, w.plid);
        for x in [deep(5000), nested_reserved(150)] {
            let doc = format!(
                r#"{{"v":1,"root":"main","graphs":{{"main":{{"nodes":{{}},"wires":[]}}}},"x":{x}}}"#
            );
            let (status, _, _) = send(&w.app, put(&uri, Some(OWNER), Some("1"), &doc)).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
        }
        let stored = format!(
            r#"{{"v":1,"root":"main","graphs":{{"main":{{"nodes":{{"s":{{"kind":"blueprint","graph":{}}}}},"wires":[]}}}}}}"#,
            nested_reserved(150)
        );
        sqlx::query("UPDATE blueprint_plans SET payload = ? WHERE id = ?")
            .bind(&stored)
            .bind(w.plid)
            .execute(&w.pool)
            .await
            .unwrap();
        let page = format!("/blueprints/{}/{}", w.pid, w.plid);
        let (status, _, _) = send(&w.app, get(&page, Some(OWNER))).await;
        assert_eq!(status, StatusCode::OK);
        let (status, _, _) = send(&w.app, get(&format!("{page}/outline"), Some(OWNER))).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    // ── Arrange: the layout, computed and not saved ─────────────────────────

    fn arrange_req(uri: &str, cookie: Option<&str>, body: &str) -> Request<Body> {
        let mut b = Request::builder()
            .method("POST")
            .uri(uri)
            .header("content-type", "application/json");
        if let Some(c) = cookie {
            b = b.header("cookie", c);
        }
        b.body(Body::from(body.to_string())).unwrap()
    }

    /// The plan's rev, payload and revision count: what "nothing written"
    /// compares.
    async fn untouched(w: &World) -> (i64, String, usize) {
        let plan = db::get_blueprint_plan(&w.pool, w.pid, w.plid, w.owner)
            .await
            .unwrap();
        let revisions = db::list_blueprint_revisions(&w.pool, w.pid, w.plid, w.owner)
            .await
            .len();
        (plan.rev, plan.payload, revisions)
    }

    #[tokio::test]
    async fn test_arrange_answers_every_node_of_the_graph_and_writes_nothing() {
        let w = world().await;
        let before = untouched(&w).await;
        let uri = format!("/api/blueprints/{}/{}/arrange", w.pid, w.plid);
        let (status, _, body) = send(&w.app, arrange_req(&uri, Some(OWNER), DEMO_PLAN)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let answer = json(&body);
        assert_eq!(answer["graph"], "main", "the root by default");
        let doc = blueprint_doc::parse(DEMO_PLAN).unwrap();
        let keys: Vec<String> = answer["layout"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        let mut want: Vec<String> = doc.graphs["main"]
            .nodes
            .keys()
            .map(|n| format!("main/{n}"))
            .collect();
        // serde_json's Map may sort; the raw body keeps document order.
        let at = |k: &str| body.find(&format!("\"{k}\"")).unwrap();
        assert!(
            want.windows(2).all(|p| at(&p[0]) < at(&p[1])),
            "positions in document order: {body}"
        );
        want.sort();
        let mut got = keys.clone();
        got.sort();
        assert_eq!(got, want, "one position per node of the graph");
        for (k, p) in answer["layout"].as_object().unwrap() {
            let xy = p.as_array().unwrap();
            assert!(xy.len() == 2 && xy.iter().all(|v| v.is_i64()), "{k}: {p}");
        }
        // The block keeps the corner the graph's boxes had.
        let current = blueprint_doc::graph_positions(DEMO_PLAN, "main", &doc);
        let floor_min = |v: Vec<f64>| v.into_iter().fold(f64::INFINITY, f64::min).floor() as i64;
        let corner = (
            floor_min(current.values().map(|p| p.0).collect()),
            floor_min(current.values().map(|p| p.1).collect()),
        );
        let laid: Vec<(i64, i64)> = answer["layout"]
            .as_object()
            .unwrap()
            .values()
            .map(|p| (p[0].as_i64().unwrap(), p[1].as_i64().unwrap()))
            .collect();
        assert_eq!(
            (
                laid.iter().map(|p| p.0).min().unwrap(),
                laid.iter().map(|p| p.1).min().unwrap()
            ),
            corner
        );
        // Another graph, by name.
        let (status, _, body) = send(
            &w.app,
            arrange_req(&format!("{uri}?graph=db"), Some(OWNER), DEMO_PLAN),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let answer = json(&body);
        assert_eq!(answer["graph"], "db");
        assert_eq!(
            answer["layout"].as_object().unwrap().len(),
            doc.graphs["db"].nodes.len()
        );
        assert!(answer["layout"]
            .as_object()
            .unwrap()
            .keys()
            .all(|k| k.starts_with("db/")));
        assert_eq!(untouched(&w).await, before, "nothing was written");
    }

    /// With a selection, only the selected nodes come back, as one block
    /// right of every other box; the rest stays put. A name the graph does not
    /// have is a 400, and naming every node is the whole graph.
    #[tokio::test]
    async fn test_arrange_with_a_selection_answers_only_the_selection_beside_the_rest() {
        let w = world().await;
        let before = untouched(&w).await;
        let uri = format!("/api/blueprints/{}/{}/arrange", w.pid, w.plid);
        let doc = blueprint_doc::parse(DEMO_PLAN).unwrap();
        let names: Vec<&String> = doc.graphs["main"].nodes.keys().collect();
        let (a, b) = (names[0].as_str(), names[1].as_str());
        let (status, _, body) = send(
            &w.app,
            arrange_req(&format!("{uri}?nodes={a},{b}"), Some(OWNER), DEMO_PLAN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let answer = json(&body);
        let layout = answer["layout"].as_object().unwrap();
        let mut keys: Vec<&String> = layout.keys().collect();
        keys.sort();
        let mut want = vec![format!("main/{a}"), format!("main/{b}")];
        want.sort();
        assert_eq!(keys, want.iter().collect::<Vec<_>>());
        // Right of every box that was not chosen.
        let current = blueprint_doc::graph_positions(DEMO_PLAN, "main", &doc);
        let reach = current
            .iter()
            .filter(|(n, _)| n.as_str() != a && n.as_str() != b)
            .map(|(n, p)| p.0 + blueprint_doc::node_size(n, &doc.graphs["main"].nodes[n], &doc).0)
            .fold(f64::MIN, f64::max);
        for (k, p) in layout {
            assert!(
                p[0].as_f64().unwrap() >= reach,
                "{k} at {p} is not right of the rest"
            );
        }
        // A stray name.
        let (status, _, body) = send(
            &w.app,
            arrange_req(&format!("{uri}?nodes={a},nope"), Some(OWNER), DEMO_PLAN),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(body.contains(r#"has no node \"nope\""#), "{body}");
        // Every node named: the whole graph, as with none.
        let every = names
            .iter()
            .map(|n| n.as_str())
            .collect::<Vec<_>>()
            .join(",");
        let (_, _, whole) = send(&w.app, arrange_req(&uri, Some(OWNER), DEMO_PLAN)).await;
        let (_, _, all) = send(
            &w.app,
            arrange_req(&format!("{uri}?nodes={every}"), Some(OWNER), DEMO_PLAN),
        )
        .await;
        assert_eq!(all, whole);
        assert_eq!(untouched(&w).await, before, "nothing was written");
    }

    #[tokio::test]
    async fn test_arrange_is_refused_to_everyone_but_the_owner() {
        let w = world().await;
        let before = untouched(&w).await;
        let uri = format!("/api/blueprints/{}/{}/arrange", w.pid, w.plid);
        // No session: the login answer, never the handler.
        let (status, location, _) = send(&w.app, arrange_req(&uri, None, DEMO_PLAN)).await;
        assert_eq!(
            (status, location.as_str()),
            (StatusCode::SEE_OTHER, "/admin/login")
        );
        for cookie in [ADMIN, MEMBER] {
            let (status, _, body) = send(&w.app, arrange_req(&uri, Some(cookie), DEMO_PLAN)).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{cookie}");
            assert!(!body.contains("layout"), "{cookie} got a layout");
        }
        // The owner, at a plan that is not there or not under that project.
        let BlueprintNameOutcome::Done(other) =
            db::create_blueprint_project(&w.pool, w.owner, "other").await
        else {
            panic!()
        };
        for wrong in [
            format!("/api/blueprints/{}/999999/arrange", w.pid),
            format!("/api/blueprints/{other}/{}/arrange", w.plid),
            "/api/blueprints/abc/1/arrange".to_string(),
        ] {
            let (status, _, _) = send(&w.app, arrange_req(&wrong, Some(OWNER), DEMO_PLAN)).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{wrong}");
        }
        assert_eq!(untouched(&w).await, before, "nothing was written");
    }

    #[tokio::test]
    async fn test_arrange_refuses_what_a_save_refuses_and_an_unknown_graph() {
        let w = world().await;
        let before = untouched(&w).await;
        let uri = format!("/api/blueprints/{}/{}/arrange", w.pid, w.plid);
        let bad = r#"{"v":1,"root":"main","graphs":{"main":{"nodes":{"a":{"kind":"source"},"b":{"kind":"machine","status":"blocked"}},"wires":[["a","b.x"]]}}}"#;
        let (status, _, body) = send(&w.app, arrange_req(&uri, Some(OWNER), bad)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(json(&body)["errors"].as_array().unwrap().len(), 3, "{body}");
        let (status, _, _) = send(&w.app, arrange_req(&uri, Some(OWNER), "{ not json")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (status, _, body) = send(
            &w.app,
            arrange_req(&format!("{uri}?graph=nope"), Some(OWNER), DEMO_PLAN),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(json(&body)["errors"][0].as_str().unwrap().contains("nope"));
        let huge = format!(r#"{{"pad":"{}"}}"#, "x".repeat(blueprint_doc::MAX_PAYLOAD));
        let (status, _, body) = send(&w.app, arrange_req(&uri, Some(OWNER), &huge)).await;
        assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
        assert!(json(&body)["errors"][0].as_str().unwrap().contains("1 MB"));
        assert_eq!(untouched(&w).await, before, "nothing was written");
    }

    #[tokio::test]
    async fn test_a_deeply_nested_arrange_is_refused() {
        use crate::safe_json::testkit::{deep, nested_reserved};
        let w = world().await;
        let uri = format!("/api/blueprints/{}/{}/arrange", w.pid, w.plid);
        for x in [deep(5000), nested_reserved(150)] {
            let doc = format!(
                r#"{{"v":1,"root":"main","graphs":{{"main":{{"nodes":{{}},"wires":[]}}}},"x":{x}}}"#
            );
            let (status, _, _) = send(&w.app, arrange_req(&uri, Some(OWNER), &doc)).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
        }
    }
}
