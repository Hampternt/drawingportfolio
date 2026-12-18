//! Blueprints' token panel (`/blueprints/tokens`): where the owner mints and
//! revokes the tokens an AI uses.
//!
//! Plan: `docs/manifests/2026-11-28-blueprints-ai-api.md`; design: the Tokens
//! board in `docs/design/blueprint-planner/canvas/`.
//!
//! **Who reaches what.** Only the owner, by session cookie:
//!
//! - `GET /blueprints/tokens` asks [`OptionalOwner`] and is a `404` for
//!   anyone else, signed in or not, like every Blueprints page that names an
//!   id. A token never opens it: no extractor here reads `Authorization`.
//! - Mint and revoke are [`RequireOwner`] POSTs.
//!
//! **The token is shown once.** That shapes the mint:
//!
//! - It answers with the page itself, never a redirect. A redirect would have
//!   to carry the token in its URL, which ends up in the browser's history
//!   and in the access log.
//! - The answer is `Cache-Control: no-store`, and so is the panel's GET
//!   (whose document the mint's answer is swapped into), and the page sets
//!   `hx-history="false"`, so neither the browser's cache nor htmx's history
//!   snapshot keeps a copy. `static/blueprint-tokens.js` removes the token on
//!   `pagehide`, for a browser that keeps the page in its back/forward cache
//!   anyway.
//! - Only the token's SHA-256 is stored, so no later page can show it.
//! - Nothing here logs it.

use super::blueprint::{not_found, path_id, rail, RailProject};
use crate::{
    blueprint_token, db,
    middleware::{OptionalOwner, RequireOwner},
    models::{BlueprintTokenRow, PlanReach, TokenScope, UserId},
    AppState,
};
use askama::Template;
use axum::{
    extract::{Path, Query, State},
    http::header,
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
    Form, Router,
};
use serde::Deserialize;
use std::sync::Arc;

const PAGE: &str = "/blueprints/tokens";

/// What another repo's `CLAUDE.md` needs to tell Claude Code about these
/// routes. One committed file, shown on the panel as it is, so the text the
/// owner pastes is text the repo reviewed. It names the variable a token goes
/// in and never holds one.
const SNIPPET: &str = include_str!("../../docs/design/blueprint-planner/claude-md-snippet.md");

#[derive(Template)]
#[template(path = "blueprint/tokens.html")]
struct TokensTemplate {
    /// base.html reads this for the header's admin button.
    is_admin: bool,
    rail: Vec<RailProject>,
    /// The mint form's "plans it reaches" choices, after "all plans".
    plans: Vec<PlanOption>,
    tokens: Vec<TokenView>,
    /// Set only in the answer to a mint: the one time the token is shown.
    minted: Option<MintedView>,
    error: &'static str,
    /// [`SNIPPET`], for the "paste this into the other repo" block.
    snippet: &'static str,
}

struct PlanOption {
    id: i64,
    /// "project / plan".
    name: String,
}

struct MintedView {
    label: String,
    token: String,
}

/// A token as the list shows it, every cell already worded.
struct TokenView {
    id: i64,
    label: String,
    prefix: String,
    scope: &'static str,
    is_write: bool,
    /// "all plans", "project / plan", or that its plan is gone.
    plans: String,
    plan_gone: bool,
    used: String,
    created: String,
    live: bool,
}

impl From<BlueprintTokenRow> for TokenView {
    fn from(t: BlueprintTokenRow) -> Self {
        let (plans, plan_gone) = match (t.plan_id, t.plan_name) {
            (None, _) => ("all plans".to_string(), false),
            (Some(_), Some(name)) => (name, false),
            // Scoped to a plan that has been deleted. Ids are never reused,
            // so this token will never reach anything again.
            (Some(_), None) => ("plan deleted · reaches nothing".to_string(), true),
        };
        TokenView {
            id: t.id,
            label: t.label,
            prefix: t.prefix,
            scope: t.scope.as_str(),
            is_write: t.scope == TokenScope::Write,
            plans,
            plan_gone,
            // Stored as "2026-11-05 14:02:11": the minute is enough for
            // "last used", the day for "created".
            used: t
                .last_used_at
                .map(|at| at.chars().take(16).collect())
                .unwrap_or_else(|| "never".to_string()),
            created: t.created_at.chars().take(10).collect(),
            live: t.revoked_at.is_none(),
        }
    }
}

/// What a refused mint says, picked by the `?error=` code its redirect
/// carries, as the other Blueprints forms do.
fn error_text(code: Option<&str>) -> &'static str {
    match code {
        Some("label") => "A label is 1 to 64 characters, so you can tell the token apart later.",
        Some("scope") => "Pick read or write.",
        Some("plan") => "That plan is not one of yours. Pick one from the list, or all plans.",
        Some("failed") => "Could not save that. Nothing changed: try again in a moment.",
        _ => "",
    }
}

