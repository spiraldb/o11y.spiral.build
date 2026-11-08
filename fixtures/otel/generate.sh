#!/bin/sh
# Supply a checkout of open-telemetry/opentelemetry-proto at v1.9.0
# (a8951735f7801e8adfaec5c0ace9262771cfec6e). No app encoder is involved.
set -eu
proto_root=${1:?official opentelemetry-proto checkout required}
fixture_root=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
for signal in logs metrics trace; do
 name=$signal
 if [ "$signal" = trace ]; then name=traces; fi
 case "$signal" in logs) message=Logs;; metrics) message=Metrics;; trace) message=Trace;; esac
 protoc -I "$proto_root" --encode="opentelemetry.proto.collector.$signal.v1.Export${message}ServiceRequest" "opentelemetry/proto/collector/$signal/v1/${signal}_service.proto" < "$fixture_root/$name.textproto" > "$fixture_root/$name.pb"
done
