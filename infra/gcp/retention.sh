#!/usr/bin/env bash
# Drops day tables older than O11Y_RETENTION_DAYS from the target Spiral Project, by hand.
# The scheduled run is the o11y-retention Cloud Run job (scheduler.sh), which runs the same
# retention.py from the logs image.
#
# The Spiral CLI has no table drop command, so this runs retention.py with the logs package.
# Dropping a table unbinds it; on a customer bucket, gcs-lifecycle.json removes its files.
#
# Variables: O11Y_TARGET_PROJECT (required), O11Y_RETENTION_DAYS (default 7),
# O11Y_RETENTION_SCAN_DAYS (default 90), O11Y_RETENTION_SIGNALS (default logs),
# O11Y_RETENTION_DRY_RUN (1 to list only), O11Y_SCANDAL_URL (default hosted; empty for
# embedded), SPIRAL_TOKEN (or a saved `spiral login`), or O11Y_APP_CLIENT_ID and
# O11Y_INSTALLATION_ID on a GCP host to run as the installation.
set -euo pipefail
: "${O11Y_TARGET_PROJECT:?set O11Y_TARGET_PROJECT}"
root="$(cd "$(dirname "$0")/../.." && pwd)"
exec uv run --project "$root" --package spiral-o11y-logs python "$root/infra/gcp/retention.py"