/// A label is free text for the owner's own eyes: anything printable, up to
/// 64 characters. Askama escapes it wherever it is shown.
fn clean_label(raw: &str) -> Option<&str> {
    let label = raw.trim();
    let len = label.chars().count();
    ((1..=64).contains(&len) && !label.chars().any(char::is_control)).then_some(label)
}

async fn page(
    state: &AppState,
    owner: UserId,
    minted: Option<MintedView>,
    error: &'static str,
) -> Html<String> {
    let projects = db::list_blueprint_projects(&state.pool, owner).await;
    let mut plans: Vec<PlanOption> = db::list_blueprint_plans(&state.pool, owner)
        .await
        .into_iter()
        .filter_map(|pl| {
            let project = projects.iter().find(|p| p.id == pl.project_id)?;
            Some(PlanOption {
                id: pl.id,
                name: format!("{} / {}", project.name, pl.name),
            })
        })
        .collect();
    plans.sort_by(|a, b| a.name.cmp(&b.name));
    Html(
        TokensTemplate {
            is_admin: true,
            rail: rail(state, owner, None, None).await,
            plans,
            tokens: db::list_blueprint_tokens(&state.pool, owner)
                .await
                .into_iter()
                .map(TokenView::from)
                .collect(),
            minted,
            error,
            snippet: SNIPPET,
        }
        .render()
        .unwrap(),
    )
}

#[derive(Deserialize, Default)]
struct PageQuery {
    error: Option<String>,
}

async fn tokens_page(
    OptionalOwner(owner): OptionalOwner,
    State(state): State<Arc<AppState>>,
    Query(q): Query<PageQuery>,
) -> Response {
    let Some(owner) = owner else {
        return not_found();
    };
    // `no-store` here as well as on the mint: the mint's answer is swapped
    // into the document this GET loaded, so this is the response a browser
    // asks about when deciding to keep the page in its back/forward cache.
    (
        [(header::CACHE_CONTROL, "no-store")],
        page(&state, owner, None, error_text(q.error.as_deref())).await,
    )
        .into_response()
}

#[derive(Deserialize)]
struct MintForm {
    label: String,
    scope: String,
    /// Empty for every plan, otherwise one plan's id.
    #[serde(default)]
    plan: String,
}

fn refused(code: &str) -> Response {
    Redirect::to(&format!("{PAGE}?error={code}")).into_response()
}

/// `POST /blueprints/tokens`: mints a token and answers with the page that
/// shows it, once.
async fn mint(
    RequireOwner(owner): RequireOwner,
    State(state): State<Arc<AppState>>,
    Form(form): Form<MintForm>,
) -> Response {
    let Some(label) = clean_label(&form.label) else {
        return refused("label");
    };
    let Some(scope) = TokenScope::from_form(&form.scope) else {
        return refused("scope");
    };
    let reach = match form.plan.trim() {
        "" => PlanReach::All,
        id => match path_id(id) {
            Some(id) => PlanReach::Only(id),
            None => return refused("plan"),
        },
    };
    let minted = blueprint_token::mint();
    // The INSERT itself checks that a named plan is the owner's. The token
    // is shown only once its row is committed.
    match db::create_blueprint_token(
        &state.pool,
        owner,
        label,
        &minted.prefix,
        &minted.hash,
        scope,
        reach,
    )
    .await
    {
        Ok(Some(_)) => {}
        Ok(None) => return refused("plan"),
        Err(e) => {
            tracing::error!("could not mint a Blueprints token: {e}");
            return refused("failed");
        }
    }
    let shown = MintedView {
        label: label.to_string(),
        token: minted.token,
    };
    (
        [(header::CACHE_CONTROL, "no-store")],
        page(&state, owner, Some(shown), "").await,
    )
        .into_response()
}

/// `POST /blueprints/tokens/{id}/revoke`. The row is kept, marked revoked,
/// and the token is refused from its next request on.
async fn revoke(
    RequireOwner(owner): RequireOwner,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Response {
    let Some(id) = path_id(&id) else {
        return not_found();
    };
    match db::revoke_blueprint_token(&state.pool, id, owner).await {
        Ok(true) => Redirect::to(PAGE).into_response(),
        Ok(false) => not_found(),
        // Loud: revoke is what the owner reaches for when a token has leaked,
        // and a silent failure leaves it working.
        Err(e) => {
            tracing::error!("could not revoke Blueprints token {id}: {e}");
            refused("failed")
        }
    }
}

pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route(PAGE, get(tokens_page).post(mint))
        .route("/blueprints/tokens/{id}/revoke", post(revoke))
}

