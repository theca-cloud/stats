//! The dashboard's page: what the tables say, as numbers and as the data of a few
//! charts. Every figure is computed from the four tables when the page is asked
//! for; nothing is stored. The charts' data are JSON blocks in the page (a
//! script that is not run is allowed by its content policy), drawn by
//! assets/dashboard.js.

use std::collections::BTreeMap;

use axum::extract::{Query, State};
use maud::{Markup, PreEscaped, html};
use serde::Deserialize;
use serde_json::json;
use sqlx::PgPool;

use crate::{
    AppState,
    admin::layout,
    error::Error,
    input::{Component, bucket_midpoint, bucket_rank},
};

/// The periods the page can show, in days.
const PERIODS: [i32; 3] = [30, 90, 365];

#[derive(Deserialize)]
pub struct Params {
    component: Option<String>,
    period: Option<String>,
}

/// What the page is asked to show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Filter {
    pub component: Option<Component>,
    pub days: i32,
}

impl Filter {
    fn parse(params: &Params) -> Result<Self, Error> {
        let component = match params.component.as_deref() {
            None | Some("") | Some("all") => None,
            Some(other) => Some(Component::parse(other)?),
        };
        let days = match params.period.as_deref() {
            None | Some("") => 90,
            Some(raw) => raw
                .parse::<i32>()
                .ok()
                .filter(|days| PERIODS.contains(days))
                .ok_or_else(|| {
                    Error::bad_request("invalid_period", "the period is 30, 90 or 365")
                })?,
        };
        Ok(Self { component, days })
    }

    fn component_name(&self) -> Option<&'static str> {
        self.component.map(Component::as_str)
    }

    /// The components the page shows, in the order of its legends.
    fn components(&self) -> Vec<&'static str> {
        match self.component {
            Some(only) => vec![only.as_str()],
            None => vec!["instance", "computer"],
        }
    }
}

/// A chart's data: one x (unix seconds) and a line per label.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Series {
    pub x: Vec<i64>,
    pub lines: Vec<(String, Vec<i64>)>,
}

impl Series {
    /// The JSON a chart reads, safe to put inside a `<script>`.
    pub fn json(&self) -> String {
        let value = json!({
            "x": self.x,
            "series": self.lines.iter()
                .map(|(label, values)| json!({ "label": label, "values": values }))
                .collect::<Vec<_>>(),
        });
        // Inside a script element `<` must not start a tag: the data are numbers and
        // our own labels, this keeps it so whatever is added later.
        value.to_string().replace('<', "\\u003c")
    }
}

/// Rows of (x, label, n), ordered by x, into lines: one per label, a point per x.
fn pivot(rows: Vec<(i64, String, i64)>, labels: &[&str]) -> Series {
    let mut by_x: BTreeMap<i64, BTreeMap<String, i64>> = BTreeMap::new();
    for (x, label, n) in rows {
        by_x.entry(x).or_default().insert(label, n);
    }
    Series {
        x: by_x.keys().copied().collect(),
        lines: labels
            .iter()
            .map(|label| {
                (
                    (*label).to_owned(),
                    by_x.values()
                        .map(|point| point.get(*label).copied().unwrap_or(0))
                        .collect(),
                )
            })
            .collect(),
    }
}

/// How many installations were active per `unit` ('day', 'week' or 'month'): the
/// checks flagged as the first of their day, week or month, summed. A period
/// starts in the middle of a week or a month: its first point holds the whole one.
async fn active(pool: &PgPool, filter: &Filter, unit: &str) -> Result<Series, Error> {
    let rows = sqlx::query!(
        r#"WITH today AS (SELECT (now() AT TIME ZONE 'UTC')::date AS day),
                buckets AS (
                    SELECT b::date AS bucket
                    FROM today, generate_series(
                        date_trunc($1, (today.day - ($2::int - 1))::timestamp),
                        today.day::timestamp,
                        ('1 ' || $1)::interval) AS b
                ),
                components AS (SELECT unnest(ARRAY['instance', 'computer']) AS component)
           SELECT extract(epoch FROM buckets.bucket)::bigint AS "x!",
                  components.component AS "component!",
                  coalesce(sum(c.count) FILTER (WHERE
                      CASE $1 WHEN 'day' THEN c.new_day WHEN 'week' THEN c.new_week ELSE c.new_month END
                  ), 0)::bigint AS "n!"
           FROM buckets
           CROSS JOIN components
           LEFT JOIN check_count c
                  ON c.component = components.component
                 AND date_trunc($1, c.day::timestamp)::date = buckets.bucket
           WHERE ($3::text IS NULL OR components.component = $3)
           GROUP BY buckets.bucket, components.component
           ORDER BY 1, 2"#,
        unit,
        filter.days,
        filter.component_name(),
    )
    .fetch_all(pool)
    .await?;
    Ok(pivot(
        rows.into_iter().map(|r| (r.x, r.component, r.n)).collect(),
        &filter.components(),
    ))
}

