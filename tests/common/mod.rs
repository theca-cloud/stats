//! What the tests share: requests sent to the real router over a real database
//! (`#[sqlx::test]` gives each test its own), and plain SQL to read what it kept.
//! The SQL is the tests' own: that is why it is wrapped as audited.
#![allow(dead_code)]

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use argon2::{Algorithm, Argon2, Params, Version, password_hash::PasswordHasher};
use axum::{
    Router,
    body::Body,
    extract::State,
    http::{
        Method, Request, StatusCode,
        header::{CONTENT_TYPE, COOKIE, LOCATION, SET_COOKIE},
    },
    routing::get as route_get,
};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::{AssertSqlSafe, PgPool};
use theca_stats::{AppState, admin::Admin, router};
use tokio::net::TcpListener;
use tower::ServiceExt;
use uuid::Uuid;

pub struct Answer {
    pub status: StatusCode,
    pub body: String,
    pub location: Option<String>,
    pub set_cookie: Option<String>,
}

/// The dashboard's password in the tests.
pub const PASSWORD: &str = "correct horse battery staple";

/// An argon2id hash of `password`, as a PHC string. Cheap parameters: the tests
/// log in many times, and what they check is not the cost.
pub fn password_hash(password: &str) -> String {
    Argon2::new(
        Algorithm::Argon2id,
        Version::V0x13,
        Params::new(8, 1, 1, None).unwrap(),
    )
    .hash_password(password.as_bytes())
    .unwrap()
    .to_string()
}

/// An admin whose check of a password takes a few hundred milliseconds (32 MiB, three
/// passes), and that makes a login wait `queue_wait` for its turn: for the tests of
/// what happens while a check is running.
pub fn slow_admin(queue_wait: Duration) -> Admin {
    let hash = Argon2::new(
        Algorithm::Argon2id,
        Version::V0x13,
        Params::new(32768, 3, 1, None).unwrap(),
    )
    .hash_password(PASSWORD.as_bytes())
    .unwrap()
    .to_string();
    Admin::new(&hash, theca_stats::admin::SESSION_LIFETIME)
        .unwrap()
        .with_queue_wait(queue_wait)
}

pub fn admin(lifetime: Duration) -> Admin {
    Admin::new(&password_hash(PASSWORD), lifetime).unwrap()
}

impl Answer {
    /// The `error` code of a refusal.
    pub fn code(&self) -> String {
        serde_json::from_str::<Value>(&self.body)
            .ok()
            .and_then(|body| body["error"].as_str().map(str::to_owned))
            .unwrap_or_else(|| panic!("not a refusal: {}", self.body))
    }

    pub fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or_else(|_| panic!("not JSON: {}", self.body))
    }
}

/// Where a computer app's update check is sent on to, in the tests.
pub const MANIFEST: &str = "https://example.test/computer/latest.json";

pub fn state(pool: &PgPool) -> AppState {
    state_with(pool, admin(theca_stats::admin::SESSION_LIFETIME))
}

pub fn state_with(pool: &PgPool, admin: Admin) -> AppState {
    AppState::new(pool.clone(), MANIFEST, admin).unwrap()
}

/// Any request, with what the caller adds to it (a cookie, a content type).
pub async fn call(state: &AppState, request: Request<Body>) -> Answer {
    let response = router(state.clone()).oneshot(request).await.unwrap();
    let status = response.status();
    let header = |name| {
        response
            .headers()
            .get(name)
            .map(|value| value.to_str().unwrap().to_owned())
    };
    let location = header(LOCATION);
    let set_cookie = header(SET_COOKIE);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    Answer {
        status,
        body: String::from_utf8(bytes.to_vec()).unwrap(),
        location,
        set_cookie,
    }
}

pub async fn send_to(state: &AppState, method: Method, uri: &str, body: impl Into<Body>) -> Answer {
    call(
        state,
        Request::builder()
            .method(method)
            .uri(uri)
            .body(body.into())
            .unwrap(),
    )
    .await
}

/// The whole response to a `GET`, headers included, for a test that reads them.
pub async fn raw_get(
    state: &AppState,
    uri: &str,
    cookie: Option<&str>,
) -> axum::response::Response {
    let mut request = Request::builder().method(Method::GET).uri(uri);
    if let Some(cookie) = cookie {
        request = request.header(COOKIE, cookie);
    }
    router(state.clone())
        .oneshot(request.body(Body::empty()).unwrap())
        .await
        .unwrap()
}

pub async fn body_of(response: axum::response::Response) -> String {
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8(bytes.to_vec()).unwrap()
}

