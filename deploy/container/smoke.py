"""Owned, credential-free Linux image health/static routing and shutdown qualification."""

from __future__ import annotations

import argparse
import json
import re
import subprocess
import time
import urllib.error
import urllib.request
import uuid

OWNER = "build.spiral.o11y.container-smoke"


def docker(*args: str) -> str:
    return subprocess.check_output(["docker", *args], text=True).strip()


def inspect(kind: str, identity: str) -> dict:
    return json.loads(docker(kind, "inspect", identity))[0]


def require_owner(kind: str, identity: str, token: str) -> dict:
    resource = inspect(kind, identity)
    labels = resource["Config"]["Labels"] if kind == "container" else resource["Labels"]
    if labels.get(OWNER) != token:
        raise ValueError("refusing an unowned container-smoke resource")
    return resource


def get(origin: str, path: str) -> tuple[int, bytes]:
    try:
        with urllib.request.urlopen(origin + path, timeout=2) as response:
            return response.status, response.read(2 * 1024 * 1024)
    except urllib.error.HTTPError as error:
        return error.code, error.read(4096)


def port(identity: str) -> str:
    return "http://127.0.0.1:" + docker("port", identity, "8080/tcp").rsplit(":", 1)[1]


def wait_healthy(origin: str, path: str, expected: int) -> None:
    deadline = time.monotonic() + 30
    while time.monotonic() < deadline:
        try:
            if get(origin, path)[0] == expected:
                return
        except OSError:
            pass
        time.sleep(0.1)
    raise ValueError("health endpoint did not become available")


def smoke(backend_image: str, web_image: str) -> None:
    token = uuid.uuid4().hex
    network = "o11y-container-" + token
    created: list[str] = []
    docker("network", "create", "--label", f"{OWNER}={token}", network)
    try:
        for name, image in (("backend", backend_image), ("web", web_image)):
            identity = docker(
                "run",
                "-d",
                "--name",
                f"{network}-{name}",
                "--network",
                network,
                "--network-alias",
                name,
                "--label",
                f"{OWNER}={token}",
                "-p",
                "127.0.0.1::8080",
                image,
            )
            created.append(identity)
            resource = require_owner("container", identity, token)
            assert resource["Config"]["User"].split(":")[0] not in ("", "0", "root")
        backend, web = created
        wait_healthy(port(backend), "/api/health", 200)
        wait_healthy(port(web), "/healthz", 204)
        assert get(port(web), "/api/health")[0] == 200
        for origin in (port(backend), port(web)):
            status, body = get(origin, "/api/readiness")
            assert status == 503 and json.loads(body)["errorName"] == "O11Y:Unavailable"
        assert get(port(web), "/api/nonexistent")[0] == 404
        status, index = get(port(web), "/")
        assert status == 200 and b'<div id="root"></div>' in index
        sink_id = "00000000-0000-4000-8000-000000000001"
        for path in (
            "/docs",
            "/docs/",
            "/setup",
            f"/explore/{sink_id}/logs",
        ):
            assert get(port(web), path) == (200, index)
        assert get(port(web), "/oauth/callback?state=obsolete") == (200, index)
        # The unconfigured backend owns the OAuth callback even on a static preview.
        assert get(port(web), "/oauth/cookie/callback")[0] == 404
        assert get(port(web), f"/sinks/{sink_id}/v1/logs")[0] == 404
        assert get(port(web), "/assets/not-present.js")[0] == 404
        for asset in re.findall(rb'(?:src|href)="(/assets/[^\"]+)"', index):
            assert get(port(web), asset.decode())[0] == 200
        for identity, signal in ((backend, "SIGTERM"), (web, "SIGQUIT")):
            require_owner("container", identity, token)
            docker("kill", "--signal", signal, identity)
            assert docker("wait", identity) == "0"
        print(  # noqa: T201
            json.dumps(
                {
                    "platform": inspect("image", backend_image)["Architecture"],
                    "backend_health": 200,
                    "web_health": 204,
                    "same_origin_proxy": 200,
                    "unconfigured_readiness": 503,
                    "callback_fallback": 200,
                    "missing_assets": 404,
                    "nonroot": True,
                    "graceful_exit": [0, 0],
                    "scope": "unconfigured health/static shell only",
                }
            )
        )
    finally:
        for identity in reversed(created):
            require_owner("container", identity, token)
            docker("rm", "--force", identity)
        require_owner("network", network, token)
        docker("network", "rm", network)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--backend", required=True)
    parser.add_argument("--web", required=True)
    args = parser.parse_args()
    smoke(args.backend, args.web)
