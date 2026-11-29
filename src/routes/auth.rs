use crate::{db, middleware, AppState};
use askama::Template;
use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{Html, IntoResponse},
    routing::{get, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use uuid::Uuid;
use webauthn_rs::prelude::*;

#[derive(Template)]
#[template(path = "login.html")]
struct LoginTemplate;

#[derive(Template)]
#[template(path = "register.html")]
struct RegisterTemplate;

async fn login_page() -> impl IntoResponse {
    Html(LoginTemplate.render().unwrap())
}

async fn register_page(_: crate::middleware::LocalhostOnly) -> impl IntoResponse {
    Html(RegisterTemplate.render().unwrap())
}

#[derive(Serialize)]
struct StartResponse {
    challenge_id: String,
    options: serde_json::Value,
}

#[derive(Deserialize)]
struct FinishBody {
    challenge_id: String,
    #[serde(deserialize_with = "crate::safe_json::value")]
    credential: serde_json::Value,
}

/// webauthn-rs parses a credential's client data as JSON itself, into a type
/// this repo cannot reach, so the text is checked before the ceremony sees it.
fn refused_client_data() -> axum::response::Response {
    Json(serde_json::json!({ "ok": false, "error": "client data is not valid" })).into_response()
}

/// The storage key for a credential id, derived identically at registration and
/// at login.
///
/// `CredentialID` serialises to a base64url JSON string. Registration stores
/// that string as `passkey_credentials.id`; login re-derives it from the
/// ceremony result to find out *who* just authenticated. The two must agree
/// exactly — hence one function rather than two call sites repeating the same
/// three steps, and a `None` on failure rather than the random UUID this used
/// to substitute, which would have stored a credential under a key login could
/// never derive.
fn cred_id_key(cred_id: &CredentialID) -> Option<String> {
    serde_json::to_value(cred_id)
        .ok()?
        .as_str()
        .map(str::to_owned)
}

// Registration (localhost only)

async fn register_start(
    _: crate::middleware::LocalhostOnly,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    let user_id = Uuid::new_v4();

    let existing: Vec<CredentialID> = db::get_all_credentials(&state.pool)
        .await
        .iter()
        .filter_map(|c| serde_json::from_str::<Passkey>(&c.passkey_json).ok())
        .map(|pk| pk.cred_id().clone())
        .collect();

    match state.webauthn.start_passkey_registration(
        user_id,
        "admin",
        "Portfolio Admin",
        Some(existing),
    ) {
        Ok((ccr, reg_state)) => {
            let challenge_id = Uuid::new_v4().to_string();
            let state_json = serde_json::to_string(&reg_state).unwrap();
            let expires = chrono::Utc::now()
                .checked_add_signed(chrono::Duration::minutes(5))
                .unwrap()
                .format("%Y-%m-%dT%H:%M:%S")
                .to_string();
            db::save_challenge(&state.pool, &challenge_id, &state_json, &expires).await;
            let options = serde_json::to_value(&ccr).unwrap();
            Json(serde_json::json!({ "challenge_id": challenge_id, "options": options }))
                .into_response()
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "ok": false, "error": e.to_string() })),
        )
            .into_response(),
    }
}

