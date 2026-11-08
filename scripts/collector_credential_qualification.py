# /// script
# requires-python = ">=3.12"
# dependencies = ["opentelemetry-proto==1.38.0"]
# ///
"""Qualify stock Collector live token-file reload against a synthetic TLS/auth target."""

from __future__ import annotations

import hashlib
import json
import os
import shutil
import subprocess
import tempfile
import time
import uuid
from pathlib import Path

from collector_qualification import (
    healthy,
    marked_payload,
    origin,
    send,
    validate_payload,
    wait_until,
)
from integration import OWNER, ROOT, compose, docker, owned_resources


def rotate(directory: Path, token: str) -> None:
    """Same atomic replacement protocol as the Rust helper; never overwrite an inode."""
    temporary = directory / f".token-{uuid.uuid4().hex}"
    with open(temporary, "x", opener=lambda path, flags: os.open(path, flags, 0o600)) as file:
        file.write(token)
        file.flush()
        os.fsync(file.fileno())
    temporary.replace(directory / "access.token")
    directory_fd = os.open(directory, os.O_RDONLY)
    try:
        os.fsync(directory_fd)
    finally:
        os.close(directory_fd)


def start(state: Path) -> None:
    labels = {OWNER: state.name.rsplit("-", 1)[1]}
    config = {
        "extensions": {
            "health_check": {"endpoint": "0.0.0.0:13133"},
            "bearertokenauth/spiral": {"filename": "/tokens/access.token"},
        },
        "receivers": {"otlp": {"protocols": {"http": {"endpoint": "0.0.0.0:4318"}}}},
        "exporters": {
            "otlphttp": {
                "endpoint": "https://target:4318",
                "compression": "none",
                "tls": {"ca_file": "/certificate/server.crt"},
                "auth": {"authenticator": "bearertokenauth/spiral"},
                "retry_on_failure": {"enabled": False},
                "sending_queue": {"enabled": False},
            }
        },
        "service": {
            "extensions": ["health_check", "bearertokenauth/spiral"],
            "pipelines": {"logs": {"receivers": ["otlp"], "exporters": ["otlphttp"]}},
        },
    }
    (state / "collector.json").write_text(json.dumps(config))
    services = {
        "collector": {
            "image": "otel/opentelemetry-collector-contrib:0.139.0",
            "user": "0:0",
            "depends_on": {"target": {"condition": "service_healthy"}},
            "command": ["--config=/etc/collector.json"],
            "volumes": [
                f"{state}/collector.json:/etc/collector.json:ro",
                f"{state}/tokens:/tokens:ro",
                f"{state}/target/server.crt:/certificate/server.crt:ro",
            ],
            "ports": ["127.0.0.1::4318", "127.0.0.1::13133"],
            "labels": labels,
        },
        "target": {
            "image": "python:3.12.12-alpine3.22",
            "command": ["python", "/target.py"],
            "healthcheck": {
                "test": [
                    "CMD",
                    "python",
                    "-c",
                    "import socket; socket.create_connection(('127.0.0.1',4318),2).close()",
                ],
                "interval": "1s",
                "timeout": "3s",
                "retries": 30,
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
    token = labels[OWNER]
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
    compose(state, "up", "-d")


def accepted(state: Path) -> set[str]:
    return {
        validate_payload("logs", path.read_bytes())
        for path in (state / "target").glob("accepted-*.pb")
    }


def qualify() -> None:
    token = uuid.uuid4().hex
    state = Path(tempfile.mkdtemp(prefix="o11y-auth-")).rename(
        Path(tempfile.gettempdir()) / f"o11y-auth-{token}"
    )
    state.chmod(0o700)
    for directory in ("tokens", "target"):
        (state / directory).mkdir(mode=0o700)
    first, second, third = (uuid.uuid4().hex for _ in range(3))
    rotate(state / "tokens", first)
    (state / "target/expected.token").write_text(first)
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
            "/CN=target",
            "-addext",
            "subjectAltName=DNS:target",
            "-keyout",
            str(state / "target/server.key"),
            "-out",
            str(state / "target/server.crt"),
        ],
        check=True,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    try:
        start(state)
        url = origin(state, 4318)
        wait_until(lambda: healthy(origin(state, 13133)), "Collector ready")
        identity = compose(state, "ps", "-q", "collector")
        expected = set()
        for phase, credential in (("initial", first), ("rotation", second), ("recovery", third)):
            if phase != "initial":
                # Leave the previous credential installed while the target expects a new one.
                (state / "target/expected.token").write_text(credential)
                before = (
                    len((state / "target/denied").read_text().splitlines())
                    if (state / "target/denied").exists()
                    else 0
                )
                rejected_id = uuid.uuid4().hex
                assert send(url, "logs", marked_payload("logs", rejected_id)) != 200
                wait_until(
                    lambda before=before: (
                        len((state / "target/denied").read_text().splitlines()) > before
                    ),
                    "wrong credential denied",
                )
                assert rejected_id not in accepted(state)
                rotate(state / "tokens", credential)
                # Watch notification is asynchronous; probes use unique IDs and are checked.
                time.sleep(1)
            request_id = uuid.uuid4().hex
            assert send(url, "logs", marked_payload("logs", request_id)) == 200
            expected.add(request_id)
            wait_until(lambda: accepted(state) == expected, "exact accepted IDs")
        assert compose(state, "ps", "-q", "collector") == identity
        restarts = docker("inspect", "--format", "{{.RestartCount}}", identity)
        assert restarts == "0"
        denied = len((state / "target/denied").read_text().splitlines())
        assert denied == 2
        print(  # noqa: T201
            json.dumps(
                {
                    "collector": "0.139.0",
                    "accepted": len(expected),
                    "denied": denied,
                    "atomic_rotations": 2,
                    "restarts": 0,
                    "scope": "synthetic TLS/auth OTLP target",
                }
            )
        )
    finally:
        if (state / "manifest.json").exists():
            owned_resources(state)
            compose(state, "down", "--volumes", "--remove-orphans")
            assert not owned_resources(state)
        shutil.rmtree(state)


if __name__ == "__main__":
    qualify()
