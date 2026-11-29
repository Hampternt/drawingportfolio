use crate::{
    blueprint_token, db,
    models::{PlanReach, Session, TokenScope, UserId},
    AppState,
};
use axum::{
    extract::{ConnectInfo, FromRequestParts},
    http::{header, request::Parts, StatusCode},
    response::{IntoResponse, Redirect},
    Json,
};
use std::{net::SocketAddr, sync::Arc};

/// Extractor: requires a valid session cookie. Sends the request to
/// /admin/login if missing/expired (see [`to_login`]).
///
/// This answers "who are you", **not** "are you an admin". Holding one of these
/// is enough for `/fitness`, `/sorting` and the self-service account routes,
/// and nothing else — every art-portfolio route wants [`RequireAdmin`]. Before multi-user the two questions had the same answer,
/// which is exactly the assumption this type exists to break.
pub struct AuthSession {
    pub user_id: i64,
    pub user_name: String,
    pub is_owner: bool,
    pub is_admin: bool,
}

impl AuthSession {
    /// The only admin question anything should ask.
    ///
    /// The owner is an admin without carrying the grant flag, so nothing reads
    /// `is_admin` directly.
    pub fn is_effective_admin(&self) -> bool {
        self.is_owner || self.is_admin
    }

    /// Whose data this request may touch.
    ///
    /// The single source of a [`UserId`] in the nutrition routes: handlers get
    /// theirs from the session and never from a path, query or form field, so
    /// there is no request shape that can ask for someone else's log.
    pub fn user(&self) -> UserId {
        UserId(self.user_id)
    }
}

impl From<Session> for AuthSession {
    fn from(s: Session) -> Self {
        AuthSession {
            user_id: s.user_id,
            user_name: s.user_name,
            is_owner: s.is_owner,
            is_admin: s.is_admin,
        }
    }
}

/// Loads the live session for this request, joined to its user.
///
/// One round-trip: `get_session` joins `users`, so the admin flags arrive with
/// the session rather than costing a second query on every HTMX fragment swap.
async fn load_session(parts: &Parts, state: &Arc<AppState>) -> Option<Session> {
    let id = extract_session_cookie(parts)?;
    db::get_session(&state.pool, &id).await
}

/// What every session extractor answers when there is no session at all.
///
/// A page load gets a redirect to the login page. An htmx request gets
/// `HX-Redirect` instead, which makes htmx navigate the whole window. A boosted
/// click would otherwise follow the redirect inside its XHR and swap
/// `login.html` into the current page — without its `<head>`, so unstyled, and
/// with `#pin-form` boosted, which htmx 2.0.4 submits as a GET carrying the
/// name and PIN in the URL even after `startPinLogin` has prevented the
/// default. The 401 keeps a rejected request from ever reading as a 200.
fn to_login(parts: &Parts) -> axum::response::Response {
    if parts.headers.contains_key("hx-request") {
        (StatusCode::UNAUTHORIZED, [("HX-Redirect", "/admin/login")]).into_response()
    } else {
        Redirect::to("/admin/login").into_response()
    }
}

impl FromRequestParts<Arc<AppState>> for AuthSession {
    type Rejection = axum::response::Response;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<AppState>,
    ) -> Result<Self, Self::Rejection> {
        match load_session(parts, state).await {
            Some(session) => Ok(session.into()),
            None => {
                tracing::warn!("rejected request with no valid session");
                Err(to_login(parts))
            }
        }
    }
}

/// Extractor: requires a session whose user is an effective admin (the owner,
/// or someone granted the flag).
///
/// The two rejections are deliberately different:
///
/// - **No session at all** → the login page, via [`to_login`].
/// - **A valid session without admin** → `404`, never a redirect and never a
///   `403`. Redirecting would bounce a signed-in member to a login screen they
///   are already past, and both a redirect and a 403 confirm the route exists.
///   This mirrors the visibility model's own rule for hidden posts.
///
/// A unit struct on purpose: no handler yet needs to know *which* admin is
/// asking. Pack 3's management page will, and widening this to carry the
/// [`AuthSession`] costs nothing at the seventeen call sites — they all bind
/// it as `_`.
pub struct RequireAdmin;

impl FromRequestParts<Arc<AppState>> for RequireAdmin {
    type Rejection = axum::response::Response;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<AppState>,
    ) -> Result<Self, Self::Rejection> {
        match load_session(parts, state).await {
            Some(session) => {
                let auth: AuthSession = session.into();
                if auth.is_effective_admin() {
                    Ok(RequireAdmin)
                } else {
                    tracing::warn!(
                        "non-admin user {} ({}) refused an admin route",
                        auth.user_id,
                        auth.user_name
                    );
                    Err(StatusCode::NOT_FOUND.into_response())
                }
            }
            None => {
                tracing::warn!("rejected admin request with no valid session");
                Err(to_login(parts))
            }
        }
    }
}