async fn register_finish(
    _: crate::middleware::LocalhostOnly,
    State(state): State<Arc<AppState>>,
    Json(body): Json<FinishBody>,
) -> impl IntoResponse {
    let challenge = match db::take_challenge(&state.pool, &body.challenge_id).await {
        Some(c) => c,
        None => {
            return Json(
                serde_json::json!({ "ok": false, "error": "challenge expired or invalid" }),
            )
            .into_response()
        }
    };

    let reg_state: PasskeyRegistration = match serde_json::from_str(&challenge.state_json) {
        Ok(s) => s,
        Err(_) => {
            return Json(serde_json::json!({ "ok": false, "error": "invalid challenge state" }))
                .into_response()
        }
    };

    let reg_response: RegisterPublicKeyCredential = match serde_json::from_value(body.credential) {
        Ok(r) => r,
        Err(e) => {
            return Json(serde_json::json!({ "ok": false, "error": e.to_string() })).into_response()
        }
    };

    if !crate::safe_json::is_plain(reg_response.response.client_data_json.as_ref()) {
        return refused_client_data();
    }

    match state
        .webauthn
        .finish_passkey_registration(&reg_response, &reg_state)
    {
        Ok(passkey) => {
            let cred_id = match cred_id_key(passkey.cred_id()) {
                Some(k) => k,
                None => {
                    tracing::error!("could not derive credential key; refusing to store passkey");
                    return Json(
                        serde_json::json!({ "ok": false, "error": "credential id not serialisable" }),
                    )
                    .into_response();
                }
            };
            // Registration is localhost-only, so the person at the keyboard is
            // the owner. Members get their passkey through the management page
            // in pack 3, which supplies its own target user.
            let owner_id = match db::get_owner_user_id(&state.pool).await {
                Some(id) => id,
                None => {
                    tracing::error!("no owner row — migration 015 did not run");
                    return Json(
                        serde_json::json!({ "ok": false, "error": "no owner configured" }),
                    )
                    .into_response();
                }
            };
            let passkey_json = serde_json::to_string(&passkey).unwrap();
            db::save_credential(&state.pool, &cred_id, &passkey_json, owner_id).await;
            tracing::info!("passkey registered successfully, cred_id={cred_id}");
            Json(serde_json::json!({ "ok": true })).into_response()
        }
        Err(e) => Json(serde_json::json!({ "ok": false, "error": e.to_string() })).into_response(),
    }
}

// Login

async fn login_start(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let passkeys: Vec<Passkey> = db::get_all_credentials(&state.pool)
        .await
        .iter()
        .filter_map(|c| serde_json::from_str(&c.passkey_json).ok())
        .collect();

    if passkeys.is_empty() {
        tracing::warn!("login attempted but no passkeys registered");
        return (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({ "ok": false, "error": "no passkeys registered" })),
        )
            .into_response();
    }

    match state.webauthn.start_passkey_authentication(&passkeys) {
        Ok((rcr, auth_state)) => {
            let challenge_id = Uuid::new_v4().to_string();
            let state_json = serde_json::to_string(&auth_state).unwrap();
            let expires = chrono::Utc::now()
                .checked_add_signed(chrono::Duration::minutes(5))
                .unwrap()
                .format("%Y-%m-%dT%H:%M:%S")
                .to_string();
            db::save_challenge(&state.pool, &challenge_id, &state_json, &expires).await;
            let options = serde_json::to_value(&rcr).unwrap();
            Json(serde_json::json!({ "challenge_id": challenge_id, "options": options }))
                .into_response()
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "ok": false, "error": e.to_string() })),
        )
            .into_response(),
    }
}

async fn login_finish(
    State(state): State<Arc<AppState>>,
    Json(body): Json<FinishBody>,
) -> impl IntoResponse {
    let challenge = match db::take_challenge(&state.pool, &body.challenge_id).await {
        Some(c) => c,
        None => {
            return Json(serde_json::json!({ "ok": false, "error": "challenge expired" }))
                .into_response()
        }
    };

    let auth_state: PasskeyAuthentication = match serde_json::from_str(&challenge.state_json) {
        Ok(s) => s,
        Err(_) => {
            return Json(serde_json::json!({ "ok": false, "error": "invalid state" }))
                .into_response()
        }
    };

    let auth_response: PublicKeyCredential = match serde_json::from_value(body.credential) {
        Ok(r) => r,
        Err(e) => {
            return Json(serde_json::json!({ "ok": false, "error": e.to_string() })).into_response()
        }
    };

    if !crate::safe_json::is_plain(auth_response.response.client_data_json.as_ref()) {
        return refused_client_data();
    }

    match state
        .webauthn
        .finish_passkey_authentication(&auth_response, &auth_state)
    {
        Ok(result) => {
            // Which passkey answered the challenge decides *who* is logged in.
            // `login_start` offers every registered credential, so without this
            // lookup a session could only ever mean "somebody valid".
            let cred_id = match cred_id_key(result.cred_id()) {
                Some(k) => k,
                None => {
                    tracing::warn!("login: could not derive credential key");
                    return Json(serde_json::json!({ "ok": false, "error": "unknown credential" }))
                        .into_response();
                }
            };
            let user_id = match db::get_credential_user_id(&state.pool, &cred_id).await {
                Some(id) => id,
                None => {
                    // The ceremony passed but the credential has no user. Fail
                    // closed rather than defaulting to the owner.
                    tracing::warn!("login: credential {cred_id} is not bound to a user");
                    return Json(serde_json::json!({ "ok": false, "error": "unknown credential" }))
                        .into_response();
                }
            };

            let session_id = Uuid::new_v4().to_string();
            let expires = chrono::Utc::now()
                .checked_add_signed(chrono::Duration::days(30))
                .unwrap()
                .format("%Y-%m-%dT%H:%M:%S")
                .to_string();
            db::create_session(&state.pool, &session_id, &expires, user_id).await;
            tracing::info!("login successful, session created for user {user_id}");

            let cookie = middleware::make_session_cookie(&session_id);
            let mut headers = axum::http::HeaderMap::new();
            headers.insert(axum::http::header::SET_COOKIE, cookie.parse().unwrap());
            (headers, Json(serde_json::json!({ "ok": true }))).into_response()
        }
        Err(e) => {
            tracing::warn!("login failed: {e}");
            Json(serde_json::json!({ "ok": false, "error": e.to_string() })).into_response()
        }
    }
}