/// What the tests of this module and of [`super::blueprint_ai`] share: the
/// three Blueprints routers as `main.rs` merges them, the usual three people,
/// and a token minted the way the owner mints one, through the form.
#[cfg(test)]
pub(super) mod testkit {
    use super::*;
    use crate::models::BlueprintNameOutcome;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use sqlx::sqlite::SqlitePoolOptions;
    use tower::ServiceExt;

    pub const OWNER: &str = "session=owner-sess";
    pub const ADMIN: &str = "session=admin-sess";
    pub const MEMBER: &str = "session=member-sess";

    /// The owner, a granted admin and a plain member, each signed in. The
    /// owner has `drawingportfolio` with the plans `request-flow` (the demo
    /// document) and `scratch` (empty), and `garden-sensor` with none.
    pub struct World {
        pub app: Router,
        pub pool: crate::db::DbPool,
        pub owner: UserId,
        pub site: i64,
        pub flow: i64,
        pub scratch: i64,
    }

    async fn named(outcome: BlueprintNameOutcome) -> i64 {
        match outcome {
            BlueprintNameOutcome::Done(id) => id,
            other => panic!("not created: {other:?}"),
        }
    }

    pub async fn world() -> World {
        let pool = SqlitePoolOptions::new()
            .connect("sqlite::memory:")
            .await
            .unwrap();
        db::run_migrations(&pool).await;
        let storage = crate::storage::ObjectStorage::from_env().await;
        let rp_origin = url::Url::parse("http://localhost:3000").unwrap();
        let webauthn = webauthn_rs::prelude::WebauthnBuilder::new("localhost", &rp_origin)
            .unwrap()
            .build()
            .unwrap();
        let state = Arc::new(AppState {
            pool: pool.clone(),
            storage,
            webauthn,
        });
        let app = super::super::blueprint::router()
            .merge(router())
            .merge(super::super::blueprint_ai::router())
            .with_state(state);

        let owner = UserId(db::get_owner_user_id(&pool).await.unwrap());
        db::create_session(&pool, "owner-sess", "2099-01-01 00:00:00", owner.get()).await;
        let alex = db::create_user(&pool, "alex", "hash").await.unwrap();
        db::set_user_admin(&pool, alex, true).await;
        db::create_session(&pool, "admin-sess", "2099-01-01 00:00:00", alex).await;
        let sam = db::create_user(&pool, "sam", "hash").await.unwrap();
        db::create_session(&pool, "member-sess", "2099-01-01 00:00:00", sam).await;

        let demo = super::super::blueprint::DEMO_PLAN;
        let empty = crate::blueprint_doc::EMPTY_PLAN;
        let site =
            named(db::create_blueprint_project(&pool, owner, "drawingportfolio").await).await;
        let flow =
            named(db::create_blueprint_plan(&pool, site, owner, "request-flow", demo).await).await;
        let scratch =
            named(db::create_blueprint_plan(&pool, site, owner, "scratch", empty).await).await;
        named(db::create_blueprint_project(&pool, owner, "garden-sensor").await).await;
        World {
            app,
            pool,
            owner,
            site,
            flow,
            scratch,
        }
    }

    /// A response, read whole: its status, its headers and its body.
    pub struct Answer {
        pub status: StatusCode,
        pub headers: axum::http::HeaderMap,
        pub body: String,
    }

    impl Answer {
        pub fn header(&self, name: &str) -> &str {
            self.headers
                .get(name)
                .map(|v| v.to_str().unwrap())
                .unwrap_or("")
        }
    }

    pub async fn send(app: &Router, req: Request<Body>) -> Answer {
        let resp = app.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let headers = resp.headers().clone();
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        Answer {
            status,
            headers,
            body: String::from_utf8(bytes.to_vec()).unwrap(),
        }
    }

    /// A GET with whatever headers the case calls for.
    pub async fn get_with(app: &Router, uri: &str, headers: &[(&str, &str)]) -> Answer {
        let mut b = Request::builder().method("GET").uri(uri);
        for (k, v) in headers {
            b = b.header(*k, *v);
        }
        send(app, b.body(Body::empty()).unwrap()).await
    }

    pub async fn post_form(app: &Router, uri: &str, cookie: Option<&str>, form: &str) -> Answer {
        let mut b = Request::builder()
            .method("POST")
            .uri(uri)
            .header("content-type", "application/x-www-form-urlencoded");
        if let Some(c) = cookie {
            b = b.header("cookie", c);
        }
        send(app, b.body(Body::from(form.to_string())).unwrap()).await
    }

