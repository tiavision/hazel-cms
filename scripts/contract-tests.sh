#!/usr/bin/env bash
# Runs Schemathesis against both OpenAPI specs of a freshly started standalone server, validates
# both specs with openapi-spec-validator, and runs the official MCP client against /mcp
# (scripts/mcp-client; skipped when its node_modules are missing: `npm ci` there first).
#
#   scripts/contract-tests.sh            # uses `st` and `openapi-spec-validator` from PATH
#   MAX_EXAMPLES=200 scripts/contract-tests.sh
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
work="$(mktemp -d)"
port="${PORT:-8765}"
max_examples="${MAX_EXAMPLES:-100}"
bin="${HAZEL_BIN:-$root/target/debug/hazel-cms}"

if [[ ! -x "$bin" ]]; then
  cargo build --manifest-path "$root/Cargo.toml" -p hazel-cms-server
fi

export HAZEL_CMS__DATA_DIR="$work/data" HAZEL_CMS__MODELS_DIR="$root/models" HAZEL_CMS__MCP__ENABLED=true
export HAZEL_CMS__MCP__WRITE_DRAFTS=true
# The admin API needs a key (or a session); this one may do everything a key can.
key=$("$bin" api-key create --name contract-tests \
  --scope read:public --scope read:drafts --scope 'write:*' 2>/dev/null)
auth="Authorization: Bearer $key"

HAZEL_LISTEN="127.0.0.1:$port" "$bin" serve >"$work/server.log" 2>&1 &
server=$!
trap 'kill $server 2>/dev/null || true; rm -rf "$work"' EXIT

base="http://127.0.0.1:$port"
for _ in $(seq 1 50); do
  curl -sf "$base/api/v1/openapi.json" >/dev/null && break
  sleep 0.2
done

# Seed published content, so the public API's tests reach real entries, not only 404s.
json=(-sf -H "content-type: application/json" -H "$auth")
page=$(curl "${json[@]}" -X POST "$base/admin/api/collections/pages/entries" \
  -d '{"data":{"title":"Guides","summary":"How-tos","body":"# Guides","tags":["docs"]}}')
id=$(printf '%s' "$page" | sed -E 's/^\{"id":"([^"]+)".*/\1/')
curl "${json[@]}" -X POST "$base/admin/api/collections/pages/entries/$id/publish" >/dev/null
child=$(curl "${json[@]}" -X POST "$base/admin/api/collections/pages/entries" \
  -d "{\"data\":{\"title\":\"Setup\"},\"parent_id\":\"$id\"}")
child_id=$(printf '%s' "$child" | sed -E 's/^\{"id":"([^"]+)".*/\1/')
curl "${json[@]}" -X POST "$base/admin/api/collections/pages/entries/$child_id/publish" >/dev/null
curl "${json[@]}" -X POST "$base/admin/api/collections/pages/entries/$id/comments" -d '{"body":"Which ones?","field":"title"}' >/dev/null
curl "${json[@]}" -X PUT "$base/admin/api/singletons/settings" -d '{"data":{"site_title":"Docs"}}' >/dev/null
curl "${json[@]}" -X POST "$base/admin/api/singletons/settings/publish" >/dev/null

curl -sf "$base/api/v1/openapi.json" >"$work/public.json"
curl -sf -H "$auth" "$base/admin/api/openapi.json" >"$work/admin.json"
openapi-spec-validator "$work/public.json" "$work/admin.json"

cd "$root"
status=0
# Before Schemathesis, which changes and deletes the seeded pages.
if [[ -d "$root/scripts/mcp-client/node_modules" ]]; then
  echo "== MCP client (TypeScript SDK)"
  node "$root/scripts/mcp-client/check.mjs" "$base" "$key" || status=1
else
  echo "== MCP client skipped (run npm ci in scripts/mcp-client)"
fi
for spec in api/v1 admin/api; do
  echo "== Schemathesis: /$spec/openapi.json"
  # The event streams never end, so they have tests of their own (crates/hazel-cms/tests/events.rs).
  st run "$base/$spec/openapi.json" --url "$base" --checks all -H "$auth" \
    --exclude-path-regex '/events$' \
    --max-examples "$max_examples" --suppress-health-check all || status=1
done
if [[ $status -ne 0 ]]; then
  echo "--- server log"; tail -50 "$work/server.log"
fi
exit $status
