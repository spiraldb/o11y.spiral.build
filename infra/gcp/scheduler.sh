#!/usr/bin/env bash
# Creates or updates the o11y-retention Cloud Run job and a daily Cloud Scheduler trigger.
#
# Variables: see env.sh (GCP_PROJECT, GCP_REGION, LOGS_IMAGE, LOGS_SA, SCHEDULER_SA,
# SPIRAL_TOKEN_SECRET, O11Y_TARGET_PROJECT, O11Y_RETENTION_DAYS), plus
#   RETENTION_JOB        Cloud Run job name (default o11y-retention)
#   RETENTION_SCHEDULE   cron schedule in UTC (default "15 1 * * *")
set -euo pipefail
source "$(dirname "$0")/env.sh"
require_target_project
gc() { gcloud --project="$GCP_PROJECT" --quiet "$@"; }
RETENTION_JOB="${RETENTION_JOB:-o11y-retention}"
RETENTION_SCHEDULE="${RETENTION_SCHEDULE:-15 1 * * *}"

gc run jobs deploy "$RETENTION_JOB" \
  --region="$GCP_REGION" \
  --image="$LOGS_IMAGE" \
  --service-account="$(sa_email "$LOGS_SA")" \
  --command=python --args=/app/retention.py \
  --set-env-vars="O11Y_TARGET_PROJECT=${O11Y_TARGET_PROJECT},O11Y_RETENTION_DAYS=${O11Y_RETENTION_DAYS}" \
  --set-secrets="SPIRAL_TOKEN=${SPIRAL_TOKEN_SECRET}:latest" \
  --max-retries=1 --task-timeout=15m

gc run jobs add-iam-policy-binding "$RETENTION_JOB" --region="$GCP_REGION" \
  --member="serviceAccount:$(sa_email "$SCHEDULER_SA")" --role=roles/run.invoker >/dev/null

uri="https://run.googleapis.com/v2/projects/${GCP_PROJECT}/locations/${GCP_REGION}/jobs/${RETENTION_JOB}:run"
scheduler_flags=(
  --location="$GCP_REGION"
  --schedule="$RETENTION_SCHEDULE"
  --time-zone=Etc/UTC
  --uri="$uri"
  --http-method=POST
  --oauth-service-account-email="$(sa_email "$SCHEDULER_SA")"
)
if gc scheduler jobs describe "$RETENTION_JOB" --location="$GCP_REGION" >/dev/null 2>&1; then
  gc scheduler jobs update http "$RETENTION_JOB" "${scheduler_flags[@]}"
else
  gc scheduler jobs create http "$RETENTION_JOB" "${scheduler_flags[@]}"
fi
