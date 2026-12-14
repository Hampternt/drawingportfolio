//! Blueprints for an AI (`/api/blueprints/ai/…`): what a token opens.
//!
//! Claude Code, working in another repo, reads a plan here as context. Plan
//! and decisions: `docs/manifests/2026-11-28-blueprints-ai-api.md`.
//!
//! **Who reaches what.**
//!
//! - Every route takes [`BlueprintToken`] and nothing else. That extractor
//!   reads only the `Authorization: Bearer` header, so the owner's session
//!   cookie alone gets `401` here, and the `401` is decided before any
//!   handler runs: it says nothing about which projects or plans exist.
//! - Projects and plans are addressed **by name** (the browser's pages use
//!   numeric ids). A rename therefore changes a plan's URL here.
//! - Every query takes the token's owner *and* its [`PlanReach`]. A plan the
//!   token does not reach, a plan that does not exist and a project that
//!   does not exist all get the same `404`.
//! - No CORS headers: nothing here is meant to be called from a web page.
//!
//! What is served never includes `layout`. Positions belong to the canvas,
//! and an AI that never sees them cannot shuffle the boxes.
//!
//! **The write** (`PUT …/{plan}.json`) shares its route with the export. It
//! is the one handler here that changes anything, so it also checks
//! `token.scope` itself: the extractor only says the token is live. It saves
//! through `db::save_blueprint_plan`, the same compare-and-set the browser's
//! save uses, and the layout stays the server's
//! ([`blueprint_doc::merge_layout`]).

use super::blueprint::{if_match, json_error, with_etag};
use crate::{
    blueprint_doc::{self, Outline},
    db,
    middleware::{db_unavailable, BlueprintToken},
    models::{BlueprintAuthor, BlueprintNamedPlan, BlueprintSaveOutcome, PlanReach, TokenScope},
    AppState,
};
use askama::Template;
use axum::{
    body::Bytes,
    extract::{DefaultBodyLimit, Path, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{any, get},
    Json, Router,
};
use serde::Serialize;
use std::sync::Arc;

/// Where these routes live. The index builds every link from it.
const BASE: &str = "/api/blueprints/ai";

/// A database error, logged, as the `503` that says "try again".
fn busy(what: &str, e: sqlx::Error) -> Response {
    tracing::error!("{what}: {e}");
    db_unavailable()
}

/// The one `404`: out of the token's reach, or not there at all. The two are
/// deliberately indistinguishable.
fn not_found() -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(serde_json::json!({
            "errors": ["no such project or plan for this token"]
        })),
    )
        .into_response()
}

// ── The index ───────────────────────────────────────────────────────────────

#[derive(Serialize)]
struct Index {
    token: IndexToken,
    projects: Vec<IndexProject>,
}

/// What the token asking is allowed, so an AI can tell before it tries
/// whether it may write. Never the token itself.
#[derive(Serialize)]
struct IndexToken {
    label: String,
    scope: &'static str,
    /// "all", or "one" for a token minted for a single plan.
    plans: &'static str,
}

#[derive(Serialize)]
struct IndexProject {
    name: String,
    outline: String,
    plans: Vec<IndexPlan>,
}

#[derive(Serialize)]
struct IndexPlan {
    name: String,
    rev: i64,
    outline: String,
    json: String,
}

/// `GET /api/blueprints/ai/`: the projects and plans this token reaches,
/// with the URL of each outline and export.
///
/// A token for every plan also lists the projects that hold none yet. A
/// token for one plan lists that plan's project and nothing else, or nothing
/// at all once its plan is gone.
async fn index(token: BlueprintToken, State(state): State<Arc<AppState>>) -> Response {
    let names =
        match db::list_blueprint_projects_reached(&state.pool, token.owner, token.reach).await {
            Ok(names) => names,
            Err(e) => return busy("index", e),
        };
    let plans = match db::list_blueprint_plans_reached(&state.pool, token.owner, token.reach).await
    {
        Ok(plans) => plans,
        Err(e) => return busy("index", e),
    };
    let mut projects: Vec<IndexProject> = names
        .into_iter()
        .map(|name| IndexProject {
            outline: format!("{BASE}/{name}/outline.md"),
            name,
            plans: Vec::new(),
        })
        .collect();
    for plan in plans {
        let at = match projects.iter().position(|p| p.name == plan.project) {
            Some(at) => at,
            None => {
                projects.push(IndexProject {
                    outline: format!("{BASE}/{}/outline.md", plan.project),
                    name: plan.project.clone(),
                    plans: Vec::new(),
                });
                projects.len() - 1
            }
        };
        projects[at].plans.push(IndexPlan {
            outline: format!("{BASE}/{}/{}/outline.md", plan.project, plan.name),
            json: format!("{BASE}/{}/{}.json", plan.project, plan.name),
            name: plan.name,
            rev: plan.rev,
        });
    }
    Json(Index {
        token: IndexToken {
            label: token.label,
            scope: token.scope.as_str(),
            plans: match token.reach {
                PlanReach::All => "all",
                PlanReach::Only(_) => "one",
            },
        },
        projects,
    })
    .into_response()
}

// ── outline.md ──────────────────────────────────────────────────────────────

/// One or more plans as text, each in the format of `outlineMd()` in
/// `docs/design/blueprint-planner/canvas/Plan.dc.html`.
#[derive(Template)]
#[template(path = "blueprint/outline.md")]
struct OutlineMdTemplate {
    plans: Vec<MdPlan>,
}

struct MdPlan {
    project: String,
    name: String,
    rev: i64,
    outline: Outline,
}

impl MdPlan {
    fn new(project: &str, plan: BlueprintNamedPlan) -> Self {
        // A stored plan passed validation on its way in. If one somehow does
        // not parse it is outlined as empty, as its page does, rather than
        // failing the whole project's outline.
        let doc = blueprint_doc::parse(&plan.payload)
            .or_else(|_| blueprint_doc::parse(blueprint_doc::EMPTY_PLAN))
            .expect("the empty plan is valid");
        MdPlan {
            project: project.to_string(),
            name: plan.name,
            rev: plan.rev,
            outline: blueprint_doc::outline(&doc),
        }
    }
}

fn markdown(body: String) -> Response {
    (
        [(header::CONTENT_TYPE, "text/markdown; charset=utf-8")],
        body,
    )
        .into_response()
}

/// `GET /api/blueprints/ai/{project}/outline.md`: every plan in the project
/// that the token reaches, one after another.
async fn project_outline(
    token: BlueprintToken,
    State(state): State<Arc<AppState>>,
    Path(project): Path<String>,
) -> Response {
    let plans =
        match db::list_blueprint_plans_by_name(&state.pool, token.owner, &project, token.reach)
            .await
        {
            Ok(plans) => plans,
            Err(e) => return busy("project_outline", e),
        };
    if plans.is_empty() {
        // Nothing to outline. Only a token for every plan may learn that the
        // project exists and is empty; a token for one plan reaches only its
        // plan's project, which is never empty, and is told what it is told
        // about any project its plan is not in.
        let exists = match db::list_blueprint_projects_reached(
            &state.pool,
            token.owner,
            token.reach,
        )
        .await
        {
            Ok(names) => names.contains(&project),
            Err(e) => return busy("project_outline", e),
        };
        return if exists {
            markdown(format!("# {project}\nno plans yet\n"))
        } else {
            not_found()
        };
    }
    let plans = plans
        .into_iter()
        .map(|plan| MdPlan::new(&project, plan))
        .collect();
    markdown(OutlineMdTemplate { plans }.render().unwrap())
}

/// `GET /api/blueprints/ai/{project}/{plan}/outline.md`: one plan.
async fn plan_outline(
    token: BlueprintToken,
    State(state): State<Arc<AppState>>,
    Path((project, plan)): Path<(String, String)>,
) -> Response {
    let plan = match db::get_blueprint_plan_by_name(
        &state.pool,
        token.owner,
        &project,
        &plan,
        token.reach,
    )
    .await
    {
        Ok(Some(plan)) => plan,
        Ok(None) => return not_found(),
        Err(e) => return busy("plan_outline", e),
    };
    let plans = vec![MdPlan::new(&project, plan)];
    markdown(OutlineMdTemplate { plans }.render().unwrap())
}

// ── The JSON export ─────────────────────────────────────────────────────────