/// Extractor: requires *the* owner — the single account migration 015 seeds and
/// its partial unique index protects.
///
/// Stricter than [`RequireAdmin`] on purpose, and used only for user
/// management. An admin manages art; they cannot mint more admins, reset
/// someone's PIN or delete an account. That keeps the privilege graph acyclic:
/// no grant a member receives can ever be turned back on the owner.
///
/// Rejects exactly as `RequireAdmin` does — 404 for a valid non-owner session,
/// redirect only when there is no session at all.
/// It carries the owner's [`UserId`], which Blueprints scopes every query by.
/// The management handlers act on a user id from the path and bind this as
/// `_`; there is only ever one owner.
pub struct RequireOwner(pub UserId);

impl FromRequestParts<Arc<AppState>> for RequireOwner {
    type Rejection = axum::response::Response;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<AppState>,
    ) -> Result<Self, Self::Rejection> {
        match load_session(parts, state).await {
            Some(session) => {
                let auth: AuthSession = session.into();
                if auth.is_owner {
                    Ok(RequireOwner(auth.user()))
                } else {
                    tracing::warn!(
                        "non-owner user {} ({}) refused an owner-only route",
                        auth.user_id,
                        auth.user_name
                    );
                    Err(StatusCode::NOT_FOUND.into_response())
                }
            }
            None => {
                tracing::warn!("rejected owner-only request with no valid session");
                Err(to_login(parts))
            }
        }
    }
}

/// Extractor: checks admin status without ever rejecting. `true` means the
/// requester is an **effective admin**, not merely that they are logged in.
///
/// The distinction is the whole point of the rename. `feed.rs` turns this flag
/// straight into `Viewer::Admin` and `tasks.rs` uses it to render management
/// controls — so while this meant "has a session", the first fitness-only
/// member to log in would have been shown every unlisted and hidden art post
/// on the site.
pub struct OptionalAdmin(pub bool);

impl FromRequestParts<Arc<AppState>> for OptionalAdmin {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<AppState>,
    ) -> Result<Self, Self::Rejection> {
        let is_admin = load_session(parts, state)
            .await
            .map(|s| s.is_effective_admin())
            .unwrap_or(false);
        Ok(OptionalAdmin(is_admin))
    }
}

/// Extractor: asks whether the requester is *the* owner, without ever
/// rejecting. `Some` carries the owner's id; everyone else, signed in or not,
/// is `None`.
///
/// Blueprints' one public route needs exactly this question: `/blueprints`
/// gives the owner their projects and everyone else the read-only demo, and a
/// page that names a project or plan is a 404 for anyone but the owner.
/// [`OptionalAdmin`] must not stand in for it: it is true for any granted
/// admin, who would then be shown the owner's private plans.
pub struct OptionalOwner(pub Option<UserId>);

impl FromRequestParts<Arc<AppState>> for OptionalOwner {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<AppState>,
    ) -> Result<Self, Self::Rejection> {
        let owner = load_session(parts, state)
            .await
            .map(AuthSession::from)
            .filter(|s| s.is_owner)
            .map(|s| s.user());
        Ok(OptionalOwner(owner))
    }
}

/// Extractor: requires a live Blueprints AI token in `Authorization: Bearer`.
///
/// This is the only gate on `/api/blueprints/ai/…`, and it is a different
/// kind of credential from everything above, kept apart in both directions:
///
/// - **It reads the `Authorization` header and nothing else.** It never looks
///   at a cookie, so the owner's session alone gets `401` here. A browser
///   sends cookies on its own, to any request a page can cause; a bearer
///   header has to be put there on purpose.
/// - **No session extractor accepts a token.** They read the cookie only, so
///   a token never opens a page.
///
/// Every refusal is the same `401`: no header, a scheme other than `Bearer`,
/// something that is not token-shaped, a token nobody minted, a revoked one,
/// one whose user is no longer the owner. The answer is decided here, before
/// any handler looks a plan up, so it says nothing about what exists.
///
/// It carries what the token may do. `owner` scopes every query, as
/// [`RequireOwner`]'s id does, and `reach` narrows it to one plan when the
/// token was minted for one. A successful lookup marks the token used.
///
/// Nothing here logs the header or the token. A refusal logs that it
/// happened, and nothing the request sent.
pub struct BlueprintToken {
    /// The token's row id: who wrote, for the revision history.
    pub id: i64,
    pub label: String,
    pub scope: TokenScope,
    pub reach: PlanReach,
    pub owner: UserId,
}