// Name + PIN login
//
// The passkey ceremony above is strictly stronger, but it only works on a
// device holding the credential. This path exists so someone can log their
// lunch from their own phone without one.

#[derive(Deserialize)]
struct PinLoginBody {
    name: String,
    pin: String,
}

/// Logs in with a name and PIN.
///
/// Every failure answers with the same message and the same status. The only
/// exception is the lockout, which has to be distinguishable or the user has no
/// way to understand why a PIN they know is correct stops working — and by the
/// time it fires, the attacker has already learned the account exists.
async fn pin_login(
    State(state): State<Arc<AppState>>,
    Json(body): Json<PinLoginBody>,
) -> impl IntoResponse {
    use crate::pin::CredentialError;

    let fail = |e: CredentialError| {
        (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({ "ok": false, "error": e.message() })),
        )
            .into_response()
    };

    let name = match crate::pin::validate_name(&body.name) {
        Ok(n) => n,
        // A malformed name is answered as a wrong credential, not as a
        // validation error: "that name is too long" is still a fact about the
        // shape of names that exist.
        Err(_) => return fail(CredentialError::WrongPin),
    };

    let Some(user) = db::get_user_by_name(&state.pool, &name).await else {
        // No such account. Verify nothing and answer exactly as a wrong PIN
        // does — but note the timing difference this leaves; see below.
        tracing::warn!("pin login: no account named {name:?}");
        return fail(CredentialError::WrongPin);
    };

    if user.is_locked {
        tracing::warn!("pin login: account {} is locked", user.id);
        return fail(CredentialError::Locked);
    }

    if !crate::pin::verify_pin_async(&body.pin, &user.pin_hash).await {
        db::record_failed_pin(&state.pool, user.id).await;
        // Logging the running count makes a brute-force attempt legible in the
        // log as a climb toward the lockout, rather than N identical lines.
        tracing::warn!(
            "pin login: wrong PIN for user {} (attempt {} of {})",
            user.id,
            user.failed_pin_attempts + 1,
            crate::pin::MAX_PIN_ATTEMPTS
        );
        return fail(CredentialError::WrongPin);
    }

    db::clear_failed_pins(&state.pool, user.id).await;

    let session_id = Uuid::new_v4().to_string();
    let expires = chrono::Utc::now()
        .checked_add_signed(chrono::Duration::days(30))
        .unwrap()
        .format("%Y-%m-%dT%H:%M:%S")
        .to_string();
    db::create_session(&state.pool, &session_id, &expires, user.id).await;
    tracing::info!("pin login successful for user {}", user.id);

    let cookie = middleware::make_session_cookie(&session_id);
    let mut headers = axum::http::HeaderMap::new();
    headers.insert(axum::http::header::SET_COOKIE, cookie.parse().unwrap());
    (headers, Json(serde_json::json!({ "ok": true }))).into_response()
}

