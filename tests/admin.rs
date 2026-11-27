mod common;

use std::time::Duration;

use axum::{
    body::Body,
    http::{Method, Request, StatusCode, header::COOKIE},
};
use common::{
    PASSWORD, admin, body_of, call, get_as, get_from, log_in, password_hash, raw_get, session,
    slow_admin, state, state_with,
};
use sqlx::PgPool;
use theca_stats::admin::{Admin, SESSION_LIFETIME, parse_argon2id};

#[sqlx::test]
async fn the_right_password_sets_the_cookie_and_opens_the_dashboard(pool: PgPool) {
    let state = state(&pool);
    // Without it, the dashboard is not there.
    assert_eq!(
        get_as(&state, "/admin", None).await.status,
        StatusCode::SEE_OTHER
    );

    let answer = log_in(&state, PASSWORD).await;
    assert_eq!(answer.status, StatusCode::SEE_OTHER);
    assert_eq!(answer.location.as_deref(), Some("/admin"));
    let cookie = answer.set_cookie.expect("a cookie");
    let (pair, attributes) = cookie.split_once("; ").unwrap();
    let token = pair.strip_prefix("session=").expect("named session");
    // 32 random bytes in hex.
    assert_eq!(token.len(), 64);
    assert!(token.chars().all(|c| c.is_ascii_hexdigit()));
    assert_eq!(
        attributes,
        "HttpOnly; Secure; SameSite=Strict; Path=/admin; Max-Age=604800"
    );

    let page = get_as(&state, "/admin", Some(pair)).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains("<h1>Theca stats</h1>"));
}

#[sqlx::test]
async fn a_wrong_password_or_none_answers_the_form_again_with_no_cookie(pool: PgPool) {
    let state = state(&pool);
    for password in [
        "",
        "wrong",
        "correct horse battery stapl",
        "CORRECT HORSE BATTERY STAPLE",
    ] {
        let answer = log_in(&state, password).await;
        assert_eq!(answer.status, StatusCode::UNAUTHORIZED, "{password:?}");
        assert_eq!(answer.set_cookie, None, "{password:?}");
        assert!(
            answer
                .body
                .contains(r#"<form method="post" action="/admin/login">"#)
        );
        assert!(answer.body.contains("Wrong password."));
    }
    // Not even a form: the field is missing.
    let answer = call(
        &state,
        Request::builder()
            .method(Method::POST)
            .uri("/admin/login")
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from("other=1"))
            .unwrap(),
    )
    .await;
    assert_eq!(answer.status, StatusCode::UNAUTHORIZED);
    assert_eq!(answer.set_cookie, None);
}

#[sqlx::test]
async fn a_forged_or_missing_cookie_is_sent_to_the_login(pool: PgPool) {
    let state = state(&pool);
    let real = session(&state).await;
    assert_eq!(
        get_as(&state, "/admin", Some(&real)).await.status,
        StatusCode::OK
    );

    for cookie in [
        None,
        Some("session=".to_owned()),
        Some(format!("session={}", "0".repeat(64))),
        Some("session=forged".to_owned()),
        // The right token under another name, or its name with another token.
        Some(real.replace("session=", "other=")),
    ] {
        let answer = get_as(&state, "/admin", cookie.as_deref()).await;
        assert_eq!(answer.status, StatusCode::SEE_OTHER, "{cookie:?}");
        assert_eq!(
            answer.location.as_deref(),
            Some("/admin/login"),
            "{cookie:?}"
        );
    }
}

#[sqlx::test]
async fn the_session_cookie_is_found_among_other_cookies(pool: PgPool) {
    let state = state(&pool);
    let real = session(&state).await;
    let request = Request::builder()
        .uri("/admin")
        .header(COOKIE, format!("theme=dark; {real}; lang=fr"))
        .body(Body::empty())
        .unwrap();
    assert_eq!(call(&state, request).await.status, StatusCode::OK);
}

#[sqlx::test]
async fn a_session_that_has_expired_no_longer_opens_the_dashboard(pool: PgPool) {
    // Sessions that last no time at all: the server, not the cookie, forgets them.
    let state = state_with(&pool, admin(Duration::ZERO));
    let cookie = session(&state).await;
    let answer = get_as(&state, "/admin", Some(&cookie)).await;
    assert_eq!(answer.status, StatusCode::SEE_OTHER);
    assert_eq!(answer.location.as_deref(), Some("/admin/login"));
}

