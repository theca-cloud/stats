mod common;

use axum::{body::Body, http::Method, http::StatusCode};
use common::{erase, instance_report, report, rows, scalar, send, text};
use serde_json::{Value, json};
use sqlx::{AssertSqlSafe, PgPool};
use uuid::Uuid;

const TODAY: &str = "(now() AT TIME ZONE 'UTC')::date";

#[sqlx::test]
async fn a_report_creates_its_installation_and_is_stored_as_sent(pool: PgPool) {
    assert_eq!(rows(&pool).await, 0);
    let uuid = Uuid::new_v4();
    assert_eq!(
        report(&pool, &instance_report(uuid)).await.status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        text(&pool, "SELECT uuid::text FROM installation").await,
        uuid.to_string()
    );
    assert_eq!(
        text(
            &pool,
            &format!(
                "SELECT (first_seen = {TODAY} AND last_seen = {TODAY})::text FROM installation"
            )
        )
        .await,
        "true"
    );
    let (version, os, arch, package, counts): (String, String, String, String, Value) =
        sqlx::query_as("SELECT version, os, arch, package, counts FROM report")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        (
            version.as_str(),
            os.as_str(),
            arch.as_str(),
            package.as_str()
        ),
        ("1.5.0", "linux", "x86_64", "ce")
    );
    assert_eq!(counts, instance_report(uuid)["counts"]);
}

#[sqlx::test]
async fn a_second_report_the_same_day_replaces_the_first(pool: PgPool) {
    let uuid = Uuid::new_v4();
    report(&pool, &instance_report(uuid)).await;
    let mut again = instance_report(uuid);
    again["version"] = json!("1.5.1");
    again["counts"]["accounts"] = json!("11-100");
    assert_eq!(report(&pool, &again).await.status, StatusCode::NO_CONTENT);
    assert_eq!(scalar(&pool, "SELECT count(*) FROM installation").await, 1);
    assert_eq!(scalar(&pool, "SELECT count(*) FROM report").await, 1);
    assert_eq!(text(&pool, "SELECT version FROM report").await, "1.5.1");
    assert_eq!(
        text(&pool, "SELECT counts->>'accounts' FROM report").await,
        "11-100"
    );
}

#[sqlx::test]
async fn the_next_day_adds_a_report_and_moves_last_seen(pool: PgPool) {
    let uuid = Uuid::new_v4();
    report(&pool, &instance_report(uuid)).await;
    // The first report was made two days ago.
    sqlx::query("UPDATE report SET day = day - 2")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE installation SET first_seen = first_seen - 2, last_seen = last_seen - 2")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        report(&pool, &instance_report(uuid)).await.status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(scalar(&pool, "SELECT count(*) FROM report").await, 2);
    assert_eq!(scalar(&pool, "SELECT count(*) FROM installation").await, 1);
    assert_eq!(
        text(
            &pool,
            &format!(
                "SELECT (last_seen = {TODAY} AND first_seen = {TODAY} - 2)::text FROM installation"
            )
        )
        .await,
        "true"
    );
}

#[sqlx::test]
async fn a_computer_report_is_checked_against_the_computer_counts(pool: PgPool) {
    let uuid = Uuid::new_v4();
    let body = json!({
        "uuid": uuid, "component": "computer", "version": "1.3.0",
        "os": "macos", "arch": "aarch64", "package": "dmg",
        "counts": { "os_version": "14.5", "gui": true, "accounts": "1",
                    "sync_pairs": "2-10", "drives": "0", "service": false },
    });
    assert_eq!(report(&pool, &body).await.status, StatusCode::NO_CONTENT);
    let counts: Value = sqlx::query_scalar("SELECT counts FROM report")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(counts, body["counts"]);
}

#[sqlx::test]
async fn a_key_this_collector_does_not_know_is_dropped_and_the_report_kept(pool: PgPool) {
    let mut body = instance_report(Uuid::new_v4());
    body["counts"]["favourite_colour"] = json!("blue");
    body["counts"]["sync_pairs"] = json!("2-10"); // a computer's key, not an instance's
    body["counts"]["clients_1d"]["tablet"] = json!("1");
    body["mood"] = json!("fine"); // beside `counts`: ignored too
    assert_eq!(report(&pool, &body).await.status, StatusCode::NO_CONTENT);
    let counts: Value = sqlx::query_scalar("SELECT counts FROM report")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(counts, instance_report(Uuid::new_v4())["counts"]);
}

#[sqlx::test]
async fn a_client_older_than_the_collector_sends_fewer_keys(pool: PgPool) {
    let body = json!({
        "uuid": Uuid::new_v4(), "component": "instance", "version": "1.5.0",
        "counts": { "accounts": "1" },
    });
    assert_eq!(report(&pool, &body).await.status, StatusCode::NO_CONTENT);
    assert_eq!(
        text(&pool, "SELECT counts::text FROM report").await,
        r#"{"accounts": "1"}"#
    );
    // No platform either: stored as `other`.
    assert_eq!(
        text(&pool, "SELECT os || arch || package FROM report").await,
        "otherotherother"
    );
}

