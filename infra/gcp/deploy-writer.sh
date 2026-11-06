#!/usr/bin/env bash
# Deploys the writer: exactly one instance per target project (serial commits are the safe mode).
# Uses a Cloud Run worker pool when gcloud supports it, else a single-instance Cloud Run service
# with internal ingress and always-allocated CPU.
#
# Variables: see env.sh (GCP_PROJECT, GCP_REGION, LOGS_IMAGE, LOGS_SA, WRITER_SUBSCRIPTION,
# O11Y_APP_CLIENT_ID, O11Y_INSTALLATION_ID, SPIRAL_TOKEN_SECRET, O11Y_TARGET_PROJECT, O11Y_RETENTION_DAYS, O11Y_PROMOTED_ATTRIBUTES), plus
#   WRITER_NAME   worker pool or service name (default o11y-logs-writer)
set -euo pipefail
source "$(dirname "$0")/env.sh"
require_target_project
gc() { gcloud --project="$GCP_PROJECT" --quiet "$@"; }
WRITER_NAME="${WRITER_NAME:-o11y-logs-writer}"

common=(
  --region="$GCP_REGION"
  --image="$LOGS_IMAGE"
  --service-account="$(sa_email "$LOGS_SA")"
  --set-env-vars="$(logs_env_vars "O11Y_PUBSUB_SUBSCRIPTION=${WRITER_SUBSCRIPTION}")"
  "$(spiral_identity_secrets_flag)"
  --cpu=2 --memory=4Gi
)

if gcloud run worker-pools --help >/dev/null 2>&1; then
  gc run worker-pools deploy "$WRITER_NAME" "${common[@]}" \
    --instances=1 \
    --command=python --args=-m,o11y_logs.writer
else
  # A Cloud Run service must answer on $PORT; serve a trivial health endpoint beside the writer.
  health='import http.server as h,os,runpy,threading
s=h.ThreadingHTTPServer(("",int(os.environ["PORT"])),type("H",(h.BaseHTTPRequestHandler,),{"do_GET":lambda r:(r.send_response(200),r.end_headers())}))
threading.Thread(target=s.serve_forever,daemon=True).start()
runpy.run_module("o11y_logs.writer",run_name="__main__")'
  gc run deploy "$WRITER_NAME" "${common[@]}" \
    --min-instances=1 --max-instances=1 --no-cpu-throttling \
    --ingress=internal --no-allow-unauthenticated \
    --command=python --args="^|^-c|${health}"
fi