async fn logout(State(state): State<Arc<AppState>>, headers: HeaderMap) -> impl IntoResponse {
    if let Some(cookies) = headers.get("cookie").and_then(|v| v.to_str().ok()) {
        for cookie in cookies.split(';') {
            if let Some(id) = cookie.trim().strip_prefix("session=") {
                tracing::info!("logout: deleting session");
                db::delete_session(&state.pool, id).await;
            }
        }
    }
    let mut resp_headers = axum::http::HeaderMap::new();
    resp_headers.insert(
        axum::http::header::SET_COOKIE,
        "session=; HttpOnly; SameSite=Strict; Max-Age=0; Path=/"
            .parse()
            .unwrap(),
    );
    // Both sign-out forms sit in boosted pages, so their POST arrives as an
    // htmx request. A 303 would be followed inside the XHR and swap the
    // standalone login page in without its <head> — the same failure
    // `middleware::to_login` exists for, answered the same way (with a 200,
    // since signing out is a success rather than a rejection).
    if headers.contains_key("hx-request") {
        resp_headers.insert("hx-redirect", "/admin/login".parse().unwrap());
        return (StatusCode::OK, resp_headers).into_response();
    }
    resp_headers.insert(
        axum::http::header::LOCATION,
        "/admin/login".parse().unwrap(),
    );
    (StatusCode::SEE_OTHER, resp_headers).into_response()
}

pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/admin/login", get(login_page))
        .route("/admin/register", get(register_page))
        .route("/api/auth/login/start", post(login_start))
        .route("/api/auth/login/finish", post(login_finish))
        .route("/api/auth/login/pin", post(pin_login))
        .route("/api/auth/logout", post(logout))
        .route("/api/auth/register/start", post(register_start))
        .route("/api/auth/register/finish", post(register_finish))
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
        let webauthn = WebauthnBuilder::new("localhost", &rp_origin)
            .unwrap()
            .build()
            .unwrap();
        let state = Arc::new(AppState {
            pool: pool.clone(),
            storage,
            webauthn,
        });
        (router().with_state(state), pool)
    }

    async fn logout_req(pool: &crate::db::DbPool, sess: &str, htmx: bool) -> Request<Body> {
        let id = crate::db::get_owner_user_id(pool).await.unwrap();
        crate::db::create_session(pool, sess, "2099-01-01 00:00:00", id).await;
        let mut b = Request::builder()
            .method("POST")
            .uri("/api/auth/logout")
            .header("cookie", format!("session={sess}"));
        if htmx {
            b = b.header("HX-Request", "true");
        }
        b.body(Body::empty()).unwrap()
    }

    /// Both answers end the session and clear the cookie; only the way to the
    /// login page differs. A boosted sign-out form sends `HX-Request`, and a
    /// `Location` there would be followed inside the XHR.
    #[tokio::test]
    async fn test_logout_answers_a_page_and_an_htmx_request_differently() {
        let (app, pool) = app_with_pool().await;
        for (sess, htmx) in [("plain-sess", false), ("htmx-sess", true)] {
            let resp = app
                .clone()
                .oneshot(logout_req(&pool, sess, htmx).await)
                .await
                .unwrap();
            let h = resp.headers();
            assert!(h["set-cookie"].to_str().unwrap().contains("Max-Age=0"));
            assert!(crate::db::get_session(&pool, sess).await.is_none());
            if htmx {
                assert_eq!(resp.status(), StatusCode::OK);
                assert_eq!(h["hx-redirect"], "/admin/login");
                assert!(!h.contains_key("location"));
            } else {
                assert_eq!(resp.status(), StatusCode::SEE_OTHER);
                assert_eq!(h["location"], "/admin/login");
                assert!(!h.contains_key("hx-redirect"));
            }
        }
    }

    // ── JSON input ──────────────────────────────────────────────────────────

    use crate::safe_json::testkit::{wrapped, RESERVED};

    async fn post_json(app: &Router, uri: &str, body: String, local: bool) -> (StatusCode, String) {
        let mut req = Request::builder()
            .method("POST")
            .uri(uri)
            .header("content-type", "application/json")
            .body(Body::from(body))
            .unwrap();
        if local {
            req.extensions_mut().insert(axum::extract::ConnectInfo(
                "127.0.0.1:50000".parse::<std::net::SocketAddr>().unwrap(),
            ));
        }
        let resp = app.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let body = axum::body::to_bytes(resp.into_body(), 1 << 20)
            .await
            .unwrap();
        (status, String::from_utf8_lossy(&body).into_owned())
    }

    fn b64(bytes: &[u8]) -> String {
        serde_json::to_value(Base64UrlSafeData::from(bytes.to_vec()))
            .unwrap()
            .as_str()
            .unwrap()
            .to_string()
    }

    /// The same document four ways: the key at the top, inside another value, as the
    /// earlier value of a repeated key, and spelled with a string escape.
    fn uses_of_the_reserved_key() -> Vec<String> {
        let escaped = RESERVED.replacen('$', "\\u0024", 1);
        vec![
            wrapped("{}"),
            format!(r#"{{"id":"AAAA","response":{}}}"#, wrapped("{}")),
            format!(r#"{{"id":{},"id":"AAAA"}}"#, wrapped(r#""AAAA""#)),
            format!(r#"{{"id":"AAAA","response":{{"{escaped}":"{{}}"}}}}"#),
        ]
    }

    #[tokio::test]
    async fn test_both_finish_routes_refuse_a_credential_using_the_reserved_key() {
        let (app, _pool) = app_with_pool().await;
        for (uri, local) in [
            ("/api/auth/login/finish", false),
            ("/api/auth/register/finish", true),
        ] {
            // The control: an ordinary credential reaches the handler, which
            // answers an unknown challenge as it always has.
            let body = r#"{"challenge_id":"x","credential":{}}"#.to_string();
            let (status, text) = post_json(&app, uri, body, local).await;
            assert_eq!(status, StatusCode::OK, "{uri}");
            assert!(text.contains(r#""ok":false"#), "{uri}: {text}");

            for credential in uses_of_the_reserved_key() {
                let body = format!(r#"{{"challenge_id":"x","credential":{credential}}}"#);
                let (status, _) = post_json(&app, uri, body, local).await;
                assert_eq!(
                    status,
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "{uri}: {credential}"
                );
            }
        }
    }

    #[tokio::test]
    async fn test_register_finish_refuses_client_data_using_the_reserved_key() {
        let (app, _pool) = app_with_pool().await;
        let client_data = |extra: &str| {
            format!(
                r#"{{"type":"webauthn.create","challenge":"AAAA","origin":"http://localhost:3000"{extra}}}"#
            )
        };
        let finish = |challenge: String, client_data: String| {
            serde_json::json!({
                "challenge_id": challenge,
                "credential": {
                    "id": "AAAA", "rawId": "AAAA", "type": "public-key", "extensions": {},
                    "response": { "attestationObject": "AAAA", "clientDataJSON": b64(client_data.as_bytes()) }
                }
            })
            .to_string()
        };
        let start = || async {
            let (status, text) =
                post_json(&app, "/api/auth/register/start", "{}".into(), true).await;
            assert_eq!(status, StatusCode::OK);
            let v: serde_json::Value = serde_json::from_str(&text).unwrap();
            v["challenge_id"].as_str().unwrap().to_string()
        };

        let with_key = client_data(&format!(r#","x":{}"#, wrapped("1")));
        let (status, text) = post_json(
            &app,
            "/api/auth/register/finish",
            finish(start().await, with_key),
            true,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(text.contains("client data is not valid"), "{text}");

        // The control: plain client data gets past the check and is refused by
        // the ceremony itself, for a reason of its own.
        let (status, text) = post_json(
            &app,
            "/api/auth/register/finish",
            finish(start().await, client_data("")),
            true,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(text.contains(r#""ok":false"#), "{text}");
        assert!(!text.contains("client data is not valid"), "{text}");
    }

    #[tokio::test]
    async fn test_login_finish_refuses_client_data_using_the_reserved_key() {
        let (app, pool) = app_with_pool().await;
        let state: PasskeyAuthentication = serde_json::from_value(serde_json::json!({
            "ast": {
                "credentials": [], "policy": "required", "challenge": "AAAA",
                "appid": null, "allow_backup_eligible_upgrade": false
            }
        }))
        .expect("a login state with no credentials");
        let finish = |challenge: &str, client_data: String| {
            serde_json::json!({
                "challenge_id": challenge,
                "credential": {
                    "id": "AAAA", "rawId": "AAAA", "type": "public-key", "extensions": {},
                    "response": {
                        "authenticatorData": "AAAA", "signature": "AAAA", "userHandle": null,
                        "clientDataJSON": b64(client_data.as_bytes())
                    }
                }
            })
            .to_string()
        };
        let plain =
            r#"{"type":"webauthn.get","challenge":"AAAA","origin":"http://localhost:3000"}"#;
        let with_key = format!(
            r#"{{"type":"webauthn.get","challenge":"AAAA","origin":"http://localhost:3000","x":{}}}"#,
            wrapped("1")
        );
        for (id, client_data, refused_by_the_check) in [
            ("c-with-key", with_key, true),
            ("c-plain", plain.to_string(), false),
        ] {
            let state_json = serde_json::to_string(&state).unwrap();
            crate::db::save_challenge(&pool, id, &state_json, "2099-01-01T00:00:00").await;
            let (status, text) = post_json(
                &app,
                "/api/auth/login/finish",
                finish(id, client_data),
                false,
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            assert!(text.contains(r#""ok":false"#), "{text}");
            assert_eq!(
                text.contains("client data is not valid"),
                refused_by_the_check,
                "{text}"
            );
        }
    }

    // ── Deeply nested input ─────────────────────────────────────────────────

    /// Before `safe_json`, the nested body ended the process: no session
    /// needed, one request.
    #[tokio::test]
    async fn test_a_deeply_nested_credential_is_refused_by_both_finish_routes() {
        use crate::safe_json::testkit::{deep, nested_reserved};
        let (app, _pool) = app_with_pool().await;
        for (uri, local) in [
            ("/api/auth/login/finish", false),
            ("/api/auth/register/finish", true),
        ] {
            let body = format!(r#"{{"challenge_id":"x","credential":{}}}"#, deep(5000));
            let (status, _) = post_json(&app, uri, body, local).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}");

            let body = format!(
                r#"{{"challenge_id":"x","credential":{}}}"#,
                nested_reserved(150)
            );
            let (status, _) = post_json(&app, uri, body, local).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{uri}");
        }
    }

    /// webauthn-rs-core 0.5.4's `test_deserialise_ipados_5ci` credential.
    const CREDENTIAL: &str = r#"{"cred_id":"uZcVDBVS68E_MtAgeQpElJxldF_6cY9sSvbWqx_qRh8wiu42lyRBRmh5yFeD_r9k130dMbFHBHI9RTFgdJQIzQ","cred":{"type_":"ES256","key":{"EC_EC2":{"curve":"SECP256R1","x":[194,126,127,109,252,23,131,21,252,6,223,99,44,254,140,27,230,17,94,5,133,28,104,41,144,69,171,149,161,26,200,243],"y":[143,123,183,156,24,178,21,248,117,159,162,69,171,52,188,252,26,59,6,47,103,92,19,58,117,103,249,0,219,8,95,196]}}},"counter":2,"user_verified":false,"backup_eligible":false,"backup_state":false,"registration_policy":"preferred","extensions":{"cred_protect":"NotRequested","hmac_create_secret":"NotRequested"},"attestation":{"data":{"Basic":["MIICvTCCAaWgAwIBAgIEK_F8eDANBgkqhkiG9w0BAQsFADAuMSwwKgYDVQQDEyNZdWJpY28gVTJGIFJvb3QgQ0EgU2VyaWFsIDQ1NzIwMDYzMTAgFw0xNDA4MDEwMDAwMDBaGA8yMDUwMDkwNDAwMDAwMFowbjELMAkGA1UEBhMCU0UxEjAQBgNVBAoMCVl1YmljbyBBQjEiMCAGA1UECwwZQXV0aGVudGljYXRvciBBdHRlc3RhdGlvbjEnMCUGA1UEAwweWXViaWNvIFUyRiBFRSBTZXJpYWwgNzM3MjQ2MzI4MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEdMLHhCPIcS6bSPJZWGb8cECuTN8H13fVha8Ek5nt-pI8vrSflxb59Vp4bDQlH8jzXj3oW1ZwUDjHC6EnGWB5i6NsMGowIgYJKwYBBAGCxAoCBBUxLjMuNi4xLjQuMS40MTQ4Mi4xLjcwEwYLKwYBBAGC5RwCAQEEBAMCAiQwIQYLKwYBBAGC5RwBAQQEEgQQxe9V_62aS5-1gK3rr-Am0DAMBgNVHRMBAf8EAjAAMA0GCSqGSIb3DQEBCwUAA4IBAQCLbpN2nXhNbunZANJxAn_Cd-S4JuZsObnUiLnLLS0FPWa01TY8F7oJ8bE-aFa4kTe6NQQfi8-yiZrQ8N-JL4f7gNdQPSrH-r3iFd4SvroDe1jaJO4J9LeiFjmRdcVa-5cqNF4G1fPCofvw9W4lKnObuPakr0x_icdVq1MXhYdUtQk6Zr5mBnc4FhN9qi7DXqLHD5G7ZFUmGwfIcD2-0m1f1mwQS8yRD5-_aDCf3vutwddoi3crtivzyromwbKklR4qHunJ75LGZLZA8pJ_mXnUQ6TTsgRqPvPXgQPbSyGMf2z_DIPbQqCD_Bmc4dj9o6LozheBdDtcZCAjSPTAd_ui"]},"metadata":"None"},"attestation_format":"Packed"}"#;

    /// webauthn-rs reads the client data into a struct with a flattened map
    /// of `serde_json::Value`, which this repo cannot reach into; the check
    /// before the ceremony is what stands between the nested text and it.
    /// Registration reads the client data first; login after the
    /// authenticator data, so that is sent well formed (37 bytes: an RP id
    /// hash, the user-present flag and a zero counter).
    #[tokio::test]
    async fn test_login_refuses_deeply_nested_client_data() {
        use crate::safe_json::testkit::nested_reserved;
        let (app, pool) = app_with_pool().await;

        let client_data = |kind: &str| {
            format!(
                r#"{{"type":"{kind}","challenge":"AAAA","origin":"http://localhost:3000","x":{}}}"#,
                nested_reserved(150)
            )
        };

        // A registered credential, from webauthn-rs's own tests: the ceremony
        // looks the credential up before it reads the client data, and
        // `/api/auth/login/start` lists every registered id to anyone.
        let credential: serde_json::Value = serde_json::from_str(CREDENTIAL).unwrap();
        let id = credential["cred_id"].as_str().unwrap().to_string();
        let state: PasskeyAuthentication = serde_json::from_value(serde_json::json!({
            "ast": {
                "credentials": [credential], "policy": "required", "challenge": "AAAA",
                "appid": null, "allow_backup_eligible_upgrade": false
            }
        }))
        .unwrap();
        crate::db::save_challenge(
            &pool,
            "c-deep",
            &serde_json::to_string(&state).unwrap(),
            "2099-01-01T00:00:00",
        )
        .await;
        let mut authenticator_data = vec![0u8; 32];
        authenticator_data.extend([0x01, 0, 0, 0, 0]);
        let body = serde_json::json!({
            "challenge_id": "c-deep",
            "credential": {
                "id": id, "rawId": id, "type": "public-key", "extensions": {},
                "response": {
                    "authenticatorData": b64(&authenticator_data), "signature": "AAAA",
                    "userHandle": null,
                    "clientDataJSON": b64(client_data("webauthn.get").as_bytes())
                }
            }
        })
        .to_string();
        let (status, text) = post_json(&app, "/api/auth/login/finish", body, false).await;
        assert_eq!(status, StatusCode::OK);
        assert!(text.contains("client data is not valid"), "{text}");
    }

    #[tokio::test]
    async fn test_registration_refuses_deeply_nested_client_data() {
        use crate::safe_json::testkit::nested_reserved;
        let (app, _pool) = app_with_pool().await;

        let client_data = |kind: &str| {
            format!(
                r#"{{"type":"{kind}","challenge":"AAAA","origin":"http://localhost:3000","x":{}}}"#,
                nested_reserved(150)
            )
        };

        let (_, text) = post_json(&app, "/api/auth/register/start", "{}".into(), true).await;
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        let body = serde_json::json!({
            "challenge_id": v["challenge_id"],
            "credential": {
                "id": "AAAA", "rawId": "AAAA", "type": "public-key", "extensions": {},
                "response": {
                    "attestationObject": "AAAA",
                    "clientDataJSON": b64(client_data("webauthn.create").as_bytes())
                }
            }
        })
        .to_string();
        let (status, text) = post_json(&app, "/api/auth/register/finish", body, true).await;
        assert_eq!(status, StatusCode::OK);
        assert!(text.contains("client data is not valid"), "{text}");
    }
}
