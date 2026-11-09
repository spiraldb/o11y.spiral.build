# /// script
# requires-python = ">=3.12"
# dependencies = ["nats-py==2.11.0"]
# ///
"""Real local dependencies; no sink provisioning or application intake claims."""

from __future__ import annotations

import argparse
import asyncio
import hashlib
import json
import re
import subprocess
import tempfile
import urllib.request
import uuid
from pathlib import Path
from typing import TYPE_CHECKING, Any

if TYPE_CHECKING:
    from nats.aio.client import Client
    from nats.js.api import StreamConfig, StreamInfo
    from nats.js.client import JetStreamContext

ROOT = Path(__file__).resolve().parents[1]
OWNER = "build.spiral.o11y.local-run"


def docker(*args: str, timeout: int | None = None) -> str:
    return subprocess.check_output(["docker", *args], text=True, timeout=timeout).strip()


def compose(state: Path, *args: str) -> str:
    manifest = load(state)
    return docker("compose", "-p", manifest["project"], "-f", str(state / "compose.json"), *args)


def load(state: Path) -> dict[str, Any]:
    manifest = json.loads((state / "manifest.json").read_text())
    token = manifest["token"]
    if not re.fullmatch(r"[a-f0-9]{32}", token):
        raise ValueError("invalid run token")
    if manifest["project"] != f"o11y-local-{token}":
        raise ValueError("invalid project identity")
    digest = hashlib.sha256((state / "compose.json").read_bytes()).hexdigest()
    if digest != manifest["compose_sha256"]:
        raise ValueError("compose changed after run creation")
    return manifest


def owned_resources(state: Path) -> list[tuple[str, str]]:
    """Inspect every project resource before any destructive action."""
    manifest = load(state)
    result = []
    for kind, listing in (("container", "ps"), ("volume", "volume"), ("network", "network")):
        args = [listing] if kind == "container" else [listing, "ls"]
        if kind == "container":
            args += ["-a"]
        ids = docker(
            *args, "-q", "--filter", f"label=com.docker.compose.project={manifest['project']}"
        )
        for identity in ids.splitlines():
            resource = json.loads(docker(kind, "inspect", identity))[0]
            labels = resource["Config"]["Labels"] if kind == "container" else resource["Labels"]
            if not labels or labels.get(OWNER) != manifest["token"]:
                raise ValueError(f"refusing unowned {kind}: {identity}")
            result.append((kind, identity))
    return result


