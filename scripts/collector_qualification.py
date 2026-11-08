# /// script
# requires-python = ">=3.12"
# dependencies = ["opentelemetry-proto==1.38.0"]
# ///
"""Real Collector restart/retry qualification against a private OTLP protocol fixture."""

from __future__ import annotations

import argparse
import hashlib
import json
import tempfile
import time
import urllib.error
import urllib.request
import uuid
from collections.abc import Callable
from pathlib import Path
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from opentelemetry.proto.collector.logs.v1.logs_service_pb2 import ExportLogsServiceRequest
    from opentelemetry.proto.collector.metrics.v1.metrics_service_pb2 import (
        ExportMetricsServiceRequest,
    )
    from opentelemetry.proto.collector.trace.v1.trace_service_pb2 import ExportTraceServiceRequest

from integration import OWNER, ROOT, compose, owned_resources

SIGNALS = ("logs", "metrics", "traces")
MARKER = "o11y.qualification.request_id"
RESOURCE_FIELD = {
    "logs": "resource_logs",
    "metrics": "resource_metrics",
    "traces": "resource_spans",
}


def start() -> Path:
    token = uuid.uuid4().hex
    state = Path(tempfile.mkdtemp(prefix="o11y-collector-"))
    state.chmod(0o700)
    (state / "target").mkdir()
    labels = {OWNER: token}
    config = {
        "services": {
            "collector": {
                "image": "otel/opentelemetry-collector-contrib:0.139.0",
                # Named volume is initially root-owned. This local fixture is isolated.
                "user": "0:0",
                "command": ["--config=/etc/otelcol/local.yaml"],
                "environment": {"O11Y_INTAKE_ENDPOINT": "http://target:4318"},
                "volumes": [
                    f"{ROOT / 'deploy/local/collector-resilient.yaml'}:/etc/otelcol/local.yaml:ro",
                    "collector:/var/lib/otelcol",
                ],
                "ports": ["127.0.0.1::4317", "127.0.0.1::4318", "127.0.0.1::13133"],
                "labels": labels,
            },
            "target": {
                "image": "python:3.12.12-alpine3.22",
                "command": ["python", "/target.py"],
                "volumes": [
                    f"{ROOT / 'deploy/local/otlp-fixture-target.py'}:/target.py:ro",
                    f"{state / 'target'}:/state",
                ],
                "labels": labels,
            },
        },
        "volumes": {"collector": {"labels": labels}},
        "networks": {"default": {"labels": labels}},
    }
    content = json.dumps(config, indent=2).encode()
    (state / "compose.json").write_bytes(content)
    (state / "manifest.json").write_text(
        json.dumps(
            {
                "token": token,
                "project": f"o11y-local-{token}",
                "compose_sha256": hashlib.sha256(content).hexdigest(),
            },
            indent=2,
        )
        + "\n"
    )
    print(state, flush=True)  # noqa: T201
    if owned_resources(state):
        raise ValueError("refusing existing project namespace")
    compose(state, "config", "--quiet")
    compose(state, "up", "-d", "--wait", "--wait-timeout", "90")
    return state


def origin(state: Path, port: int) -> str:
    mapped = compose(state, "port", "collector", str(port)).rsplit(":", 1)[1]
    return f"http://127.0.0.1:{mapped}"


def wait_until(check: Callable[[], bool], description: str) -> None:
    deadline = time.monotonic() + 45
    while time.monotonic() < deadline:
        try:
            if check():
                return
        except (OSError, urllib.error.URLError):
            pass
        time.sleep(0.25)
    raise RuntimeError(f"timed out: {description}")


def healthy(url: str) -> bool:
    with urllib.request.urlopen(url, timeout=2) as response:
        return response.status == 200


