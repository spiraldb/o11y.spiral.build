#!/usr/bin/env bash
# Builds infra/Dockerfile.logs with Cloud Build and pushes it to Artifact Registry.
# Variables: see env.sh (GCP_PROJECT, GCP_REGION, AR_REPO, IMAGE_TAG, LOGS_IMAGE).
set -euo pipefail
source "$(dirname "$0")/env.sh"
root="$(cd "$(dirname "$0")/../.." && pwd)"

config="$(mktemp)"
trap 'rm -f "$config"' EXIT
cat >"$config" <<YAML
steps:
  - name: gcr.io/cloud-builders/docker
    args: [build, -f, infra/Dockerfile.logs, -t, "${LOGS_IMAGE}", .]
images: ["${LOGS_IMAGE}"]
YAML

gcloud --project="$GCP_PROJECT" builds submit "$root" --region="$GCP_REGION" --config="$config"
echo "$LOGS_IMAGE"
