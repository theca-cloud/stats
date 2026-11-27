//! Everything that touches the tables. A day is the UTC date at the database's
//! clock; no function reads an address, and none could: nothing here is given one.

use sqlx::PgPool;
use uuid::Uuid;

use crate::{
    error::Error,
    input::{Component, Firsts, Platform, Report},
};

/// How long a report is kept.
const RETENTION_MONTHS: i32 = 13;

/// Counts one update check: the same combination on the same day adds one.
pub async fn count_check(
    pool: &PgPool,
    component: Component,
    platform: &Platform,
    firsts: Firsts,
) -> Result<(), Error> {
    sqlx::query!(
        "INSERT INTO check_count
             (day, component, version, os, arch, package, new_day, new_week, new_month, count)
         VALUES ((now() AT TIME ZONE 'UTC')::date, $1, $2, $3, $4, $5, $6, $7, $8, 1)
         ON CONFLICT (day, component, version, os, arch, package, new_day, new_week, new_month)
         DO UPDATE SET count = check_count.count + 1",
        component.as_str(),
        platform.version,
        platform.os,
        platform.arch,
        platform.package,
        firsts.day,
        firsts.week,
        firsts.month,
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// Stores a report: the installation is created or seen again, and today's
/// report is added or, if there is one already, replaced.
pub async fn store_report(pool: &PgPool, report: &Report) -> Result<(), Error> {
    let mut tx = pool.begin().await?;
    let installation = sqlx::query!(
        "INSERT INTO installation (uuid, component, first_seen, last_seen)
         VALUES ($1, $2, (now() AT TIME ZONE 'UTC')::date, (now() AT TIME ZONE 'UTC')::date)
         ON CONFLICT (uuid) DO UPDATE SET last_seen = EXCLUDED.last_seen
         RETURNING pk, component",
        report.uuid,
        report.component.as_str(),
    )
    .fetch_one(&mut *tx)
    .await?;
    if installation.component != report.component.as_str() {
        // Dropping the transaction undoes the `last_seen` just moved.
        return Err(Error::bad_request(
            "component_mismatch",
            "this id already reports as another component",
        ));
    }
    sqlx::query!(
        "INSERT INTO report (installation, day, version, os, arch, package, counts)
         VALUES ($1, (now() AT TIME ZONE 'UTC')::date, $2, $3, $4, $5, $6)
         ON CONFLICT (installation, day) DO UPDATE SET
             version = EXCLUDED.version, os = EXCLUDED.os, arch = EXCLUDED.arch,
             package = EXCLUDED.package, counts = EXCLUDED.counts",
        installation.pk,
        report.platform.version,
        report.platform.os,
        report.platform.arch,
        report.platform.package,
        report.counts,
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Erases an installation and its reports, and counts one departure without its
/// id: its last version and how long it had reported, in buckets. One
/// statement, so two erasures of the same id count one departure. An id we
/// don't know changes nothing.
pub async fn erase(pool: &PgPool, uuid: Uuid) -> Result<(), Error> {
    sqlx::query!(
        "WITH gone AS (
             DELETE FROM installation i WHERE i.uuid = $1
             RETURNING i.component, i.first_seen, i.last_seen,
                 (SELECT r.version FROM report r WHERE r.installation = i.pk
                  ORDER BY r.day DESC LIMIT 1) AS version
         )
         INSERT INTO departure (day, component, version, reported_days, count)
         SELECT (now() AT TIME ZONE 'UTC')::date, component, coalesce(version, 'unknown'),
                CASE WHEN last_seen - first_seen < 7 THEN '<7'
                     WHEN last_seen - first_seen < 30 THEN '<30'
                     WHEN last_seen - first_seen < 90 THEN '<90'
                     WHEN last_seen - first_seen < 365 THEN '<365'
                     ELSE 'more' END,
                1
         FROM gone
         ON CONFLICT (day, component, version, reported_days)
         DO UPDATE SET count = departure.count + 1",
        uuid,
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// What a clean-up removed.
#[derive(Debug, PartialEq, Eq)]
pub struct Removed {
    /// Installations that haven't reported for 13 months, with all their reports.
    pub installations: u64,
    /// Reports older than 13 months of installations that still report.
    pub reports: u64,
}

/// Deletes what is kept no longer than 13 months. The counts without an id
/// (checks, departures) are kept.
pub async fn clean_up(pool: &PgPool) -> Result<Removed, Error> {
    let installations = sqlx::query!(
        "DELETE FROM installation
         WHERE last_seen < ((now() AT TIME ZONE 'UTC')::date - make_interval(months => $1))::date",
        RETENTION_MONTHS,
    )
    .execute(pool)
    .await?
    .rows_affected();
    let reports = sqlx::query!(
        "DELETE FROM report
         WHERE day < ((now() AT TIME ZONE 'UTC')::date - make_interval(months => $1))::date",
        RETENTION_MONTHS,
    )
    .execute(pool)
    .await?
    .rows_affected();
    Ok(Removed {
        installations,
        reports,
    })
}