def start(args: argparse.Namespace) -> Path:
    token = uuid.uuid4().hex
    state = Path(tempfile.mkdtemp(prefix="o11y-local-"))
    labels = {OWNER: token}
    services: dict[str, Any] = {
        "postgres": {
            "image": "postgres:17.6-alpine",
            "environment": {
                "POSTGRES_USER": "o11y",
                "POSTGRES_PASSWORD": token,
                "POSTGRES_DB": "o11y",
            },
            "volumes": [
                "postgres:/var/lib/postgresql/data",
                f"{ROOT / 'deploy/local/migrations'}:/docker-entrypoint-initdb.d:ro",
            ],
            "healthcheck": {
                "test": ["CMD-SHELL", "pg_isready -U o11y -d o11y"],
                "interval": "1s",
                "timeout": "5s",
                "retries": 60,
            },
        },
        "nats": {
            "image": "nats:2.11.10-alpine",
            "command": ["-c", "/etc/nats/local.conf"],
            "volumes": ["nats:/data", f"{ROOT / 'deploy/local/nats.conf'}:/etc/nats/local.conf:ro"],
            "ports": ["127.0.0.1::4222"],
        },
    }
    replicas = args.replicas
    if replicas == 3:
        template = (ROOT / "deploy/local/nats.conf").read_text()
        routes = ", ".join(f'"nats://{name}:6222"' for name in ("nats", "nats2", "nats3"))
        for name in ("nats", "nats2", "nats3"):
            config_path = state / f"{name}.conf"
            config_path.write_text(
                template.replace("server_name: local", f"server_name: {name}")
                + f'\ncluster {{ name: o11y-local; listen: "0.0.0.0:6222"; routes: [{routes}] }}\n'
            )
            services[name] = {
                "image": "nats:2.11.10-alpine",
                "command": ["-c", "/etc/nats/local.conf"],
                "volumes": [f"{name}:/data", f"{config_path}:/etc/nats/local.conf:ro"],
            }
        services["nats"]["ports"] = ["127.0.0.1::4222"]
    if args.intake_endpoint:
        services["collector"] = {
            "image": "otel/opentelemetry-collector-contrib:0.139.0",
            "command": ["--config=/etc/otelcol/local.yaml"],
            "environment": {"O11Y_INTAKE_ENDPOINT": args.intake_endpoint},
            "volumes": [f"{ROOT / 'deploy/local/collector.yaml'}:/etc/otelcol/local.yaml:ro"],
            "ports": ["127.0.0.1::4317", "127.0.0.1::4318", "127.0.0.1::13133"],
            "extra_hosts": ["host.docker.internal:host-gateway"],
        }
    for service in services.values():
        service["labels"] = labels
        service["networks"] = ["default"]
    config = {
        "services": services,
        "volumes": {
            name: {"labels": labels}
            for name in (
                ("postgres", "nats") if replicas == 1 else ("postgres", "nats", "nats2", "nats3")
            )
        },
        "networks": {"default": {"labels": labels}},
    }
    config_bytes = json.dumps(config, indent=2).encode()
    (state / "compose.json").write_bytes(config_bytes)
    manifest = {
        "token": token,
        "project": f"o11y-local-{token}",
        "compose_sha256": hashlib.sha256(config_bytes).hexdigest(),
        "replicas": replicas,
        "app_origin": args.app_origin,
        "intake_endpoint": args.intake_endpoint,
    }
    (state / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
    state.chmod(0o700)
    # Emit the recovery path before Docker operations, including failed startup.
    print(state, flush=True)  # noqa: T201
    if owned_resources(state):
        raise ValueError("refusing existing project resources for new run")
    compose(state, "config", "--quiet")
    compose(state, "up", "-d", "--wait", "--wait-timeout", "90")
    return state


def nats_url(state: Path) -> str:
    port = compose(state, "port", "nats", "4222").rsplit(":", 1)[1]
    return f"nats://127.0.0.1:{port}"


async def connect_nats(state: Path) -> Client:
    import nats
    from nats.errors import NoServersError, TimeoutError

    url = nats_url(state)
    for _ in range(30):
        try:
            return await nats.connect(url, max_reconnect_attempts=0, connect_timeout=1)
        except (OSError, NoServersError, TimeoutError):
            await asyncio.sleep(1)
    raise RuntimeError("NATS did not become ready")


async def wait_stream_ready(
    js: JetStreamContext, stream: str, config: StreamConfig | None = None
) -> StreamInfo:
    from nats.errors import NoRespondersError, TimeoutError
    from nats.js.errors import APIError

    for _ in range(15):
        try:
            if config is not None:
                return await js.add_stream(config=config)
            return await js.stream_info(stream)
        except (NoRespondersError, TimeoutError):
            await asyncio.sleep(1)
        except APIError as error:
            if error.code != 503:
                raise
            await asyncio.sleep(1)
    raise RuntimeError("stream did not become ready after restart")


async def smoke(state: Path) -> None:
    from nats.js.api import DiscardPolicy, RetentionPolicy, StorageType, StreamConfig
    from nats.js.errors import APIError

    manifest = load(state)
    owned_resources(state)
    nc = await connect_nats(state)
    js = nc.jetstream()
    stream = "O11Y_LOCAL"  # One regional stream; bounded partition subject tokens.
    await wait_stream_ready(
        js,
        stream,
        config=StreamConfig(
            name=stream,
            subjects=["o11y.local.p0", "o11y.local.p1"],
            storage=StorageType.FILE,
            retention=RetentionPolicy.LIMITS,
            discard=DiscardPolicy.NEW,
            max_bytes=2048,
            max_age=0,
            num_replicas=manifest["replicas"],
        ),
    )
    payload = b"qualification-record:" + b"x" * 700
    if (await js.stream_info(stream)).state.messages == 0:
        ack = await js.publish("o11y.local.p0", payload)
        assert ack.seq == 1
    assert (await js.get_msg(stream, seq=1)).data == payload
    rejected = False
    for _ in range(10):
        try:
            await js.publish("o11y.local.p1", payload)
        except APIError as error:
            if error.err_code != 10077:  # Maximum bytes exceeded, not any arbitrary failure.
                raise
            rejected = True
            break
    assert rejected, "stream failed to reject new messages at byte bound"
    before = await js.stream_info(stream)
    assert before.state.bytes <= 2048
    assert (await js.get_msg(stream, seq=1)).data == payload
    await nc.close()
    # Abrupt process death, retain the same named volume; not a host/power crash.
    nats_container = compose(state, "ps", "--quiet", "nats")
    docker("kill", "--signal", "SIGKILL", nats_container)
    # A signal can return before Docker records the exit, so Compose may still see it running.
    docker("wait", nats_container, timeout=30)
    compose(state, "up", "-d", "--wait", "--wait-timeout", "90", "nats")
    nc = await connect_nats(state)
    js = nc.jetstream()
    after = await wait_stream_ready(js, stream)
    assert after.state.messages == before.state.messages
    assert after.state.first_seq == before.state.first_seq
    assert after.state.last_seq == before.state.last_seq
    assert (await js.get_msg(stream, seq=1)).data == payload
    await nc.close()
    output = compose(
        state,
        "exec",
        "-T",
        "postgres",
        "psql",
        "-U",
        "o11y",
        "-d",
        "o11y",
        "-Atc",
        "SELECT version FROM o11y_migrations.applied",
    )
    assert output == "1", output
    if manifest["app_origin"]:
        with urllib.request.urlopen(
            manifest["app_origin"].rstrip("/") + "/api/health", timeout=5
        ) as r:
            assert r.status == 200
    if manifest["intake_endpoint"]:
        port = compose(state, "port", "collector", "13133").rsplit(":", 1)[1]
        with urllib.request.urlopen(f"http://127.0.0.1:{port}", timeout=5) as r:
            assert r.status == 200
    print(  # noqa: T201
        "PASS real PostgreSQL migration, JetStream bound/reject/read/kill/restart"
        f"; app_health={'passed' if manifest['app_origin'] else 'skipped'}"
        f"; collector_health={'passed' if manifest['intake_endpoint'] else 'skipped'}"
    )


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="action", required=True)
    up = sub.add_parser("up")
    up.add_argument("--replicas", type=int, choices=(1, 3), default=1)
    up.add_argument(
        "--app-origin", help="running health-only application, e.g. http://127.0.0.1:8080"
    )
    up.add_argument("--intake-endpoint", help="real OTLP HTTP base URL reachable from Docker")
    for action in ("smoke", "cleanup", "status"):
        command = sub.add_parser(action)
        command.add_argument("state", type=Path)
        if action == "cleanup":
            command.add_argument("--execute", action="store_true")
    platform = sub.add_parser("platform")
    platform.add_argument("--spiral-source", type=Path, required=True)
    args = parser.parse_args()
    if args.action == "up":
        start(args)
    elif args.action == "smoke":
        asyncio.run(smoke(args.state))
    elif args.action == "platform":
        from spiral_source import verify_source

        source = verify_source(args.spiral_source)
        subprocess.run([str(source / "spiraldb/local_up.sh"), "--local"], cwd=source, check=True)
    else:
        resources = owned_resources(args.state)
        print(json.dumps(resources, indent=2))  # noqa: T201
        if args.action == "cleanup" and args.execute:
            compose(args.state, "down", "--volumes", "--timeout", "10")


if __name__ == "__main__":
    main()