#[sqlx::test]
async fn a_report_that_is_refused_leaves_nothing_behind(pool: PgPool) {
    let uuid = Uuid::new_v4();
    let with = |key: &str, value: Value| {
        let mut body = instance_report(uuid);
        match key.split_once('.') {
            Some((outer, inner)) => body[outer][inner] = value,
            None => body[key] = value,
        }
        body
    };
    let cases = [
        (with("component", json!("phone")), "unknown_component"),
        (with("version", json!("banana")), "invalid_version"),
        (with("version", json!("1.5.0-rc.1")), "invalid_version"),
        (with("version", json!("1.5.0+build7")), "invalid_version"),
        (with("uuid", json!("not-a-uuid")), "invalid_report"),
        (with("counts", json!("many")), "invalid_report"),
        (with("counts.accounts", json!("5")), "invalid_counts"),
        (with("counts.accounts", json!(5)), "invalid_counts"),
        (
            with("counts.stored_bytes", json!("<2 GB")),
            "invalid_counts",
        ),
        (
            with("counts.storage_kinds", json!("tape")),
            "invalid_counts",
        ),
        (with("counts.oidc", json!("yes")), "invalid_counts"),
        (with("counts.clients_1d", json!("1")), "invalid_counts"),
        (
            with("counts.clients_1d", json!({ "web": "many" })),
            "invalid_counts",
        ),
    ];
    for (body, code) in cases {
        let answer = report(&pool, &body).await;
        assert_eq!(answer.status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(answer.code(), code, "{body}");
    }
    let computer = json!({
        "uuid": uuid, "component": "computer", "version": "1.3.0",
        "counts": { "os_version": "x".repeat(41) },
    });
    assert_eq!(report(&pool, &computer).await.code(), "invalid_counts");
    let computer = json!({
        "uuid": uuid, "component": "computer", "version": "1.3.0",
        "counts": { "os_version": "<script>" },
    });
    assert_eq!(report(&pool, &computer).await.code(), "invalid_counts");
    // A report with no counts at all is not a report.
    let mut no_counts = instance_report(uuid);
    no_counts.as_object_mut().unwrap().remove("counts");
    let answer = report(&pool, &no_counts).await;
    assert_eq!(answer.status, StatusCode::BAD_REQUEST);
    assert_eq!(answer.code(), "invalid_report");
    // Not even JSON, or nothing.
    for body in ["", "{", "[]", "null"] {
        let answer = send(&pool, Method::POST, "/v1/report", body.to_owned()).await;
        assert_eq!(answer.status, StatusCode::BAD_REQUEST, "{body:?}");
    }
    assert_eq!(rows(&pool).await, 0);
}

#[sqlx::test]
async fn a_report_over_16_kb_is_refused_before_it_is_read(pool: PgPool) {
    let mut body = instance_report(Uuid::new_v4());
    body["padding"] = json!("a".repeat(16 * 1024));
    let answer = report(&pool, &body).await;
    assert_eq!(answer.status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(rows(&pool).await, 0);
    // The same report without the padding is accepted: it was the size.
    body.as_object_mut().unwrap().remove("padding");
    assert_eq!(report(&pool, &body).await.status, StatusCode::NO_CONTENT);
}

#[sqlx::test]
async fn a_report_of_exactly_16_kb_is_accepted_and_one_byte_more_is_not(pool: PgPool) {
    let mut body = instance_report(Uuid::new_v4());
    body["padding"] = json!("");
    let base = body.to_string().len();
    body["padding"] = json!("a".repeat(16 * 1024 - base));
    assert_eq!(body.to_string().len(), 16 * 1024);
    assert_eq!(report(&pool, &body).await.status, StatusCode::NO_CONTENT);
    assert_eq!(scalar(&pool, "SELECT count(*) FROM report").await, 1);

    body["padding"] = json!("a".repeat(16 * 1024 - base + 1));
    assert_eq!(body.to_string().len(), 16 * 1024 + 1);
    assert_eq!(
        report(&pool, &body).await.status,
        StatusCode::PAYLOAD_TOO_LARGE
    );
}

#[sqlx::test]
async fn an_id_that_reports_as_another_component_is_refused_and_changes_nothing(pool: PgPool) {
    let uuid = Uuid::new_v4();
    report(&pool, &instance_report(uuid)).await;
    sqlx::query("UPDATE installation SET last_seen = last_seen - 5")
        .execute(&pool)
        .await
        .unwrap();
    let as_computer = json!({
        "uuid": uuid, "component": "computer", "version": "1.3.0", "counts": {},
    });
    let answer = report(&pool, &as_computer).await;
    assert_eq!(answer.status, StatusCode::BAD_REQUEST);
    assert_eq!(answer.code(), "component_mismatch");
    // The refusal undid even the day it saw the id again.
    assert_eq!(
        text(
            &pool,
            &format!("SELECT (last_seen = {TODAY} - 5)::text FROM installation")
        )
        .await,
        "true"
    );
    assert_eq!(
        text(&pool, "SELECT component FROM installation").await,
        "instance"
    );
    assert_eq!(scalar(&pool, "SELECT count(*) FROM report").await, 1);
}

#[sqlx::test]
async fn an_erasure_removes_the_installation_and_its_reports_and_counts_a_departure(pool: PgPool) {
    let uuid = Uuid::new_v4();
    // It reported yesterday with 1.4.0, then today with 1.5.0: the departure
    // names the last version.
    let mut old = instance_report(uuid);
    old["version"] = json!("1.4.0");
    report(&pool, &old).await;
    sqlx::query("UPDATE report SET day = day - 1")
        .execute(&pool)
        .await
        .unwrap();
    report(&pool, &instance_report(uuid)).await;
    assert_eq!(scalar(&pool, "SELECT count(*) FROM report").await, 2);
    assert_eq!(scalar(&pool, "SELECT count(*) FROM installation").await, 1);

    assert_eq!(erase(&pool, uuid).await.status, StatusCode::NO_CONTENT);

    assert_eq!(scalar(&pool, "SELECT count(*) FROM report").await, 0);
    assert_eq!(scalar(&pool, "SELECT count(*) FROM installation").await, 0);
    let departures: Vec<(String, String, String, i64)> =
        sqlx::query_as("SELECT component, version, reported_days, count FROM departure")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(
        departures,
        vec![(
            "instance".to_owned(),
            "1.5.0".to_owned(),
            "<7".to_owned(),
            1
        )]
    );
    // Nothing of the departure leads back to it: no uuid, no installation key.
    assert_eq!(
        scalar(
            &pool,
            "SELECT count(*) FROM information_schema.columns
             WHERE table_name = 'departure' AND column_name IN ('uuid', 'installation')"
        )
        .await,
        0
    );
}

#[sqlx::test]
async fn a_departure_counts_from_the_first_report_to_the_last_not_to_the_erasure(pool: PgPool) {
    // It reported for 5 days, then was silent for 40, then was erased: it had reported
    // for 5 days (`<7`), not for the 45 since its first (`<90`).
    let uuid = Uuid::new_v4();
    report(&pool, &instance_report(uuid)).await;
    sqlx::query("UPDATE installation SET first_seen = first_seen - 45, last_seen = last_seen - 40")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(erase(&pool, uuid).await.status, StatusCode::NO_CONTENT);
    assert_eq!(
        text(&pool, "SELECT reported_days FROM departure").await,
        "<7"
    );
}

#[sqlx::test]
async fn a_departure_says_how_long_the_installation_had_reported_in_buckets(pool: PgPool) {
    // (days between first and last report, the bucket it falls in)
    let spans = [
        (0, "<7"),
        (6, "<7"),
        (7, "<30"),
        (29, "<30"),
        (30, "<90"),
        (89, "<90"),
        (90, "<365"),
        (364, "<365"),
        (365, "more"),
        (2000, "more"),
    ];
    for (days, bucket) in spans {
        let uuid = Uuid::new_v4();
        report(&pool, &instance_report(uuid)).await;
        sqlx::query(AssertSqlSafe(format!(
            "UPDATE installation SET first_seen = first_seen - {days}"
        )))
        .execute(&pool)
        .await
        .unwrap();
        erase(&pool, uuid).await;
        assert_eq!(
            text(&pool, "SELECT reported_days FROM departure").await,
            bucket,
            "{days} days"
        );
        sqlx::query("DELETE FROM departure")
            .execute(&pool)
            .await
            .unwrap();
    }
}

#[sqlx::test]
async fn erasing_an_id_twice_or_an_unknown_one_counts_nothing_more(pool: PgPool) {
    let uuid = Uuid::new_v4();
    report(&pool, &instance_report(uuid)).await;
    assert_eq!(scalar(&pool, "SELECT count(*) FROM installation").await, 1);
    // Two erasures of the same id count one departure.
    assert_eq!(erase(&pool, uuid).await.status, StatusCode::NO_CONTENT);
    assert_eq!(erase(&pool, uuid).await.status, StatusCode::NO_CONTENT);
    assert_eq!(
        scalar(&pool, "SELECT sum(count)::bigint FROM departure").await,
        1
    );
    // An id nobody reported with: 204 as well, and nothing counted.
    assert_eq!(
        erase(&pool, Uuid::new_v4()).await.status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        scalar(&pool, "SELECT sum(count)::bigint FROM departure").await,
        1
    );
}

#[sqlx::test]
async fn an_erasure_of_something_that_is_not_an_id_is_refused(pool: PgPool) {
    let answer = erase(&pool, "everything").await;
    assert_eq!(answer.status, StatusCode::BAD_REQUEST);
    assert_eq!(answer.code(), "invalid_uuid");
    // And the verb: a GET on it is not an erasure.
    let answer = send(
        &pool,
        Method::GET,
        &format!("/v1/installation/{}", Uuid::new_v4()),
        Body::empty(),
    )
    .await;
    assert_eq!(answer.status, StatusCode::METHOD_NOT_ALLOWED);
}