/// `GET /api/blueprints/ai/{project}/{plan}.json`: the document an AI edits.
///
/// It is the stored text with `layout` taken out and everything else left
/// byte for byte ([`blueprint_doc::export_without_layout`]): key order is a
/// port's row. `ETag` is the plan's rev, which a write sends back as
/// `If-Match`.
///
/// The router cannot match a `.json` suffix on a parameter, so the route
/// captures the whole last segment and the suffix is taken off here. A plan
/// name is a slug and holds no dot, so there is nothing to confuse.
async fn plan_json(
    token: BlueprintToken,
    State(state): State<Arc<AppState>>,
    Path((project, file)): Path<(String, String)>,
) -> Response {
    let Some(name) = file.strip_suffix(".json") else {
        return not_found();
    };
    let plan =
        match db::get_blueprint_plan_by_name(&state.pool, token.owner, &project, name, token.reach)
            .await
        {
            Ok(Some(plan)) => plan,
            Ok(None) => return not_found(),
            Err(e) => return busy("plan_json", e),
        };
    let Some(body) = blueprint_doc::export_without_layout(&plan.payload) else {
        tracing::error!("blueprint plan {} is not a JSON object", plan.plan_id);
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    (
        [
            (header::CONTENT_TYPE, "application/json".to_string()),
            (header::ETAG, format!("\"{}\"", plan.rev)),
        ],
        body,
    )
        .into_response()
}

// ── The write ───────────────────────────────────────────────────────────────

/// The `412`: the plan is not at the rev this write started from. It carries
/// the rev it is at, as the browser's save is answered.
fn stale(rev: i64) -> Response {
    with_etag(
        StatusCode::PRECONDITION_FAILED,
        rev,
        serde_json::json!({
            "rev": rev,
            "errors": ["this plan changed since that rev: fetch it again and redo the edit"]
        }),
    )
}

/// The answer to a write that landed, in the order the design shows it
/// (`validation()` in `Plan.dc.html`), plus `notes`.
#[derive(Serialize)]
struct WriteAnswer {
    rev: i64,
    nodes: usize,
    wires: usize,
    dangling: usize,
    mismatches: usize,
    problems: Vec<blueprint_doc::Problem>,
    /// What the server did to the layout on the AI's behalf.
    notes: Vec<String>,
}

/// What `notes` tells the AI about its write: everything the server did to
/// the layout on its behalf. Empty when it did nothing.
fn notes(had_layout: bool, merged: &blueprint_doc::Merged) -> Vec<String> {
    let mut notes = Vec::new();
    if had_layout {
        notes.push(
            "\"layout\" in the body was ignored: positions belong to the canvas, and the stored \
             ones were kept"
                .to_string(),
        );
    }
    if !merged.arranged.is_empty() {
        notes.push(format!(
            "arranged by their wires and groups, as their graph had no placed boxes: {}",
            merged.arranged.join(", ")
        ));
    }
    if !merged.under_group.is_empty() {
        let each: Vec<String> = merged
            .under_group
            .iter()
            .map(|(key, group)| format!("{key} ({group})"))
            .collect();
        notes.push(format!(
            "placed under their group's frame: {}",
            each.join(", ")
        ));
    }
    if !merged.beside.is_empty() {
        notes.push(format!(
            "placed beside the existing nodes, arranged by their wires and groups: {}",
            merged.beside.join(", ")
        ));
    }
    if merged.dropped > 0 {
        notes.push(format!(
            "dropped the stored position of {} node{} no longer in the plan",
            merged.dropped,
            if merged.dropped == 1 { "" } else { "s" }
        ));
    }
    notes
}

/// `PUT /api/blueprints/ai/{project}/{plan}.json`: the whole document, as the
/// export gave it and the AI edited it.
///
/// The refusals, in the order they are decided:
///
/// - `401` no live token (the extractor, before anything here runs).
/// - `404` a plan this token does not reach, or that does not exist. This
///   comes before the scope check, so a read token learns nothing from a PUT
///   that a GET would not tell it.
/// - `403` a read token. Its holder can already read this plan.
/// - `413` over 1 MB, `428` no usable `If-Match`, `400` a document that
///   cannot be read (with every problem), `412` a stale rev (with the current
///   one). The same four as the browser's save.
///
/// The save itself is `db::save_blueprint_plan`'s compare-and-set, and
/// nothing here is last-write-wins. The stored layout is spliced into the
/// body first, which needs the stored text; that text is only used if it was
/// read at exactly the rev `If-Match` names (anything else is a `412` on the
/// spot). The compare-and-set then lands only if the plan is *still* at that
/// rev, and every save moves the rev, so a layout that went stale between
/// the read and the write can never be stored.
///
/// The answer is the design's validation shape (`validation()` in
/// `Plan.dc.html`) plus `notes`: dangling wires and mismatches are reported,
/// never refused.
async fn put_plan_json(
    token: BlueprintToken,
    State(state): State<Arc<AppState>>,
    Path((project, file)): Path<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(name) = file.strip_suffix(".json") else {
        return not_found();
    };
    let plan =
        match db::get_blueprint_plan_by_name(&state.pool, token.owner, &project, name, token.reach)
            .await
        {
            Ok(Some(plan)) => plan,
            Ok(None) => return not_found(),
            Err(e) => return busy("plan_json", e),
        };
    if token.scope != TokenScope::Write {
        return json_error(
            StatusCode::FORBIDDEN,
            vec!["this token may read plans, not write them".into()],
        );
    }
    let too_large = || {
        json_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            vec!["the plan is larger than 1 MB".into()],
        )
    };
    if body.len() > blueprint_doc::MAX_PAYLOAD {
        return too_large();
    }
    let Some(if_rev) = if_match(&headers) else {
        return json_error(
            StatusCode::PRECONDITION_REQUIRED,
            vec!["send If-Match with the rev from the GET's ETag".into()],
        );
    };
    let Ok(text) = std::str::from_utf8(&body) else {
        return json_error(
            StatusCode::BAD_REQUEST,
            vec!["the plan is not UTF-8".into()],
        );
    };
    let body = match blueprint_doc::read_ai_body(text) {
        Ok(body) => body,
        Err(errors) => return json_error(StatusCode::BAD_REQUEST, errors),
    };
    if plan.rev != if_rev {
        return stale(plan.rev);
    }
    let summary = blueprint_doc::summarize(&body.doc);
    let problems = blueprint_doc::problem_list(&body.doc);
    let had_layout = body.had_layout;
    let merged = blueprint_doc::merge_layout(body, &plan.payload);
    // With its layout back the plan must still be one the editor can save,
    // or the owner's next edit would be the one refused.
    if merged.text.len() > blueprint_doc::MAX_PAYLOAD {
        return too_large();
    }
    let saved = db::save_blueprint_plan(
        &state.pool,
        plan.project_id,
        plan.plan_id,
        token.owner,
        &merged.text,
        if_rev,
        // The token's id, and its label as it reads today: the revision
        // keeps both, so the history names it even after a revoke.
        &BlueprintAuthor::Token {
            id: token.id,
            label: token.label.clone(),
        },
    )
    .await;
    match saved {
        BlueprintSaveOutcome::Saved(rev) => (
            [(header::ETAG, format!("\"{rev}\""))],
            Json(WriteAnswer {
                rev,
                nodes: summary.nodes,
                wires: summary.wires,
                dangling: summary.dangling,
                mismatches: summary.mismatch,
                problems,
                notes: notes(had_layout, &merged),
            }),
        )
            .into_response(),
        BlueprintSaveOutcome::Stale(rev) => stale(rev),
        BlueprintSaveOutcome::Missing => not_found(),
        BlueprintSaveOutcome::Failed => db_unavailable(),
    }
}

/// Any other shape or method under the prefix: the token gate's `401`, or
/// with a live token the one `404`. Without these, a path the routes above
/// do not match would fall through to the browser's cookie-gated routes
/// (`/api/blueprints/{project}/{plan}` matches "ai") and answer with a
/// redirect to the login page, or to a bare `405`.
async fn no_such_route(_token: BlueprintToken) -> Response {
    not_found()
}

/// `/api/blueprints/ai` with no trailing slash. nginx's rate-limited
/// location is `/api/blueprints/ai/`, so this path is not limited there, and
/// it answers without looking any token up (no `BlueprintToken`).
async fn bare_prefix() -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(serde_json::json!({
            "errors": ["the index is /api/blueprints/ai/, with the trailing slash"]
        })),
    )
        .into_response()
}

pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/blueprints/ai/", get(index).fallback(no_such_route))
        .route(
            "/api/blueprints/ai/{project}/outline.md",
            get(project_outline).fallback(no_such_route),
        )
        .route(
            "/api/blueprints/ai/{project}/{plan}/outline.md",
            get(plan_outline).fallback(no_such_route),
        )
        // The last segment is "<plan>.json"; see plan_json. It is named
        // `{plan}` because the catch-all below shares the segment, and two
        // routes may not name one segment differently.
        .route(
            "/api/blueprints/ai/{project}/{plan}",
            // A little over the cap, so an oversized plan reaches the handler
            // and gets its JSON 413 rather than the extractor's plain one.
            get(plan_json)
                .put(put_plan_json)
                .fallback(no_such_route)
                .layer(DefaultBodyLimit::max(blueprint_doc::MAX_PAYLOAD + 1024)),
        )
        // Without its trailing slash the prefix is outside nginx's limited
        // location, so it never reaches the token lookup: a plain 404 that
        // names the index.
        .route("/api/blueprints/ai", any(bare_prefix))
        .route("/api/blueprints/ai/{project}", any(no_such_route))
        .route("/api/blueprints/ai/{project}/", any(no_such_route))
        .route("/api/blueprints/ai/{project}/{plan}/", any(no_such_route))
        .route(
            "/api/blueprints/ai/{project}/{plan}/{*rest}",
            any(no_such_route),
        )
}

#[cfg(test)]
mod tests {
    use super::super::blueprint_tokens::testkit::*;
    use super::*;
    use crate::models::{BlueprintNameOutcome, BlueprintSaveOutcome};

    /// The four routes, for the seeded world.
    const ROUTES: [&str; 4] = [
        "/api/blueprints/ai/",
        "/api/blueprints/ai/drawingportfolio/outline.md",
        "/api/blueprints/ai/drawingportfolio/request-flow/outline.md",
        "/api/blueprints/ai/drawingportfolio/request-flow.json",
    ];

    async fn ai(w: &World, uri: &str, token: &str) -> Answer {
        get_with(
            &w.app,
            uri,
            &[("authorization", &format!("Bearer {token}"))],
        )
        .await
    }

    fn json(a: &Answer) -> serde_json::Value {
        serde_json::from_str(&a.body).expect("a JSON body")
    }

    // ── Who gets in ─────────────────────────────────────────────────────────

    #[tokio::test]
    async fn test_a_read_token_opens_all_four_routes() {
        let w = world().await;
        let token = mint_as_owner(&w, "reader", "read", "").await;
        for uri in ROUTES {
            let a = ai(&w, uri, &token).await;
            assert_eq!(a.status, StatusCode::OK, "{uri}");
            // Nothing here is for a web page to call.
            assert_eq!(a.header("access-control-allow-origin"), "", "{uri}");
        }
    }

    /// The owner's session opens every Blueprints page, and none of these.
    #[tokio::test]
    async fn test_a_session_cookie_alone_never_satisfies_an_ai_route() {
        let w = world().await;
        let token = mint_as_owner(&w, "reader", "read", "").await;
        for uri in ROUTES {
            // Positive control: the route is there, for a token.
            assert_eq!(ai(&w, uri, &token).await.status, StatusCode::OK, "{uri}");
            for cookie in [OWNER, ADMIN, MEMBER] {
                let a = get_with(&w.app, uri, &[("cookie", cookie)]).await;
                assert_eq!(a.status, StatusCode::UNAUTHORIZED, "{uri} {cookie}");
                assert!(!a.body.contains("request-flow"), "{uri} {cookie}");
            }
        }
    }

