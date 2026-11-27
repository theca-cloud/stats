# theca-stats

The collector behind `stats.theca.rs`: it counts the update checks of Theca's instances and computer apps, keeps the daily reports of the installations whose usage statistics are on, and erases an installation when asked. The code is public so that anyone can read what is kept.

## What it keeps

Nothing here is ever linked to an IP address: the server never reads the address a request came from, and no table has a column that could hold one (a test reads the schema for it).

- **Update checks** (`check_count`): per day, component (`instance` or `computer`), version, system (`os`, `arch`, `package`) and three flags (the first check of its day, ISO week, month), how many checks came in. No id: an installation that has its usage statistics off still counts here, as one number among others, and counts nothing at all if it turned its update check off.
- **Reports** (`installation`, `report`): an installation that has its usage statistics on sends, once a day, a random id of its own, its version and system, and a handful of numbers rounded into buckets (`1`, `2-10`, `11-100`...: never exact), no name, no URL, no file. A second report the same day replaces the first. A report is kept for 13 months; an installation that has sent none for 13 months is forgotten with all its reports.
- **Departures** (`departure`): an installation erased on request (`DELETE /v1/installation/<id>`, sent once when the user turns the statistics off) leaves one number behind, without its id: its last version and how long it had reported, in buckets.

Whoever knows an installation's id can have its data erased. The settings of an instance and of a computer app show it.

## API

`/v1` changes only for a breaking change.

| Request | Does |
|---|---|
| `GET /v1/check/instance?version=&os=&arch=&package=&new=` | Counts an update check of an instance, answers `{"latest": "1.5.0", "url": ...}`: the newest release tag of the CE on GitHub, read every hour (`null` until the first read). `version` is a semantic version; `os`, `arch` and `package` are from a list, anything else is stored as `other`; `new` holds `d`, `w`, `m`. |
| `GET /v1/check/computer?...` | Counts an update check of a computer app, answers 302 to the manifest of its latest release on GitHub. |
| `POST /v1/report` | Stores a report: `{uuid, component, version, os, arch, package, counts}`, at most 16 KB, `counts` with the keys its component knows, each in its buckets. A key it doesn't know is dropped, a value outside its buckets is refused (400). Answers 204. |
| `DELETE /v1/installation/{uuid}` | Erases the installation and its reports, counts one departure. Answers 204, an unknown id too. |
| `GET /health` | 200 while the database answers, else 503. |

## The dashboard

`/admin` shows the numbers behind one password: the installations active per day, week and month (from the update checks), arrivals and departures per month, the versions and systems in use, what the reports say (each installation counted once, by its latest report), an estimate of the clients per kind. A component and a period (30, 90 or 365 days) filter it.

The password is checked against an argon2id hash read from the file `ADMIN_PASSWORD_FILE` names (a PHC string: `$argon2id$v=19$...`; the file never holds the password, and anything else is refused at start). A good login opens a session, a random string kept in memory and sent as a cookie (`HttpOnly`, `Secure`, `SameSite=Strict`, `Path=/admin`, 7 days): a restart signs everyone out. The pages load only their own scripts and styles, under a content policy with no inline script or style; the charts are [uPlot](https://github.com/leeoniya/uPlot) 1.6.32 (MIT, `assets/uPlot.LICENSE`), drawn from JSON blocks in the page.

## Running it

```
scripts/dev.sh      # Postgres in Docker, .env, the schema
cargo run           # the server, on LISTEN_ADDR (default 0.0.0.0:8080)
scripts/ci.sh       # fmt, sqlx, clippy, tests, cargo-deny: what CI runs
```

Configuration is by environment: `DATABASE_URL` (or `DATABASE_URL__FILE`, a file holding it), `ADMIN_PASSWORD_FILE` (required: the dashboard's argon2id hash), `LISTEN_ADDR`, and the two places the checks' answers come from, `CE_TAGS_URL` (GitHub's tags of `theca-cloud/ce`) and `COMPUTER_MANIFEST_URL` (the latest computer release's `latest.json`), both http(s) URLs with those defaults. The image's healthcheck is `theca-stats healthcheck`.

## Licence

AGPL-3.0-only.
