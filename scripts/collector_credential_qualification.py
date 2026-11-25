# /// script
# requires-python = ">=3.12"
# dependencies = ["opentelemetry-proto==1.38.0"]
# ///
"""Qualify stock Collector RFC 7523 renewal in an egress-free TLS fixture."""

from __future__ import annotations

import hashlib
import json
import subprocess
import tempfile
import time
import uuid
from pathlib import Path

from collector_qualification import marked_payload, validate_payload
from integration import OWNER, ROOT, compose, docker, owned_resources
from opentelemetry.proto.collector.logs.v1.logs_service_pb2 import ExportLogsServiceResponse

COLLECTOR = "0.165.0"
COLLECTOR_DIGEST = "sha256:e40d61f10c9a617cca1ffd1be4d7e2b3a4b0f0001798ff07e58cabe82e618cea"
TARGET_DIGEST = "sha256:b18b261e1b4974b4f321451ad5251ded85abb22c2b8b262da527dda1d031ab30"


def prepare_keys(state: Path) -> None:
    target = state / "target"
    target.mkdir(mode=0o700)
    subprocess.run(
        [
            "openssl",
            "req",
            "-x509",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-days",
            "1",
            "-subj",
            "/CN=127.0.0.1",
            "-addext",
            "subjectAltName=IP:127.0.0.1",
            "-keyout",
            str(target / "server.key"),
            "-out",
            str(target / "server.crt"),
        ],
        check=True,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    pem = state / "collector.pem"
    subprocess.run(
        [
            "openssl",
            "genpkey",
            "-algorithm",
            "RSA",
            "-pkeyopt",
            "rsa_keygen_bits:2048",
            "-out",
            str(pem),
        ],
        check=True,
        stderr=subprocess.DEVNULL,
    )
    subprocess.run(
        ["openssl", "pkey", "-in", str(pem), "-pubout", "-out", str(target / "workload.pub")],
        check=True,
    )
    pem.chmod(0o444)  # Only the stock Collector gets the read-only file mount.


def start(state: Path, token: str) -> None:
    labels = {OWNER: token}
    environment = {
        "SPIRAL_AUTH_URL": "https://127.0.0.1:4319/issuer",
        "O11Y_APP_AUDIENCE": "https://api.example/apps/client_SYNTHETIC",
        "O11Y_SINK_ENDPOINT": "https://127.0.0.1:4319/sinks/00000000-0000-4000-8000-000000000001",
        "SPIRAL_WORKLOAD_ID": "work_SYNTHETIC",
        "SPIRAL_WORKLOAD_KEY_ID": "synthetic",
    }
    (state / "qualification.json").write_text(
        json.dumps({"exporters": {"otlp_http/o11y": {"retry_on_failure": {"enabled": False}}}})
    )
    services = {
        "collector": {
            "image": f"otel/opentelemetry-collector-contrib:{COLLECTOR}@{COLLECTOR_DIGEST}",
            "network_mode": "service:target",
            "depends_on": {"target": {"condition": "service_healthy"}},
            "command": [
                "--config=file:/etc/otelcol/workload-token.yaml",
                "--config=file:/etc/otelcol/qualification.json",
            ],
            "environment": {**environment, "SSL_CERT_FILE": "/etc/otelcol/server.crt"},
            "volumes": [
                f"{ROOT}/deploy/collector/workload-token.yaml:/etc/otelcol/workload-token.yaml:ro",
                f"{state}/qualification.json:/etc/otelcol/qualification.json:ro",
                f"{state}/collector.pem:/etc/otelcol/collector.pem:ro",
                f"{state}/target/server.crt:/etc/otelcol/server.crt:ro",
            ],
            "labels": labels,
        },
        "target": {
            "image": f"python:3.12.16-slim-trixie@{TARGET_DIGEST}",
            "network_mode": "none",
            "command": ["python", "/target.py"],
            "environment": environment,
            "healthcheck": {
                "test": [
                    "CMD",
                    "python",
                    "-c",
                    "import socket; socket.create_connection(('127.0.0.1',4319),2).close()",
                ],
                "interval": "1s",
                "timeout": "3s",
                "retries": 15,
            },
            "volumes": [
                f"{ROOT}/deploy/local/otlp-auth-fixture-target.py:/target.py:ro",
                f"{state}/target:/state",
            ],
            "labels": labels,
        },
    }
    content = json.dumps(
        {"services": services, "networks": {"default": {"labels": labels}}}
    ).encode()
    (state / "compose.json").write_bytes(content)
    (state / "manifest.json").write_text(
        json.dumps(
            {
                "token": token,
                "project": f"o11y-local-{token}",
                "compose_sha256": hashlib.sha256(content).hexdigest(),
            }
        )
    )
    if owned_resources(state):
        raise ValueError("refusing existing project namespace")
    compose(state, "up", "-d", "--wait", "--wait-timeout", "30")


def wait_ready(state: Path) -> None:
    compose(
        state,
        "exec",
        "-T",
        "target",
        "python",
        "-c",
        "import socket, time\n"
        "for attempt in range(50):\n"
        "    try:\n"
        "        socket.create_connection(('127.0.0.1',4318),0.2).close()\n"
        "        break\n"
        "    except OSError:\n"
        "        time.sleep(0.2)\n"
        "else:\n"
        "    raise RuntimeError('Collector receiver did not start')",
    )


def send(state: Path, marker: str) -> int:
    (state / "target" / f"request-{marker}.pb").write_bytes(marked_payload("logs", marker))
    result = json.loads(compose(state, "exec", "-T", "target", "python", "/target.py", marker))
    if result["status"] == 200:
        response = ExportLogsServiceResponse.FromString(bytes.fromhex(result["body_hex"]))
        assert not response.partial_success.SerializeToString()
    return int(result["status"])


def accepted(state: Path) -> list[tuple[str, int]]:
    return sorted(
        (validate_payload("logs", path.read_bytes()), int(path.name.split("-")[1]))
        for path in (state / "target").glob("accepted-*.pb")
    )


def qualify() -> None:
    with tempfile.TemporaryDirectory(prefix="o11y-auth-") as temporary:
        state = Path(temporary)
        token = uuid.uuid4().hex
        prepare_keys(state)
        target = state / "target"
        outage = target / "issuer-unavailable"
        outage.touch()
        try:
            start(state, token)
            collector = compose(state, "ps", "-q", "collector")
            target_id = compose(state, "ps", "-q", "target")
            assert docker("inspect", "--format", "{{.HostConfig.NetworkMode}}", target_id) == "none"
            assert docker("inspect", "--format", "{{.HostConfig.NetworkMode}}", collector) == (
                f"container:{target_id}"
            )
            wait_ready(state)

            assert send(state, "outage") != 200
            assert (target / "issuer-failed").is_file() and not accepted(state)
            assert not list(target.glob("issued-*"))
            outage.unlink()

            assert send(state, "initial") == 200
            assert send(state, "cached") == 200
            assert accepted(state) == [("cached", 1), ("initial", 1)]
            expiry = float((target / "issued-1").read_text())
            time.sleep(max(0, expiry - time.time()) + 0.2)
            assert send(state, "renewed") == 200
            assert accepted(state) == [("cached", 1), ("initial", 1), ("renewed", 2)]
            assert sorted(path.name for path in target.glob("issued-*")) == ["issued-1", "issued-2"]
            assert compose(state, "ps", "-q", "collector") == collector
            assert (
                docker("inspect", "--format", "{{.State.Running}} {{.RestartCount}}", collector)
                == "true 0"
            )
            print(  # noqa: T201
                json.dumps(
                    {
                        "collector": COLLECTOR,
                        "collector_digest": COLLECTOR_DIGEST,
                        "accepted": 3,
                        "issuer_outage_exports_rejected": 1,
                        "token_grants": 2,
                        "restarts": 0,
                        "scope": "synthetic TLS issuer and OTLP receiver, loopback only",
                    }
                )
            )
        finally:
            if (state / "manifest.json").exists():
                owned_resources(state)
                compose(state, "down", "--volumes", "--remove-orphans")
                assert not owned_resources(state)


if __name__ == "__main__":
    qualify()
