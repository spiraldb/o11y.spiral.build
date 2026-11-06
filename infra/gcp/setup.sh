#!/usr/bin/env bash
# One-time project setup: APIs, Pub/Sub, Artifact Registry, service accounts, secrets.
# Safe to re-run. Variables: see env.sh (GCP_PROJECT, GCP_REGION, AR_REPO, PUBSUB_TOPIC,
# WRITER_SUBSCRIPTION, TAIL_SUBSCRIPTION, TAIL_SUBSCRIPTION_MODE, TAIL_ROLE, COLLECTOR_SA, LOGS_SA, SCHEDULER_SA,
# SPIRAL_TOKEN_SECRET, QUERY_TOKEN_SECRET).
set -euo pipefail
source "$(dirname "$0")/env.sh"
gc() { gcloud --project="$GCP_PROJECT" --quiet "$@"; }

gc services enable run.googleapis.com pubsub.googleapis.com artifactregistry.googleapis.com \
  cloudbuild.googleapis.com cloudscheduler.googleapis.com secretmanager.googleapis.com

gc pubsub topics describe "$PUBSUB_TOPIC" >/dev/null 2>&1 || gc pubsub topics create "$PUBSUB_TOPIC"

ensure_subscription() {
  local name="$1"; shift
  if gc pubsub subscriptions describe "$name" >/dev/null 2>&1; then
    gc pubsub subscriptions update "$name" "$@"
  else
    gc pubsub subscriptions create "$name" --topic="$PUBSUB_TOPIC" "$@"
  fi
}
ensure_subscription "$WRITER_SUBSCRIPTION" --ack-deadline=600 --message-retention-duration=7d \
  --expiration-period=never
if [[ "$TAIL_SUBSCRIPTION_MODE" == fixed ]]; then
  ensure_subscription "$TAIL_SUBSCRIPTION" --ack-deadline=60 --message-retention-duration=10m \
    --expiration-period=never
fi

gc artifacts repositories describe "$AR_REPO" --location="$GCP_REGION" >/dev/null 2>&1 \
  || gc artifacts repositories create "$AR_REPO" --location="$GCP_REGION" --repository-format=docker

for sa in "$COLLECTOR_SA" "$LOGS_SA" "$SCHEDULER_SA"; do
  gc iam service-accounts describe "$(sa_email "$sa")" >/dev/null 2>&1 \
    || gc iam service-accounts create "$sa" --display-name="$sa"
done

gc pubsub topics add-iam-policy-binding "$PUBSUB_TOPIC" \
  --member="serviceAccount:$(sa_email "$COLLECTOR_SA")" --role=roles/pubsub.publisher >/dev/null
gc pubsub subscriptions add-iam-policy-binding "$WRITER_SUBSCRIPTION" \
  --member="serviceAccount:$(sa_email "$LOGS_SA")" --role=roles/pubsub.subscriber >/dev/null
if [[ "$TAIL_SUBSCRIPTION_MODE" == fixed ]]; then
  gc pubsub subscriptions add-iam-policy-binding "$TAIL_SUBSCRIPTION" \
    --member="serviceAccount:$(sa_email "$LOGS_SA")" --role=roles/pubsub.subscriber >/dev/null
else
  # Each query instance creates, pulls and deletes its own tail subscription. This custom role
  # grants only that, instead of roles/pubsub.editor.
  tail_permissions=pubsub.subscriptions.create,pubsub.subscriptions.delete
  tail_permissions+=,pubsub.subscriptions.consume,pubsub.subscriptions.get
  tail_permissions+=,pubsub.topics.attachSubscription
  if gc iam roles describe "$TAIL_ROLE" >/dev/null 2>&1; then
    gc iam roles update "$TAIL_ROLE" --permissions="$tail_permissions" >/dev/null
  else
    gc iam roles create "$TAIL_ROLE" --title="o11y live-tail subscriptions" \
      --permissions="$tail_permissions" >/dev/null
  fi
  gc projects add-iam-policy-binding "$GCP_PROJECT" --condition=None \
    --member="serviceAccount:$(sa_email "$LOGS_SA")" \
    --role="projects/${GCP_PROJECT}/roles/${TAIL_ROLE}" >/dev/null
fi

# SPIRAL_TOKEN_SECRET is the fallback Spiral identity, mounted only without an installation
# identity; deployed services normally run as the app's installation and read no stored token.
for secret in "$SPIRAL_TOKEN_SECRET" "$QUERY_TOKEN_SECRET"; do
  gc secrets describe "$secret" >/dev/null 2>&1 \
    || gc secrets create "$secret" --replication-policy=automatic
  gc secrets add-iam-policy-binding "$secret" \
    --member="serviceAccount:$(sa_email "$LOGS_SA")" --role=roles/secretmanager.secretAccessor >/dev/null
done

if ! gc secrets versions describe latest --secret="$QUERY_TOKEN_SECRET" >/dev/null 2>&1; then
  openssl rand -hex 32 | tr -d '\n' | gc secrets versions add "$QUERY_TOKEN_SECRET" --data-file=-
fi

if ! uses_installation_identity \
  && ! gc secrets versions describe latest --secret="$SPIRAL_TOKEN_SECRET" >/dev/null 2>&1; then
  echo "Set O11Y_APP_CLIENT_ID and O11Y_INSTALLATION_ID (infra/gcp/spiral-identity.py), or add a" >&2
  echo "fallback Spiral token before deploying:" >&2
  echo "  printf %s \"\$SPIRAL_TOKEN\" | gcloud --project=$GCP_PROJECT secrets versions add $SPIRAL_TOKEN_SECRET --data-file=-" >&2
fi
