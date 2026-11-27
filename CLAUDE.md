@../docs/CLAUDE.md

# This repo: `stats`

The collector behind `stats.theca.rs`: counts the update checks of instances and computer apps, keeps their daily reports, serves a dashboard. Public, AGPL, mirrored to GitHub (`theca-cloud/stats`), image `thecacloud/stats`. Rust, axum, sqlx, Postgres 18. What it keeps and its API: `README.md`; why: the sprint "Usage statistics" (theca/stats#1).

Run `scripts/dev.sh` first (Postgres on a free port, `.env`, schema); `scripts/ci.sh` is every check; `cargo test` needs the database (`#[sqlx::test]` makes one per test).

- **Never read, store or log the address a request came from.** No `ConnectInfo`, no `X-Forwarded-For`, no request logging layer: the README promises it, and `no_table_holds_an_address` guards the schema.
- **The dashboard runs no inline script or style, and loads nothing from another host** (its content policy, `src/admin.rs`): the charts' data are JSON blocks, the script and the styles are files of `assets/` served from the binary. A change to `assets/dashboard.js` is checked in a real browser (tests can't run it): sign in to a running server with headless Chromium and read `securitypolicyviolation` events and the console, at 1100 and 420 px (a table wider than the screen scrolls in its own box, not the page).
- **argon2 0.6** (RustCrypto) parses with `argon2::password_hash::phc::PasswordHash` and hashes with the `PasswordHasher` trait (`Argon2::default().hash_password(bytes)`); a hash for a test is made with cheap parameters (`Params::new(8, 1, 1, None)`), the server verifies with the hash's own.
- **A day is the UTC date at the database's clock** (`(now() AT TIME ZONE 'UTC')::date` in SQL), never the server's local one; tests move rows back in time with SQL.
- **One migration, rewritten in place before 1.0** (global rules): `sqlx migrate run` fails on a changed checksum once applied, so reset a dev database with `rm -rf data .env` and `scripts/dev.sh`.
- **sqlx 0.9 takes only `&'static str` for `sqlx::query(..)`**: a built string must be wrapped in `sqlx::AssertSqlSafe(..)` (the tests do, for their own SQL); the app uses the `query!` macros, whose `.sqlx/` is committed (`cargo sqlx prepare -- --all-targets`).
- **`COMPOSE_PROJECT_NAME` comes from `.env`** (`theca-stats-<folder>`): a sprint's worktree has the same folder name in every repo.
