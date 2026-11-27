#!/usr/bin/env sh
# Every CI check, run natively: `scripts/ci.sh` runs them all (locally); `scripts/ci.sh
# <step>` runs one, as the Woodpecker steps do:
#   lint  formatting, .sqlx/ up to date, clippy (needs the database)
#   test  every test (needs the database)
#   deny  licences, advisories, sources
# Locally it uses the dev environment (scripts/dev.sh); CI sets DATABASE_URL itself.
set -eu
cd "$(dirname "$0")/.."

step=${1:-all}
case "$step" in
all | lint | test | deny) ;;
*)
    echo "usage: scripts/ci.sh [lint|test|deny]" >&2
    exit 2
    ;;
esac

for tool in cargo-deny sqlx; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "$tool is missing: cargo install --locked cargo-deny sqlx-cli --no-default-features --features postgres,rustls" >&2
        exit 1
    fi
done
# Only when the environment doesn't provide DATABASE_URL (CI does).
if [ -z "${DATABASE_URL:-}" ] && [ -f .env ]; then
    set -a
    . ./.env
    set +a
fi

database() {
    : "${DATABASE_URL:?DATABASE_URL is required: run scripts/dev.sh}"
    # The database may still be starting (CI service): retry for up to 30 s.
    attempt=0
    until sqlx migrate run; do
        attempt=$((attempt + 1))
        [ "$attempt" -lt 30 ] || exit 1
        sleep 1
    done
}

if [ "$step" = all ] || [ "$step" = lint ]; then
    database
    cargo fmt --all --check
    cargo sqlx prepare --check -- --all-targets
    cargo clippy --all-targets -- -D warnings
fi
if [ "$step" = all ] || [ "$step" = test ]; then
    database
    cargo test
fi
if [ "$step" = all ] || [ "$step" = deny ]; then
    cargo deny check
fi
echo "CI checks passed ($step)"
