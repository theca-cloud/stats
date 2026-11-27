#!/usr/bin/env sh
# Starts the dev environment, writes .env, migrates the database.
# Idempotent: run it as often as needed. Start over: rm -rf data/ .env
set -eu
cd "$(dirname "$0")/.."

if ! command -v sqlx >/dev/null 2>&1; then
    echo "sqlx-cli is missing: cargo install --locked sqlx-cli --no-default-features --features postgres,rustls" >&2
    exit 1
fi

# A host port: the one .env has, else `default` or the next free one (another
# project may hold it), kept in .env from then on.
port() {
    value=$(sed -n "s/^$1=//p" .env 2>/dev/null || true)
    if [ -z "$value" ]; then
        value=$2
        while nc -z 127.0.0.1 "$value" 2>/dev/null; do
            value=$((value + 1))
        done
    fi
    echo "$value"
}
postgres_port=$(port POSTGRES_PORT 5432)
stats_port=$(port STATS_PORT 8080)

# The password is generated once, then reused from .env.
if [ -f .env ]; then
    password=$(sed -n 's/^POSTGRES_PASSWORD=//p' .env)
elif [ -d data/postgres ]; then
    echo "data/postgres exists but .env is missing: its password is lost. Run: rm -rf data/" >&2
    exit 1
else
    password=$(openssl rand -hex 24)
fi
url="postgres://stats:$password@localhost:$postgres_port/stats"

# Compose names its project after the folder, and a sprint's worktree has the same
# folder name in every repo (feat-usage-statistics): the repo goes in front.
project=$(sed -n 's/^COMPOSE_PROJECT_NAME=//p' .env 2>/dev/null || true)
project=${project:-theca-stats-$(basename "$PWD")}

cat >.env <<ENV
# Written by scripts/dev.sh. Ports: edit them here, then run it again.
COMPOSE_PROJECT_NAME=$project
POSTGRES_PORT=$postgres_port
STATS_PORT=$stats_port
POSTGRES_USER=stats
POSTGRES_PASSWORD=$password
POSTGRES_DB=stats
# Read by sqlx's macros at compile time, and by the server and the tests.
DATABASE_URL=$url
LISTEN_ADDR=127.0.0.1:$stats_port
ENV

docker compose up -d --wait
sqlx migrate run
echo "Dev environment ready: Postgres on localhost:$postgres_port, the server on http://127.0.0.1:$stats_port (see .env)"