/// The one answer to every request without a live token.
fn token_refused() -> axum::response::Response {
    (
        StatusCode::UNAUTHORIZED,
        [(header::WWW_AUTHENTICATE, "Bearer")],
        Json(serde_json::json!({
            "errors": ["send a live Blueprints token as Authorization: Bearer bp_…"]
        })),
    )
        .into_response()
}

/// Whether an AI path is one the routes could serve: no `.` or `..` segment
/// and no `%` escape. Project and plan names are slugs, so no real AI URL
/// has either. nginx picks its location from the *normalised* path, so
/// `…/ai/../outline.md` would match no rate-limited location there, while
/// axum routes the raw path to an AI route; refusing it here, before the
/// token is looked up, keeps such a request away from the database.
fn plain_ai_path(path: &str) -> bool {
    !path.contains('%') && !path.split('/').any(|s| s == "." || s == "..")
}

/// The AI routes' `404`, for a path no route could serve.
fn no_such_ai_path() -> axum::response::Response {
    (
        StatusCode::NOT_FOUND,
        Json(serde_json::json!({ "errors": ["no such project or plan for this token"] })),
    )
        .into_response()
}

/// The answer when the database could not answer: `503` with `Retry-After`,
/// "try again shortly". Never the `401` ("revoked") or `404` ("gone") that a
/// lookup's `None` would read as: those tell an AI to stop and the editor
/// that its plan was deleted. Decided before any plan is looked up, so it
/// says no more about what exists than the `401` does.
pub fn db_unavailable() -> axum::response::Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        [(header::RETRY_AFTER, "5")],
        Json(serde_json::json!({
            "errors": ["the database is busy: try again in a few seconds"]
        })),
    )
        .into_response()
}

/// The token an `Authorization: Bearer <token>` header carries, if it is
/// shaped like one. The scheme's case does not matter (RFC 9110); everything
/// about the token does.
fn bearer_token(parts: &Parts) -> Option<&str> {
    let value = parts.headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    (scheme.eq_ignore_ascii_case("bearer") && blueprint_token::is_well_formed(token))
        .then_some(token)
}

impl FromRequestParts<Arc<AppState>> for BlueprintToken {
    type Rejection = axum::response::Response;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<AppState>,
    ) -> Result<Self, Self::Rejection> {
        if !plain_ai_path(parts.uri.path()) {
            tracing::warn!("refused an AI request for a path with a dot segment or an escape");
            return Err(no_such_ai_path());
        }
        let Some(token) = bearer_token(parts) else {
            tracing::warn!("refused an AI request with no bearer token");
            return Err(token_refused());
        };
        match db::use_blueprint_token(&state.pool, &blueprint_token::hash(token)).await {
            Ok(Some(t)) => Ok(BlueprintToken {
                id: t.id,
                label: t.label,
                scope: t.scope,
                reach: t.reach,
                owner: UserId(t.user_id),
            }),
            Ok(None) => {
                tracing::warn!("refused an AI request with an unknown or revoked token");
                Err(token_refused())
            }
            // db.rs logs the error itself; nothing here formats anything.
            Err(_) => {
                tracing::warn!("answered an AI request 503: the token lookup failed");
                Err(db_unavailable())
            }
        }
    }
}

pub fn extract_session_cookie(parts: &Parts) -> Option<String> {
    let cookies = parts.headers.get("cookie")?.to_str().ok()?;
    for cookie in cookies.split(';') {
        let cookie = cookie.trim();
        if let Some(val) = cookie.strip_prefix("session=") {
            return Some(val.to_string());
        }
    }
    None
}

/// Extractor: only allows requests from localhost (raw socket address).
///
/// nginx connects from 127.0.0.1 too, so a loopback peer alone proves nothing:
/// a request that came through the proxy carries X-Real-IP / X-Forwarded-For
/// (nginx always sets X-Real-IP) and is refused. A direct local request, e.g.
/// over an SSH tunnel to 127.0.0.1:3000, carries neither.
pub struct LocalhostOnly;

impl<S: Send + Sync> FromRequestParts<S> for LocalhostOnly {
    type Rejection = StatusCode;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        let addr = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map(|ci| ci.0);

        let proxied = parts.headers.contains_key("x-real-ip")
            || parts.headers.contains_key("x-forwarded-for");

