mod common;

use common::{exec, instance_report, report, scalar};
use sqlx::{AssertSqlSafe, PgPool};
use theca_stats::store::{Removed, clean_up};
use uuid::Uuid;

const TODAY: &str = "(now() AT TIME ZONE 'UTC')::date";

/// An installation seen `last_seen_months_ago` months ago, with a report for each
/// of `report_months_ago`.
async fn installation(pool: &PgPool, last_seen_months_ago: i32, report_months_ago: &[i32]) {
    let uuid = Uuid::new_v4();
    report(pool, &instance_report(uuid)).await;
    // The report the API just made is today's: drop it, then place ours.
    sqlx::query(
        "DELETE FROM report WHERE installation = (SELECT pk FROM installation WHERE uuid = $1)",
    )
    .bind(uuid)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(AssertSqlSafe(format!(
        "UPDATE installation SET last_seen = ({TODAY} - make_interval(months => {last_seen_months_ago}))::date
         WHERE uuid = $1"
    )))
    .bind(uuid)
    .execute(pool)
    .await
    .unwrap();
    for months in report_months_ago {
        sqlx::query(AssertSqlSafe(format!(
            "INSERT INTO report (installation, day, version, os, arch, package, counts)
             SELECT pk, ({TODAY} - make_interval(months => {months}))::date, '1.5.0', 'linux', 'x86_64', 'ce', '{{}}'
             FROM installation WHERE uuid = $1"
        )))
        .bind(uuid)
        .execute(pool)
        .await
        .unwrap();
    }
}

#[sqlx::test]
async fn a_report_older_than_13_months_is_deleted_and_a_younger_one_kept(pool: PgPool) {
    installation(&pool, 0, &[14, 12, 0]).await;
    assert_eq!(scalar(&pool, "SELECT count(*) FROM report").await, 3);

    let removed = clean_up(&pool).await.unwrap();

    assert_eq!(
        removed,
        Removed {
            installations: 0,
            reports: 1
        }
    );
    assert_eq!(scalar(&pool, "SELECT count(*) FROM report").await, 2);
    // The installation reports still: it stays.
    assert_eq!(scalar(&pool, "SELECT count(*) FROM installation").await, 1);
}

#[sqlx::test]
async fn a_report_is_kept_through_the_day_that_is_13_months_old_and_deleted_the_day_after(
    pool: PgPool,
) {
    // The installation reports today: only its reports age. One is exactly 13 months
    // old, one a day older.
    installation(&pool, 0, &[13]).await;
    exec(
        &pool,
        &format!(
            "INSERT INTO report (installation, day, version, os, arch, package, counts)
             SELECT pk, ({TODAY} - make_interval(months => 13))::date - 1, '1.5.0', 'linux', 'x86_64', 'ce', '{{}}'
             FROM installation"
        ),
    )
    .await;
    assert_eq!(scalar(&pool, "SELECT count(*) FROM report").await, 2);

    let removed = clean_up(&pool).await.unwrap();

    assert_eq!(removed.reports, 1);
    assert_eq!(
        scalar(
            &pool,
            &format!(
                "SELECT count(*) FROM report WHERE day = ({TODAY} - make_interval(months => 13))::date"
            )
        )
        .await,
        1,
        "the report of exactly 13 months was deleted"
    );
}

#[sqlx::test]
async fn an_installation_silent_for_13_months_goes_with_all_its_reports(pool: PgPool) {
    installation(&pool, 14, &[14]).await; // gone
    installation(&pool, 12, &[12]).await; // kept
    assert_eq!(scalar(&pool, "SELECT count(*) FROM installation").await, 2);
    assert_eq!(scalar(&pool, "SELECT count(*) FROM report").await, 2);

    let removed = clean_up(&pool).await.unwrap();

    assert_eq!(removed.installations, 1);
    assert_eq!(scalar(&pool, "SELECT count(*) FROM installation").await, 1);
    assert_eq!(scalar(&pool, "SELECT count(*) FROM report").await, 1);
}

#[sqlx::test]
async fn what_is_kept_without_an_id_is_never_cleaned_up(pool: PgPool) {
    sqlx::query(AssertSqlSafe(format!(
        "INSERT INTO check_count (day, component, version, os, arch, package, new_day, new_week, new_month, count)
         VALUES ({TODAY} - 800, 'instance', '1.0.0', 'linux', 'x86_64', 'ce', false, false, false, 5)"
    )))
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(AssertSqlSafe(format!(
        "INSERT INTO departure (day, component, version, reported_days, count)
         VALUES ({TODAY} - 800, 'instance', '1.0.0', '<7', 2)"
    )))
    .execute(&pool)
    .await
    .unwrap();

    let removed = clean_up(&pool).await.unwrap();

    assert_eq!(
        removed,
        Removed {
            installations: 0,
            reports: 0
        }
    );
    assert_eq!(scalar(&pool, "SELECT count(*) FROM check_count").await, 1);
    assert_eq!(scalar(&pool, "SELECT count(*) FROM departure").await, 1);
}

#[sqlx::test]
async fn no_table_holds_an_address(pool: PgPool) {
    // The tables are there to be read...
    assert!(
        scalar(
            &pool,
            "SELECT count(*) FROM information_schema.columns WHERE table_schema = 'public'"
        )
        .await
            > 20
    );
    // ...and none has a column that could hold where a request came from.
    assert_eq!(
        scalar(
            &pool,
            "SELECT count(*) FROM information_schema.columns
             WHERE table_schema = 'public'
               AND (data_type IN ('inet', 'cidr', 'macaddr')
                    OR column_name ~* '(^|_)(ip|addr|address|remote|host|agent)(_|$)')"
        )
        .await,
        0
    );
}
