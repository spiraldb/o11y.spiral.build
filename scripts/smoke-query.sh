#!/usr/bin/env bash
# Smoke-checks a running query service: readiness, labels, and a log query over the last hour.
#
#   QUERY_URL          query service base URL (default http://localhost:8080)
#   O11Y_QUERY_TOKEN   bearer token (default local-dev-token)
#   QUERY              LogQL query (default {service_name="checkout"} |= "timeout")
set -euo pipefail
QUERY_URL="${QUERY_URL:-http://localhost:8080}"
O11Y_QUERY_TOKEN="${O11Y_QUERY_TOKEN:-local-dev-token}"
default_query='{service_name="checkout"} |= "timeout"'
QUERY="${QUERY:-$default_query}"

get() {
  echo "== $1" >&2
  curl -sS --fail-with-body -H "Authorization: Bearer ${O11Y_QUERY_TOKEN}" "$@"
  echo
}

end_ns="$(date +%s)000000000"
start_ns="$(( $(date +%s) - 3600 ))000000000"

get "${QUERY_URL}/ready"
get "${QUERY_URL}/loki/api/v1/labels"
get -G "${QUERY_URL}/loki/api/v1/query_range" \
  --data-urlencode "query=${QUERY}" \
  --data-urlencode "start=${start_ns}" \
  --data-urlencode "end=${end_ns}" \
  --data-urlencode "limit=20" \
  --data-urlencode "direction=backward"