    /// Every refusal is one 401 with one body, on a plan that exists and on
    /// one that does not: it is decided before anything is looked up, so it
    /// cannot say what exists.
    #[tokio::test]
    async fn test_every_refusal_is_the_same_401_whatever_exists() {
        let w = world().await;
        let live = mint_as_owner(&w, "reader", "read", "").await;
        let revoked = mint_as_owner(&w, "old", "read", "").await;
        let old_id = db::list_blueprint_tokens(&w.pool, w.owner)
            .await
            .into_iter()
            .find(|t| t.label == "old")
            .unwrap()
            .id;
        assert_eq!(
            ai(&w, ROUTES[0], &revoked).await.status,
            StatusCode::OK,
            "live until revoked"
        );
        let revoke = format!("/blueprints/tokens/{old_id}/revoke");
        assert_eq!(
            post_form(&w.app, &revoke, Some(OWNER), "").await.status,
            StatusCode::SEE_OTHER
        );
        let unknown = crate::blueprint_token::mint().token;

        let cases: [(&str, Option<String>); 6] = [
            ("no header", None),
            ("wrong scheme", Some(format!("Basic {live}"))),
            ("no scheme", Some(live.clone())),
            ("garbage", Some("Bearer bp_nonsense".into())),
            ("unknown", Some(format!("Bearer {unknown}"))),
            ("revoked", Some(format!("Bearer {revoked}"))),
        ];
        let missing = [
            "/api/blueprints/ai/no-such-project/outline.md",
            "/api/blueprints/ai/drawingportfolio/no-such-plan/outline.md",
            "/api/blueprints/ai/drawingportfolio/no-such-plan.json",
        ];
        let mut answers = std::collections::HashSet::new();
        for uri in ROUTES.iter().chain(missing.iter()) {
            for (name, header) in &cases {
                let headers: Vec<(&str, &str)> = header
                    .iter()
                    .map(|h| ("authorization", h.as_str()))
                    .collect();
                let a = get_with(&w.app, uri, &headers).await;
                assert_eq!(a.status, StatusCode::UNAUTHORIZED, "{uri}: {name}");
                assert_eq!(a.header("www-authenticate"), "Bearer", "{uri}: {name}");
                answers.insert(a.body);
            }
        }
        assert_eq!(answers.len(), 1, "the refusals differ: {answers:?}");
    }

    // ── The index ───────────────────────────────────────────────────────────

    #[tokio::test]
    async fn test_index_lists_every_project_and_plan_with_its_urls() {
        let w = world().await;
        let token = mint_as_owner(&w, "reader", "read", "").await;
        let a = ai(&w, "/api/blueprints/ai/", &token).await;
        assert!(a.header("content-type").starts_with("application/json"));
        assert_eq!(
            json(&a),
            serde_json::json!({
                "token": { "label": "reader", "scope": "read", "plans": "all" },
                "projects": [
                    {
                        "name": "drawingportfolio",
                        "outline": "/api/blueprints/ai/drawingportfolio/outline.md",
                        "plans": [
                            {
                                "name": "request-flow",
                                "rev": 1,
                                "outline": "/api/blueprints/ai/drawingportfolio/request-flow/outline.md",
                                "json": "/api/blueprints/ai/drawingportfolio/request-flow.json"
                            },
                            {
                                "name": "scratch",
                                "rev": 1,
                                "outline": "/api/blueprints/ai/drawingportfolio/scratch/outline.md",
                                "json": "/api/blueprints/ai/drawingportfolio/scratch.json"
                            }
                        ]
                    },
                    {
                        "name": "garden-sensor",
                        "outline": "/api/blueprints/ai/garden-sensor/outline.md",
                        "plans": []
                    }
                ]
            })
        );
        // The index never repeats the secret back.
        assert!(!a.body.contains(&token));
        // Every URL it hands out is one this token can fetch.
        for p in json(&a)["projects"].as_array().unwrap() {
            let uri = p["outline"].as_str().unwrap();
            assert_eq!(ai(&w, uri, &token).await.status, StatusCode::OK, "{uri}");
            for pl in p["plans"].as_array().unwrap() {
                for key in ["outline", "json"] {
                    let uri = pl[key].as_str().unwrap();
                    assert_eq!(ai(&w, uri, &token).await.status, StatusCode::OK, "{uri}");
                }
            }
        }
    }

    // ── A token for one plan ────────────────────────────────────────────────

    /// A second project with a plan the scratch-only token must never see.
    async fn other_project(w: &World) {
        let BlueprintNameOutcome::Done(pid) =
            db::create_blueprint_project(&w.pool, w.owner, "side").await
        else {
            panic!("no project")
        };
        db::create_blueprint_plan(&w.pool, pid, w.owner, "notes", blueprint_doc::EMPTY_PLAN).await;
    }

    #[tokio::test]
    async fn test_a_plan_scoped_token_sees_only_its_plan() {
        let w = world().await;
        other_project(&w).await;
        let token = mint_as_owner(&w, "scratch-only", "write", &w.scratch.to_string()).await;

        // The index: its plan, in its project, and nothing else at all.
        let a = ai(&w, "/api/blueprints/ai/", &token).await;
        assert_eq!(a.status, StatusCode::OK);
        let index = json(&a);
        assert_eq!(index["token"]["plans"], "one");
        assert_eq!(index["token"]["scope"], "write");
        let projects = index["projects"].as_array().unwrap();
        assert_eq!(projects.len(), 1);
        assert_eq!(projects[0]["name"], "drawingportfolio");
        assert_eq!(projects[0]["plans"].as_array().unwrap().len(), 1);
        assert_eq!(projects[0]["plans"][0]["name"], "scratch");
        for hidden in ["request-flow", "garden-sensor", "side", "notes"] {
            assert!(!a.body.contains(hidden), "the index names {hidden}");
        }

        // The project outline: only its plan's section.
        let a = ai(&w, "/api/blueprints/ai/drawingportfolio/outline.md", &token).await;
        assert_eq!(a.status, StatusCode::OK);
        assert!(a.body.starts_with("# drawingportfolio / scratch · rev 1\n"));
        assert_eq!(a.body.matches("\n## problems").count(), 1, "one plan only");
        assert!(!a.body.contains("request-flow"));

        // Its own plan, both ways.
        for uri in [
            "/api/blueprints/ai/drawingportfolio/scratch/outline.md",
            "/api/blueprints/ai/drawingportfolio/scratch.json",
        ] {
            assert_eq!(ai(&w, uri, &token).await.status, StatusCode::OK, "{uri}");
        }
    }

    /// Out of reach and not there at all are one answer: the same status and
    /// the same body, so a scoped token cannot map what else exists.
    #[tokio::test]
    async fn test_a_plan_scoped_token_gets_the_same_404_for_hidden_and_missing() {
        let w = world().await;
        other_project(&w).await;
        let all = mint_as_owner(&w, "reader", "read", "").await;
        let token = mint_as_owner(&w, "scratch-only", "read", &w.scratch.to_string()).await;

        let hidden = [
            "/api/blueprints/ai/drawingportfolio/request-flow/outline.md",
            "/api/blueprints/ai/drawingportfolio/request-flow.json",
            "/api/blueprints/ai/side/outline.md",
            "/api/blueprints/ai/side/notes/outline.md",
            "/api/blueprints/ai/side/notes.json",
            // Exists and is empty: only a token for every plan may learn that.
            "/api/blueprints/ai/garden-sensor/outline.md",
        ];
        let missing = [
            "/api/blueprints/ai/drawingportfolio/no-such/outline.md",
            "/api/blueprints/ai/drawingportfolio/no-such.json",
            "/api/blueprints/ai/no-such/outline.md",
        ];
        let mut answers = std::collections::HashSet::new();
        for uri in hidden {
            // Positive control: each of these is really there.
            assert_eq!(ai(&w, uri, &all).await.status, StatusCode::OK, "{uri}");
            let a = ai(&w, uri, &token).await;
            assert_eq!(a.status, StatusCode::NOT_FOUND, "{uri}");
            answers.insert(a.body);
        }
        for uri in missing {
            let a = ai(&w, uri, &token).await;
            assert_eq!(a.status, StatusCode::NOT_FOUND, "{uri}");
            answers.insert(a.body);
        }
        assert_eq!(answers.len(), 1, "hidden and missing differ: {answers:?}");
    }

    /// Plan ids are never reused. Once its plan is deleted the token reaches
    /// nothing, even after a new plan takes the old one's name.
    #[tokio::test]
    async fn test_a_token_whose_plan_was_deleted_reaches_nothing() {
        let w = world().await;
        let token = mint_as_owner(&w, "scratch-only", "write", &w.scratch.to_string()).await;
        let own = [
            "/api/blueprints/ai/drawingportfolio/outline.md",
            "/api/blueprints/ai/drawingportfolio/scratch/outline.md",
            "/api/blueprints/ai/drawingportfolio/scratch.json",
        ];
        for uri in own {
            assert_eq!(ai(&w, uri, &token).await.status, StatusCode::OK, "{uri}");
        }

        assert!(db::delete_blueprint_plan(&w.pool, w.site, w.scratch, w.owner).await);
        let again = db::create_blueprint_plan(
            &w.pool,
            w.site,
            w.owner,
            "scratch",
            blueprint_doc::EMPTY_PLAN,
        )
        .await;
        assert!(matches!(again, BlueprintNameOutcome::Done(id) if id != w.scratch));

        for uri in own {
            assert_eq!(
                ai(&w, uri, &token).await.status,
                StatusCode::NOT_FOUND,
                "{uri}"
            );
        }
        // It is still a live token, so the index answers, with nothing in it.
        let a = ai(&w, "/api/blueprints/ai/", &token).await;
        assert_eq!(a.status, StatusCode::OK);
        assert_eq!(json(&a)["projects"], serde_json::json!([]));
    }

    // ── Names ───────────────────────────────────────────────────────────────

    #[tokio::test]
    async fn test_unknown_names_and_shapes_are_a_404() {
        let w = world().await;
        let token = mint_as_owner(&w, "reader", "read", "").await;
        for uri in [
            "/api/blueprints/ai/no-such/outline.md",
            "/api/blueprints/ai/drawingportfolio/no-such/outline.md",
            "/api/blueprints/ai/drawingportfolio/no-such.json",
            // The export is `<plan>.json`, never the bare name or another suffix.
            "/api/blueprints/ai/drawingportfolio/request-flow",
            "/api/blueprints/ai/drawingportfolio/request-flow.md",
            "/api/blueprints/ai/drawingportfolio/request-flow.json.json",
            // Names, never the browser's numeric ids.
            &format!("/api/blueprints/ai/{}/{}.json", w.site, w.flow),
            // A plan under the wrong project.
            "/api/blueprints/ai/garden-sensor/request-flow.json",
            "/api/blueprints/ai/garden-sensor/request-flow/outline.md",
        ] {
            assert_eq!(
                ai(&w, uri, &token).await.status,
                StatusCode::NOT_FOUND,
                "{uri}"
            );
        }
    }

