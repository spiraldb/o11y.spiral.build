#!/usr/bin/env bash
# Deploys the OTLP gateway as a Cloud Run service from the stock collector-contrib image, with
# infra/collector/gateway.yaml mounted from Secret Manager.
#
# v0 serves OTLP/HTTP only, on port 4318. Cloud Run exposes one port per service; OTLP/gRPC
# needs a second service deployed with --use-http2 and --port=4317.
#
# Variables: see env.sh (GCP_PROJECT, GCP_REGION, COLLECTOR_IMAGE, COLLECTOR_SA), plus
#   COLLECTOR_SERVICE          Cloud Run service name (default o11y-collector)
#   COLLECTOR_CONFIG_SECRET    secret holding gateway.yaml (default o11y-collector-config)
#   COLLECTOR_ALLOW_UNAUTHENTICATED  true to accept OTLP without a Google ID token (default false)
set -euo pipefail
source "$(dirname "$0")/env.sh"
gc() { gcloud --project="$GCP_PROJECT" --quiet "$@"; }
COLLECTOR_SERVICE="${COLLECTOR_SERVICE:-o11y-collector}"
COLLECTOR_CONFIG_SECRET="${COLLECTOR_CONFIG_SECRET:-o11y-collector-config}"
COLLECTOR_ALLOW_UNAUTHENTICATED="${COLLECTOR_ALLOW_UNAUTHENTICATED:-false}"
config="$(dirname "$0")/../collector/gateway.yaml"

gc secrets describe "$COLLECTOR_CONFIG_SECRET" >/dev/null 2>&1 \
  || gc secrets create "$COLLECTOR_CONFIG_SECRET" --replication-policy=automatic
gc secrets versions add "$COLLECTOR_CONFIG_SECRET" --data-file="$config" >/dev/null
gc secrets add-iam-policy-binding "$COLLECTOR_CONFIG_SECRET" \
  --member="serviceAccount:$(sa_email "$COLLECTOR_SA")" --role=roles/secretmanager.secretAccessor >/dev/null

if [[ "$COLLECTOR_ALLOW_UNAUTHENTICATED" == true ]]; then auth=--allow-unauthenticated
else auth=--no-allow-unauthenticated; fi

gc run deploy "$COLLECTOR_SERVICE" \
  --region="$GCP_REGION" \
  --image="$COLLECTOR_IMAGE" \
  --service-account="$(sa_email "$COLLECTOR_SA")" \
  --port=4318 \
  --args=--config=/etc/o11y/gateway.yaml \
  --set-secrets=/etc/o11y/gateway.yaml="${COLLECTOR_CONFIG_SECRET}:latest" \
  --set-env-vars="O11Y_PUBSUB_PROJECT=${GCP_PROJECT}" \
  --cpu=1 --memory=1Gi --concurrency=200 --min-instances=1 --max-instances=10 \
  --no-cpu-throttling \
  "$auth"

gc run services describe "$COLLECTOR_SERVICE" --region="$GCP_REGION" --format='value(status.url)'
