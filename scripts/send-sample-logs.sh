#!/usr/bin/env bash
# Sends sample OTLP log records to the local collector with telemetrygen, from a few services
# at different severities.
#
#   N                 records per service and severity (default 100)
#   RATE              records per second per run, 0 = unthrottled (default 0)
#   OTLP_ENDPOINT     collector gRPC endpoint as seen from the container (default otel-collector:4317)
#   DOCKER_NETWORK    network the collector is on (default o11y_default, from infra/docker-compose.yaml)
#   TELEMETRYGEN_IMAGE  telemetrygen image
set -euo pipefail
N="${N:-100}"
RATE="${RATE:-0}"
OTLP_ENDPOINT="${OTLP_ENDPOINT:-otel-collector:4317}"
DOCKER_NETWORK="${DOCKER_NETWORK:-o11y_default}"
TELEMETRYGEN_IMAGE="${TELEMETRYGEN_IMAGE:-ghcr.io/open-telemetry/opentelemetry-collector-contrib/telemetrygen:v0.164.0}"

send() {
  local service="$1" namespace="$2" severity_text="$3" severity_number="$4" route="$5" status="$6" body="$7"
  docker run --rm --network="$DOCKER_NETWORK" "$TELEMETRYGEN_IMAGE" logs \
    --otlp-endpoint="$OTLP_ENDPOINT" --otlp-insecure \
    --logs="$N" --rate="$RATE" \
    --service="$service" \
    --otlp-attributes="k8s.namespace.name=\"$namespace\"" \
    --otlp-attributes='deployment.environment.name="local"' \
    --telemetry-attributes="http.route=\"$route\"" \
    --telemetry-attributes="http.response.status_code=$status" \
    --severity-text="$severity_text" --severity-number="$severity_number" \
    --body="$body"
}

send checkout shop INFO 9 /api/cart 200 "cart updated"
send checkout shop ERROR 17 /api/checkout 500 "payment provider timeout"
send frontend web INFO 9 / 200 "GET / served"
send frontend web WARN 13 /search 429 "rate limited search request"
send inventory shop DEBUG 5 /api/stock 200 "stock level read from cache"
echo "sent $((N * 5)) log records to $OTLP_ENDPOINT"