    /// The token a mint's page shows, read out of its `<code>`.
    pub fn shown_token(body: &str) -> String {
        let at = body
            .find(r#"id="bp-minted-token">"#)
            .expect("a shown token");
        let rest = &body[at + r#"id="bp-minted-token">"#.len()..];
        rest[..rest.find('<').unwrap()].to_string()
    }

    /// Mints through the real form, as the owner. `plan` is the form's field:
    /// empty for every plan, or a plan id.
    pub async fn mint_as_owner(w: &World, label: &str, scope: &str, plan: &str) -> String {
        let form = format!("label={label}&scope={scope}&plan={plan}");
        let a = post_form(&w.app, PAGE, Some(OWNER), &form).await;
        assert_eq!(a.status, StatusCode::OK, "mint {label}");
        shown_token(&a.body)
    }
}

#[cfg(test)]
mod tests {
    use super::testkit::*;
    use super::*;
    use axum::http::StatusCode;

    /// How many token rows there are, whoever they belong to.
    async fn token_rows(pool: &crate::db::DbPool) -> i64 {
        sqlx::query_scalar("SELECT COUNT(*) FROM blueprint_tokens")
            .fetch_one(pool)
            .await
            .unwrap()
    }

    /// The snippet for another repo's CLAUDE.md is on the panel, whole, and
    /// covers what the plan says it must.
    #[tokio::test]
    async fn test_the_panel_shows_the_claude_md_snippet_and_it_covers_its_six_points() {
        let w = world().await;
        let a = get_with(&w.app, PAGE, &[("cookie", OWNER)]).await;
        assert_eq!(a.status, StatusCode::OK);
        // Askama escapes it, so compare what a browser would show.
        let at = a
            .body
            .find(r#"id="bp-snippet""#)
            .expect("the snippet block");
        let block = &a.body[at..at + a.body[at..].find("</pre>").unwrap()];
        let shown = block[block.find('>').unwrap() + 1..]
            .replace("&#60;", "<")
            .replace("&#62;", ">")
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&#34;", "\"")
            .replace("&quot;", "\"")
            .replace("&#39;", "'")
            .replace("&#38;", "&")
            .replace("&amp;", "&");
        assert_eq!(shown, SNIPPET);
        assert!(a.body.contains(r#"data-bp-copy="bp-snippet""#));

        for (point, words) in [
            ("the env var holding the token", "BLUEPRINTS_TOKEN"),
            ("read the outline first", "Read the outline first"),
            ("fetch the JSON only to edit", "Fetch the JSON only to edit"),
            ("PUT with If-Match", "`If-Match: <the ETag>`"),
            (
                "on a 412, re-fetch and redo",
                "Fetch the JSON again and redo your edit",
            ),
            ("names, not indexes", "Names, not indexes"),
            ("a rename changes the URL", "A rename changes the URL"),
            (
                "no layout: the server places what is added",
                "you send none",
            ),
            (
                "a plan from scratch is arranged",
                "a plan you write from scratch is arranged whole",
            ),
            ("groups, as text on a node", r#""group": "<name>""#),
            ("the outline tags each line with its group", "`[now]`"),
            (
                "a 503 is a busy database, not a dead token",
                "A `503` means\n  the site's database is busy",
            ),
        ] {
            assert!(SNIPPET.contains(words), "the snippet lost: {point}");
        }
        // It tells an AI where the token goes, and holds none itself.
        assert!(SNIPPET.contains("Authorization: Bearer"));
        assert!(!SNIPPET.contains("bp_"));
        assert!(!SNIPPET.contains("?token"));

        // Nobody but the owner is shown it.
        for cookie in [ADMIN, MEMBER] {
            let a = get_with(&w.app, PAGE, &[("cookie", cookie)]).await;
            assert_eq!(a.status, StatusCode::NOT_FOUND);
            assert!(!a.body.contains("BLUEPRINTS_TOKEN"));
        }
    }

    /// Every address the snippet gives is one the server answers. An AI
    /// follows the text literally, so a path that is not a route sends it
    /// hunting: the first version gave `…/<project>/<plan>` as "where", which
    /// is a 404, and left `…` standing for a prefix it never named.
    #[tokio::test]
    async fn test_every_url_in_the_snippet_is_a_route_that_answers() {
        let w = world().await;
        let token = mint_as_owner(&w, "reader", "read", "").await;
        let bearer = format!("Bearer {token}");

        // The code spans, with a span broken across two lines joined up.
        let spans: Vec<String> = SNIPPET
            .split('`')
            .skip(1)
            .step_by(2)
            .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
            .collect();

        // The base is written out once, and `…` is said to stand for it.
        let full: Vec<&String> = spans.iter().filter(|s| s.contains("https://")).collect();
        assert_eq!(full.len(), 1, "one full URL, the base: {full:?}");
        let base = full[0]
            .strip_prefix("https://portfolio.dblo.net")
            .expect("the base is on the site");
        assert_eq!(base, "/api/blueprints/ai");
        assert!(SNIPPET.contains("written `…` below"));

        let mut asked = Vec::new();
        for span in &spans {
            let address = span
                .strip_prefix("GET ")
                .or_else(|| span.strip_prefix("PUT "))
                .unwrap_or(span);
            let Some(rest) = address.strip_prefix('…') else {
                continue;
            };
            // The one bare `…` is where the snippet says what it stands for.
            if rest.is_empty() {
                continue;
            }
            assert!(
                rest.starts_with('/'),
                "`{span}` is not a path under the base"
            );
            let uri = format!("{base}{rest}")
                .replace("<project>", "drawingportfolio")
                .replace("<plan>", "request-flow");
            let a = get_with(&w.app, &uri, &[("authorization", &bearer)]).await;
            assert_eq!(a.status, StatusCode::OK, "`{span}` asks for {uri}");
            asked.push(uri);
        }
        asked.sort();
        asked.dedup();
        assert_eq!(
            asked,
            [
                "/api/blueprints/ai/",
                "/api/blueprints/ai/drawingportfolio/outline.md",
                "/api/blueprints/ai/drawingportfolio/request-flow.json",
                "/api/blueprints/ai/drawingportfolio/request-flow/outline.md",
            ],
            "the snippet names all four addresses and nothing else"
        );

        // No `…` outside a code span either, where the loop would not see it.
        let prose: String = SNIPPET.split('`').step_by(2).collect();
        assert!(!prose.contains('…'));
        // The control for the 404 this replaces: the plan with no suffix.
        let bare = format!("{base}/drawingportfolio/request-flow");
        let a = get_with(&w.app, &bare, &[("authorization", &bearer)]).await;
        assert_eq!(a.status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn test_owner_gets_the_panel_with_the_form_and_every_plan_to_choose() {
        let w = world().await;
        let a = get_with(&w.app, PAGE, &[("cookie", OWNER)]).await;
        assert_eq!(a.status, StatusCode::OK);
        assert!(a.body.contains("Mint a token"));
        assert!(a.body.contains(r#"<option value="">all plans</option>"#));
        assert!(a.body.contains(&format!(
            r#"<option value="{}">drawingportfolio / request-flow</option>"#,
            w.flow
        )));
        assert!(a.body.contains(&format!(
            r#"<option value="{}">drawingportfolio / scratch</option>"#,
            w.scratch
        )));
        assert!(a.body.contains("No tokens yet."));
        // Nothing is shown as freshly minted on a plain page load.
        assert!(!a.body.contains("bp-minted"));
        assert!(!a.body.contains("bp-minted__once"));
    }

    /// The least a new token can do is the default: the form starts on read.
    #[test]
    fn test_the_mint_form_defaults_to_the_read_scope() {
        let t = include_str!("../../templates/blueprint/tokens.html");
        assert!(t.contains(r#"<input type="radio" name="scope" value="read" checked>"#));
        assert!(t.contains(r#"<input type="radio" name="scope" value="write">"#));
    }

    /// htmx snapshots a page into localStorage when the owner navigates away
    /// from it. The page that shows a token must opt out.
    #[tokio::test]
    async fn test_the_panel_opts_out_of_htmx_history_snapshots() {
        let w = world().await;
        let a = post_form(&w.app, PAGE, Some(OWNER), "label=laptop&scope=read&plan=").await;
        assert_eq!(a.status, StatusCode::OK);
        assert!(a.body.contains(r#"hx-history="false""#));
    }

    #[tokio::test]
    async fn test_owner_pages_link_to_the_panel_from_the_rail() {
        let w = world().await;
        for uri in [
            "/blueprints".to_string(),
            format!("/blueprints/{}", w.site),
            format!("/blueprints/{}/{}", w.site, w.flow),
        ] {
            let a = get_with(&w.app, &uri, &[("cookie", OWNER)]).await;
            assert_eq!(a.status, StatusCode::OK, "{uri}");
            assert!(a.body.contains(r#"<a href="/blueprints/tokens">"#), "{uri}");
        }
        // The visitor demo has no rail and no such link.
        let a = get_with(&w.app, "/blueprints", &[]).await;
        assert!(!a.body.contains("/blueprints/tokens"));
    }

    #[tokio::test]
    async fn test_the_panel_is_a_404_for_everyone_but_the_owner() {
        let w = world().await;
        // Positive control: the page is there for the owner.
        let a = get_with(&w.app, PAGE, &[("cookie", OWNER)]).await;
        assert_eq!(a.status, StatusCode::OK);
        for who in [None, Some(MEMBER), Some(ADMIN), Some("session=nobody")] {
            let headers: Vec<(&str, &str)> = who.iter().map(|c| ("cookie", *c)).collect();
            let a = get_with(&w.app, PAGE, &headers).await;
            assert_eq!(a.status, StatusCode::NOT_FOUND, "{who:?}");
            assert!(!a.body.contains("Mint"), "{who:?}");
        }
    }

    /// Mint and revoke are the owner's alone. A member and a granted admin
    /// get the 404 every owner-only route gives them; signed out, the login.
    /// Nothing is written either way.
    #[tokio::test]
    async fn test_mint_and_revoke_are_refused_to_everyone_but_the_owner() {
        let w = world().await;
        let token = mint_as_owner(&w, "laptop", "write", "").await;
        let id = db::list_blueprint_tokens(&w.pool, w.owner).await[0].id;
        let revoke = format!("/blueprints/tokens/{id}/revoke");
        let form = "label=theirs&scope=write&plan=";

        for who in [MEMBER, ADMIN] {
            let a = post_form(&w.app, PAGE, Some(who), form).await;
            assert_eq!(a.status, StatusCode::NOT_FOUND, "mint as {who}");
            assert!(!a.body.contains("bp_"), "mint as {who}");
            let a = post_form(&w.app, &revoke, Some(who), "").await;
            assert_eq!(a.status, StatusCode::NOT_FOUND, "revoke as {who}");
        }
        let a = post_form(&w.app, PAGE, None, form).await;
        assert_eq!(a.status, StatusCode::SEE_OTHER);
        assert_eq!(a.header("location"), "/admin/login");
        let a = post_form(&w.app, &revoke, None, "").await;
        assert_eq!(a.status, StatusCode::SEE_OTHER);
        assert_eq!(a.header("location"), "/admin/login");

        assert_eq!(token_rows(&w.pool).await, 1, "nobody else minted one");
        let rows = db::list_blueprint_tokens(&w.pool, w.owner).await;
        assert!(rows[0].revoked_at.is_none(), "nobody else revoked it");
        // And the owner's token still works.
        let a = get_with(
            &w.app,
            "/api/blueprints/ai/",
            &[("authorization", &format!("Bearer {token}"))],
        )
        .await;
        assert_eq!(a.status, StatusCode::OK);
    }

    /// A bearer token is for the AI routes only. Sent to a page, with or
    /// without the header's blessing, it is nobody: the id pages and the
    /// panel stay a 404, the landing page stays the demo, and a write goes
    /// to the login like any signed-out write.
    #[tokio::test]
    async fn test_a_bearer_token_never_opens_a_page() {
        let w = world().await;
        let token = mint_as_owner(&w, "laptop", "write", "").await;
        let bearer = format!("Bearer {token}");
        let as_cookie = format!("session={token}");
        // Positive control: the token is live where it belongs.
        let a = get_with(&w.app, "/api/blueprints/ai/", &[("authorization", &bearer)]).await;
        assert_eq!(a.status, StatusCode::OK);

        for headers in [
            vec![("authorization", bearer.as_str())],
            vec![("cookie", as_cookie.as_str())],
        ] {
            for uri in [
                PAGE.to_string(),
                format!("/blueprints/{}", w.site),
                format!("/blueprints/{}/{}", w.site, w.flow),
                format!("/blueprints/{}/{}/outline", w.site, w.flow),
            ] {
                let a = get_with(&w.app, &uri, &headers).await;
                assert_eq!(a.status, StatusCode::NOT_FOUND, "{uri}");
            }
            let a = get_with(&w.app, "/blueprints", &headers).await;
            assert_eq!(a.status, StatusCode::OK);
            assert!(a.body.contains(r#"data-mode="demo""#));
            assert!(!a.body.contains("bp-rail"));
        }

        let before = token_rows(&w.pool).await;
        let req = axum::http::Request::builder()
            .method("POST")
            .uri(PAGE)
            .header("content-type", "application/x-www-form-urlencoded")
            .header("authorization", &bearer)
            .body(axum::body::Body::from("label=more&scope=write&plan="))
            .unwrap();
        let a = send(&w.app, req).await;
        assert_eq!(a.status, StatusCode::SEE_OTHER);
        assert_eq!(a.header("location"), "/admin/login");
        assert_eq!(
            token_rows(&w.pool).await,
            before,
            "a token cannot mint a token"
        );
    }

    /// The mint is the one time the token exists in readable form: once in
    /// the answer, never cached, never in a redirect, and never in the table.
    #[tokio::test]
    async fn test_mint_shows_the_token_once_and_stores_only_its_hash() {
        let w = world().await;
        let a = post_form(
            &w.app,
            PAGE,
            Some(OWNER),
            "label=laptop-claude&scope=write&plan=",
        )
        .await;
        assert_eq!(a.status, StatusCode::OK, "the page itself, not a redirect");
        assert_eq!(a.header("cache-control"), "no-store");
        assert_eq!(a.header("location"), "");
        let token = shown_token(&a.body);
        assert!(crate::blueprint_token::is_well_formed(&token), "{token}");
        assert_eq!(a.body.matches(&token).count(), 1, "shown exactly once");
        assert!(a.body.contains("laptop-claude is ready"));
        assert!(a.body.contains("bp-minted__once"));
        // The page the mint is swapped into is no-store too, and its script
        // takes the token off the page before the browser can freeze it.
        let page = get_with(&w.app, PAGE, &[("cookie", OWNER)]).await;
        assert_eq!(page.header("cache-control"), "no-store");
        let js = include_str!("../../static/blueprint-tokens.js");
        assert!(js.contains("'pagehide'") && js.contains("'.bp-minted'"));

        // The row: the hash and the 8-character prefix, and the token nowhere.
        let (prefix, hash): (String, String) =
            sqlx::query_as("SELECT prefix, token_hash FROM blueprint_tokens")
                .fetch_one(&w.pool)
                .await
                .unwrap();
        assert_eq!(prefix, &token[..8]);
        assert_eq!(hash, crate::blueprint_token::hash(&token));
        let anywhere: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM blueprint_tokens
             WHERE label = ?1 OR prefix = ?1 OR token_hash = ?1 OR scope = ?1",
        )
        .bind(&token)
        .fetch_one(&w.pool)
        .await
        .unwrap();
        assert_eq!(anywhere, 0, "the token itself is in no column");

        // Reload: gone for good, only the prefix is listed.
        let a = get_with(&w.app, PAGE, &[("cookie", OWNER)]).await;
        assert!(!a.body.contains(&token));
        assert!(!a.body.contains("bp-minted__once"));
        assert!(a.body.contains(&format!("{prefix}…")));
        assert!(a.body.contains("laptop-claude"));
    }

    #[tokio::test]
    async fn test_the_list_shows_scope_plans_and_use() {
        let w = world().await;
        let all = mint_as_owner(&w, "reader", "read", "").await;
        mint_as_owner(&w, "writer", "write", &w.scratch.to_string()).await;

        let a = get_with(&w.app, PAGE, &[("cookie", OWNER)]).await;
        assert!(a.body.contains("<td>all plans</td>"));
        assert!(a.body.contains("<td>drawingportfolio / scratch</td>"));
        assert!(a
            .body
            .contains(r#"<td class="bp-toklist__write">write</td>"#));
        assert!(a.body.contains("<td>read</td>"));
        assert_eq!(a.body.matches(">never<").count(), 2, "neither is used yet");

        let bearer = format!("Bearer {all}");
        get_with(&w.app, "/api/blueprints/ai/", &[("authorization", &bearer)]).await;
        let a = get_with(&w.app, PAGE, &[("cookie", OWNER)]).await;
        assert_eq!(a.body.matches(">never<").count(), 1, "one has been used");
    }

    #[tokio::test]
    async fn test_a_refused_mint_goes_back_with_a_code_and_writes_nothing() {
        let w = world().await;
        let long = "x".repeat(65);
        let cases = [
            ("label=&scope=read&plan=".to_string(), "label"),
            ("label=+++&scope=read&plan=".to_string(), "label"),
            (format!("label={long}&scope=read&plan="), "label"),
            ("label=a%0Ab&scope=read&plan=".to_string(), "label"),
            ("label=ok&scope=admin&plan=".to_string(), "scope"),
            ("label=ok&scope=&plan=".to_string(), "scope"),
            ("label=ok&scope=read&plan=abc".to_string(), "plan"),
            ("label=ok&scope=read&plan=-1".to_string(), "plan"),
            ("label=ok&scope=read&plan=99999".to_string(), "plan"),
        ];
        for (form, code) in cases {
            let a = post_form(&w.app, PAGE, Some(OWNER), &form).await;
            assert_eq!(a.status, StatusCode::SEE_OTHER, "{form}");
            assert_eq!(
                a.header("location"),
                format!("/blueprints/tokens?error={code}"),
                "{form}"
            );
            assert!(!a.body.contains("bp_"), "{form}");
        }
        assert_eq!(token_rows(&w.pool).await, 0);
        // The page says why, from the code and never from the URL's text.
        let a = get_with(
            &w.app,
            "/blueprints/tokens?error=plan",
            &[("cookie", OWNER)],
        )
        .await;
        assert!(a.body.contains("That plan is not one of yours."));
        let a = get_with(
            &w.app,
            "/blueprints/tokens?error=%3Cb%3Ehello",
            &[("cookie", OWNER)],
        )
        .await;
        assert!(!a.body.contains("hello"));
    }

    /// A label is the owner's free text, so it is escaped wherever it shows.
    #[tokio::test]
    async fn test_a_label_is_escaped_on_the_page() {
        let w = world().await;
        let a = post_form(
            &w.app,
            PAGE,
            Some(OWNER),
            "label=%3Cscript%3Ex%3C%2Fscript%3E&scope=read&plan=",
        )
        .await;
        assert_eq!(a.status, StatusCode::OK);
        assert!(!a.body.contains("<script>x</script>"));
        assert!(a.body.contains("&#60;script&#62;x") || a.body.contains("&lt;script&gt;x"));
    }

    #[tokio::test]
    async fn test_revoke_keeps_the_row_and_marks_it() {
        let w = world().await;
        mint_as_owner(&w, "old-desktop", "write", "").await;
        let id = db::list_blueprint_tokens(&w.pool, w.owner).await[0].id;
        let a = get_with(&w.app, PAGE, &[("cookie", OWNER)]).await;
        assert!(a
            .body
            .contains(&format!(r#"action="/blueprints/tokens/{id}/revoke""#)));

        let uri = format!("/blueprints/tokens/{id}/revoke");
        let a = post_form(&w.app, &uri, Some(OWNER), "").await;
        assert_eq!(a.status, StatusCode::SEE_OTHER);
        assert_eq!(a.header("location"), PAGE);

        let a = get_with(&w.app, PAGE, &[("cookie", OWNER)]).await;
        assert!(a.body.contains("old-desktop"), "still named");
        assert!(a.body.contains(r#"<tr class="is-revoked">"#));
        assert!(!a
            .body
            .contains(&format!(r#"action="/blueprints/tokens/{id}/revoke""#)));
        assert_eq!(token_rows(&w.pool).await, 1, "the row is kept");

        // Twice is harmless; an id that is not a token is a 404.
        assert_eq!(
            post_form(&w.app, &uri, Some(OWNER), "").await.status,
            StatusCode::SEE_OTHER
        );
        for bad in [
            "/blueprints/tokens/999/revoke",
            "/blueprints/tokens/abc/revoke",
        ] {
            assert_eq!(
                post_form(&w.app, bad, Some(OWNER), "").await.status,
                StatusCode::NOT_FOUND,
                "{bad}"
            );
        }
    }

    /// Plan ids are never reused, so a token for a deleted plan is dead for
    /// good. The panel says so rather than showing a blank.
    #[tokio::test]
    async fn test_the_panel_says_when_a_tokens_plan_is_gone() {
        let w = world().await;
        mint_as_owner(&w, "scratch-only", "write", &w.scratch.to_string()).await;
        let a = get_with(&w.app, PAGE, &[("cookie", OWNER)]).await;
        assert!(a.body.contains("<td>drawingportfolio / scratch</td>"));
        assert!(!a.body.contains("plan deleted"));

        assert!(db::delete_blueprint_plan(&w.pool, w.site, w.scratch, w.owner).await);
        let a = get_with(&w.app, PAGE, &[("cookie", OWNER)]).await;
        assert!(a
            .body
            .contains(r#"<td class="bp-toklist__gone">plan deleted · reaches nothing</td>"#));
    }

    /// A mint the database refuses shows no token and says so; a revoke it
    /// refuses says so too and leaves the token as it was, never a silent
    /// 404 that looks like success.
    #[tokio::test]
    async fn test_a_mint_or_revoke_the_database_refuses_says_so() {
        let w = world().await;
        let token = mint_as_owner(&w, "laptop", "read", "").await;
        let id = db::list_blueprint_tokens(&w.pool, w.owner).await[0].id;
        for sql in [
            "CREATE TRIGGER no_mint BEFORE INSERT ON blueprint_tokens
             BEGIN SELECT RAISE(ABORT, 'refused for the test'); END",
            "CREATE TRIGGER no_revoke BEFORE UPDATE ON blueprint_tokens
             BEGIN SELECT RAISE(ABORT, 'refused for the test'); END",
        ] {
            sqlx::query(sql).execute(&w.pool).await.unwrap();
        }

        let a = post_form(&w.app, PAGE, Some(OWNER), "label=x&scope=read&plan=").await;
        assert_eq!(a.status, StatusCode::SEE_OTHER);
        assert_eq!(a.header("location"), "/blueprints/tokens?error=failed");
        assert!(!a.body.contains("bp_"));
        let page = get_with(
            &w.app,
            "/blueprints/tokens?error=failed",
            &[("cookie", OWNER)],
        )
        .await;
        assert!(page.body.contains("Could not save that. Nothing changed"));

        let revoke = format!("/blueprints/tokens/{id}/revoke");
        let a = post_form(&w.app, &revoke, Some(OWNER), "").await;
        assert_eq!(a.status, StatusCode::SEE_OTHER);
        assert_eq!(a.header("location"), "/blueprints/tokens?error=failed");
        let still = get_with(
            &w.app,
            "/api/blueprints/ai/",
            &[("authorization", &format!("Bearer {token}"))],
        )
        .await;
        assert_eq!(still.status, StatusCode::OK, "the token is still live");
        assert_eq!(token_rows(&w.pool).await, 1);
    }
}