        match addr {
            Some(addr) if addr.ip().is_loopback() && !proxied => Ok(LocalhostOnly),
            _ => Err(StatusCode::FORBIDDEN),
        }
    }
}

pub fn make_session_cookie(id: &str) -> String {
    format!("session={id}; HttpOnly; SameSite=Strict; Max-Age=2592000; Path=/")
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, http::Request, routing::get, Router};
    use sqlx::sqlite::SqlitePoolOptions;
    use tower::ServiceExt;

    /// One route per session extractor, so each one's no-session answer is
    /// checked on its own rather than through whichever handler uses it.
    async fn app() -> Router {
        app_with_pool().await.0
    }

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
        let state = Arc::new(AppState {
            pool: pool.clone(),
            storage,
            webauthn,
        });
        let router = Router::new()
            .route("/session", get(|_: AuthSession| async { "ok" }))
            .route("/admin", get(|_: RequireAdmin| async { "ok" }))
            .route("/owner", get(|_: RequireOwner| async { "ok" }))
            .route(
                "/maybe-owner",
                get(|OptionalOwner(o): OptionalOwner| async move {
                    match o {
                        Some(id) => format!("owner {}", id.get()),
                        None => "nobody".to_string(),
                    }
                }),
            )
            .route("/local", get(|_: LocalhostOnly| async { "ok" }))
            .route(
                "/ai",
                get(|t: BlueprintToken| async move {
                    format!(
                        "{} {} {:?} owner {}",
                        t.label,
                        t.scope.as_str(),
                        t.reach,
                        t.owner.get()
                    )
                }),
            )
            .with_state(state);
        (router, pool)
    }

    fn get_req(uri: &str, htmx: bool) -> Request<Body> {
        let mut b = Request::builder().method("GET").uri(uri);
        if htmx {
            b = b.header("HX-Request", "true");
        }
        b.body(Body::empty()).unwrap()
    }

    #[tokio::test]
    async fn test_no_session_page_load_redirects_to_login() {
        let app = app().await;
        for uri in ["/session", "/admin", "/owner"] {
            let resp = app.clone().oneshot(get_req(uri, false)).await.unwrap();
            assert_eq!(resp.status(), StatusCode::SEE_OTHER, "{uri}");
            assert_eq!(resp.headers()["location"], "/admin/login", "{uri}");
            assert!(!resp.headers().contains_key("hx-redirect"), "{uri}");
        }
    }

    /// The boosted-login bug: a 302/303 here is followed inside htmx's XHR, and
    /// the login page lands in the current page with its PIN form boosted into
    /// a GET. `HX-Redirect` with no `Location` is what makes htmx navigate.
    #[tokio::test]
    async fn test_no_session_htmx_request_navigates_to_login() {
        let app = app().await;
        for uri in ["/session", "/admin", "/owner"] {
            let resp = app.clone().oneshot(get_req(uri, true)).await.unwrap();
            assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "{uri}");
            assert_eq!(resp.headers()["hx-redirect"], "/admin/login", "{uri}");
            assert!(
                !resp.headers().contains_key("location"),
                "{uri}: a Location header would be followed inside the XHR"
            );
        }
    }

    /// The one htmx path that never reads `HX-Redirect` is its history-cache
    /// miss: it sends `HX-Request`, gets `to_login`'s 401, and gives up — the
    /// address bar shows the gated URL over the previous page. Both shells make
    /// a miss a full reload instead, which is a plain GET and gets the 303.
    #[test]
    fn test_both_shells_reload_on_a_history_cache_miss() {
        for shell in [
            include_str!("../templates/base.html"),
            include_str!("../templates/admin.html"),
        ] {
            assert!(shell
                .contains(r#"<meta name="htmx-config" content='{"refreshOnHistoryMiss":true}'>"#));
        }
    }

    /// Only the owner is `Some`. A granted admin is the case this extractor
    /// exists for: `OptionalAdmin` says yes to them, and Blueprints would then
    /// hand an admin the owner's plans.
    #[tokio::test]
    async fn test_optional_owner_is_some_only_for_the_owner() {
        let (app, pool) = app_with_pool().await;
        let owner = crate::db::get_owner_user_id(&pool).await.unwrap();
        crate::db::create_session(&pool, "owner-sess", "2099-01-01 00:00:00", owner).await;
        let alex = crate::db::create_user(&pool, "alex", "hash").await.unwrap();
        crate::db::set_user_admin(&pool, alex, true).await;
        crate::db::create_session(&pool, "admin-sess", "2099-01-01 00:00:00", alex).await;
        let sam = crate::db::create_user(&pool, "sam", "hash").await.unwrap();
        crate::db::create_session(&pool, "member-sess", "2099-01-01 00:00:00", sam).await;

        let cases = [
            (Some("session=owner-sess"), format!("owner {owner}")),
            (Some("session=admin-sess"), "nobody".to_string()),
            (Some("session=member-sess"), "nobody".to_string()),
            (Some("session=no-such-session"), "nobody".to_string()),
            (None, "nobody".to_string()),
        ];
        for (cookie, want) in cases {
            let mut b = Request::builder().method("GET").uri("/maybe-owner");
            if let Some(c) = cookie {
                b = b.header("cookie", c);
            }
            let resp = app
                .clone()
                .oneshot(b.body(Body::empty()).unwrap())
                .await
                .unwrap();
            // Never a rejection: no redirect, no 404, whoever asks.
            assert_eq!(resp.status(), StatusCode::OK, "{cookie:?}");
            let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
                .await
                .unwrap();
            assert_eq!(String::from_utf8_lossy(&body), want, "{cookie:?}");
        }
    }

    // ── BlueprintToken ──────────────────────────────────────────────────────

    /// Mints a token for the owner straight into the table, as the panel's
    /// handler does, and returns the token and its row id.
    async fn minted(
        pool: &crate::db::DbPool,
        label: &str,
        scope: TokenScope,
        reach: PlanReach,
    ) -> (String, i64) {
        let owner = UserId(crate::db::get_owner_user_id(pool).await.unwrap());
        let m = blueprint_token::mint();
        let id =
            crate::db::create_blueprint_token(pool, owner, label, &m.prefix, &m.hash, scope, reach)
                .await
                .unwrap()
                .expect("token stored");
        (m.token, id)
    }

    async fn ai(app: &Router, headers: &[(&str, &str)]) -> (StatusCode, String) {
        let mut b = Request::builder().method("GET").uri("/ai");
        for (k, v) in headers {
            b = b.header(*k, *v);
        }
        let resp = app
            .clone()
            .oneshot(b.body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = resp.status();
        let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, String::from_utf8_lossy(&body).into_owned())
    }

    #[tokio::test]
    async fn test_a_live_token_carries_its_label_scope_reach_and_owner() {
        let (app, pool) = app_with_pool().await;
        let owner = crate::db::get_owner_user_id(&pool).await.unwrap();
        let (token, _) = minted(&pool, "laptop", TokenScope::Write, PlanReach::All).await;
        let (status, body) = ai(&app, &[("authorization", &format!("Bearer {token}"))]).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, format!("laptop write All owner {owner}"));
        // The scheme's case is not part of the secret.
        let (status, _) = ai(&app, &[("authorization", &format!("bearer {token}"))]).await;
        assert_eq!(status, StatusCode::OK);
    }

    /// Every way of not having a live token gets the same answer, so the
    /// answer says nothing about which tokens exist.
    #[tokio::test]
    async fn test_every_request_without_a_live_token_gets_the_same_401() {
        let (app, pool) = app_with_pool().await;
        let (token, _) = minted(&pool, "laptop", TokenScope::Read, PlanReach::All).await;
        // Positive control: the token works before any of the refusals.
        let bearer = format!("Bearer {token}");
        assert_eq!(
            ai(&app, &[("authorization", &bearer)]).await.0,
            StatusCode::OK
        );

        let (revoked, revoked_id) = minted(&pool, "old", TokenScope::Read, PlanReach::All).await;
        let owner = UserId(crate::db::get_owner_user_id(&pool).await.unwrap());
        assert!(crate::db::revoke_blueprint_token(&pool, revoked_id, owner)
            .await
            .unwrap());
        let never_minted = blueprint_token::mint().token;

        let cases: Vec<(&str, Vec<(&str, String)>)> = vec![
            ("no header", vec![]),
            (
                "wrong scheme",
                vec![("authorization", format!("Basic {token}"))],
            ),
            (
                "token scheme",
                vec![("authorization", format!("Token {token}"))],
            ),
            ("no scheme", vec![("authorization", token.clone())]),
            ("empty bearer", vec![("authorization", "Bearer ".into())]),
            (
                "garbage",
                vec![("authorization", "Bearer bp_nonsense".into())],
            ),
            (
                "two spaces",
                vec![("authorization", format!("Bearer  {token}"))],
            ),
            (
                "trailing text",
                vec![("authorization", format!("Bearer {token} x"))],
            ),
            (
                "unknown",
                vec![("authorization", format!("Bearer {never_minted}"))],
            ),
            (
                "revoked",
                vec![("authorization", format!("Bearer {revoked}"))],
            ),
            ("in a cookie", vec![("cookie", format!("session={token}"))]),
            ("in another header", vec![("x-api-key", token.clone())]),
        ];
        let mut answers = std::collections::HashSet::new();
        for (name, headers) in cases {
            let headers: Vec<(&str, &str)> =
                headers.iter().map(|(k, v)| (*k, v.as_str())).collect();
            let (status, body) = ai(&app, &headers).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{name}");
            answers.insert(body);
        }
        assert_eq!(answers.len(), 1, "the refusals differ: {answers:?}");
    }

    /// The other half of "a cookie never satisfies an AI route": the owner's
    /// own session, which opens every Blueprints page, is not a token.
    #[tokio::test]
    async fn test_the_owners_session_cookie_is_not_a_token() {
        let (app, pool) = app_with_pool().await;
        let owner = crate::db::get_owner_user_id(&pool).await.unwrap();
        crate::db::create_session(&pool, "owner-sess", "2099-01-01 00:00:00", owner).await;
        let (status, _) = ai(&app, &[("cookie", "session=owner-sess")]).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, _) = ai(&app, &[("authorization", "Bearer owner-sess")]).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    /// And the reverse: no session extractor takes a token, wherever it is
    /// put. `/maybe-owner` never rejects, so it must say "nobody".
    #[tokio::test]
    async fn test_a_token_is_not_a_session() {
        let (app, pool) = app_with_pool().await;
        let (token, _) = minted(&pool, "laptop", TokenScope::Write, PlanReach::All).await;
        for (k, v) in [
            ("authorization", format!("Bearer {token}")),
            ("cookie", format!("session={token}")),
        ] {
            for uri in ["/session", "/admin", "/owner"] {
                let req = Request::builder()
                    .uri(uri)
                    .header(k, &v)
                    .body(Body::empty())
                    .unwrap();
                let resp = app.clone().oneshot(req).await.unwrap();
                assert_eq!(resp.status(), StatusCode::SEE_OTHER, "{uri} {k}");
            }
            let req = Request::builder()
                .uri("/maybe-owner")
                .header(k, &v)
                .body(Body::empty())
                .unwrap();
            let resp = app.clone().oneshot(req).await.unwrap();
            let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
                .await
                .unwrap();
            assert_eq!(String::from_utf8_lossy(&body), "nobody", "{k}");
        }
    }

    /// Revoking takes effect on the very next request, and a refused request
    /// does not count as a use.
    #[tokio::test]
    async fn test_revoking_refuses_the_next_request() {
        let (app, pool) = app_with_pool().await;
        let owner = UserId(crate::db::get_owner_user_id(&pool).await.unwrap());
        let (token, id) = minted(&pool, "laptop", TokenScope::Read, PlanReach::All).await;
        let bearer = format!("Bearer {token}");
        let row = &crate::db::list_blueprint_tokens(&pool, owner).await[0];
        assert!(row.last_used_at.is_none(), "unused until its first request");

        assert_eq!(
            ai(&app, &[("authorization", &bearer)]).await.0,
            StatusCode::OK
        );
        // The touch runs in a task of its own, after the answer.
        // One touch at a time, process-wide (other tests run alongside): a
        // token still due is touched by a later request if not by this one.
        let mut used = false;
        for _ in 0..50 {
            ai(&app, &[("authorization", &bearer)]).await;
            if crate::db::list_blueprint_tokens(&pool, owner).await[0]
                .last_used_at
                .is_some()
            {
                used = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(used, "a request marks it used");

        assert!(crate::db::revoke_blueprint_token(&pool, id, owner)
            .await
            .unwrap());
        assert_eq!(
            ai(&app, &[("authorization", &bearer)]).await.0,
            StatusCode::UNAUTHORIZED
        );
    }

    /// A token is the owner's or it is nothing. The lookup requires
    /// `is_owner` on the token's user, so a token whose user stops being the
    /// owner is refused even though its row is live.
    #[tokio::test]
    async fn test_a_token_whose_user_is_not_the_owner_is_refused() {
        let (app, pool) = app_with_pool().await;
        let (token, _) = minted(&pool, "laptop", TokenScope::Write, PlanReach::All).await;
        let bearer = format!("Bearer {token}");
        assert_eq!(
            ai(&app, &[("authorization", &bearer)]).await.0,
            StatusCode::OK
        );

        // Nothing in the app can demote the owner, so the test does it to
        // the row directly.
        sqlx::query("UPDATE users SET is_owner = 0, is_admin = 1 WHERE is_owner = 1")
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            ai(&app, &[("authorization", &bearer)]).await.0,
            StatusCode::UNAUTHORIZED
        );

        // Nor does a row that names a plain member work, however it got there.
        let sam = crate::db::create_user(&pool, "sam", "hash").await.unwrap();
        let m = blueprint_token::mint();
        crate::db::create_blueprint_token(
            &pool,
            UserId(sam),
            "planted",
            &m.prefix,
            &m.hash,
            TokenScope::Write,
            PlanReach::All,
        )
        .await
        .unwrap()
        .expect("stored");
        let planted = format!("Bearer {}", m.token);
        assert_eq!(
            ai(&app, &[("authorization", &planted)]).await.0,
            StatusCode::UNAUTHORIZED
        );
    }

    /// Every call of a logging or printing macro in `code`, whole: from its
    /// name to its closing bracket, however rustfmt wraps it.
    fn log_calls(code: &str) -> Vec<String> {
        const MACROS: [&str; 12] = [
            "tracing::",
            "log::",
            "println!",
            "eprintln!",
            "print!",
            "eprint!",
            "dbg!",
            "error!",
            "warn!",
            "info!",
            "debug!",
            "trace!",
        ];
        let bytes = code.as_bytes();
        let mut calls = Vec::new();
        let mut i = 0;
        while i < code.len() {
            let Some(m) = MACROS.iter().find(|m| code[i..].starts_with(*m)) else {
                i += code[i..].chars().next().map_or(1, char::len_utf8);
                continue;
            };
            let prev = code[..i].chars().next_back();
            let Some(open) = code[i..].find('(').map(|o| i + o) else {
                break;
            };
            // `tracing::warn!(`, not `tracing::Level` or `my_error!(`.
            let name = &code[i..open];
            let is_call = name.ends_with('!')
                && !prev.is_some_and(|c| c.is_alphanumeric() || c == '_')
                && name
                    .chars()
                    .all(|c| c.is_alphanumeric() || "_:!".contains(c));
            if !is_call {
                i += m.len();
                continue;
            }
            let (mut level, mut j, mut in_str) = (0, open, false);
            while j < bytes.len() {
                let c = bytes[j];
                if in_str {
                    if c == b'\\' {
                        j += 1;
                    } else if c == b'"' {
                        in_str = false;
                    }
                } else if c == b'"' {
                    in_str = true;
                } else if c == b'(' {
                    level += 1;
                } else if c == b')' {
                    level -= 1;
                    if level == 0 {
                        break;
                    }
                }
                j += 1;
            }
            calls.push(code[i..=j.min(code.len() - 1)].to_string());
            i = j + 1;
        }
        calls
    }

    /// The text of a macro call's arguments outside its string literals, and
    /// the `{…}` placeholders inside them.
    fn code_and_placeholders(call: &str) -> (String, Vec<String>) {
        let args = &call[call.find('(').unwrap() + 1..];
        let (mut code, mut holes, mut in_str, mut hole) =
            (String::new(), Vec::new(), false, None::<String>);
        let mut chars = args.chars().peekable();
        while let Some(c) = chars.next() {
            match (in_str, c) {
                (true, '\\') => {
                    chars.next();
                }
                (true, '"') => in_str = false,
                (true, '{') => hole = Some(String::new()),
                (true, '}') => holes.extend(hole.take()),
                (true, c) => {
                    if let Some(h) = hole.as_mut() {
                        h.push(c);
                    }
                }
                (false, '"') => in_str = true,
                (false, c) => code.push(c),
            }
        }
        (code, holes)
    }

    /// In the token extractor: only a fixed sentence, no field, no argument.
    fn extractor_log_problems(code: &str) -> Vec<String> {
        log_calls(code)
            .into_iter()
            .filter(|call| {
                let (code, holes) = code_and_placeholders(call);
                let code: String = code.chars().filter(|c| !c.is_whitespace()).collect();
                !holes.is_empty() || code != ")" || !call.contains('"')
            })
            .collect()
    }

    /// Anywhere that holds a token: no call names it.
    fn token_log_problems(code: &str) -> Vec<String> {
        const SECRET: [&str; 6] = [
            "token",
            "minted",
            "headers",
            "parts",
            "authorization",
            "bearer",
        ];
        log_calls(code)
            .into_iter()
            .filter(|call| {
                let (code, holes) = code_and_placeholders(call);
                let words = code
                    .split(|c: char| !(c.is_alphanumeric() || c == '_'))
                    .chain(
                        holes
                            .iter()
                            .flat_map(|h| h.split(|c: char| !(c.is_alphanumeric() || c == '_'))),
                    )
                    .map(str::to_ascii_lowercase)
                    .collect::<Vec<_>>();
                SECRET.iter().any(|s| words.iter().any(|w| w == s))
            })
            .collect()
    }

    /// The module's promise that nothing logs a token rests on there being
    /// no place that formats one. The extractor logs fixed sentences only;
    /// the mint, the AI routes and `blueprint_token.rs`, which hold the
    /// token or the request's headers, never name either in a log call.
    #[test]
    fn test_the_token_extractor_logs_nothing_the_request_sent() {
        let src = include_str!("middleware.rs");
        let start = src.find("pub struct BlueprintToken").unwrap();
        let end = src.find("pub fn extract_session_cookie").unwrap();
        let extractor = &src[start..end];
        assert!(
            log_calls(extractor).len() >= 4,
            "{:?}",
            log_calls(extractor)
        );
        assert_eq!(extractor_log_problems(extractor), Vec::<String>::new());
        assert!(!extractor.contains("extract_session_cookie"));
        assert!(!extractor.contains("COOKIE"));
        assert!(!extractor.contains("\"cookie\""));

        for (name, src) in [
            ("blueprint_token.rs", include_str!("blueprint_token.rs")),
            (
                "routes/blueprint_tokens.rs",
                include_str!("routes/blueprint_tokens.rs"),
            ),
            (
                "routes/blueprint_ai.rs",
                include_str!("routes/blueprint_ai.rs"),
            ),
        ] {
            let code = &src[..src.find("#[cfg(test)]").unwrap_or(src.len())];
            assert_eq!(token_log_problems(code), Vec::<String>::new(), "{name}");
        }
    }

    /// The sweeps above catch the usual ways of logging a token: a field, a
    /// wrapped call, a placeholder, `println!` and `dbg!`.
    #[test]
    fn test_the_log_sweeps_catch_each_shape() {
        for bad in [
            "tracing::warn!(token = %token, \"refused\");",
            "tracing::warn!(auth = ?parts.headers.get(header::AUTHORIZATION), \"refused\");",
            "tracing::warn!(\n    \"refused {}\",\n    token\n);",
            "tracing::warn!(\"refused {token}\");",
            "println!(\"{}\", token);",
            "dbg!(token);",
            "eprintln!(\"refused: {}\", e);",
        ] {
            assert!(!extractor_log_problems(bad).is_empty(), "{bad}");
        }
        assert!(extractor_log_problems("tracing::warn!(\"refused an AI request\");").is_empty());

        for bad in [
            "tracing::info!(\"minted {}\", minted.token);",
            "tracing::info!(\"minted {token}\");",
            "tracing::debug!(?headers, \"request\");",
            "dbg!(&parts);",
            "println!(\"{:?}\", bearer);",
        ] {
            assert!(!token_log_problems(bad).is_empty(), "{bad}");
        }
        for fine in [
            "tracing::error!(\"could not mint a Blueprints token: {e}\");",
            "tracing::error!(\"{what}: {e}\");",
            "tracing::warn!(\"refused an AI request with no bearer token\");",
        ] {
            assert!(token_log_problems(fine).is_empty(), "{fine}");
        }
    }

    fn local_req(peer: &str, header: Option<(&str, &str)>) -> Request<Body> {
        let mut b = Request::builder().method("GET").uri("/local");
        if let Some((k, v)) = header {
            b = b.header(k, v);
        }
        let mut req = b.body(Body::empty()).unwrap();
        req.extensions_mut()
            .insert(ConnectInfo::<SocketAddr>(peer.parse().unwrap()));
        req
    }

    /// nginx connects from loopback, so the proxy headers are what tell a
    /// tunnelled local request from a public one that came through nginx.
    #[tokio::test]
    async fn test_localhost_only() {
        let app = app().await;
        let cases = [
            ("127.0.0.1:5000", None, StatusCode::OK),
            ("[::1]:5000", None, StatusCode::OK),
            (
                "127.0.0.1:5000",
                Some(("X-Real-IP", "203.0.113.7")),
                StatusCode::FORBIDDEN,
            ),
            (
                "127.0.0.1:5000",
                Some(("X-Forwarded-For", "203.0.113.7")),
                StatusCode::FORBIDDEN,
            ),
            ("203.0.113.7:5000", None, StatusCode::FORBIDDEN),
        ];
        for (peer, header, want) in cases {
            let resp = app.clone().oneshot(local_req(peer, header)).await.unwrap();
            assert_eq!(resp.status(), want, "{peer} {header:?}");
        }
    }
}
