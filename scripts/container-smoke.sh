#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
temporary=$(mktemp -d)
project="waseemos-test-$(date +%s)-$$"
dc() { docker compose -p "$project" -f compose.yaml -f "$temporary/override.yaml" "$@"; }
cleanup() {
    dc down --volumes --remove-orphans >/dev/null 2>&1 || true
    rm -rf -- "$temporary"
}
trap cleanup EXIT
trap 'exit 130' INT TERM
umask 077
openssl rand -hex 32 > "$temporary/token"
chmod 444 "$temporary/token"
export WASEEMOS_TEST_SECRET="$temporary/token"
export WASEEMOS_HTTP_PORT=0
cat > "$temporary/override.yaml" <<'YAML'
services:
  gateway:
    restart: "no"
secrets:
  gateway_token:
    file: ${WASEEMOS_TEST_SECRET:?test secret missing}
YAML
dc config --quiet
if [ "${WASEEMOS_SMOKE_SKIP_BUILD:-0}" = 1 ]; then
    docker image inspect waseemos-rust:local >/dev/null
else
    dc build gateway
fi
dc up -d --no-build
container=$(dc ps -q gateway)
attempt=0
until [ "$(docker inspect --format '{{.State.Health.Status}}' "$container")" = healthy ]; do
    attempt=$((attempt + 1))
    if [ "$attempt" -ge 60 ]; then dc logs gateway; exit 1; fi
    sleep 2
done
dc exec -T gateway /busybox/sh -c '
    [ "$(id -u)" -eq 65532 ] &&
    [ "$(command -v sh)" = /busybox/sh ] &&
    [ -x /busybox/sh ] &&
    [ -w /workspace ] &&
    [ -w "$WASEEMOS_HOME" ] &&
    [ -r /run/secrets/gateway_token ]
'
port=$(dc port gateway 18789 | sed 's/.*://')
base="http://127.0.0.1:$port"
curl --fail --silent --max-time 5 "$base/api/health" > "$temporary/health"
grep -q '"status":"ok"' "$temporary/health"
curl --fail --silent --max-time 5 -D "$temporary/headers" "$base/" > "$temporary/page"
grep -qi 'x-request-id: [0-9a-f-]' "$temporary/headers"
grep -qi '<!doctype html>' "$temporary/page"
curl --fail --silent --max-time 5 "$base/assets/app.css" > "$temporary/app.css"
cmp crates/waseemos-web/assets/app.css "$temporary/app.css"
status=$(curl --silent --max-time 5 -o "$temporary/unauthorized" -w '%{http_code}' \
    -H 'Content-Type: application/json' --data '{"message":"smoke test"}' "$base/api/chat")
[ "$status" = 401 ]
# Keep the secret out of process arguments.
printf 'Authorization: Bearer %s\n' "$(cat "$temporary/token")" > "$temporary/auth-header"
status=$(curl --silent --max-time 5 -o "$temporary/invalid" -w '%{http_code}' \
    -H "@$temporary/auth-header" -H 'Content-Type: application/json' \
    --data '{"message":""}' "$base/api/chat")
[ "$status" = 400 ]
dc stop gateway
[ "$(docker inspect --format '{{.State.ExitCode}}' "$container")" = 0 ]
dc logs gateway > "$temporary/logs" 2>&1
grep -q 'http_request' "$temporary/logs"
if grep -Fq "$(cat "$temporary/token")" "$temporary/logs"; then
    printf '%s\n' 'Secret appeared in container logs' >&2
    exit 1
fi
printf '%s\n' 'PASS: health, assets, request IDs, auth rejection/acceptance and graceful shutdown.'
