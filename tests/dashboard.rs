mod common;

use axum::http::StatusCode;
use common::{Answer, erase, exec, get_as, instance_report, report, scalar, session, state};
use serde_json::{Value, json};
use sqlx::PgPool;
use theca_stats::dashboard::Series;
use uuid::Uuid;

const TODAY: &str = "(now() AT TIME ZONE 'UTC')::date";

/// The dashboard, as a signed-in admin.
async fn dashboard(pool: &PgPool, query: &str) -> Answer {
    let state = state(pool);
    let cookie = session(&state).await;
    get_as(&state, &format!("/admin{query}"), Some(&cookie)).await
}

/// The JSON block a chart reads: `{x, series: [{label, values}]}`.
fn block(page: &Answer, id: &str) -> Value {
    let marker = format!(r#"<script type="application/json" id="{id}">"#);
    let start = page
        .body
        .find(&marker)
        .unwrap_or_else(|| panic!("no block {id}"))
        + marker.len();
    let end = start + page.body[start..].find("</script>").unwrap();
    serde_json::from_str(&page.body[start..end]).unwrap()
}

/// One line of a block, by its label.
fn line(block: &Value, label: &str) -> Vec<i64> {
    block["series"]
        .as_array()
        .unwrap()
        .iter()
        .find(|line| line["label"] == label)
        .unwrap_or_else(|| panic!("no line {label}"))["values"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_i64().unwrap())
        .collect()
}

fn labels(block: &Value) -> Vec<String> {
    block["series"]
        .as_array()
        .unwrap()
        .iter()
        .map(|line| line["label"].as_str().unwrap().to_owned())
        .collect()
}

/// The x of a day, `days_ago` days back, as the page gives it.
async fn x_of(pool: &PgPool, days_ago: i64) -> i64 {
    scalar(
        pool,
        &format!("SELECT extract(epoch FROM {TODAY} - {days_ago})::bigint"),
    )
    .await
}

/// A row of `check_count`, `days_ago` days back.
#[allow(clippy::too_many_arguments)]
async fn check(
    pool: &PgPool,
    days_ago: i64,
    component: &str,
    version: &str,
    flags: &str,
    count: i64,
) {
    let flag = |letter| flags.contains(letter);
    exec(
        pool,
        &format!(
            "INSERT INTO check_count (day, component, version, os, arch, package, new_day, new_week, new_month, count)
             VALUES ({TODAY} - {days_ago}, '{component}', '{version}', 'linux', 'x86_64', 'ce', {}, {}, {}, {count})",
            flag('d'),
            flag('w'),
            flag('m'),
        ),
    )
    .await;
}

#[sqlx::test]
async fn the_page_renders_with_an_empty_database(pool: PgPool) {
    let page = dashboard(&pool, "").await;
    assert_eq!(page.status, StatusCode::OK);
    // 90 days by default, every point there, none above zero.
    let daily = block(&page, "dau");
    assert_eq!(daily["x"].as_array().unwrap().len(), 90);
    assert_eq!(labels(&daily), ["instance", "computer"]);
    for label in ["instance", "computer"] {
        assert_eq!(line(&daily, label), vec![0; 90]);
    }
    for id in ["wau", "mau", "movement"] {
        for values in block(&page, id)["series"].as_array().unwrap() {
            assert!(
                values["values"].as_array().unwrap().iter().all(|v| v == 0),
                "{id}"
            );
        }
    }
    for empty in [
        "none yet",
        "no checks in the period",
        "no reports in the period",
        "no reports yet",
    ] {
        assert!(page.body.contains(empty), "{empty}");
    }
}

#[sqlx::test]
async fn the_daily_chart_counts_the_first_checks_of_each_day_and_only_those(pool: PgPool) {
    check(&pool, 1, "instance", "1.5.0", "dwm", 5).await;
    check(&pool, 1, "instance", "1.5.0", "", 9).await; // later checks of the day: not counted
    check(&pool, 1, "instance", "1.4.0", "d", 2).await; // another version, same day
    check(&pool, 2, "instance", "1.5.0", "d", 3).await;
    check(&pool, 1, "computer", "1.3.0", "dw", 7).await;
    check(&pool, 1, "computer", "1.3.0", "w", 100).await; // a first of the week, not of the day

    let page = dashboard(&pool, "").await;
    let daily = block(&page, "dau");
    let yesterday = x_of(&pool, 1).await;
    let position = |x: i64| {
        daily["x"]
            .as_array()
            .unwrap()
            .iter()
            .position(|v| *v == x)
            .unwrap()
    };

    let instance = line(&daily, "instance");
    assert_eq!(instance[position(yesterday)], 7); // 5 + 2
    assert_eq!(instance[position(x_of(&pool, 2).await)], 3);
    assert_eq!(instance.iter().sum::<i64>(), 10);
    let computer = line(&daily, "computer");
    assert_eq!(computer[position(yesterday)], 7);
    assert_eq!(computer.iter().sum::<i64>(), 7);
    // x runs by days, oldest first, today last.
    let xs: Vec<i64> = daily["x"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_i64().unwrap())
        .collect();
    assert!(xs.windows(2).all(|pair| pair[1] - pair[0] == 86_400));
    assert_eq!(*xs.last().unwrap(), x_of(&pool, 0).await);
}

#[sqlx::test]
async fn the_weekly_and_monthly_charts_count_their_own_flags(pool: PgPool) {
    check(&pool, 1, "instance", "1.5.0", "dwm", 5).await;
    check(&pool, 2, "instance", "1.5.0", "d", 50).await; // day only
    check(&pool, 2, "instance", "1.4.0", "w", 4).await; // week only
    check(&pool, 3, "instance", "1.3.0", "m", 6).await; // month only
    check(&pool, 1, "computer", "1.3.0", "dw", 8).await;

    let page = dashboard(&pool, "?period=30").await;
    let total = |id: &str, label: &str| line(&block(&page, id), label).iter().sum::<i64>();
    // Whatever week or month the days fall in, their sums are what was flagged.
    assert_eq!(total("wau", "instance"), 5 + 4);
    assert_eq!(total("mau", "instance"), 5 + 6);
    assert_eq!(total("wau", "computer"), 8);
    assert_eq!(total("mau", "computer"), 0);
    assert_eq!(total("dau", "instance"), 5 + 50);
}

#[sqlx::test]
async fn the_versions_and_systems_count_first_checks_of_the_day_only(pool: PgPool) {
    // 90 installations of 1.5.0 active on one day, each checking ten times: the
    // other 900 checks are the same installations again.
    check(&pool, 1, "instance", "1.5.0", "d", 90).await;
    check(&pool, 1, "instance", "1.5.0", "", 900).await;
    // A version that only ever sent later checks of a day is not in the table.
    check(&pool, 1, "instance", "1.0.0", "", 500).await;

    let page = dashboard(&pool, "?period=30").await;
    assert!(
        page.body
            .contains(r#"<td>1.5.0</td><td class="n">3.0</td>"#)
    );
    assert!(!page.body.contains("<td>1.0.0</td>"));
    // The systems table is the same figure by another key.
    assert!(
        page.body
            .contains(r#"<td>linux x86_64 ce</td><td class="n">3.0</td>"#)
    );
}

/// A computer app's report with this `os_version`: free text, the one value of a
/// report a stranger can choose.
async fn computer_with_os_version(pool: &PgPool, os_version: &str) {
    let body = json!({
        "uuid": Uuid::new_v4(), "component": "computer", "version": "1.3.0",
        "counts": { "os_version": os_version, "gui": true },
    });
    assert_eq!(report(pool, &body).await.status, StatusCode::NO_CONTENT);
}

#[sqlx::test]
async fn a_stranger_cannot_make_the_page_longer_with_values_of_his_own(pool: PgPool) {
    // 25 values: five used by three installations each, twenty by one.
    for n in 0..25 {
        for _ in 0..(if n < 5 { 3 } else { 1 }) {
            computer_with_os_version(&pool, &format!("os-{n:02}")).await;
        }
    }
    let page = dashboard(&pool, "").await;
    assert_eq!(page.status, StatusCode::OK);
    let row = |value: &str, n: i64| {
        format!(r#"<td>computer</td><td>os_version</td><td>{value}</td><td class="n">{n}</td>"#)
    };
    // The 20 commonest (ties by name) are shown ...
    assert!(page.body.contains(&row("os-00", 3)));
    assert!(page.body.contains(&row("os-19", 1)));
    // ... and the rest, os-20 to os-24, are one row.
    assert!(!page.body.contains("os-20"));
    assert!(!page.body.contains("os-24"));
    assert!(page.body.contains(&row("(others)", 5)));
    assert_eq!(
        page.body
            .matches("<td>computer</td><td>os_version</td>")
            .count(),
        21
    );
}

#[sqlx::test]
async fn a_component_with_many_versions_does_not_hide_the_other(pool: PgPool) {
    // 25 versions of the computer app, each with more first checks than the
    // instance's one: under a single limit they would fill the table.
    for n in 0..25 {
        check(&pool, 1, "computer", &format!("0.1.{n}"), "d", 2).await;
    }
    check(&pool, 1, "instance", "1.5.0", "d", 1).await;
    let page = dashboard(&pool, "?component=all").await;
    // The instance's version is there, and the computer's are 20, the commonest first.
    assert!(page.body.contains("<td>instance</td><td>1.5.0</td>"));
    assert_eq!(page.body.matches("<td>computer</td><td>0.1.").count(), 20);
    // The same for the systems table: one system each, so one row each.
    assert!(
        page.body
            .contains("<td>instance</td><td>linux x86_64 ce</td>")
    );
}

#[sqlx::test]
async fn the_period_bounds_the_charts_and_the_tables(pool: PgPool) {
    check(&pool, 1, "instance", "1.5.0", "d", 90).await;
    check(&pool, 40, "instance", "1.5.0", "d", 300).await;

    let page30 = dashboard(&pool, "?period=30").await;
    assert_eq!(block(&page30, "dau")["x"].as_array().unwrap().len(), 30);
    assert_eq!(
        line(&block(&page30, "dau"), "instance").iter().sum::<i64>(),
        90
    );
    // 90 first checks over 30 days: three a day.
    assert!(
        page30
            .body
            .contains(r#"<td>1.5.0</td><td class="n">3.0</td>"#)
    );

    let page90 = dashboard(&pool, "?period=90").await;
    assert_eq!(block(&page90, "dau")["x"].as_array().unwrap().len(), 90);
    assert_eq!(
        line(&block(&page90, "dau"), "instance").iter().sum::<i64>(),
        390
    );
    assert!(
        page90
            .body
            .contains(r#"<td>1.5.0</td><td class="n">4.3</td>"#)
    );
}

#[sqlx::test]
async fn an_average_below_one_a_day_keeps_two_decimals_so_it_is_not_zero(pool: PgPool) {
    check(&pool, 1, "instance", "1.5.0", "d", 3).await;
    let page = dashboard(&pool, "?period=30").await;
    // 3 first checks in 30 days: 0.1 a day, not "0.1" rounded from nothing.
    assert!(
        page.body
            .contains(r#"<td>1.5.0</td><td class="n">0.10</td>"#)
    );
    check(&pool, 2, "instance", "1.4.0", "d", 1).await;
    let page = dashboard(&pool, "?period=365").await;
    // 1 in 365 days: a zero would say nothing was there.
    assert!(
        page.body
            .contains(r#"<td>1.4.0</td><td class="n">&lt;0.01</td>"#)
    );
}

#[sqlx::test]
async fn the_component_filter_shows_one_component_only(pool: PgPool) {
    check(&pool, 1, "instance", "1.5.0", "d", 5).await;
    check(&pool, 1, "computer", "1.3.0", "d", 7).await;

    let only = dashboard(&pool, "?component=computer").await;
    assert_eq!(labels(&block(&only, "dau")), ["computer"]);
    assert_eq!(
        line(&block(&only, "dau"), "computer").iter().sum::<i64>(),
        7
    );
    assert!(only.body.contains("<td>1.3.0</td>"));
    assert!(!only.body.contains("<td>1.5.0</td>"));

    // `all` is no filter, and so is nothing.
    let all = dashboard(&pool, "?component=all").await;
    assert_eq!(labels(&block(&all, "dau")), ["instance", "computer"]);
    let none = dashboard(&pool, "?component=").await;
    assert_eq!(labels(&block(&none, "dau")), ["instance", "computer"]);
}

#[sqlx::test]
async fn a_filter_that_is_not_one_is_refused(pool: PgPool) {
    for (query, code) in [
        ("?component=phone", "unknown_component"),
        ("?period=7", "invalid_period"),
        ("?period=ninety", "invalid_period"),
        ("?period=-30", "invalid_period"),
    ] {
        let answer = dashboard(&pool, query).await;
        assert_eq!(answer.status, StatusCode::BAD_REQUEST, "{query}");
        assert_eq!(answer.code(), code, "{query}");
    }
}

#[sqlx::test]
async fn arrivals_and_departures_are_counted_in_the_month_they_happened(pool: PgPool) {
    let (a, b, c) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    for uuid in [a, b, c] {
        report(&pool, &instance_report(uuid)).await;
    }
    erase(&pool, c).await;
    // One arrival of a computer app, and one departure two months ago.
    exec(
        &pool,
        &format!(
            "INSERT INTO installation (uuid, component, first_seen, last_seen)
             VALUES (gen_random_uuid(), 'computer', {TODAY}, {TODAY})"
        ),
    )
    .await;
    exec(
        &pool,
        &format!(
            "INSERT INTO departure (day, component, version, reported_days, count)
             VALUES (date_trunc('month', {TODAY}::timestamp - interval '2 months')::date, 'instance', '1.0.0', '<7', 4)"
        ),
    )
    .await;

    let page = dashboard(&pool, "?period=90").await;
    let moves = block(&page, "movement");
    let xs: Vec<i64> = moves["x"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_i64().unwrap())
        .collect();

    let arrivals = line(&moves, "arrivals");
    let departures = line(&moves, "departures");
    let last = xs.len() - 1;
    assert_eq!(xs[last], x_of_month(&pool, 0).await);
    // a, b and the computer app: c was erased, and an erased installation is only a departure.
    assert_eq!(arrivals[last], 2 + 1);
    assert_eq!(departures[last], 1); // c
    let two_months_ago_x = x_of_month(&pool, 2).await;
    let two_months_ago = xs.iter().position(|x| *x == two_months_ago_x).unwrap();
    assert_eq!(departures[two_months_ago], 4);
    assert_eq!(arrivals[two_months_ago], 0);

    let computers = dashboard(&pool, "?period=90&component=computer").await;
    let moves = block(&computers, "movement");
    assert_eq!(*line(&moves, "arrivals").last().unwrap(), 1);
    assert_eq!(*line(&moves, "departures").last().unwrap(), 0);
}

async fn x_of_month(pool: &PgPool, months_ago: i64) -> i64 {
    scalar(
        pool,
        &format!(
            "SELECT extract(epoch FROM date_trunc('month', {TODAY}::timestamp - interval '{months_ago} months')::date)::bigint"
        ),
    )
    .await
}

#[sqlx::test]
async fn each_installation_counts_once_in_a_distribution_by_its_latest_report(pool: PgPool) {
    let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
    // `a` reported two days ago with 11-100 accounts, then today with 2-10.
    let mut old = instance_report(a);
    old["counts"]["accounts"] = json!("11-100");
    report(&pool, &old).await;
    exec(&pool, "UPDATE report SET day = day - 2").await;
    report(&pool, &instance_report(a)).await;
    report(&pool, &instance_report(b)).await;

    let page = dashboard(&pool, "").await;
    let row = |key: &str, bucket: &str, n: i64| {
        format!(r#"<td>instance</td><td>{key}</td><td>{bucket}</td><td class="n">{n}</td>"#)
    };
    assert!(page.body.contains(&row("accounts", "2-10", 2)));
    assert!(!page.body.contains(&row("accounts", "11-100", 1)));
    assert!(page.body.contains(&row("libraries", "11-100", 2)));
    assert!(page.body.contains(&row("oidc", "false", 2)));
    assert!(page.body.contains(&row("clients_1d.web", "1", 2)));
    // Installations reporting: two, not three reports.
    assert!(page.body.contains("<strong>2</strong> instance"));
}

#[sqlx::test]
async fn a_distribution_reads_from_small_to_large(pool: PgPool) {
    for bucket in [">1000", "2-10", "0", "101-1000", "11-100", "1"] {
        let mut body = instance_report(Uuid::new_v4());
        body["counts"]["accounts"] = json!(bucket);
        report(&pool, &body).await;
    }
    let page = dashboard(&pool, "").await;
    let at = |bucket: &str| {
        page.body
            .find(&format!(
                "<td>accounts</td><td>{}</td>",
                bucket.replace('>', "&gt;")
            ))
            .unwrap_or_else(|| panic!("{bucket}"))
    };
    let order = ["0", "1", "2-10", "11-100", "101-1000", ">1000"].map(at);
    assert!(order.windows(2).all(|pair| pair[0] < pair[1]), "{order:?}");
}

#[sqlx::test]
async fn the_clients_per_kind_are_summed_by_the_middle_of_their_buckets(pool: PgPool) {
    for (web, computer) in [("2-10", "1"), ("2-10", "0"), ("11-100", "2-10")] {
        let mut body = instance_report(Uuid::new_v4());
        body["counts"]["clients_1d"] = json!({ "web": web, "computer": computer });
        body["counts"]["clients_30d"] = json!({ "web": web });
        report(&pool, &body).await;
    }
    let page = dashboard(&pool, "").await;
    let row = |window: &str, kind: &str, about: u64| {
        format!(r#"<tr><td>{window}</td><td>{kind}</td><td class="n">{about}</td></tr>"#)
    };
    // 6 + 6 + 56, and 1 + 0 + 6.
    assert!(page.body.contains(&row("clients_1d", "web", 68)));
    assert!(page.body.contains(&row("clients_1d", "computer", 7)));
    assert!(page.body.contains(&row("clients_30d", "web", 68)));
    assert!(page.body.contains("An estimate"));
}

#[sqlx::test]
async fn the_page_loads_nothing_from_anywhere_else_and_runs_no_script_of_its_own(pool: PgPool) {
    check(&pool, 1, "instance", "1.5.0", "d", 5).await;
    report(&pool, &instance_report(Uuid::new_v4())).await;
    let page = dashboard(&pool, "").await;
    assert_eq!(page.status, StatusCode::OK);
    // No absolute URL at all: every script, style and link is the server's own.
    assert!(!page.body.contains("://"), "an absolute URL");
    // The only scripts: two files of ours, and the charts' data (not run).
    let scripts = page.body.matches("<script").count();
    assert_eq!(scripts, 4 + 2, "four data blocks and two files");
    for tag in page.body.split("<script").skip(1) {
        let tag = &tag[..tag.find('>').unwrap()];
        assert!(
            tag.contains(r#"src="/admin/assets/"#) || tag.contains(r#"type="application/json""#),
            "{tag}"
        );
    }
    assert!(!page.body.contains(" style="));
    assert!(!page.body.contains(" onclick="));
}

#[test]
fn a_label_cannot_close_the_script_that_holds_the_data() {
    // Nothing a client sends reaches a data block today: this is what keeps it so
    // for whatever is added later.
    let label = "</script><img src=x onerror=alert(1)>";
    let series = Series {
        x: vec![1],
        lines: vec![(label.to_owned(), vec![2])],
    };
    let json = series.json();
    assert!(!json.contains('<'), "{json}");
    // And it is the same JSON: a reader gets the label back whole.
    let back: Value = serde_json::from_str(&json).unwrap();
    assert_eq!(back["series"][0]["label"], label);
    assert_eq!(back["series"][0]["values"], json!([2]));
}