def send(url: str, signal: str, payload: bytes) -> int:
    from opentelemetry.proto.collector.logs.v1.logs_service_pb2 import ExportLogsServiceResponse
    from opentelemetry.proto.collector.metrics.v1.metrics_service_pb2 import (
        ExportMetricsServiceResponse,
    )
    from opentelemetry.proto.collector.trace.v1.trace_service_pb2 import ExportTraceServiceResponse

    response_type = {
        "logs": ExportLogsServiceResponse,
        "metrics": ExportMetricsServiceResponse,
        "traces": ExportTraceServiceResponse,
    }[signal]
    request = urllib.request.Request(
        f"{url}/v1/{signal}",
        data=payload,
        headers={"Content-Type": "application/x-protobuf"},
    )
    try:
        with urllib.request.urlopen(request, timeout=5) as response:
            result = response_type.FromString(response.read())
            # An explicitly present empty partial_success message is also full success.
            if result.partial_success.SerializeToString() != b"":
                raise AssertionError("OTLP response reports partial success")
            return response.status
    except urllib.error.HTTPError as error:
        return error.code


def decode(
    signal: str, payload: bytes
) -> ExportLogsServiceRequest | ExportMetricsServiceRequest | ExportTraceServiceRequest:
    from opentelemetry.proto.collector.logs.v1.logs_service_pb2 import ExportLogsServiceRequest
    from opentelemetry.proto.collector.metrics.v1.metrics_service_pb2 import (
        ExportMetricsServiceRequest,
    )
    from opentelemetry.proto.collector.trace.v1.trace_service_pb2 import ExportTraceServiceRequest

    request_type = {
        "logs": ExportLogsServiceRequest,
        "metrics": ExportMetricsServiceRequest,
        "traces": ExportTraceServiceRequest,
    }[signal]
    return request_type.FromString(payload)


def marked_payload(signal: str, request_id: str) -> bytes:
    request = decode(signal, (ROOT / f"fixtures/otel/{signal}.pb").read_bytes())
    resource = getattr(request, RESOURCE_FIELD[signal])[0].resource
    assert not any(attribute.key == MARKER for attribute in resource.attributes)
    resource.attributes.add(key=MARKER).value.string_value = request_id
    return request.SerializeToString(deterministic=True)


def validate_payload(signal: str, payload: bytes) -> str:
    """Extract exactly one identity, then independently compare original fixture semantics."""
    actual = decode(signal, payload)
    resources = getattr(actual, RESOURCE_FIELD[signal])
    assert len(resources) == 1, f"expected one {signal} fixture resource"
    attributes = resources[0].resource.attributes
    markers = [index for index, attribute in enumerate(attributes) if attribute.key == MARKER]
    assert len(markers) == 1, f"expected one {signal} request identity"
    marker = attributes[markers[0]].value
    assert marker.WhichOneof("value") == "string_value" and marker.string_value
    request_id = marker.string_value
    del attributes[markers[0]]
    expected = decode(signal, (ROOT / f"fixtures/otel/{signal}.pb").read_bytes())
    # Deterministic serialization compares NaN and preserves repeated attribute ordering.
    assert actual.SerializeToString(deterministic=True) == expected.SerializeToString(
        deterministic=True
    ), f"typed {signal} payload differs from official protobuf fixture"
    return request_id


def received_payloads(
    state: Path, acknowledged: dict[str, dict[str, bytes]]
) -> dict[str, list[str]]:
    """Validate each delivery without letting duplicates replace a missing identity."""
    received: dict[str, list[str]] = {signal: [] for signal in SIGNALS}
    for signal in SIGNALS:
        for path in (state / "target").glob(f"{signal}-*.pb"):
            payload = path.read_bytes()
            request_id = validate_payload(signal, payload)
            assert request_id in acknowledged[signal], f"unacknowledged {signal} request replayed"
            canonical = decode(signal, payload).SerializeToString(deterministic=True)
            assert canonical == acknowledged[signal][request_id], "acknowledged payload changed"
            received[signal].append(request_id)
    return received


