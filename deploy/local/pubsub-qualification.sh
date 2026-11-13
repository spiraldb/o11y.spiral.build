#!/usr/bin/env bash
set -euo pipefail

# Runs the ignored Pub/Sub emulator tests against a disposable emulator:
#
#   deploy/local/pubsub-qualification.sh              # cargo test of the emulator tests
#   deploy/local/pubsub-qualification.sh COMMAND...   # COMMAND, with O11Y_TEST_PUBSUB_EMULATOR set
#   deploy/local/pubsub-qualification.sh --pull       # only pull the emulator image
cd "$(dirname "$0")/../.."
image="gcr.io/google.com/cloudsdktool/google-cloud-cli@sha256:c3b114528245d315af73d92d95d8e2fed9747ce29003ad46232f22b4542da036"
if [[ "${1:-}" == --pull ]]; then
  docker pull --quiet "$image" >/dev/null
  exit
fi
if (( $# == 0 )); then
  set -- cargo test --locked --workspace --lib pubsub_emulator -- --ignored
fi
emulator=$(docker run --detach --rm --publish 127.0.0.1::8085 "$image" \
  gcloud beta emulators pubsub start --host-port=0.0.0.0:8085 --project=o11y-emulator)
trap 'docker stop "$emulator" >/dev/null 2>&1 || true' EXIT

address=$(docker port "$emulator" 8085/tcp)
endpoint="http://$address"
for ((attempt = 0; attempt < 40; attempt++)); do
  if curl --silent --max-time 1 --output /dev/null "$endpoint"; then
    O11Y_TEST_PUBSUB_EMULATOR="$endpoint" "$@"
    exit
  fi
  sleep 0.5
done

docker logs "$emulator" >&2
echo "Pub/Sub emulator did not become ready" >&2
exit 1
