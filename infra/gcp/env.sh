# shellcheck shell=bash
# Shared settings for the infra/gcp scripts. Every value can be overridden from the environment.
#
#   GCP_PROJECT             GCP project that hosts the stack (default spiral-o11y)
#   GCP_REGION              region for Cloud Run, Artifact Registry and Scheduler (default us-east4)
#   AR_REPO                 Artifact Registry Docker repository (default o11y)
#   IMAGE_TAG               tag of the logs image to build or deploy (default: git short SHA)
#   LOGS_IMAGE              full logs image reference (derived from the above)
#   COLLECTOR_IMAGE         OpenTelemetry Collector contrib image
#   PUBSUB_TOPIC            topic the collector publishes to (default o11y-logs)
#   WRITER_SUBSCRIPTION     writer subscription (default o11y-logs-writer)
#   TAIL_SUBSCRIPTION       live-tail subscription, or its prefix in per-process mode (default o11y-logs-tail)
#   TAIL_SUBSCRIPTION_MODE  per-process (each query instance creates its own) or fixed (default per-process)
#   TAIL_ROLE               custom role that lets LOGS_SA create its tail subscriptions (default o11yTailSubscriptions)
#   COLLECTOR_SA            service account name for the collector (default o11y-collector)
#   LOGS_SA                 service account name for writer, query and retention (default o11y-logs)
#   SCHEDULER_SA            service account name Cloud Scheduler runs as (default o11y-scheduler)
#   O11Y_APP_CLIENT_ID      client ID (client_...) of the o11y Application in the owner project
#                           o11y-142819, which trusts the LOGS_SA service account's Google identity
#   O11Y_INSTALLATION_ID    installation (inst_...) of that Application the services run as. With both
#                           set (spiral-identity.py prints them), no Spiral secret is mounted.
#   SPIRAL_AUTH_URL         Spiral authorization server (default empty: https://auth.spiraldb.com)
#   SPIRAL_TOKEN_SECRET     Secret Manager secret holding SPIRAL_TOKEN, mounted only without an
#                           installation identity (default o11y-spiral-token)
#   QUERY_TOKEN_SECRET      Secret Manager secret holding O11Y_QUERY_TOKEN (default o11y-query-token)
#   O11Y_TARGET_PROJECT     Spiral Project that receives the day tables (required to deploy)
#   O11Y_RETENTION_DAYS     days of day tables to keep (default 7)
#   O11Y_PROMOTED_ATTRIBUTES  comma-separated OTel record attribute keys to promote (default empty)

GCP_PROJECT="${GCP_PROJECT:-spiral-o11y}"
GCP_REGION="${GCP_REGION:-us-east4}"
AR_REPO="${AR_REPO:-o11y}"
IMAGE_TAG="${IMAGE_TAG:-$(git -C "$(dirname "${BASH_SOURCE[0]}")" rev-parse --short HEAD 2>/dev/null || echo latest)}"
LOGS_IMAGE="${LOGS_IMAGE:-${GCP_REGION}-docker.pkg.dev/${GCP_PROJECT}/${AR_REPO}/logs:${IMAGE_TAG}}"
COLLECTOR_IMAGE="${COLLECTOR_IMAGE:-otel/opentelemetry-collector-contrib:0.164.0}"
PUBSUB_TOPIC="${PUBSUB_TOPIC:-o11y-logs}"
WRITER_SUBSCRIPTION="${WRITER_SUBSCRIPTION:-o11y-logs-writer}"
TAIL_SUBSCRIPTION="${TAIL_SUBSCRIPTION:-o11y-logs-tail}"
TAIL_SUBSCRIPTION_MODE="${TAIL_SUBSCRIPTION_MODE:-per-process}"
TAIL_ROLE="${TAIL_ROLE:-o11yTailSubscriptions}"
COLLECTOR_SA="${COLLECTOR_SA:-o11y-collector}"
LOGS_SA="${LOGS_SA:-o11y-logs}"
SCHEDULER_SA="${SCHEDULER_SA:-o11y-scheduler}"
O11Y_APP_CLIENT_ID="${O11Y_APP_CLIENT_ID:-}"
O11Y_INSTALLATION_ID="${O11Y_INSTALLATION_ID:-}"
SPIRAL_AUTH_URL="${SPIRAL_AUTH_URL:-}"
SPIRAL_TOKEN_SECRET="${SPIRAL_TOKEN_SECRET:-o11y-spiral-token}"
QUERY_TOKEN_SECRET="${QUERY_TOKEN_SECRET:-o11y-query-token}"
O11Y_RETENTION_DAYS="${O11Y_RETENTION_DAYS:-7}"
O11Y_PROMOTED_ATTRIBUTES="${O11Y_PROMOTED_ATTRIBUTES:-}"

sa_email() { echo "$1@${GCP_PROJECT}.iam.gserviceaccount.com"; }

require_target_project() {
  : "${O11Y_TARGET_PROJECT:?set O11Y_TARGET_PROJECT to the Spiral Project that receives the tables}"
}

if [[ -z "$O11Y_APP_CLIENT_ID" && -n "$O11Y_INSTALLATION_ID" ]] \
  || [[ -n "$O11Y_APP_CLIENT_ID" && -z "$O11Y_INSTALLATION_ID" ]]; then
  echo "set both O11Y_APP_CLIENT_ID and O11Y_INSTALLATION_ID, or neither" >&2
  exit 1
fi

# True when the services authenticate to Spiral as the app's installation rather than with a
# stored token.
uses_installation_identity() { [[ -n "$O11Y_APP_CLIENT_ID" ]]; }

# Cloud Run --set-env-vars value. `^@^` switches the list delimiter so values may contain commas.
# Carries the installation identity when the services run as the installation: gcloud accepts
# one --set-env-vars flag, so the Spiral identity shares this value.
logs_env_vars() {
  local vars="^@^O11Y_TARGET_PROJECT=${O11Y_TARGET_PROJECT}@O11Y_RETENTION_DAYS=${O11Y_RETENTION_DAYS}"
  vars+="@O11Y_PROMOTED_ATTRIBUTES=${O11Y_PROMOTED_ATTRIBUTES}@O11Y_PUBSUB_PROJECT=${GCP_PROJECT}"
  if uses_installation_identity; then
    vars+="@O11Y_APP_CLIENT_ID=${O11Y_APP_CLIENT_ID}@O11Y_INSTALLATION_ID=${O11Y_INSTALLATION_ID}"
    if [[ -n "$SPIRAL_AUTH_URL" ]]; then vars+="@SPIRAL_AUTH_URL=${SPIRAL_AUTH_URL}"; fi
  fi
  local extra
  for extra in "$@"; do vars+="@${extra}"; done
  echo "$vars"
}

# The single Cloud Run secrets flag: SPIRAL_TOKEN from SPIRAL_TOKEN_SECRET unless the services run
# as the installation, plus any extra NAME=secret:version mappings given as arguments. gcloud
# accepts one --set-secrets flag and it replaces every mounted secret; with nothing to mount this
# returns --clear-secrets, so a redeploy onto the installation drops a previously mounted
# SPIRAL_TOKEN.
spiral_identity_secrets_flag() {
  local mappings=()
  if ! uses_installation_identity; then mappings+=("SPIRAL_TOKEN=${SPIRAL_TOKEN_SECRET}:latest"); fi
  mappings+=("$@")
  if ((${#mappings[@]} == 0)); then echo --clear-secrets; return; fi
  local IFS=,
  echo "--set-secrets=${mappings[*]}"
}
