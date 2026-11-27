mod common;

use axum::http::StatusCode;
use common::{MANIFEST, Source, get_from, nothing_listens, scalar, state};
use serde_json::json;
use sqlx::PgPool;
use theca_stats::sources::{CE_PAGE, client, refresh};

const INSTANCE: &str = "/v1/check/instance?version=1.4.0&os=linux&arch=x86_64&package=ce";

#[sqlx::test]
async fn latest_is_the_highest_release_tag_whatever_the_order_of_the_list(pool: PgPool) {
    let source = Source::start(
        r#"[{"name":"v0.2.0"},{"name":"1.5.0"},{"name":"1.4.9"},{"name":"1.6.0-rc.1"},{"name":"garbage"}]"#,
    )
    .await;
    let state = state(&pool);
    assert_eq!(state.latest_ce.get(), None);

    refresh(&client().unwrap(), &source.url, &state.latest_ce)
        .await
        .unwrap();

    // Not the first of the list (v0.2.0), not the pre-release, not the garbage.
    assert_eq!(state.latest_ce.get().as_deref(), Some("1.5.0"));
    let answer = get_from(&state, INSTANCE).await;
    assert_eq!(answer.status, StatusCode::OK);
    assert_eq!(answer.json(), json!({ "latest": "1.5.0", "url": CE_PAGE }));
}

#[sqlx::test]
async fn versions_are_compared_as_numbers_not_as_text(pool: PgPool) {
    let source = Source::start(r#"[{"name":"1.9.0"},{"name":"1.10.0"},{"name":"1.2.30"}]"#).await;
    let state = state(&pool);
    refresh(&client().unwrap(), &source.url, &state.latest_ce)
        .await
        .unwrap();
    assert_eq!(state.latest_ce.get().as_deref(), Some("1.10.0"));
}

#[sqlx::test]
async fn the_v_of_the_zero_point_tags_is_dropped(pool: PgPool) {
    let source = Source::start(r#"[{"name":"v0.1.0"},{"name":"v0.2.0"}]"#).await;
    let state = state(&pool);
    refresh(&client().unwrap(), &source.url, &state.latest_ce)
        .await
        .unwrap();
    assert_eq!(state.latest_ce.get().as_deref(), Some("0.2.0"));
}

#[sqlx::test]
async fn before_any_read_latest_is_null_and_the_check_is_counted_all_the_same(pool: PgPool) {
    assert_eq!(scalar(&pool, "SELECT count(*) FROM check_count").await, 0);
    let answer = get_from(&state(&pool), INSTANCE).await;
    assert_eq!(answer.status, StatusCode::OK);
    assert_eq!(answer.json(), json!({ "latest": null, "url": CE_PAGE }));
    assert_eq!(scalar(&pool, "SELECT count(*) FROM check_count").await, 1);
}

#[sqlx::test]
async fn a_source_that_fails_or_answers_nonsense_leaves_the_last_value(pool: PgPool) {
    let source = Source::start(r#"[{"name":"1.5.0"}]"#).await;
    let state = state(&pool);
    let client = client().unwrap();
    refresh(&client, &source.url, &state.latest_ce)
        .await
        .unwrap();
    assert_eq!(state.latest_ce.get().as_deref(), Some("1.5.0"));

    // Down (a 500, even with a newer release in its body), then not a list, then
    // a list with no release in it.
    source.fail_with(r#"[{"name":"9.9.9"}]"#);
    assert!(
        refresh(&client, &source.url, &state.latest_ce)
            .await
            .is_err()
    );
    source.serve("not json at all");
    assert!(
        refresh(&client, &source.url, &state.latest_ce)
            .await
            .is_err()
    );
    source.serve(r#"{"message":"API rate limit exceeded"}"#);
    assert!(
        refresh(&client, &source.url, &state.latest_ce)
            .await
            .is_err()
    );
    source.serve(r#"[{"name":"garbage"},{"name":"1.6.0-rc.1"}]"#);
    assert!(
        refresh(&client, &source.url, &state.latest_ce)
            .await
            .is_err()
    );
    // Nothing listening at all.
    assert!(
        refresh(&client, &nothing_listens().await, &state.latest_ce)
            .await
            .is_err()
    );
    assert_eq!(state.latest_ce.get().as_deref(), Some("1.5.0"));
    // The check answers with what it knew, and counts.
    assert_eq!(
        get_from(&state, INSTANCE).await.json()["latest"],
        json!("1.5.0")
    );

    // Back up with a new release: the next read takes it.
    source.serve(r#"[{"name":"1.6.0"},{"name":"1.5.0"}]"#);
    refresh(&client, &source.url, &state.latest_ce)
        .await
        .unwrap();
    assert_eq!(state.latest_ce.get().as_deref(), Some("1.6.0"));
}

#[sqlx::test]
async fn a_source_that_is_down_from_the_start_leaves_latest_null(pool: PgPool) {
    let state = state(&pool);
    let result = refresh(
        &client().unwrap(),
        &nothing_listens().await,
        &state.latest_ce,
    )
    .await;
    assert!(result.is_err());
    assert_eq!(state.latest_ce.get(), None);
}

#[sqlx::test]
async fn the_computer_check_is_sent_on_to_the_manifest_and_counted(pool: PgPool) {
    let answer = get_from(
        &state(&pool),
        "/v1/check/computer?version=1.3.0&os=macos&arch=aarch64&package=dmg&new=d",
    )
    .await;
    assert_eq!(answer.status, StatusCode::FOUND);
    assert_eq!(answer.location.as_deref(), Some(MANIFEST));
    assert_eq!(scalar(&pool, "SELECT count(*) FROM check_count").await, 1);
    assert_eq!(
        scalar(
            &pool,
            "SELECT count(*) FROM check_count WHERE component = 'computer' AND new_day"
        )
        .await,
        1
    );
}

#[sqlx::test]
async fn a_refused_check_is_neither_answered_nor_counted(pool: PgPool) {
    let answer = get_from(&state(&pool), "/v1/check/instance?version=banana").await;
    assert_eq!(answer.status, StatusCode::BAD_REQUEST);
    assert_eq!(answer.code(), "invalid_version");
    let answer = get_from(&state(&pool), "/v1/check/computer?version=banana").await;
    assert_eq!(answer.status, StatusCode::BAD_REQUEST);
    assert_eq!(answer.location, None);
    assert_eq!(scalar(&pool, "SELECT count(*) FROM check_count").await, 0);
}
