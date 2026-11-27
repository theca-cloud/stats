mod common;

use axum::http::StatusCode;
use common::{get, rows, scalar, text};
use sqlx::PgPool;

const IDENTICAL: &str = "/v1/check/instance?version=1.5.0&os=linux&arch=x86_64&package=ce";

#[sqlx::test]
async fn an_identical_check_the_same_day_adds_one_to_its_row(pool: PgPool) {
    assert_eq!(rows(&pool).await, 0);
    for _ in 0..2 {
        assert_eq!(get(&pool, IDENTICAL).await.status, StatusCode::OK);
    }
    assert_eq!(scalar(&pool, "SELECT count(*) FROM check_count").await, 1);
    assert_eq!(scalar(&pool, "SELECT count FROM check_count").await, 2);
    assert_eq!(
        text(
            &pool,
            "SELECT (day = (now() AT TIME ZONE 'UTC')::date)::text FROM check_count"
        )
        .await,
        "true"
    );
}

#[sqlx::test]
async fn another_version_or_component_is_a_row_of_its_own(pool: PgPool) {
    get(&pool, IDENTICAL).await;
    get(
        &pool,
        "/v1/check/instance?version=1.4.0&os=linux&arch=x86_64&package=ce",
    )
    .await;
    get(
        &pool,
        "/v1/check/computer?version=1.5.0&os=linux&arch=x86_64&package=ce",
    )
    .await;
    assert_eq!(scalar(&pool, "SELECT count(*) FROM check_count").await, 3);
    assert_eq!(
        scalar(&pool, "SELECT sum(count)::bigint FROM check_count").await,
        3
    );
}

#[sqlx::test]
async fn the_first_check_flags_land_in_rows_apart_from_a_plain_check(pool: PgPool) {
    let uri = |new: &str| format!("/v1/check/computer?version=1.3.0&new={new}");
    for new in ["dwm", "", "wd", "dwm"] {
        assert_eq!(get(&pool, &uri(new)).await.status, StatusCode::FOUND);
    }
    let rows: Vec<(bool, bool, bool, i64)> = sqlx::query_as(
        "SELECT new_day, new_week, new_month, count FROM check_count
         ORDER BY new_day, new_week, new_month",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        rows,
        vec![
            (false, false, false, 1), // `new=` : no flag
            (true, true, false, 1),   // `new=wd`: day and week, in any order
            (true, true, true, 2),    // `new=dwm`, twice
        ]
    );
}

#[sqlx::test]
async fn a_platform_we_do_not_know_is_stored_as_other_and_its_case_is_ignored(pool: PgPool) {
    get(
        &pool,
        "/v1/check/computer?version=1.3.0&os=Plan9&arch=mips&package=snap",
    )
    .await;
    get(
        &pool,
        "/v1/check/computer?version=1.3.0&os=LINUX&arch=Aarch64&package=DEB",
    )
    .await;
    get(&pool, "/v1/check/computer?version=1.3.0").await;
    let found: Vec<(String, String, String, i64)> =
        sqlx::query_as("SELECT os, arch, package, count FROM check_count ORDER BY os")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(
        found,
        vec![
            (
                "linux".to_owned(),
                "aarch64".to_owned(),
                "deb".to_owned(),
                1
            ),
            (
                "other".to_owned(),
                "other".to_owned(),
                "other".to_owned(),
                2
            ),
        ]
    );
}

#[sqlx::test]
async fn a_check_that_is_refused_counts_nothing(pool: PgPool) {
    let cases = [
        ("/v1/check/phone?version=1.5.0", "unknown_component"),
        ("/v1/check/instance?version=banana", "invalid_version"),
        ("/v1/check/instance?version=v1.5.0", "invalid_version"),
        ("/v1/check/instance?version=1.5", "invalid_version"),
        // A pre-release or a build part is free text: a stranger's way to mint a row
        // per request. Only MAJOR.MINOR.PATCH is a version.
        ("/v1/check/instance?version=1.5.0-rc.1", "invalid_version"),
        (
            "/v1/check/instance?version=1.5.0-aaaaaaaaaaaaaaaa",
            "invalid_version",
        ),
        (
            "/v1/check/computer?version=1.5.0%2Bbuild7",
            "invalid_version",
        ),
        // A valid version, but long: refused by its length (u64 numbers, 62 characters).
        (
            "/v1/check/instance?version=18446744073709551615.18446744073709551615.18446744073709551615",
            "invalid_version",
        ),
        ("/v1/check/instance?version=1.5.0&new=x", "invalid_new"),
        ("/v1/check/instance?version=1.5.0&new=dd%20", "invalid_new"),
    ];
    for (uri, code) in cases {
        let answer = get(&pool, uri).await;
        assert_eq!(answer.status, StatusCode::BAD_REQUEST, "{uri}");
        assert_eq!(answer.code(), code, "{uri}");
    }
    // No version at all: refused by the query's own parsing.
    assert_eq!(
        get(&pool, "/v1/check/instance").await.status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(rows(&pool).await, 0);
}
