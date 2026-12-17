#!/usr/bin/env bash
set -euo pipefail

# Use disposable databases and an isolated home so UI tests cannot touch the
# user's saved connections, query history, or other application state.
harbor_test_root=$(mktemp -d)
harbor_cargo_home=${CARGO_HOME:-"$HOME/.cargo"}
harbor_rustup_home=${RUSTUP_HOME:-"$HOME/.rustup"}
harbor_container=
cleanup_harbor_test() {
    if [[ -n "$harbor_container" ]]; then
        docker stop "$harbor_container" >/dev/null || true
    fi
    rm -rf "$harbor_test_root"
}
trap cleanup_harbor_test EXIT

for harbor_image in mysql:8.0 mariadb:11.4; do
    harbor_password=$(openssl rand -hex 16)
    harbor_container=$(docker run --rm -d \
        -e MYSQL_ROOT_PASSWORD="$harbor_password" \
        -e MYSQL_ROOT_HOST=% -e MYSQL_DATABASE=harbor_test \
        -p 127.0.0.1::3306 "$harbor_image")
    harbor_port=$(docker port "$harbor_container" 3306/tcp | sed 's/.*://')
    harbor_ready=false
    for ((harbor_attempt=0; harbor_attempt<90; harbor_attempt++)); do
        if docker exec "$harbor_container" sh -c '"$(command -v mariadb-admin || command -v mysqladmin)" ping -h 127.0.0.1 -uroot -p"$MYSQL_ROOT_PASSWORD" --silent' >/dev/null 2>&1; then
            harbor_ready=true
            break
        fi
        sleep 1
    done
    if [[ "$harbor_ready" != true ]]; then
        printf 'Database did not become ready: %s\n' "$harbor_image" >&2
        exit 1
    fi
    printf 'Testing GPUI with %s\n' "$harbor_image"
    MYSQL_TEST_URL="mysql://root:$harbor_password@127.0.0.1:$harbor_port/harbor_test" \
        HOME="$harbor_test_root" CARGO_HOME="$harbor_cargo_home" RUSTUP_HOME="$harbor_rustup_home" \
        cargo test --locked --workspace -- --ignored --skip postgres
    docker stop "$harbor_container" >/dev/null
    harbor_container=
done

harbor_password=$(openssl rand -hex 16)
harbor_container=$(docker run --rm -d \
    -e POSTGRES_PASSWORD="$harbor_password" -e POSTGRES_DB=harbor_test \
    -p 127.0.0.1::5432 postgres:17-alpine)
harbor_port=$(docker port "$harbor_container" 5432/tcp | sed 's/.*://')
for ((harbor_attempt=0; harbor_attempt<90; harbor_attempt++)); do
    if docker exec "$harbor_container" pg_isready -q -h 127.0.0.1 -U postgres -d harbor_test; then
        break
    fi
    sleep 1
done
if ((harbor_attempt == 90)); then
    printf 'PostgreSQL did not become ready.\n' >&2
    exit 1
fi
printf 'Testing PostgreSQL 17\n'
POSTGRES_TEST_URL="postgresql://postgres:$harbor_password@127.0.0.1:$harbor_port/harbor_test" \
    HOME="$harbor_test_root" CARGO_HOME="$harbor_cargo_home" RUSTUP_HOME="$harbor_rustup_home" \
    cargo test --locked --workspace postgres -- --ignored