/// Installations that appeared and that were erased, per month.
async fn movement(pool: &PgPool, filter: &Filter) -> Result<Series, Error> {
    let rows = sqlx::query!(
        r#"WITH today AS (SELECT (now() AT TIME ZONE 'UTC')::date AS day),
                months AS (
                    SELECT m::date AS month
                    FROM today, generate_series(
                        date_trunc('month', (today.day - ($1::int - 1))::timestamp),
                        today.day::timestamp,
                        interval '1 month') AS m
                )
           SELECT extract(epoch FROM month)::bigint AS "x!",
                  (SELECT count(*) FROM installation i
                    WHERE date_trunc('month', i.first_seen::timestamp)::date = month
                      AND ($2::text IS NULL OR i.component = $2))::bigint AS "arrivals!",
                  (SELECT coalesce(sum(d.count), 0) FROM departure d
                    WHERE date_trunc('month', d.day::timestamp)::date = month
                      AND ($2::text IS NULL OR d.component = $2))::bigint AS "departures!"
           FROM months
           ORDER BY 1"#,
        filter.days,
        filter.component_name(),
    )
    .fetch_all(pool)
    .await?;
    Ok(Series {
        x: rows.iter().map(|r| r.x).collect(),
        lines: vec![
            (
                "arrivals".to_owned(),
                rows.iter().map(|r| r.arrivals).collect(),
            ),
            (
                "departures".to_owned(),
                rows.iter().map(|r| r.departures).collect(),
            ),
        ],
    })
}

/// How many rows of a table the page shows for one component or one report key: a
/// stranger can make the values as many as they like, the page stays this long.
const TABLE_ROWS: i64 = 20;

/// The average number of installations active a day, over the period, by version:
/// the first `TABLE_ROWS` of each component (one limit for both would let a
/// component's many versions hide the other's).
async fn versions(pool: &PgPool, filter: &Filter) -> Result<Vec<(String, String, f64)>, Error> {
    let rows = sqlx::query!(
        r#"WITH average AS (
               SELECT component, version, sum(count)::float8 / $1::int::float8 AS average
               FROM check_count
               WHERE new_day AND day > (now() AT TIME ZONE 'UTC')::date - $1::int
                 AND ($2::text IS NULL OR component = $2)
               GROUP BY component, version
           ),
           ranked AS (
               SELECT *, row_number() OVER (PARTITION BY component ORDER BY average DESC, version DESC) AS rank
               FROM average
           )
           SELECT component AS "component!", version AS "version!", average AS "average!"
           FROM ranked WHERE rank <= $3
           ORDER BY component, average DESC, version DESC"#,
        filter.days,
        filter.component_name(),
        TABLE_ROWS,
    )
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| (r.component, r.version, r.average))
        .collect())
}

/// The same, by system.
async fn systems(pool: &PgPool, filter: &Filter) -> Result<Vec<(String, String, f64)>, Error> {
    let rows = sqlx::query!(
        r#"WITH average AS (
               SELECT component, os || ' ' || arch || ' ' || package AS system,
                      sum(count)::float8 / $1::int::float8 AS average
               FROM check_count
               WHERE new_day AND day > (now() AT TIME ZONE 'UTC')::date - $1::int
                 AND ($2::text IS NULL OR component = $2)
               GROUP BY component, os, arch, package
           ),
           ranked AS (
               SELECT *, row_number() OVER (PARTITION BY component ORDER BY average DESC, system) AS rank
               FROM average
           )
           SELECT component AS "component!", system AS "system!", average AS "average!"
           FROM ranked WHERE rank <= $3
           ORDER BY component, average DESC, system"#,
        filter.days,
        filter.component_name(),
        TABLE_ROWS,
    )
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| (r.component, r.system, r.average))
        .collect())
}

/// One row of a distribution: how many installations, by their latest report in
/// the period, have `bucket` for `key`.
#[derive(Debug, PartialEq, Eq)]
pub struct Distribution {
    pub component: String,
    pub key: String,
    pub bucket: String,
    pub installations: i64,
}