/// `GET uri` as someone holding `cookie` (`session=...`), or no one.
pub async fn get_as(state: &AppState, uri: &str, cookie: Option<&str>) -> Answer {
    let mut request = Request::builder().method(Method::GET).uri(uri);
    if let Some(cookie) = cookie {
        request = request.header(COOKIE, cookie);
    }
    call(state, request.body(Body::empty()).unwrap()).await
}

/// The login form, sent with `password`.
pub async fn log_in(state: &AppState, password: &str) -> Answer {
    let body = format!("password={}", password.replace(' ', "+"));
    call(
        state,
        Request::builder()
            .method(Method::POST)
            .uri("/admin/login")
            .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(body))
            .unwrap(),
    )
    .await
}

/// A session: logs in with the right password and returns the cookie to send back
/// (`session=<token>`), without its attributes.
pub async fn session(state: &AppState) -> String {
    let answer = log_in(state, PASSWORD).await;
    answer
        .set_cookie
        .expect("a login sets a cookie")
        .split(';')
        .next()
        .unwrap()
        .to_owned()
}

pub async fn send(pool: &PgPool, method: Method, uri: &str, body: impl Into<Body>) -> Answer {
    send_to(&state(pool), method, uri, body).await
}

pub async fn get(pool: &PgPool, uri: &str) -> Answer {
    send(pool, Method::GET, uri, Body::empty()).await
}

pub async fn get_from(state: &AppState, uri: &str) -> Answer {
    send_to(state, Method::GET, uri, Body::empty()).await
}

/// A stand-in for GitHub's tags of the CE: a real HTTP server, on a free port,
/// that answers what it is told to, or fails.
pub struct Source {
    pub url: String,
    answer: Arc<Mutex<(StatusCode, String)>>,
}

impl Source {
    pub async fn start(tags: &str) -> Self {
        let body = Arc::new(Mutex::new((StatusCode::OK, tags.to_owned())));
        let app = Router::new()
            .route(
                "/tags",
                route_get(
                    |State(answer): State<Arc<Mutex<(StatusCode, String)>>>| async move {
                        answer.lock().unwrap().clone()
                    },
                ),
            )
            .with_state(body.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/tags", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self { url, answer: body }
    }

    pub fn serve(&self, tags: &str) {
        *self.answer.lock().unwrap() = (StatusCode::OK, tags.to_owned());
    }

    /// Answers a 500 that carries a perfectly good list of tags: only the status
    /// says it is not to be believed.
    pub fn fail_with(&self, tags: &str) {
        *self.answer.lock().unwrap() = (StatusCode::INTERNAL_SERVER_ERROR, tags.to_owned());
    }
}

/// An address nothing listens on.
pub async fn nothing_listens() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    format!("http://{}/tags", listener.local_addr().unwrap())
}

pub async fn report(pool: &PgPool, body: &Value) -> Answer {
    send(pool, Method::POST, "/v1/report", body.to_string()).await
}

pub async fn erase(pool: &PgPool, uuid: impl std::fmt::Display) -> Answer {
    send(
        pool,
        Method::DELETE,
        &format!("/v1/installation/{uuid}"),
        Body::empty(),
    )
    .await
}

/// A valid report of an instance.
pub fn instance_report(uuid: Uuid) -> Value {
    json!({
        "uuid": uuid,
        "component": "instance",
        "version": "1.5.0",
        "os": "linux",
        "arch": "x86_64",
        "package": "ce",
        "counts": {
            "accounts": "2-10",
            "libraries": "11-100",
            "stored_bytes": "<10 GB",
            "storage_kinds": "fs",
            "oidc": false,
            "clients_1d": { "web": "1", "computer": "2-10" },
        },
    })
}

/// Runs a statement of the test's own.
pub async fn exec(pool: &PgPool, sql: &str) {
    sqlx::query(AssertSqlSafe(sql.to_owned()))
        .execute(pool)
        .await
        .unwrap();
}

/// One number out of the database.
pub async fn scalar(pool: &PgPool, sql: &str) -> i64 {
    sqlx::query_scalar(AssertSqlSafe(sql.to_owned()))
        .fetch_one(pool)
        .await
        .unwrap()
}

/// One text out of the database.
pub async fn text(pool: &PgPool, sql: &str) -> String {
    sqlx::query_scalar(AssertSqlSafe(sql.to_owned()))
        .fetch_one(pool)
        .await
        .unwrap()
}

/// What the database holds, all of it: no refusal may leave anything behind.
pub async fn rows(pool: &PgPool) -> i64 {
    scalar(
        pool,
        "SELECT (SELECT count(*) FROM check_count) + (SELECT count(*) FROM installation)
              + (SELECT count(*) FROM report) + (SELECT count(*) FROM departure)",
    )
    .await
}