#[sqlx::test]
async fn logging_out_forgets_the_session_and_clears_the_cookie(pool: PgPool) {
    let state = state(&pool);
    let cookie = session(&state).await;
    assert_eq!(
        get_as(&state, "/admin", Some(&cookie)).await.status,
        StatusCode::OK
    );

    let answer = call(
        &state,
        Request::builder()
            .method(Method::POST)
            .uri("/admin/logout")
            .header(COOKIE, &cookie)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(answer.status, StatusCode::SEE_OTHER);
    assert_eq!(answer.location.as_deref(), Some("/admin/login"));
    // The cookie that ends the session is the one that began it, emptied: same name,
    // path and flags, or a browser would keep the old one.
    assert_eq!(
        answer.set_cookie.unwrap(),
        "session=; HttpOnly; Secure; SameSite=Strict; Path=/admin; Max-Age=0"
    );
    // The cookie that was valid a moment ago is not any more.
    assert_eq!(
        get_as(&state, "/admin", Some(&cookie)).await.status,
        StatusCode::SEE_OTHER
    );

    // A GET is not a logout.
    let other = session(&state).await;
    let answer = get_as(&state, "/admin/logout", Some(&other)).await;
    assert_eq!(answer.status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(
        get_as(&state, "/admin", Some(&other)).await.status,
        StatusCode::OK
    );
}

#[sqlx::test]
async fn a_restart_forgets_every_session(pool: PgPool) {
    let hash = password_hash(PASSWORD);
    let before = state_with(&pool, Admin::new(&hash, SESSION_LIFETIME).unwrap());
    let cookie = session(&before).await;
    assert_eq!(
        get_as(&before, "/admin", Some(&cookie)).await.status,
        StatusCode::OK
    );

    // The same password, a new process: its sessions start empty.
    let after = state_with(&pool, Admin::new(&hash, SESSION_LIFETIME).unwrap());
    let answer = get_as(&after, "/admin", Some(&cookie)).await;
    assert_eq!(answer.status, StatusCode::SEE_OTHER);
    assert_eq!(answer.location.as_deref(), Some("/admin/login"));
}

#[sqlx::test]
async fn two_logins_are_two_sessions_and_closing_one_leaves_the_other(pool: PgPool) {
    let state = state(&pool);
    let (first, second) = (session(&state).await, session(&state).await);
    assert_ne!(first, second);
    call(
        &state,
        Request::builder()
            .method(Method::POST)
            .uri("/admin/logout")
            .header(COOKIE, &first)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(
        get_as(&state, "/admin", Some(&first)).await.status,
        StatusCode::SEE_OTHER
    );
    assert_eq!(
        get_as(&state, "/admin", Some(&second)).await.status,
        StatusCode::OK
    );
}

#[sqlx::test]
async fn every_admin_answer_carries_the_hardening_headers(pool: PgPool) {
    let state = state(&pool);
    let cookie = session(&state).await;
    for (uri, cookie) in [
        ("/admin/login", None),
        ("/admin", Some(cookie.as_str())),
        ("/admin", None),
        ("/admin/assets/dashboard.js", None),
        ("/admin/assets/nothing.js", None),
    ] {
        let response = raw_get(&state, uri, cookie).await;
        let headers = response.headers();
        let policy = headers["content-security-policy"].to_str().unwrap();
        assert!(policy.contains("default-src 'none'"), "{uri}: {policy}");
        assert!(policy.contains("script-src 'self'"), "{uri}: {policy}");
        // No inline script or style, and nothing from another host.
        assert!(!policy.contains("unsafe-inline"), "{uri}: {policy}");
        assert!(!policy.contains("http"), "{uri}: {policy}");
        assert_eq!(headers["x-content-type-options"], "nosniff", "{uri}");
        assert_eq!(headers["referrer-policy"], "no-referrer", "{uri}");
    }
}

#[sqlx::test]
async fn the_dashboard_and_the_login_are_never_cached_but_the_assets_may_be(pool: PgPool) {
    let state = state(&pool);
    let cookie = session(&state).await;
    for (uri, cookie, expected) in [
        ("/admin", Some(cookie.as_str()), "no-store"),
        ("/admin/login", None, "no-store"),
        ("/admin/assets/dashboard.css", None, "public, max-age=3600"),
    ] {
        let response = raw_get(&state, uri, cookie).await;
        assert_eq!(response.headers()["cache-control"], expected, "{uri}");
    }
}

#[sqlx::test]
async fn the_assets_are_served_without_a_session_and_an_unknown_one_is_not_found(pool: PgPool) {
    let state = state(&pool);
    for (name, content_type, start) in [
        (
            "uPlot.iife.min.js",
            "text/javascript",
            "/*! https://github.com/leeoniya/uPlot (v1.6.32)",
        ),
        ("uPlot.min.css", "text/css", ".uplot"),
        (
            "dashboard.js",
            "text/javascript",
            "// Draws the dashboard's charts",
        ),
        ("dashboard.css", "text/css", ":root"),
    ] {
        let response = raw_get(&state, &format!("/admin/assets/{name}"), None).await;
        assert_eq!(response.status(), StatusCode::OK, "{name}");
        assert_eq!(response.headers()["content-type"], content_type, "{name}");
        let body = common::body_of(response).await;
        assert!(
            body.starts_with(start),
            "{name}: {}",
            &body[..40.min(body.len())]
        );
    }
    for name in ["nothing.js", "..%2Fdashboard.js", "uPlot.LICENSE"] {
        let answer = get_from(&state, &format!("/admin/assets/{name}")).await;
        assert_eq!(answer.status, StatusCode::NOT_FOUND, "{name}");
    }
}

#[sqlx::test]
async fn a_login_that_gets_no_turn_in_time_is_told_the_server_is_busy(pool: PgPool) {
    // Checks that take a few hundred milliseconds, and a line that waits 50: of three
    // logins at once with the right password, one gets its turn and the others are told
    // to come back, with no cookie.
    let state = state_with(&pool, slow_admin(Duration::from_millis(50)));
    let (a, b, c) = tokio::join!(
        log_in(&state, PASSWORD),
        log_in(&state, PASSWORD),
        log_in(&state, PASSWORD)
    );
    let answers = [a, b, c];
    let signed_in = answers
        .iter()
        .filter(|answer| answer.status == StatusCode::SEE_OTHER)
        .count();
    let busy: Vec<_> = answers
        .iter()
        .filter(|answer| answer.status == StatusCode::SERVICE_UNAVAILABLE)
        .collect();
    assert_eq!((signed_in, busy.len()), (1, 2));
    for answer in busy {
        assert_eq!(answer.set_cookie, None);
        assert!(answer.body.contains("try again in a moment"));
    }
}

#[sqlx::test]
async fn a_login_whose_client_went_away_keeps_its_turn_until_its_check_ends(pool: PgPool) {
    // No wait at all: whoever finds the turn taken is told busy at once.
    let state = state_with(&pool, slow_admin(Duration::ZERO));
    // The first login's client gives up after 60 ms; its hash is still being computed.
    let gone = tokio::time::timeout(Duration::from_millis(60), log_in(&state, PASSWORD)).await;
    assert!(
        gone.is_err(),
        "the check ended within 60 ms: make the test's hash dearer"
    );
    // The turn is still taken: a check that went on in the background is still a check.
    let answer = log_in(&state, PASSWORD).await;
    assert_eq!(answer.status, StatusCode::SERVICE_UNAVAILABLE);
    // When it has ended, the turn is free again (how long that takes depends on the
    // machine: asked every quarter second, up to 20 s).
    let mut status = StatusCode::SERVICE_UNAVAILABLE;
    for _ in 0..80 {
        tokio::time::sleep(Duration::from_millis(250)).await;
        status = log_in(&state, PASSWORD).await.status;
        if status != StatusCode::SERVICE_UNAVAILABLE {
            break;
        }
    }
    assert_eq!(status, StatusCode::SEE_OTHER);
}

#[sqlx::test]
async fn the_login_page_and_the_assets_name_no_other_host(pool: PgPool) {
    let state = state(&pool);
    let page = get_from(&state, "/admin/login").await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(
        !page.body.contains("://"),
        "the login page has an absolute URL"
    );
    for name in ["dashboard.js", "dashboard.css", "uPlot.min.css"] {
        let body = body_of(raw_get(&state, &format!("/admin/assets/{name}"), None).await).await;
        assert!(!body.contains("://"), "{name} has an absolute URL");
    }
    // uPlot names its own home once, in the banner comment on its first line.
    let body = body_of(raw_get(&state, "/admin/assets/uPlot.iife.min.js", None).await).await;
    let (banner, code) = body.split_once('\n').unwrap();
    assert!(banner.starts_with("/*! https://github.com/leeoniya/uPlot"));
    assert!(!code.contains("://"), "uPlot's code has an absolute URL");
}

#[test]
fn only_a_complete_argon2id_hash_is_accepted() {
    let good = password_hash("x");
    assert!(parse_argon2id(&good).is_ok());
    // A trailing newline, as a file written with echo has.
    assert!(parse_argon2id(&format!("{good}\n")).is_ok());

    let bcrypt = "$2b$12$abcdefghijklmnopqrstuuK6UUNHn8XpNPeN4rDq0S2I8JBFTHXe2";
    for bad in [
        "",
        "hunter2",
        bcrypt,
        // argon2, but not the id variant.
        "$argon2i$v=19$m=19456,t=2,p=1$c29tZXNhbHRzb21lc2FsdA$Xk0vJ3b3WmQ6x4y0y0y0y0y0y0y0y0y0y0y0y0y0y0w",
        // no salt, no digest.
        "$argon2id$v=19$m=19456,t=2,p=1",
    ] {
        assert!(parse_argon2id(bad).is_err(), "{bad:?}");
    }
}
