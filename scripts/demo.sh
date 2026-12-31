#!/usr/bin/env bash
# The standalone demo stack has no production volumes or connection settings.
set -euo pipefail
cd "$(dirname "$0")/.."
stack=(docker compose -p portfolio-demo -f compose.demo.yml)
case "${1:-}" in
  "") build=--build ;;
  --no-build) build=--no-build ;;
  *) echo "Usage: $0 [--no-build]" >&2; exit 2 ;;
esac
"${stack[@]}" up "$build" -d
base=http://127.0.0.1:8082
for _ in {1..60}; do
  if curl -fs "$base/readyz" >/dev/null; then break; fi
  sleep 1
done
curl -fsS "$base/readyz" >/dev/null
ids=$("${stack[@]}" exec -T demo-db psql -X -qAt -U postgres -d portfolio_demo -v ON_ERROR_STOP=1 < scripts/demo-data.sql)
while IFS='|' read -r kind id; do
  [[ -n "$id" ]] || continue
  [[ "$id" =~ ^[0-9]+$ ]] || exit 1
  case "$kind" in
    partial) route=payment-receipts ;;
    full) route=receipts ;;
    *) echo "Unexpected demo document kind: $kind" >&2; exit 1 ;;
  esac
  status=$(curl -fsS -o /dev/null -w '%{http_code}' -H "Origin: $base" -d '' "$base/$route/$id")
  if [[ "$status" != 303 ]]; then
    echo "Expected HTTP 303 when issuing demo $kind document $id, got $status" >&2
    exit 1
  fi
done <<< "$ids"
echo "Demo ready at $base"
