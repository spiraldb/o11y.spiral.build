#!/usr/bin/env bash
# Deploys the Loki-compatible query service. Cloud Run IAM is open; the service itself requires
# `Authorization: Bearer $O11Y_QUERY_TOKEN`, which Grafana sends.
#
# Variables: see env.sh (GCP_PROJECT, GCP_REGION, LOGS_IMAGE, LOGS_SA, PUBSUB_TOPIC,
# TAIL_SUBSCRIPTION, TAIL_SUBSCRIPTION_MODE,
# O11Y_APP_CLIENT_ID, O11Y_INSTALLATION_ID, SPIRAL_TOKEN_SECRET, QUERY_TOKEN_SECRET, O11Y_TARGET_PROJECT, O11Y_RETENTION_DAYS,
# O11Y_PROMOTED_ATTRIBUTES), plus
#   QUERY_SERVICE        Cloud Run service name (default o11y-logs-query)
#   QUERY_MAX_INSTANCES  upper bound on instances (default 4)
set -euo pipefail
source "$(dirname "$0")/env.sh"
require_target_project
gc() { gcloud --project="$GCP_PROJECT" --quiet "$@"; }
QUERY_SERVICE="${QUERY_SERVICE:-o11y-logs-query}"
QUERY_MAX_INSTANCES="${QUERY_MAX_INSTANCES:-4}"

gc run deploy "$QUERY_SERVICE" \
  --region="$GCP_REGION" \
  --image="$LOGS_IMAGE" \
  --service-account="$(sa_email "$LOGS_SA")" \
  --port=8080 \
  --set-env-vars="$(logs_env_vars "O11Y_PUBSUB_TOPIC=${PUBSUB_TOPIC}" \
    "O11Y_PUBSUB_TAIL_SUBSCRIPTION=${TAIL_SUBSCRIPTION}" \
    "O11Y_TAIL_SUBSCRIPTION_MODE=${TAIL_SUBSCRIPTION_MODE}")" \
  "$(spiral_identity_secrets_flag "O11Y_QUERY_TOKEN=${QUERY_TOKEN_SECRET}:latest")" \
  --cpu=2 --memory=4Gi --concurrency=40 --min-instances=0 --max-instances="$QUERY_MAX_INSTANCES" \
  --session-affinity --timeout=3600 \
  --allow-unauthenticated

gc run services describe "$QUERY_SERVICE" --region="$GCP_REGION" --format='value(status.url)'
