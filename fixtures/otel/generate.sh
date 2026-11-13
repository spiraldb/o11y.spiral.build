#!/bin/sh
# Supply a clean checkout of open-telemetry/opentelemetry-proto at v1.9.0.
# No app encoder is involved. PROTOC or the optional second argument selects protoc.
set -eu
proto_root=${1:?usage: generate.sh official-proto-checkout [protoc-path]}
protoc_bin=${2:-${PROTOC:-protoc}}
expected_revision=a8951735f7801e8adfaec5c0ace9262771cfec6e
expected_version='libprotoc 36.2'

actual_version=$("$protoc_bin" --version) || {
 echo "Cannot run protoc: $protoc_bin" >&2
 exit 1
}
if [ "$actual_version" != "$expected_version" ]; then
 echo "Expected $expected_version; got $actual_version. Set PROTOC or pass the protoc path as argument 2." >&2
 exit 1
fi
actual_revision=$(git -C "$proto_root" rev-parse HEAD) || {
 echo 'The schema input must be an official opentelemetry-proto Git checkout.' >&2
 exit 1
}
if [ "$actual_revision" != "$expected_revision" ]; then
 echo "Expected official schema revision $expected_revision; got $actual_revision." >&2
 exit 1
fi
if [ -n "$(git -C "$proto_root" status --porcelain --untracked-files=normal -- opentelemetry/proto)" ]; then
 echo 'Official protobuf schema files must be unmodified and contain no untracked files.' >&2
 exit 1
fi

fixture_root=$(CDPATH="" cd -- "$(dirname -- "$0")" && pwd)
staging_root=$(mktemp -d "$fixture_root/.generate.XXXXXX")
trap 'rm -rf "$staging_root"' EXIT HUP INT TERM
# Compile every fixture successfully before replacing any checked-in output.
for signal in logs metrics trace; do
 name=$signal
 if [ "$signal" = trace ]; then name=traces; fi
 case "$signal" in logs) message=Logs;; metrics) message=Metrics;; trace) message=Trace;; esac
 "$protoc_bin" -I "$proto_root" --encode="opentelemetry.proto.collector.$signal.v1.Export${message}ServiceRequest" "opentelemetry/proto/collector/$signal/v1/${signal}_service.proto" < "$fixture_root/$name.textproto" > "$staging_root/$name.pb"
done
for name in logs metrics traces; do
 mv "$staging_root/$name.pb" "$fixture_root/$name.pb"
done
