//! `/admin`: the dashboard, behind one password. The password's argon2id hash is
//! read from a file at start; a good login opens a session, a random string kept
//! in memory (a restart forgets them all) and sent as a cookie. No form of the
//! dashboard writes anything and the cookie is `SameSite=Strict`, so there is no
//! CSRF token to forget.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use argon2::{
    Argon2,
    password_hash::{PasswordVerifier, phc::PasswordHash},
};
use axum::{
    Form, Router,
    extract::{Path, Request, State},
    http::{
        HeaderMap, HeaderValue, StatusCode,
        header::{CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, COOKIE, SET_COOKIE},
    },
    middleware::{self, Next},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use maud::{DOCTYPE, Markup, html};
use serde::Deserialize;
use thiserror::Error;
use tokio::sync::Semaphore;

use crate::{AppState, dashboard};

/// How long a session lasts.
pub const SESSION_LIFETIME: Duration = Duration::from_secs(7 * 24 * 60 * 60);

const COOKIE_NAME: &str = "session";

/// How long a login waits for its turn at argon2 before the server says it is busy.
const QUEUE_WAIT: Duration = Duration::from_secs(5);

#[derive(Debug, Error)]
pub enum AdminError {
    #[error("not a password hash: {0}")]
    NotAHash(String),
    #[error("a {0} hash: only argon2id is accepted")]
    WrongAlgorithm(String),
    #[error("a hash without a salt or a digest")]
    Incomplete,
    #[error("no random bytes to make a session from: {0}")]
    Random(getrandom::Error),
}

/// Reads a PHC string, refusing what is not a complete argon2id hash.
pub fn parse_argon2id(phc: &str) -> Result<PasswordHash, AdminError> {
    let hash =
        PasswordHash::new(phc.trim()).map_err(|error| AdminError::NotAHash(error.to_string()))?;
    if hash.algorithm.as_str() != "argon2id" {
        return Err(AdminError::WrongAlgorithm(
            hash.algorithm.as_str().to_owned(),
        ));
    }
    if hash.salt.is_none() || hash.hash.is_none() {
        return Err(AdminError::Incomplete);
    }
    Ok(hash)
}

/// The one login and its sessions.
#[derive(Clone)]
pub struct Admin {
    hash: Arc<PasswordHash>,
    sessions: Arc<Mutex<HashMap<String, Instant>>>,
    /// argon2 is slow and takes memory on purpose: one check at a time (one permit),
    /// so a flood of attempts waits in line instead of eating the server.
    one_at_a_time: Arc<Semaphore>,
    /// How long an attempt waits for its turn before it is told the server is busy.
    queue_wait: Duration,
    lifetime: Duration,
}

/// The line for a check is full: try again in a moment.
#[derive(Debug)]
struct Busy;

impl Admin {
    pub fn new(phc: &str, lifetime: Duration) -> Result<Self, AdminError> {
        Ok(Self {
            hash: Arc::new(parse_argon2id(phc)?),
            sessions: Arc::default(),
            one_at_a_time: Arc::new(Semaphore::new(1)),
            queue_wait: QUEUE_WAIT,
            lifetime,
        })
    }

    /// The same, with another wait for a turn (a test makes it short).
    pub fn with_queue_wait(mut self, queue_wait: Duration) -> Self {
        self.queue_wait = queue_wait;
        self
    }

    /// Whether `password` is the right one; `Busy` when no turn came within the wait.
    /// The permit is held by the blocking task itself: an attempt whose client went
    /// away stops waiting, but its hash goes on running, and so does its turn.
    async fn password_is_right(&self, password: String) -> Result<bool, Busy> {
        let permit =
            tokio::time::timeout(self.queue_wait, self.one_at_a_time.clone().acquire_owned())
                .await
                .map_err(|_| Busy)?
                .map_err(|_| Busy)?;
        let hash = self.hash.clone();
        Ok(tokio::task::spawn_blocking(move || {
            let _turn = permit;
            Argon2::default()
                .verify_password(password.as_bytes(), &*hash)
                .is_ok()
        })
        .await
        .unwrap_or(false))
    }

    /// A new session: 32 random bytes, in hex.
    fn open(&self) -> Result<String, AdminError> {
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes).map_err(AdminError::Random)?;
        let token: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
        let mut sessions = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        sessions.retain(|_, expires| *expires > Instant::now());
        sessions.insert(token.clone(), Instant::now() + self.lifetime);
        Ok(token)
    }

    fn is_open(&self, token: &str) -> bool {
        let mut sessions = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        match sessions.get(token) {
            Some(expires) if *expires > Instant::now() => true,
            Some(_) => {
                sessions.remove(token);
                false
            }
            None => false,
        }
    }

    fn close(&self, token: &str) {
        self.sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(token);
    }

    fn cookie(&self, token: &str) -> String {
        cookie(token, self.lifetime.as_secs())
    }
}