/// Each installation counts once, by its latest report of the period; a count per
/// kind of client (`clients_1d`) becomes one key per kind (`clients_1d.web`).
async fn distributions(pool: &PgPool, filter: &Filter) -> Result<Vec<Distribution>, Error> {
    let rows = sqlx::query!(
        r#"WITH latest AS (
               SELECT DISTINCT ON (r.installation) i.component, r.counts
               FROM report r JOIN installation i ON i.pk = r.installation
               WHERE r.day > (now() AT TIME ZONE 'UTC')::date - $1::int
                 AND ($2::text IS NULL OR i.component = $2)
               ORDER BY r.installation, r.day DESC
           ),
           flat AS (
               SELECT l.component, e.key, e.value
               FROM latest l, jsonb_each(l.counts) AS e
               WHERE jsonb_typeof(e.value) <> 'object'
               UNION ALL
               -- Postgres may run the function on a row before the WHERE drops it: a
               -- scalar is turned into an empty object, not left to raise
               SELECT l.component, e.key || '.' || f.key, f.value
               FROM latest l, jsonb_each(l.counts) AS e,
                    jsonb_each(CASE WHEN jsonb_typeof(e.value) = 'object' THEN e.value ELSE '{}'::jsonb END) AS f
               WHERE jsonb_typeof(e.value) = 'object'
           ),
           grouped AS (
               SELECT component, key, value #>> '{}' AS bucket, count(*) AS installations
               FROM flat
               GROUP BY component, key, value
           ),
           ranked AS (
               SELECT *, row_number() OVER (PARTITION BY component, key
                                            ORDER BY installations DESC, bucket) AS rank
               FROM grouped
           )
           -- A key has a handful of buckets, but `os_version` is free text: past the
           -- first `TABLE_ROWS` values the rest are one row, "(others)"
           SELECT component AS "component!", key AS "key!",
                  CASE WHEN rank <= $3 THEN bucket ELSE '(others)' END AS "bucket!",
                  sum(installations)::bigint AS "installations!"
           FROM ranked
           GROUP BY component, key, 3
           ORDER BY component, key"#,
        filter.days,
        filter.component_name(),
        TABLE_ROWS,
    )
    .fetch_all(pool)
    .await?;
    let mut found: Vec<Distribution> = rows
        .into_iter()
        .map(|r| Distribution {
            component: r.component,
            key: r.key,
            bucket: r.bucket,
            installations: r.installations,
        })
        .collect();
    found.sort_by(|a, b| {
        (&a.component, &a.key, bucket_rank(&a.bucket), &a.bucket).cmp(&(
            &b.component,
            &b.key,
            bucket_rank(&b.bucket),
            &b.bucket,
        ))
    });
    Ok(found)
}

/// Clients per kind, summed over the instances, by the middle of each bucket: an
/// estimate (the reports only say "2-10"). Rows of (window, kind, estimate).
fn clients(distributions: &[Distribution]) -> Vec<(String, String, u64)> {
    let mut sums: BTreeMap<(String, String), u64> = BTreeMap::new();
    for row in distributions
        .iter()
        .filter(|row| row.component == "instance")
    {
        let Some((window, kind)) = row.key.split_once('.') else {
            continue;
        };
        if !window.starts_with("clients_") {
            continue;
        }
        let midpoint = bucket_midpoint(&row.bucket).unwrap_or(0);
        *sums
            .entry((window.to_owned(), kind.to_owned()))
            .or_default() += midpoint * u64::try_from(row.installations).unwrap_or(0);
    }
    sums.into_iter()
        .map(|((window, kind), estimate)| (window, kind, estimate))
        .collect()
}

/// Installations that reported in the period.
async fn reporting(pool: &PgPool, filter: &Filter) -> Result<Vec<(String, i64)>, Error> {
    let rows = sqlx::query!(
        r#"SELECT component AS "component!", count(*)::bigint AS "installations!"
           FROM installation
           WHERE last_seen > (now() AT TIME ZONE 'UTC')::date - $1::int
             AND ($2::text IS NULL OR component = $2)
           GROUP BY component ORDER BY component"#,
        filter.days,
        filter.component_name(),
    )
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| (r.component, r.installations))
        .collect())
}