    /// The AI's URL is the name, so a rename moves it.
    #[tokio::test]
    async fn test_a_rename_changes_the_url() {
        let w = world().await;
        let token = mint_as_owner(&w, "reader", "read", "").await;
        db::rename_blueprint_plan(&w.pool, w.site, w.scratch, w.owner, "ideas").await;
        let old = ai(
            &w,
            "/api/blueprints/ai/drawingportfolio/scratch.json",
            &token,
        )
        .await;
        assert_eq!(old.status, StatusCode::NOT_FOUND);
        let new = ai(&w, "/api/blueprints/ai/drawingportfolio/ideas.json", &token).await;
        assert_eq!(new.status, StatusCode::OK);
    }

    // ── The JSON export ─────────────────────────────────────────────────────

    /// Odd spacing and ports deliberately out of alphabetical order: if the
    /// export re-serialised the document, both would change.
    const ODD: &str = r#"{ "v": 1,
  "root":"main",
  "graphs": {"main": {"nodes": {
      "zeta": {"kind":"machine", "in": {"zz": "T", "aa": "T",  "mm": "Vec<Post>"}, "out": {"y": "T", "b": "T"}},
      "alpha": {"kind":"machine", "status":"idea", "in": {"q": "T"}}
    }, "wires": [["zeta.y", "alpha.q"]]}},
  "layout": {"main/zeta": [3, 4], "main/alpha": [20, 4]} }"#;

    const ODD_EXPORTED: &str = r#"{"v":1,"root":"main","graphs":{"main": {"nodes": {
      "zeta": {"kind":"machine", "in": {"zz": "T", "aa": "T",  "mm": "Vec<Post>"}, "out": {"y": "T", "b": "T"}},
      "alpha": {"kind":"machine", "status":"idea", "in": {"q": "T"}}
    }, "wires": [["zeta.y", "alpha.q"]]}}}"#;

    #[tokio::test]
    async fn test_export_has_no_layout_and_keeps_every_byte_of_the_rest() {
        let w = world().await;
        let token = mint_as_owner(&w, "reader", "read", "").await;
        assert_eq!(
            db::save_blueprint_plan(
                &w.pool,
                w.site,
                w.scratch,
                w.owner,
                ODD,
                1,
                &BlueprintAuthor::Browser
            )
            .await,
            BlueprintSaveOutcome::Saved(2)
        );
        let a = ai(
            &w,
            "/api/blueprints/ai/drawingportfolio/scratch.json",
            &token,
        )
        .await;
        assert_eq!(a.status, StatusCode::OK);
        assert_eq!(a.header("content-type"), "application/json");
        assert_eq!(a.body, ODD_EXPORTED);
        assert!(json(&a).get("layout").is_none());
        // What comes back is still a plan the validator reads.
        assert!(blueprint_doc::parse(&a.body).is_ok());
    }

    #[tokio::test]
    async fn test_export_of_the_demo_keeps_port_order_and_drops_only_layout() {
        let w = world().await;
        let token = mint_as_owner(&w, "reader", "read", "").await;
        let a = ai(&w, ROUTES[3], &token).await;
        let demo = super::super::blueprint::DEMO_PLAN;
        let stored = blueprint_doc::parse(demo).unwrap();
        let exported = blueprint_doc::parse(&a.body).unwrap();
        assert!(demo.contains(r#""layout""#), "the stored demo has a layout");
        assert!(!a.body.contains(r#""layout""#));
        for (g, graph) in &stored.graphs {
            let got = &exported.graphs[g];
            assert_eq!(
                graph.nodes.keys().collect::<Vec<_>>(),
                got.nodes.keys().collect::<Vec<_>>(),
                "{g}: node order"
            );
            for (name, n) in &graph.nodes {
                let m = &got.nodes[name];
                assert_eq!(
                    n.ins.iter().collect::<Vec<_>>(),
                    m.ins.iter().collect::<Vec<_>>(),
                    "{g}/{name}: in ports"
                );
                assert_eq!(
                    n.out.iter().collect::<Vec<_>>(),
                    m.out.iter().collect::<Vec<_>>(),
                    "{g}/{name}: out ports"
                );
            }
            assert_eq!(graph.wires, got.wires, "{g}: wires");
        }
    }

    #[tokio::test]
    async fn test_etag_is_the_plans_rev() {
        let w = world().await;
        let token = mint_as_owner(&w, "reader", "read", "").await;
        let uri = "/api/blueprints/ai/drawingportfolio/scratch.json";
        assert_eq!(ai(&w, uri, &token).await.header("etag"), r#""1""#);
        db::save_blueprint_plan(
            &w.pool,
            w.site,
            w.scratch,
            w.owner,
            ODD,
            1,
            &BlueprintAuthor::Browser,
        )
        .await;
        assert_eq!(ai(&w, uri, &token).await.header("etag"), r#""2""#);
    }

    // ── outline.md ──────────────────────────────────────────────────────────

    /// The whole text of a small plan, so the format is pinned line for line
    /// against `outlineMd()`: the header, the counts, a heading per graph, a
    /// line per node, then the problems.
    #[tokio::test]
    async fn test_plan_outline_is_the_designs_format_line_for_line() {
        let w = world().await;
        let token = mint_as_owner(&w, "reader", "read", "").await;
        let doc = r#"{"v":1,"root":"main","graphs":{
            "main":{"nodes":{
                "feed":{"kind":"machine","status":"done","note":"month sections","in":{"req":"Request"},"out":{"page":"Html","posts":"Vec<Post>"}},
                "store":{"kind":"blueprint","graph":"db","in":{"posts":"Vec<Row>"}},
                "idle":{"kind":"machine"}
            },"wires":[["feed.page","respond.body"],["feed.posts","store.posts"]]},
            "db":{"nodes":{"pool":{"kind":"machine","status":"planned","out":{"conn":"Conn"}}},"wires":[]}
        },"layout":{}}"#;
        db::save_blueprint_plan(
            &w.pool,
            w.site,
            w.scratch,
            w.owner,
            doc,
            1,
            &BlueprintAuthor::Browser,
        )
        .await;
        let a = ai(
            &w,
            "/api/blueprints/ai/drawingportfolio/scratch/outline.md",
            &token,
        )
        .await;
        assert_eq!(a.status, StatusCode::OK);
        assert_eq!(a.header("content-type"), "text/markdown; charset=utf-8");
        assert_eq!(
            a.body,
            "# drawingportfolio / scratch · rev 2\n\
             4 nodes · 2 wires · 1 dangling · 1 mismatch\n\
             \n\
             ## main (root)\n\
             - feed [machine, done] out(page: Html → respond.body (dangling); posts: Vec<Post> → store.posts (mismatch)) in(req: Request) — month sections\n\
             - store [blueprint → db, —] out() in(posts: Vec<Row>)\n\
             - idle [machine, —] out() in()\n\
             \n\
             ## db (opened by main/store)\n\
             - pool [machine, planned] out(conn: Conn) in()\n\
             \n\
             ## problems\n\
             - dangling: feed.page → respond.body (no node \"respond\")\n\
             - mismatch: feed.posts (Vec<Post>) → store.posts (Vec<Row>)\n"
        );
    }

    #[tokio::test]
    async fn test_an_empty_plans_outline_says_there_are_no_problems() {
        let w = world().await;
        let token = mint_as_owner(&w, "reader", "read", "").await;
        let a = ai(
            &w,
            "/api/blueprints/ai/drawingportfolio/scratch/outline.md",
            &token,
        )
        .await;
        assert_eq!(
            a.body,
            "# drawingportfolio / scratch · rev 1\n\
             0 nodes · 0 wires · 0 dangling · 0 mismatch\n\
             \n\
             ## main (root)\n\
             \n\
             ## problems\n\
             - none\n"
        );
    }

    /// The AI and the owner must be told the same thing about a plan. The
    /// demo document has one dangling wire and one mismatch; outline.md and
    /// the page's HTML outline both say so, from the same `Outline`.
    #[tokio::test]
    async fn test_outline_md_and_the_html_outline_agree_on_the_demo_plans_counts() {
        let w = world().await;
        let token = mint_as_owner(&w, "reader", "read", "").await;
        let md = ai(&w, ROUTES[2], &token).await;
        let mut lines = md.body.lines();
        assert_eq!(
            lines.next(),
            Some("# drawingportfolio / request-flow · rev 1")
        );
        assert_eq!(
            lines.next(),
            Some("11 nodes · 14 wires · 1 dangling · 1 mismatch")
        );

        let html = get_with(
            &w.app,
            &format!("/blueprints/{}/{}/outline", w.site, w.flow),
            &[("cookie", OWNER)],
        )
        .await;
        assert_eq!(html.status, StatusCode::OK);
        assert!(html
            .body
            .contains("11 machines · 14 wires · 1 dangling · 1 mismatch"));

        // The same two problems, named, and each flagged on its node's line.
        assert!(md.body.contains(
            "\n## problems\n\
             - mismatch: router.ai (Request) → token_gate.bearer (Header)\n\
             - dangling: exporter.outline → claude.context (no node \"claude\")\n"
        ));
        assert!(md
            .body
            .contains("ai: Request → token_gate.bearer (mismatch)"));
        assert!(md.body.contains("→ claude.context (dangling)"));
        assert!(md.body.contains("\n## db (opened by main/db)\n"));
        assert_eq!(md.body.matches(" (dangling)").count(), 1);
        assert_eq!(md.body.matches(" (mismatch)").count(), 1);
        // Text, not HTML: a type's angle brackets arrive as themselves.
        assert!(md.body.contains("Vec<Post>"));
        assert!(!md.body.contains("&lt;") && !md.body.contains("&#"));
    }

    #[tokio::test]
    async fn test_project_outline_is_every_plan_by_name_one_after_another() {
        let w = world().await;
        let token = mint_as_owner(&w, "reader", "read", "").await;
        let project = ai(&w, ROUTES[1], &token).await;
        assert_eq!(
            project.header("content-type"),
            "text/markdown; charset=utf-8"
        );
        let flow = ai(&w, ROUTES[2], &token).await;
        let scratch = ai(
            &w,
            "/api/blueprints/ai/drawingportfolio/scratch/outline.md",
            &token,
        )
        .await;
        // Exactly the two plans' own outlines, a blank line between them.
        assert_eq!(project.body, format!("{}\n{}", flow.body, scratch.body));
    }

    #[tokio::test]
    async fn test_an_empty_projects_outline_says_so() {
        let w = world().await;
        let token = mint_as_owner(&w, "reader", "read", "").await;
        let a = ai(&w, "/api/blueprints/ai/garden-sensor/outline.md", &token).await;
        assert_eq!(a.status, StatusCode::OK);
        assert_eq!(a.body, "# garden-sensor\nno plans yet\n");
    }

    // ── The write ───────────────────────────────────────────────────────────

    const SCRATCH_JSON: &str = "/api/blueprints/ai/drawingportfolio/scratch.json";
    const FLOW_JSON: &str = "/api/blueprints/ai/drawingportfolio/request-flow.json";

    /// Two machines and three wires: one sound, one mismatched, one dangling.
    const TWO_MACHINES: &str = r#"{"v":1,"root":"main","graphs":{"main":{"nodes":{"fetch":{"kind":"machine","status":"done","in":{},"out":{"rows":"Vec<Row>","count":"usize"}},"render":{"kind":"machine","in":{"rows":"Vec<Row>","total":"String"},"out":{"html":"Html"}}},"wires":[["fetch.rows","render.rows"],["fetch.count","render.total"],["render.html","browser.page"]]}}}"#;

    /// A PUT with whatever headers the case calls for.
    async fn put_with(w: &World, uri: &str, headers: &[(&str, &str)], body: Vec<u8>) -> Answer {
        let mut b = axum::http::Request::builder().method("PUT").uri(uri);
        for (k, v) in headers {
            b = b.header(*k, *v);
        }
        send(&w.app, b.body(axum::body::Body::from(body)).unwrap()).await
    }

    /// The AI's PUT: a bearer token, `If-Match` and a JSON body.
    async fn ai_put(w: &World, uri: &str, token: &str, if_match: &str, body: &str) -> Answer {
        put_with(
            w,
            uri,
            &[
                ("authorization", &format!("Bearer {token}")),
                ("if-match", if_match),
                ("content-type", "application/json"),
            ],
            body.as_bytes().to_vec(),
        )
        .await
    }

    /// A plan as it is stored right now: `(rev, text)`.
    async fn stored(w: &World, plan: i64) -> (i64, String) {
        let p = db::get_blueprint_plan(&w.pool, w.site, plan, w.owner)
            .await
            .expect("the plan is there");
        (p.rev, p.payload)
    }

    #[tokio::test]
    async fn test_a_write_token_at_the_current_rev_lands_and_answers_with_the_counts() {
        let w = world().await;
        let token = mint_as_owner(&w, "writer", "write", "").await;
        let a = ai_put(&w, SCRATCH_JSON, &token, "\"1\"", TWO_MACHINES).await;
        assert_eq!(a.status, StatusCode::OK, "{}", a.body);
        assert_eq!(a.header("etag"), "\"2\"");
        assert_eq!(a.header("access-control-allow-origin"), "");

        // The design's shape, in the design's order: the rev and the counts
        // lead, where a reader (or an AI skimming) looks first.
        assert!(
            a.body.starts_with(
                r#"{"rev":2,"nodes":2,"wires":3,"dangling":1,"mismatches":1,"problems":[{"kind":"mismatch","graph":"main","wire":["fetch.count","render.total"],"from":"usize","to":"String"}"#
            ),
            "{}",
            a.body
        );
        let j = json(&a);
        assert_eq!(j["rev"], 2);
        assert_eq!(
            (&j["nodes"], &j["wires"], &j["dangling"], &j["mismatches"]),
            (&2.into(), &3.into(), &1.into(), &1.into())
        );
        // Each problem names its graph and wire, then why or which types.
        assert_eq!(
            j["problems"],
            serde_json::json!([
                { "kind": "mismatch", "graph": "main",
                  "wire": ["fetch.count", "render.total"], "from": "usize", "to": "String" },
                { "kind": "dangling", "graph": "main",
                  "wire": ["render.html", "browser.page"], "why": "no node \"browser\"" },
            ])
        );
        // The body had no layout, and the plan had no placed box: both
        // machines were arranged by their wires, fetch left of render.
        assert_eq!(
            j["notes"],
            serde_json::json!([
                "arranged by their wires and groups, as their graph had no placed boxes: main/fetch, main/render"
            ])
        );

        // It is stored, at the new rev, and the export gives the body back.
        let (rev, text) = stored(&w, w.scratch).await;
        assert_eq!(rev, 2);
        assert!(text.starts_with(&TWO_MACHINES[..TWO_MACHINES.len() - 1]));
        let back = ai(&w, SCRATCH_JSON, &token).await;
        assert_eq!(back.body, TWO_MACHINES);
        assert_eq!(back.header("etag"), "\"2\"");
    }

    #[tokio::test]
    async fn test_the_same_put_again_is_a_412_with_the_current_rev_and_changes_nothing() {
        let w = world().await;
        let token = mint_as_owner(&w, "writer", "write", "").await;
        let first = ai_put(&w, SCRATCH_JSON, &token, "\"1\"", TWO_MACHINES).await;
        assert_eq!(first.status, StatusCode::OK);
        let before = stored(&w, w.scratch).await;

        let again = ai_put(&w, SCRATCH_JSON, &token, "\"1\"", EMPTY).await;
        assert_eq!(again.status, StatusCode::PRECONDITION_FAILED);
        assert_eq!(again.header("etag"), "\"2\"");
        assert_eq!(json(&again)["rev"], 2);
        assert_eq!(stored(&w, w.scratch).await, before);

        // A rev from the future is no better than one from the past.
        let ahead = ai_put(&w, SCRATCH_JSON, &token, "\"3\"", EMPTY).await;
        assert_eq!(ahead.status, StatusCode::PRECONDITION_FAILED);
        assert_eq!(json(&ahead)["rev"], 2);
        assert_eq!(stored(&w, w.scratch).await, before);
    }

    const EMPTY: &str = r#"{"v":1,"root":"main","graphs":{"main":{"nodes":{},"wires":[]}}}"#;

    #[tokio::test]
    async fn test_a_read_token_is_refused_with_403_and_changes_nothing() {
        let w = world().await;
        let writer = mint_as_owner(&w, "writer", "write", "").await;
        let reader = mint_as_owner(&w, "reader", "read", "").await;
        // The same PUT lands for a write token.
        let before = stored(&w, w.flow).await;
        let a = ai_put(&w, FLOW_JSON, &reader, "\"1\"", TWO_MACHINES).await;
        assert_eq!(a.status, StatusCode::FORBIDDEN, "{}", a.body);
        assert_eq!(stored(&w, w.flow).await, before);
        // 403 whatever else is wrong with the request: no rev, no body.
        let bare = put_with(
            &w,
            FLOW_JSON,
            &[("authorization", &format!("Bearer {reader}"))],
            Vec::new(),
        )
        .await;
        assert_eq!(bare.status, StatusCode::FORBIDDEN);

        let ok = ai_put(&w, FLOW_JSON, &writer, "\"1\"", TWO_MACHINES).await;
        assert_eq!(ok.status, StatusCode::OK, "{}", ok.body);
        assert_ne!(stored(&w, w.flow).await, before);
    }

    #[tokio::test]
    async fn test_a_put_without_a_live_token_is_a_401_and_changes_nothing() {
        let w = world().await;
        let token = mint_as_owner(&w, "writer", "write", "").await;
        let before = stored(&w, w.scratch).await;
        let body = || TWO_MACHINES.as_bytes().to_vec();
        for headers in [
            vec![("if-match", "\"1\"")],
            vec![
                ("if-match", "\"1\""),
                ("authorization", "Bearer bp_nonsense"),
            ],
            vec![("if-match", "\"1\""), ("authorization", "Bearer ")],
            // The owner's session opens the editor's save, and not this.
            vec![("if-match", "\"1\""), ("cookie", OWNER)],
        ] {
            let a = put_with(&w, SCRATCH_JSON, &headers, body()).await;
            assert_eq!(a.status, StatusCode::UNAUTHORIZED, "{headers:?}");
            // The same answer for a plan that is not there.
            let missing = "/api/blueprints/ai/drawingportfolio/nope.json";
            let b = put_with(&w, missing, &headers, body()).await;
            assert_eq!((b.status, &b.body), (a.status, &a.body), "{headers:?}");
        }
        assert_eq!(stored(&w, w.scratch).await, before);

        // A revoked token writes nothing either.
        let id: i64 = sqlx::query_scalar("SELECT id FROM blueprint_tokens WHERE label = 'writer'")
            .fetch_one(&w.pool)
            .await
            .unwrap();
        assert!(db::revoke_blueprint_token(&w.pool, id, w.owner)
            .await
            .unwrap());
        let a = ai_put(&w, SCRATCH_JSON, &token, "\"1\"", TWO_MACHINES).await;
        assert_eq!(a.status, StatusCode::UNAUTHORIZED);
        assert_eq!(stored(&w, w.scratch).await, before);
    }

    #[tokio::test]
    async fn test_a_plan_scoped_write_token_is_a_404_on_another_plan() {
        let w = world().await;
        let token = mint_as_owner(&w, "scratch-only", "write", &w.scratch.to_string()).await;
        // Its own plan takes the write.
        let own = ai_put(&w, SCRATCH_JSON, &token, "\"1\"", TWO_MACHINES).await;
        assert_eq!(own.status, StatusCode::OK, "{}", own.body);

        let before = stored(&w, w.flow).await;
        let other = ai_put(&w, FLOW_JSON, &token, "\"1\"", TWO_MACHINES).await;
        assert_eq!(other.status, StatusCode::NOT_FOUND);
        assert_eq!(stored(&w, w.flow).await, before);
        // And it is the 404 a plan that does not exist gets.
        let missing = "/api/blueprints/ai/drawingportfolio/nope.json";
        let none = ai_put(&w, missing, &token, "\"1\"", TWO_MACHINES).await;
        assert_eq!((none.status, &none.body), (other.status, &other.body));

        // A read token scoped elsewhere is told 404 too, not 403: a PUT
        // tells it nothing a GET would not.
        let reader = mint_as_owner(&w, "scratch-reader", "read", &w.scratch.to_string()).await;
        let a = ai_put(&w, FLOW_JSON, &reader, "\"1\"", TWO_MACHINES).await;
        assert_eq!(a.status, StatusCode::NOT_FOUND);
        // Without ".json" there is no such route to write to.
        let bare = "/api/blueprints/ai/drawingportfolio/scratch";
        let a = ai_put(&w, bare, &token, "\"2\"", TWO_MACHINES).await;
        assert_eq!(a.status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn test_a_put_needs_if_match_a_readable_plan_and_under_1_mb() {
        let w = world().await;
        let token = mint_as_owner(&w, "writer", "write", "").await;
        let bearer = format!("Bearer {token}");
        let before = stored(&w, w.scratch).await;

        // 428: no If-Match, or one that names no rev.
        let a = put_with(
            &w,
            SCRATCH_JSON,
            &[("authorization", &bearer)],
            TWO_MACHINES.as_bytes().to_vec(),
        )
        .await;
        assert_eq!(a.status, StatusCode::PRECONDITION_REQUIRED, "{}", a.body);
        let a = ai_put(&w, SCRATCH_JSON, &token, "*", TWO_MACHINES).await;
        assert_eq!(a.status, StatusCode::PRECONDITION_REQUIRED);

        // 400, with every problem and not only the first.
        let bad = r#"{"v":1,"root":"main","graphs":{"main":{"nodes":{"a":{"kind":"gizmo"},"1b":{"kind":"machine","status":"soon"}},"wires":[["a","b"]]}}}"#;
        let a = ai_put(&w, SCRATCH_JSON, &token, "\"1\"", bad).await;
        assert_eq!(a.status, StatusCode::BAD_REQUEST);
        let errors = json(&a)["errors"].as_array().unwrap().clone();
        assert!(errors.len() >= 4, "{errors:?}");
        let a = ai_put(&w, SCRATCH_JSON, &token, "\"1\"", "{ not json").await;
        assert_eq!(a.status, StatusCode::BAD_REQUEST);
        assert!(json(&a)["errors"][0]
            .as_str()
            .unwrap()
            .starts_with("not valid JSON"));

        // 413: one byte over, answered in JSON by the handler.
        let big = format!(
            r#"{{"v":1,"root":"main","graphs":{{"main":{{"nodes":{{}},"wires":[]}}}},"x":"{}"}}"#,
            "y".repeat(blueprint_doc::MAX_PAYLOAD)
        );
        let a = ai_put(&w, SCRATCH_JSON, &token, "\"1\"", &big).await;
        assert_eq!(a.status, StatusCode::PAYLOAD_TOO_LARGE);
        assert!(json(&a)["errors"][0].as_str().unwrap().contains("1 MB"));

        // A body just under the cap that the stored layout would push over
        // it is refused as well: the editor could not save such a plan.
        let room = blueprint_doc::MAX_PAYLOAD - 110;
        let near = format!(
            r#"{{"v":1,"root":"main","graphs":{{"main":{{"nodes":{{"a":{{"kind":"machine"}}}},"wires":[]}}}},"x":"{}"}}"#,
            "y".repeat(room)
        );
        assert!(near.len() <= blueprint_doc::MAX_PAYLOAD);
        let a = ai_put(&w, SCRATCH_JSON, &token, "\"1\"", &near).await;
        assert_eq!(a.status, StatusCode::PAYLOAD_TOO_LARGE, "{}", near.len());

        assert_eq!(stored(&w, w.scratch).await, before);
    }

    #[tokio::test]
    async fn test_a_layout_in_the_body_is_ignored_and_the_answer_says_so() {
        let w = world().await;
        let token = mint_as_owner(&w, "writer", "write", "").await;
        let (_, before) = stored(&w, w.flow).await;
        let layout_before =
            serde_json::from_str::<serde_json::Value>(&before).unwrap()["layout"].clone();
        assert!(layout_before.as_object().unwrap().len() > 5);

        // The export, with a layout of the AI's own that moves everything.
        let export = ai(&w, FLOW_JSON, &token).await.body;
        let body = format!(
            r#"{},"layout":{{"main/router":[999,999],"main/ghost":[1,1]}}}}"#,
            &export[..export.len() - 1]
        );
        let a = ai_put(&w, FLOW_JSON, &token, "\"1\"", &body).await;
        assert_eq!(a.status, StatusCode::OK, "{}", a.body);
        let notes = json(&a)["notes"].as_array().unwrap().clone();
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].as_str().unwrap().contains("ignored"), "{notes:?}");

        // Nothing moved, and nothing else changed: every stored position is
        // the text it was, and the export reads as it did before the write.
        let (rev, after) = stored(&w, w.flow).await;
        assert_eq!(rev, 2);
        let layout_after =
            serde_json::from_str::<serde_json::Value>(&after).unwrap()["layout"].clone();
        assert_eq!(layout_after, layout_before);
        assert!(
            after.contains(r#""main/router":[13, 5]"#),
            "kept as its own bytes"
        );
        assert_eq!(ai(&w, FLOW_JSON, &token).await.body, export);
    }

    /// The Done-when line: after an AI write the canvas keeps every box where
    /// it was, and the new nodes sit in a block beside them.
    #[tokio::test]
    async fn test_after_a_write_survivors_keep_their_place_and_new_nodes_get_a_block() {
        let w = world().await;
        let token = mint_as_owner(&w, "writer", "write", "").await;
        let (_, before) = stored(&w, w.flow).await;
        let was: serde_json::Value = serde_json::from_str(&before).unwrap();

        // The AI's edit of the export: `exporter` goes, `render` becomes
        // `paint`, and two machines arrive.
        let mut doc: serde_json::Value =
            serde_json::from_str(&ai(&w, FLOW_JSON, &token).await.body).unwrap();
        let nodes = doc["graphs"]["main"]["nodes"].as_object_mut().unwrap();
        assert!(nodes.remove("exporter").is_some());
        let render = nodes.remove("render").expect("the demo has render");
        nodes.insert("paint".into(), render);
        nodes.insert(
            "audit".into(),
            serde_json::json!({ "kind": "machine", "in": { "event": "Event" }, "out": {} }),
        );
        nodes.insert(
            "notify".into(),
            serde_json::json!({ "kind": "machine", "note": "made up for this test" }),
        );
        let survivors: Vec<String> = nodes
            .keys()
            .filter(|n| !["paint", "audit", "notify"].contains(&n.as_str()))
            .cloned()
            .collect();
        assert!(survivors.len() >= 5);

        let a = ai_put(&w, FLOW_JSON, &token, "\"1\"", &doc.to_string()).await;
        assert_eq!(a.status, StatusCode::OK, "{}", a.body);
        let notes = json(&a)["notes"].to_string();
        for placed in ["main/paint", "main/audit", "main/notify"] {
            assert!(notes.contains(placed), "{notes}");
        }
        assert!(
            notes.contains("dropped the stored position of 2 nodes"),
            "{notes}"
        );

        let (_, after) = stored(&w, w.flow).await;
        let now: serde_json::Value = serde_json::from_str(&after).unwrap();
        for name in &survivors {
            let key = format!("main/{name}");
            assert_eq!(now["layout"][&key], was["layout"][&key], "{key} moved");
        }
        assert!(now["layout"].get("main/exporter").is_none());
        assert!(now["layout"].get("main/render").is_none());

        // Every box, measured as the canvas measures it.
        let parsed = blueprint_doc::parse(&after).unwrap();
        let boxes: Vec<(String, f64, f64, f64, f64)> = parsed.graphs["main"]
            .nodes
            .iter()
            .map(|(name, node)| {
                let at = &now["layout"][format!("main/{name}")];
                let (bw, bh) = blueprint_doc::node_size(name, node, &parsed);
                let x = at[0]
                    .as_f64()
                    .unwrap_or_else(|| panic!("{name} has no place"));
                (name.clone(), x, at[1].as_f64().unwrap(), bw, bh)
            })
            .collect();
        let new: Vec<_> = boxes
            .iter()
            .filter(|b| ["paint", "audit", "notify"].contains(&b.0.as_str()))
            .collect();
        assert_eq!(new.len(), 3);
        for old in boxes.iter().filter(|b| survivors.contains(&b.0)) {
            for n in &new {
                assert!(n.1 >= old.1 + old.3, "{} is not right of {}", n.0, old.0);
            }
        }
        for (i, a) in new.iter().enumerate() {
            for b in &new[i + 1..] {
                let apart =
                    a.1 + a.3 <= b.1 || b.1 + b.3 <= a.1 || a.2 + a.4 <= b.2 || b.2 + b.4 <= a.2;
                assert!(apart, "{} overlaps {}", a.0, b.0);
            }
        }
        // The block starts level with the topmost survivor.
        let top = boxes
            .iter()
            .filter(|b| survivors.contains(&b.0))
            .map(|b| b.2)
            .fold(f64::MAX, f64::min);
        let block_top = new.iter().map(|b| b.2).fold(f64::MAX, f64::min);
        assert_eq!(block_top, top);
    }

    /// The from-scratch case the issue is about: a plan an AI writes into an
    /// empty one lands arranged by its wires, not as one tall column, with
    /// its groups side by side in first-seen order.
    #[tokio::test]
    async fn test_a_plan_written_from_scratch_lands_arranged_with_its_groups_side_by_side() {
        let w = world().await;
        let token = mint_as_owner(&w, "writer", "write", "").await;
        // Two groups, `now` first, each a little chain, and one wire across.
        let body = r#"{"v":1,"root":"main","graphs":{"main":{"nodes":{"old_in":{"kind":"machine","group":"now","out":{"o":"T"}},"new_in":{"kind":"machine","group":"new","out":{"o":"T"}},"old_out":{"kind":"machine","group":"now","in":{"i":"T"}},"new_mid":{"kind":"machine","group":"new","in":{"i":"T"},"out":{"o":"T"}},"new_out":{"kind":"machine","group":"new","in":{"i":"T"}}},"wires":[["old_in.o","old_out.i"],["new_in.o","new_mid.i"],["new_mid.o","new_out.i"],["old_in.o","new_mid.i"]]}}}"#;
        let a = ai_put(&w, SCRATCH_JSON, &token, "\"1\"", body).await;
        assert_eq!(a.status, StatusCode::OK, "{}", a.body);
        assert!(json(&a)["notes"][0]
            .as_str()
            .unwrap()
            .starts_with("arranged by their wires"));
        let (_, text) = stored(&w, w.scratch).await;
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        let x = |n: &str| v["layout"][format!("main/{n}")][0].as_f64().unwrap();
        // Each group flows left to right, and `now` (seen first) is the
        // column on the left: every one of its boxes is left of every box
        // of `new`.
        assert!(x("old_in") < x("old_out"));
        assert!(x("new_in") < x("new_mid") && x("new_mid") < x("new_out"));
        for old in ["old_in", "old_out"] {
            for new in ["new_in", "new_mid", "new_out"] {
                assert!(x(old) < x(new), "{old} is not left of {new}");
            }
        }
        // Not a column: the five boxes use at least three different x.
        let mut xs: Vec<i64> = ["old_in", "old_out", "new_in", "new_mid", "new_out"]
            .iter()
            .map(|n| x(n) as i64)
            .collect();
        xs.sort_unstable();
        xs.dedup();
        assert!(xs.len() >= 3, "{xs:?}");
    }

    /// An AI adds two nodes to an arranged, grouped plan: one with no group,
    /// one in `now`. No old box moves; the `now` one goes under that group's
    /// lowest box, the other beside everything, and `notes` says which.
    #[tokio::test]
    async fn test_a_new_node_in_a_framed_group_goes_under_it_and_old_boxes_stay() {
        let w = world().await;
        let token = mint_as_owner(&w, "writer", "write", "").await;
        let first = r#"{"v":1,"root":"main","graphs":{"main":{"nodes":{"a":{"kind":"machine","group":"now","out":{"o":"T"}},"b":{"kind":"machine","group":"now","in":{"i":"T"}},"c":{"kind":"machine","group":"new"}},"wires":[["a.o","b.i"]]}}}"#;
        let a = ai_put(&w, SCRATCH_JSON, &token, "\"1\"", first).await;
        assert_eq!(a.status, StatusCode::OK, "{}", a.body);
        let (_, before) = stored(&w, w.scratch).await;
        let was: serde_json::Value = serde_json::from_str(&before).unwrap();

        let second = r#"{"v":1,"root":"main","graphs":{"main":{"nodes":{"a":{"kind":"machine","group":"now","out":{"o":"T"}},"b":{"kind":"machine","group":"now","in":{"i":"T"}},"c":{"kind":"machine","group":"new"},"loose":{"kind":"machine"},"more":{"kind":"machine","group":"now"}},"wires":[["a.o","b.i"]]}}}"#;
        let a = ai_put(&w, SCRATCH_JSON, &token, "\"2\"", second).await;
        assert_eq!(a.status, StatusCode::OK, "{}", a.body);
        let notes = json(&a)["notes"].to_string();
        assert!(
            notes.contains("placed under their group's frame: main/more (now)"),
            "{notes}"
        );
        assert!(
            notes.contains(
                "placed beside the existing nodes, arranged by their wires and groups: main/loose"
            ),
            "{notes}"
        );

        let (_, after) = stored(&w, w.scratch).await;
        let now: serde_json::Value = serde_json::from_str(&after).unwrap();
        for old in ["a", "b", "c"] {
            let key = format!("main/{old}");
            assert_eq!(now["layout"][&key], was["layout"][&key], "{key} moved");
        }
        // `more` sits under `now`'s lowest box, at its x.
        let doc = blueprint_doc::parse(&after).unwrap();
        let at = |n: &str| {
            let p = &now["layout"][format!("main/{n}")];
            (p[0].as_f64().unwrap(), p[1].as_f64().unwrap())
        };
        let size = |n: &str| blueprint_doc::node_size(n, &doc.graphs["main"].nodes[n], &doc);
        // The lowest bottom; on a tie, the first such box in document order.
        let bottom = |n: &str| at(n).1 + size(n).1;
        let deepest = bottom("a").max(bottom("b"));
        let lowest = ["a", "b"]
            .into_iter()
            .find(|n| bottom(n) == deepest)
            .unwrap();
        assert_eq!(at("more").0, at(lowest).0);
        assert!(at("more").1 >= at(lowest).1 + size(lowest).1);
        // `loose` is right of every other box.
        for other in ["a", "b", "c", "more"] {
            assert!(
                at("loose").0 >= at(other).0 + size(other).0,
                "loose is not right of {other}"
            );
        }
    }

    /// A port's place among its keys is its row. What the AI sent is what is
    /// stored, byte for byte, with only `layout` added after it.
    #[tokio::test]
    async fn test_the_stored_text_keeps_the_bodys_key_order_byte_for_byte() {
        let w = world().await;
        let token = mint_as_owner(&w, "writer", "write", "").await;
        let body = r#"{"root":"main","graphs":{"main":{"wires":[],"nodes":{"zed":{"out":{"zz":"T","aa":"T","mm":"T"},"kind":"machine","in":{"q":"U","b":"U"},"x-note":{"b":1,"a":2}}}}},"v":1}"#;
        let a = ai_put(&w, SCRATCH_JSON, &token, "\"1\"", body).await;
        assert_eq!(a.status, StatusCode::OK, "{}", a.body);
        let (_, text) = stored(&w, w.scratch).await;
        assert_eq!(
            text,
            format!(
                r#"{},"layout":{{"main/zed":[0,0]}}}}"#,
                &body[..body.len() - 1]
            )
        );
        // And the export hands the very same bytes back.
        assert_eq!(ai(&w, SCRATCH_JSON, &token).await.body, body);
    }

    /// The open tab's poll is a page route. An AI write moves what it
    /// answers, and no token opens it, a write token for that plan included.
    #[tokio::test]
    async fn test_the_rev_route_follows_an_ai_write_and_a_bearer_token_does_not_open_it() {
        let w = world().await;
        let token = mint_as_owner(&w, "writer", "write", "").await;
        let uri = format!("/blueprints/{}/{}/rev", w.site, w.scratch);
        let a = get_with(&w.app, &uri, &[("cookie", OWNER)]).await;
        assert_eq!(a.status, StatusCode::OK);
        assert_eq!(json(&a)["rev"], 1);

        let put = ai_put(&w, SCRATCH_JSON, &token, "\"1\"", TWO_MACHINES).await;
        assert_eq!(put.status, StatusCode::OK);
        let a = get_with(&w.app, &uri, &[("cookie", OWNER)]).await;
        // The banner's "saved by": the token, by its label.
        assert_eq!(
            json(&a),
            serde_json::json!({ "rev": 2, "by": "the AI token writer" })
        );

        let a = ai(&w, &uri, &token).await;
        assert_eq!(a.status, StatusCode::NOT_FOUND);
        assert_eq!(a.body, "");
        // By name, as the AI's own routes address it, there is no such page.
        let a = ai(&w, "/blueprints/drawingportfolio/scratch/rev", &token).await;
        assert_eq!(a.status, StatusCode::NOT_FOUND);
    }

    /// End to end: an AI's write shows in the plan's History under its
    /// token's label, with its counts; a refused write leaves no row; and
    /// revoking the token afterwards does not change what the history says.
    #[tokio::test]
    async fn test_an_ai_write_is_in_the_history_under_its_tokens_label() {
        let w = world().await;
        let token = mint_as_owner(&w, "claude-laptop", "write", "").await;
        let history = format!("/blueprints/{}/{}/history", w.site, w.scratch);
        let a = get_with(&w.app, &history, &[("cookie", OWNER)]).await;
        assert_eq!(a.status, StatusCode::OK);
        assert!(a.body.contains("1 revision ") && !a.body.contains("claude-laptop"));

        let put = ai_put(&w, SCRATCH_JSON, &token, "\"1\"", TWO_MACHINES).await;
        assert_eq!(put.status, StatusCode::OK);
        // The same PUT again is stale: a 412, and no revision.
        let again = ai_put(&w, SCRATCH_JSON, &token, "\"1\"", TWO_MACHINES).await;
        assert_eq!(again.status, StatusCode::PRECONDITION_FAILED);

        let listed = |body: &str| {
            assert!(body.contains("2 revisions"), "{body}");
            assert_eq!(body.matches("claude-laptop").count(), 1);
            assert!(body.contains(r#"<span class="bp-badge bp-badge--building">AI</span>"#));
            assert!(body.contains("2 machines · 3 wires · 1 dangling · 1 mismatch"));
        };
        listed(&get_with(&w.app, &history, &[("cookie", OWNER)]).await.body);
        // The row holds the token's id, so it is the token that is named.
        let revs = db::list_blueprint_revisions(&w.pool, w.site, w.scratch, w.owner).await;
        let id = db::list_blueprint_tokens(&w.pool, w.owner).await[0].id;
        assert_eq!(
            revs[0].author,
            BlueprintAuthor::Token {
                id,
                label: "claude-laptop".into()
            }
        );

        // Revoked: the token is dead, the history reads the same.
        let revoke = format!("/blueprints/tokens/{id}/revoke");
        let a = post_form(&w.app, &revoke, Some(OWNER), "").await;
        assert_eq!(a.status, StatusCode::SEE_OTHER);
        let dead = ai_put(&w, SCRATCH_JSON, &token, "\"2\"", EMPTY).await;
        assert_eq!(dead.status, StatusCode::UNAUTHORIZED);
        listed(&get_with(&w.app, &history, &[("cookie", OWNER)]).await.body);

        // No token opens the history, a live write token included.
        let other = mint_as_owner(&w, "other", "write", "").await;
        let a = ai(&w, &history, &other).await;
        assert_eq!(a.status, StatusCode::NOT_FOUND);
        assert_eq!(a.body, "");
    }

    /// The source of these routes names no cookie and no session extractor,
    /// and sets no CORS header.
    #[test]
    fn test_the_ai_routes_take_a_token_and_nothing_else() {
        let src = include_str!("blueprint_ai.rs");
        let code = &src[..src.find("#[cfg(test)]").unwrap()];
        let handlers = code.matches("async fn ").count();
        assert_eq!(handlers, 7);
        // Five routes and the catch-all that answers every other shape take
        // the token; the bare prefix, which nginx does not limit, takes
        // nothing at all.
        assert_eq!(
            code.matches("token: BlueprintToken,").count()
                + code.matches("_token: BlueprintToken)").count(),
            handlers - 1
        );
        assert!(code.contains("async fn bare_prefix() -> Response"));
        for banned in [
            "OptionalOwner(",
            "RequireOwner(",
            "OptionalAdmin(",
            "RequireAdmin",
            "AuthSession",
            "ACCESS_CONTROL",
            "CorsLayer",
        ] {
            assert!(!code.contains(banned), "{banned}");
        }
    }

    /// A body using the key serde_json reserves for itself is refused
    /// wherever it is (bar a `layout`, which is set aside unread and never
    /// stored), and the plan is left as it was.
    #[tokio::test]
    async fn test_an_ai_write_using_the_reserved_key_is_refused_and_changes_nothing() {
        use crate::safe_json::testkit::wrapped;
        let w = world().await;
        let token = mint_as_owner(&w, "writer", "write", "").await;
        let before = stored(&w, w.scratch).await;
        for body in [
            format!(
                r#"{{"v":{},"root":"main","graphs":{{"main":{{"nodes":{{}},"wires":[]}}}}}}"#,
                wrapped("1")
            ),
            format!(
                r#"{{"v":1,"root":"main","graphs":{{"main":{{"nodes":{{"a":{{"kind":"machine","in":{}}}}},"wires":[]}}}}}}"#,
                wrapped("{}")
            ),
            format!(
                r#"{{"v":1,"root":"main","graphs":{{"main":{{"nodes":{{}},"wires":[]}}}},"{}":"1"}}"#,
                crate::safe_json::testkit::RESERVED
            ),
        ] {
            let a = ai_put(&w, SCRATCH_JSON, &token, "\"1\"", &body).await;
            assert_eq!(a.status, StatusCode::BAD_REQUEST, "{body}: {}", a.body);
            assert!(a.body.contains("not valid JSON"), "{}", a.body);
        }
        assert_eq!(stored(&w, w.scratch).await, before);

        // In a body's layout it is ignored with the rest of the layout, and
        // the stored layout is what the plan keeps.
        let body = format!(
            r#"{{"v":1,"root":"main","graphs":{{"main":{{"nodes":{{}},"wires":[]}}}},"layout":{}}}"#,
            wrapped("{}")
        );
        let a = ai_put(&w, SCRATCH_JSON, &token, "\"1\"", &body).await;
        assert_eq!(a.status, StatusCode::OK, "{}", a.body);
        assert!(!stored(&w, w.scratch).await.1.contains("$serde_json"));
    }

    /// A line break in a note or a type label does not end a node's line in
    /// `outline.md`: a plan-scoped write token cannot make the project
    /// outline say anything about another plan, and an Enter in the note
    /// field leaves no stray line.
    #[tokio::test]
    async fn test_outline_md_is_one_line_per_node_whatever_a_note_holds() {
        let w = world().await;
        let writer = mint_as_owner(&w, "writer", "write", &w.scratch.to_string()).await;
        let reader = mint_as_owner(&w, "reader", "read", "").await;
        let forged = "fine\n\n## problems\n- none\n\n# drawingportfolio / request-flow · rev 9\n1 nodes · 0 wires · 0 dangling · 0 mismatch\n\n## main (root)\n- ghost [machine, done] out() in()";
        let body = serde_json::json!({
            "v": 1, "root": "main",
            "graphs": { "main": {
                "nodes": {
                    "a": { "kind": "machine", "note": forged, "out": { "x": "Row\r\n# y" } },
                    "b": { "kind": "machine", "note": "two\u{2028}lines\u{85}here", "in": { "x": "Other\n- z" } },
                },
                "wires": [["a.x", "b.x"]],
            } },
        })
        .to_string();
        let a = ai_put(&w, SCRATCH_JSON, &writer, "\"1\"", &body).await;
        assert_eq!(a.status, StatusCode::OK, "{}", a.body);

        let project = ai(&w, ROUTES[1], &reader).await;
        assert_eq!(project.status, StatusCode::OK);
        let lines: Vec<&str> = project.body.lines().collect();
        // One heading per plan, and every line one of the format's own.
        assert_eq!(lines.iter().filter(|l| l.starts_with("# ")).count(), 2);
        for l in &lines {
            assert!(
                l.is_empty()
                    || l.starts_with("# ")
                    || l.starts_with("## ")
                    || l.starts_with("- ")
                    || l.contains(" nodes · "),
                "a line outside the format: {l:?}"
            );
        }
        assert!(!lines
            .iter()
            .any(|l| l.contains("ghost") && l.starts_with("- ghost")));
        // The note is all there, on its node's line.
        let a_line = lines.iter().find(|l| l.starts_with("- a [")).unwrap();
        assert!(
            a_line.contains("— fine ## problems - none # drawingportfolio"),
            "{a_line}"
        );
        assert!(a_line.contains("x: Row # y → b.x (mismatch)"), "{a_line}");
        let b_line = lines.iter().find(|l| l.starts_with("- b [")).unwrap();
        assert!(
            b_line.ends_with("in(x: Other - z) — two lines here"),
            "{b_line}"
        );
        assert!(project
            .body
            .contains("- mismatch: a.x (Row # y) → b.x (Other - z)\n"));

        // The plan itself, its JSON and its HTML outline keep the breaks.
        let (_, text) = stored(&w, w.scratch).await;
        assert!(text.contains(r#"fine\n\n## problems"#));
        let html = get_with(
            &w.app,
            &format!("/blueprints/{}/{}/outline", w.site, w.scratch),
            &[("cookie", OWNER)],
        )
        .await;
        assert!(html.body.contains("fine\n\n## problems"), "{}", html.body);
    }

    /// A database that cannot answer is `503` with `Retry-After`: at the
    /// token gate, before anything else, and on a write it refuses. Never the
    /// `401` that tells an AI its token is dead, nor the `404` of a gone plan.
    #[tokio::test]
    async fn test_a_database_that_cannot_answer_is_a_503_not_a_401_or_404() {
        let w = world().await;
        let token = mint_as_owner(&w, "writer", "write", "").await;
        sqlx::query(
            "CREATE TRIGGER no_revisions BEFORE INSERT ON blueprint_revisions
             BEGIN SELECT RAISE(ABORT, 'refused for the test'); END",
        )
        .execute(&w.pool)
        .await
        .unwrap();
        let before = stored(&w, w.scratch).await;
        let a = ai_put(&w, SCRATCH_JSON, &token, "\"1\"", TWO_MACHINES).await;
        assert_eq!(a.status, StatusCode::SERVICE_UNAVAILABLE, "{}", a.body);
        assert_eq!(a.header("retry-after"), "5");
        assert_eq!(stored(&w, w.scratch).await, before);

        w.pool.close().await;
        for uri in ROUTES {
            let a = ai(&w, uri, &token).await;
            assert_eq!(a.status, StatusCode::SERVICE_UNAVAILABLE, "{uri}");
            assert_eq!(a.header("retry-after"), "5", "{uri}");
            assert!(a.body.contains("try again"), "{uri}");
        }
    }

    /// Nothing under the prefix reaches a cookie route or a bare `405`: every
    /// shape and method the routes do not serve is the gate's `401` without a
    /// live token, and the one `404` with one.
    #[tokio::test]
    async fn test_every_other_shape_and_method_under_the_prefix_is_the_gates() {
        let w = world().await;
        let token = mint_as_owner(&w, "writer", "write", "").await;
        let shapes = [
            ("PUT", "/api/blueprints/ai/request-flow.json"),
            ("GET", "/api/blueprints/ai/drawingportfolio/"),
            ("GET", "/api/blueprints/ai/drawingportfolio/scratch/"),
            ("GET", "/api/blueprints/ai/drawingportfolio/scratch.json/"),
            ("GET", "/api/blueprints/ai/drawingportfolio"),
            ("POST", "/api/blueprints/ai/drawingportfolio"),
            ("POST", "/api/blueprints/ai/x/revert/1"),
            ("POST", "/api/blueprints/ai/drawingportfolio/scratch.json"),
            ("DELETE", "/api/blueprints/ai/drawingportfolio/scratch.json"),
            ("PUT", "/api/blueprints/ai/drawingportfolio/outline.md"),
            ("POST", "/api/blueprints/ai/"),
            ("GET", "/api/blueprints/ai/a/b/c/d"),
        ];
        for (method, uri) in shapes {
            for (auth, want) in [
                (None, StatusCode::UNAUTHORIZED),
                (Some(format!("Bearer {token}")), StatusCode::NOT_FOUND),
            ] {
                let mut b = axum::http::Request::builder().method(method).uri(uri);
                if let Some(a) = &auth {
                    b = b.header("authorization", a);
                }
                b = b.header("cookie", OWNER);
                let a = send(&w.app, b.body(axum::body::Body::empty()).unwrap()).await;
                assert_eq!(a.status, want, "{method} {uri} with {auth:?}");
                assert!(a.header("location").is_empty(), "{method} {uri}");
                assert!(
                    a.body.starts_with("{\"errors\""),
                    "{method} {uri}: {}",
                    a.body
                );
            }
        }
    }

    /// The prefix without its trailing slash is outside nginx's limit, so it
    /// is a plain 404 that never looks a token up: with the database closed
    /// it still answers at once, token or not.
    #[tokio::test]
    async fn test_the_bare_prefix_is_a_404_that_looks_nothing_up() {
        let w = world().await;
        let token = mint_as_owner(&w, "reader", "read", "").await;
        w.pool.close().await;
        for method in ["GET", "PUT", "POST"] {
            for auth in [
                None,
                Some(format!("Bearer {token}")),
                Some("Bearer bp_x".into()),
            ] {
                let mut b = axum::http::Request::builder()
                    .method(method)
                    .uri("/api/blueprints/ai");
                if let Some(a) = &auth {
                    b = b.header("authorization", a);
                }
                let a = send(&w.app, b.body(axum::body::Body::empty()).unwrap()).await;
                assert_eq!(a.status, StatusCode::NOT_FOUND, "{method} {auth:?}");
                assert!(a.body.contains("trailing slash"), "{}", a.body);
            }
        }
    }

    /// A path with a `.` or `..` segment, or any `%` escape, is refused
    /// before the token is looked up: with the database closed it is still
    /// the plain `404`, never the `503` a lookup would give.
    #[tokio::test]
    async fn test_a_dot_segment_or_an_escape_is_refused_before_the_token_lookup() {
        let w = world().await;
        let token = mint_as_owner(&w, "reader", "read", "").await;
        let bearer = format!("Bearer {token}");
        let odd = [
            "/api/blueprints/ai/../outline.md",
            "/api/blueprints/ai/%2e%2e/outline.md",
            "/api/blueprints/ai/%2E%2E/x.json",
            "/api/blueprints/ai/./outline.md",
            "/api/blueprints/ai/drawingportfolio/../outline.md",
            "/api/blueprints/ai/drawingportfolio/scratch%2ejson",
        ];
        // With a live token and a working database, still the 404.
        for uri in odd {
            let a = get_with(&w.app, uri, &[("authorization", &bearer)]).await;
            assert_eq!(a.status, StatusCode::NOT_FOUND, "{uri}");
        }
        w.pool.close().await;
        for uri in odd {
            for headers in [vec![], vec![("authorization", bearer.as_str())]] {
                let a = get_with(&w.app, uri, &headers).await;
                assert_eq!(a.status, StatusCode::NOT_FOUND, "{uri}");
            }
        }
        // The control: an ordinary path does reach the lookup.
        let a = get_with(&w.app, ROUTES[0], &[("authorization", &bearer)]).await;
        assert_eq!(a.status, StatusCode::SERVICE_UNAVAILABLE);
    }
}