/// The session cookie, with its attributes: one place, so that the cookie that ends
/// a session has the same name, path and flags as the one that began it.
fn cookie(value: &str, max_age: u64) -> String {
    format!(
        "{COOKIE_NAME}={value}; HttpOnly; Secure; SameSite=Strict; Path=/admin; Max-Age={max_age}"
    )
}

/// The session cookie of a request, if it sent one.
fn session_token(headers: &HeaderMap) -> Option<String> {
    headers
        .get_all(COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(name, _)| *name == COOKIE_NAME)
        .map(|(_, token)| token.to_owned())
}

pub fn routes(state: AppState) -> Router<AppState> {
    let behind_login = Router::new()
        .route("/admin", get(dashboard::page))
        .route_layer(middleware::from_fn_with_state(state, require_session));
    Router::new()
        .route("/admin/login", get(login_page).post(login))
        .route("/admin/logout", post(logout))
        .route("/admin/assets/{name}", get(asset))
        .merge(behind_login)
        .layer(middleware::map_response(hardened))
}

/// What a page may load: its own scripts and styles, nothing from anywhere
/// else, and no inline script or style (the charts' data are JSON blocks).
const CONTENT_SECURITY_POLICY_VALUE: &str = "default-src 'none'; script-src 'self'; \
    style-src 'self'; img-src 'self' data:; base-uri 'none'; form-action 'self'; \
    frame-ancestors 'none'";

async fn hardened(mut response: Response) -> Response {
    let headers = response.headers_mut();
    headers.insert(
        CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CONTENT_SECURITY_POLICY_VALUE),
    );
    headers.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    headers.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    headers
        .entry(CACHE_CONTROL)
        .or_insert(HeaderValue::from_static("no-store"));
    response
}

async fn require_session(State(state): State<AppState>, request: Request, next: Next) -> Response {
    match session_token(request.headers()) {
        Some(token) if state.admin.is_open(&token) => next.run(request).await,
        _ => Redirect::to("/admin/login").into_response(),
    }
}

pub fn layout(title: &str, body: Markup) -> Markup {
    html! {
        (DOCTYPE)
        html lang="en" {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1";
                meta name="robots" content="noindex";
                // No icon: the browser would ask for /favicon.ico and get a 404.
                link rel="icon" href="data:,";
                title { (title) }
                link rel="stylesheet" href="/admin/assets/uPlot.min.css";
                link rel="stylesheet" href="/admin/assets/dashboard.css";
            }
            body { (body) }
        }
    }
}

fn login_form(message: Option<&str>) -> Markup {
    layout(
        "Theca stats",
        html! {
            main class="login" {
                h1 { "Theca stats" }
                @if let Some(message) = message {
                    p class="error" role="alert" { (message) }
                }
                form method="post" action="/admin/login" {
                    label { "Password"
                        input type="password" name="password" autocomplete="current-password" autofocus required;
                    }
                    button type="submit" { "Sign in" }
                }
            }
        },
    )
}

async fn login_page() -> Markup {
    login_form(None)
}

#[derive(Deserialize)]
struct LoginForm {
    #[serde(default)]
    password: String,
}

async fn login(State(state): State<AppState>, Form(form): Form<LoginForm>) -> Response {
    match state.admin.password_is_right(form.password).await {
        Ok(true) => {}
        Ok(false) => {
            return (
                StatusCode::UNAUTHORIZED,
                login_form(Some("Wrong password.")),
            )
                .into_response();
        }
        Err(Busy) => {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                login_form(Some("Too many attempts at once: try again in a moment.")),
            )
                .into_response();
        }
    }
    let token = match state.admin.open() {
        Ok(token) => token,
        Err(error) => {
            tracing::error!(%error, "could not open a session");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    // Hex and constants: always a valid header value, and still not unwrapped.
    match HeaderValue::from_str(&state.admin.cookie(&token)) {
        Ok(cookie) => ([(SET_COOKIE, cookie)], Redirect::to("/admin")).into_response(),
        Err(error) => {
            tracing::error!(%error, "the session cookie is not a header value");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

async fn logout(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Some(token) = session_token(&headers) {
        state.admin.close(&token);
    }
    ([(SET_COOKIE, cookie("", 0))], Redirect::to("/admin/login")).into_response()
}

/// The charts' library and the page's own script and styles, in the binary: the
/// dashboard loads nothing from another host. uPlot 1.6.32, MIT (assets/uPlot.LICENSE).
async fn asset(Path(name): Path<String>) -> Response {
    let (content_type, body): (&str, &'static [u8]) = match name.as_str() {
        "uPlot.iife.min.js" => (
            "text/javascript",
            include_bytes!("../assets/uPlot.iife.min.js"),
        ),
        "uPlot.min.css" => ("text/css", include_bytes!("../assets/uPlot.min.css")),
        "dashboard.js" => ("text/javascript", include_bytes!("../assets/dashboard.js")),
        "dashboard.css" => ("text/css", include_bytes!("../assets/dashboard.css")),
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    (
        [
            (CONTENT_TYPE, content_type),
            (CACHE_CONTROL, "public, max-age=3600"),
        ],
        body,
    )
        .into_response()
}