pub async fn page(
    State(state): State<AppState>,
    Query(params): Query<Params>,
) -> Result<Markup, Error> {
    let filter = Filter::parse(&params)?;
    let pool = &state.pool;
    let daily = active(pool, &filter, "day").await?;
    let weekly = active(pool, &filter, "week").await?;
    let monthly = active(pool, &filter, "month").await?;
    let moves = movement(pool, &filter).await?;
    let by_version = versions(pool, &filter).await?;
    let by_system = systems(pool, &filter).await?;
    let spread = distributions(pool, &filter).await?;
    let reporting = reporting(pool, &filter).await?;
    let estimates = clients(&spread);

    Ok(layout(
        "Theca stats",
        html! {
            header {
                h1 { "Theca stats" }
                form method="get" action="/admin" class="filters" {
                    label { "Component"
                        select name="component" {
                            option value="all" selected[filter.component.is_none()] { "all" }
                            option value="instance" selected[filter.component == Some(Component::Instance)] { "instance" }
                            option value="computer" selected[filter.component == Some(Component::Computer)] { "computer" }
                        }
                    }
                    label { "Period"
                        select name="period" {
                            @for days in PERIODS {
                                option value=(days) selected[days == filter.days] { (days) " days" }
                            }
                        }
                    }
                    button type="submit" { "Show" }
                }
                form method="post" action="/admin/logout" { button type="submit" { "Sign out" } }
            }
            main {
                section {
                    h2 { "Installations reporting" }
                    p class="note" { "Installations with their statistics on that reported in the last " (filter.days) " days." }
                    ul class="cards" {
                        @for (component, n) in &reporting {
                            li { strong { (n) } " " (component) }
                        }
                        @if reporting.is_empty() { li { "none yet" } }
                    }
                }
                (chart("dau", "Active per day", "Installations whose update check came in that day (the first check of the day).", &daily, "lines"))
                (chart("wau", "Active per week", "The first check of the ISO week; the first point holds the whole week the period starts in.", &weekly, "lines"))
                (chart("mau", "Active per month", "The first check of the month; the first point holds the whole month.", &monthly, "lines"))
                (chart("movement", "Arrivals and departures per month", "Arrivals: installations that sent their first report and are still known (an erased one is only a departure). Departures: installations erased on request.", &moves, "bars"))
                section {
                    h2 { "Versions" }
                    p class="note" { "Average installations active a day over the period, by update checks." }
                    (average_table("Version", &by_version))
                }
                section {
                    h2 { "Systems" }
                    p class="note" { "The same, by system: os, architecture, package." }
                    (average_table("System", &by_system))
                }
                section {
                    h2 { "What the reports say" }
                    p class="note" { "Installations by the bucket of their latest report in the period." }
                    (distribution_tables(&spread))
                }
                section {
                    h2 { "Clients per kind" }
                    p class="note" { "An estimate: the instances' client counts summed by the middle of each bucket." }
                    div class="table" {
                        table {
                            thead { tr { th { "Window" } th { "Kind" } th { "About" } } }
                            tbody {
                                @for (window, kind, estimate) in &estimates {
                                    tr { td { (window) } td { (kind) } td class="n" { (estimate) } }
                                }
                                @if estimates.is_empty() { tr { td colspan="3" { "no reports yet" } } }
                            }
                        }
                    }
                }
            }
            script src="/admin/assets/uPlot.iife.min.js" {}
            script src="/admin/assets/dashboard.js" {}
        },
    ))
}

fn chart(id: &str, title: &str, note: &str, series: &Series, kind: &str) -> Markup {
    // What a point stands for, so the axis labels its own points (a month is not a day).
    let unit = match id {
        "wau" => "week",
        "mau" | "movement" => "month",
        _ => "day",
    };
    html! {
        section {
            h2 { (title) }
            p class="note" { (note) }
            div class="chart" data-chart=(id) data-kind=(kind) data-unit=(unit) data-title=(title) {}
            script type="application/json" id=(id) { (PreEscaped(series.json())) }
        }
    }
}

/// An average a day: one decimal, two when it is below one (0.02, not 0.0), and
/// "<0.01" rather than a zero that says nothing was there.
fn average(value: f64) -> String {
    if value >= 1.0 {
        format!("{value:.1}")
    } else if value >= 0.01 {
        format!("{value:.2}")
    } else {
        "<0.01".to_owned()
    }
}

fn average_table(heading: &str, rows: &[(String, String, f64)]) -> Markup {
    html! {
        div class="table" {
            table {
                thead { tr { th { "Component" } th { (heading) } th { "Average a day" } } }
                tbody {
                    @for (component, name, value) in rows {
                        tr { td { (component) } td { (name) } td class="n" { (average(*value)) } }
                    }
                    @if rows.is_empty() { tr { td colspan="3" { "no checks in the period" } } }
                }
            }
        }
    }
}

fn distribution_tables(rows: &[Distribution]) -> Markup {
    html! {
        div class="table" {
            table {
                thead { tr { th { "Component" } th { "Key" } th { "Bucket" } th { "Installations" } } }
                tbody {
                    @for row in rows {
                        tr {
                            td { (row.component) } td { (row.key) } td { (row.bucket) }
                            td class="n" { (row.installations) }
                        }
                    }
                    @if rows.is_empty() { tr { td colspan="4" { "no reports in the period" } } }
                }
            }
        }
    }
}