def replay_complete(
    acknowledged: dict[str, dict[str, bytes]], received: dict[str, list[str]]
) -> bool:
    return all(set(acknowledged[signal]) == set(received[signal]) for signal in SIGNALS)


def qualify(state: Path) -> None:
    owned_resources(state)
    url = origin(state, 4318)
    wait_until(lambda: healthy(origin(state, 13133)), "Collector ready")
    acknowledged: dict[str, dict[str, bytes]] = {signal: {} for signal in SIGNALS}
    for signal in SIGNALS:
        request_id = uuid.uuid4().hex
        payload = marked_payload(signal, request_id)
        assert send(url, signal, payload) == 200, signal
        acknowledged[signal][request_id] = payload
    wait_until(lambda: (state / "target/attempts").exists(), "target receives retryable failures")
    # Fill each signal's byte-sized queue; a full queue must reject new input.
    rejected = {}
    for signal in SIGNALS:
        for _ in range(100):
            request_id = uuid.uuid4().hex
            payload = marked_payload(signal, request_id)
            status = send(url, signal, payload)
            if status != 200:
                assert status == 503, (signal, status)
                rejected[signal] = status
                break
            acknowledged[signal][request_id] = payload
        else:
            raise AssertionError(f"{signal} queue did not reject at configured bound")
    assert not list((state / "target").glob("*.pb")), "target unexpectedly accepted data"
    owned_resources(state)
    compose(state, "kill", "-s", "SIGKILL", "collector")
    compose(state, "up", "-d", "collector")
    wait_until(lambda: healthy(origin(state, 13133)), "Collector ready after SIGKILL")
    (state / "target/available").touch()
    wait_until(
        lambda: replay_complete(acknowledged, received_payloads(state, acknowledged)),
        "all acknowledged request identities replayed",
    )
    received = received_payloads(state, acknowledged)
    assert replay_complete(acknowledged, received), "missing acknowledged request identities"
    logs = compose(state, "logs", "--no-color", "collector")
    assert "Exporting failed. Will retry" in logs, "missing exporter retry evidence"
    assert "Loaded queue metadata" in logs, "missing persistent restart evidence"
    for signal in SIGNALS:
        assert any(
            '"error": "sending queue is full"' in line and f'"otelcol.signal": "{signal}"' in line
            for line in logs.splitlines()
        ), f"missing {signal} queue overflow evidence"
    (state / "collector.log").write_text(logs)
    report = {
        "collector": "0.139.0",
        "client": "OTLP HTTP protobuf official fixtures; gRPC boot only",
        "accepted_requests": {signal: len(payloads) for signal, payloads in acknowledged.items()},
        "acknowledged_request_ids": {
            signal: sorted(payloads) for signal, payloads in acknowledged.items()
        },
        "acknowledged_payload_sha256": {
            signal: {
                identity: hashlib.sha256(payload).hexdigest()
                for identity, payload in payloads.items()
            }
            for signal, payloads in acknowledged.items()
        },
        "overflow_http_status": rejected,
        "received_valid_typed_requests": {
            signal: len(identities) for signal, identities in received.items()
        },
        "replayed_request_ids": {
            signal: sorted(set(identities)) for signal, identities in received.items()
        },
        "target": "private standard OTLP protocol fixture, not application intake",
        "failure": "Collector SIGKILL with retained local volume, not host/disk loss",
    }
    (state / "report.json").write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps(report, indent=2))  # noqa: T201


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("run", "status", "cleanup"))
    parser.add_argument("state", type=Path, nargs="?")
    parser.add_argument("--execute", action="store_true")
    args = parser.parse_args()
    if args.action == "run":
        state = start()
        qualify(state)
    else:
        if args.state is None:
            parser.error("state is required for status/cleanup")
        print(json.dumps(owned_resources(args.state), indent=2))  # noqa: T201
        if args.action == "cleanup" and args.execute:
            compose(args.state, "down", "--volumes", "--timeout", "10")


if __name__ == "__main__":
    main()
