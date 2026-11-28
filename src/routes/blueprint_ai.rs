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
//! This slice (S4) is read-only. The write (`PUT …/{plan}.json`, slice S5)
//! goes on the same route as the JSON export and must also check
//! `token.scope`.

use crate::{
    blueprint_doc::{self, Outline},
    db,
    middleware::BlueprintToken,
    models::{BlueprintNamedPlan, PlanReach},
    AppState,
};
use askama::Template;
use axum::{
    extract::{Path, State},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
    Json, Router,
};
use serde::Serialize;
use std::sync::Arc;

/// Where these routes live. The index builds every link from it.
const BASE: &str = "/api/blueprints/ai";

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
    let mut projects: Vec<IndexProject> = match token.reach {
        PlanReach::All => db::list_blueprint_projects(&state.pool, token.owner)
            .await
            .into_iter()
            .map(|p| IndexProject {
                outline: format!("{BASE}/{}/outline.md", p.name),
                name: p.name,
                plans: Vec::new(),
            })
            .collect(),
        PlanReach::Only(_) => Vec::new(),
    };
    for plan in db::list_blueprint_plans_reached(&state.pool, token.owner, token.reach).await {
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
        db::list_blueprint_plans_by_name(&state.pool, token.owner, &project, token.reach).await;
    if plans.is_empty() {
        // Nothing to outline. Only a token for every plan may learn that the
        // project exists and is empty; a token for one plan is told what it
        // is told about any project its plan is not in.
        let exists = token.reach == PlanReach::All
            && db::list_blueprint_projects(&state.pool, token.owner)
                .await
                .iter()
                .any(|p| p.name == project);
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
    let Some(plan) =
        db::get_blueprint_plan_by_name(&state.pool, token.owner, &project, &plan, token.reach)
            .await
    else {
        return not_found();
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
    let Some(plan) =
        db::get_blueprint_plan_by_name(&state.pool, token.owner, &project, name, token.reach).await
    else {
        return not_found();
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

pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/blueprints/ai/", get(index))
        .route(
            "/api/blueprints/ai/{project}/outline.md",
            get(project_outline),
        )
        .route(
            "/api/blueprints/ai/{project}/{plan}/outline.md",
            get(plan_outline),
        )
        // `{file}` is "<plan>.json"; see plan_json.
        .route("/api/blueprints/ai/{project}/{file}", get(plan_json))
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
            db::save_blueprint_plan(&w.pool, w.site, w.scratch, w.owner, ODD, 1).await,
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
        db::save_blueprint_plan(&w.pool, w.site, w.scratch, w.owner, ODD, 1).await;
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
        db::save_blueprint_plan(&w.pool, w.site, w.scratch, w.owner, doc, 1).await;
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

    /// The source of these routes names no cookie and no session extractor,
    /// and sets no CORS header.
    #[test]
    fn test_the_ai_routes_take_a_token_and_nothing_else() {
        let src = include_str!("blueprint_ai.rs");
        let code = &src[..src.find("#[cfg(test)]").unwrap()];
        let handlers = code.matches("async fn ").count();
        assert_eq!(handlers, 4);
        assert_eq!(code.matches("token: BlueprintToken,").count(), handlers);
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
}
