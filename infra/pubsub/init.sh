#!/bin/sh
# Creates the o11y-logs topic and its subscriptions on the Pub/Sub emulator. Idempotent:
# the emulator answers 409 for resources that already exist.
#   PUBSUB_EMULATOR_HOST  emulator host:port (required)
#   O11Y_PUBSUB_PROJECT   project the resources live in (required)
set -eu

base="http://${PUBSUB_EMULATOR_HOST}/v1/projects/${O11Y_PUBSUB_PROJECT}"
topic="projects/${O11Y_PUBSUB_PROJECT}/topics/o11y-logs"

until curl -sf "http://${PUBSUB_EMULATOR_HOST}" >/dev/null; do sleep 1; done

put() {
  code=$(curl -s -o /dev/null -w '%{http_code}' -X PUT -H 'Content-Type: application/json' \
    --data "$2" "$base/$1")
  case "$code" in
    200|409) echo "ok $1 ($code)" ;;
    *) echo "failed $1 ($code)"; exit 1 ;;
  esac
}

put topics/o11y-logs '{}'
put subscriptions/o11y-logs-writer "{\"topic\":\"$topic\",\"ackDeadlineSeconds\":600}"
put subscriptions/o11y-logs-tail "{\"topic\":\"$topic\",\"ackDeadlineSeconds\":60}"
