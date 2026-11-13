# /// script
# requires-python = ">=3.12"
# dependencies = ["cryptography==46.0.3", "opentelemetry-api==1.38.0"]
# ///
"""Opt-in owned Linux configured-runtime proof; all subprocess output is captured/redacted."""

from __future__ import annotations

import argparse
import base64
import hashlib
import importlib.util
import json
import os
import secrets
import shutil
import subprocess
import tempfile
import time
import urllib.request
import uuid
from datetime import UTC
from pathlib import Path

OWNER = "build.spiral.o11y.configured-qualification"
# Local immutable image ID accepts the complete built artifact, without registry access.
BACKEND_ID = "sha256:8f11cec599be9889f04b592ee3b5c4896de9a3b598a21f636a296d5a8ff08c03"
POSTGRES = "postgres@sha256:ef257d85f76e48da1c64832459b59fcaba1a4dac97bf5d7450c77753542eee94"
COLLECTOR = (
    "otel/opentelemetry-collector-contrib@"
    "sha256:faf125d656fa47cea568b2f3b4494efd2525083bc75c1e96038bc23f05cd68fd"
)
NGINX = "nginx@sha256:b3c656d55d7ad751196f21b7fd2e8d4da9cb430e32f646adcf92441b72f82b14"
ROOT = Path(__file__).resolve().parents[2]


def report(value: str, *, flush: bool = True) -> None:
    print(value, flush=flush)  # noqa: T201


class QualificationFailure(Exception):
    """Static stage code only: never a command, raw stderr, environment or SDK response."""


def command(args: list[str], stage: str, *, env: dict | None = None, timeout: int = 200) -> str:
    try:
        result = subprocess.run(
            args, capture_output=True, text=True, timeout=timeout, env=env, check=False
        )
    except (OSError, subprocess.TimeoutExpired):
        raise QualificationFailure(stage) from None
    if result.returncode:
        allowed = {
            "native time/revision/context mismatch",
            "unexpected known protobuf payload",
            "missing/duplicate protobuf payload multiset mismatch",
            "native numeric bits/null mismatch",
            "reader target unavailable",
            "native oracle scan unavailable",
            "native oracle batch unavailable",
            "required native oracle cell null",
            "native name mismatch",
            "native family invalid",
            "Collector export not acknowledged",
            "Collector returned partial success",
            "Collector outcome ambiguous; no automatic resend",
            "original credential admission/expiry mismatch",
        }
        detail = result.stderr.strip().removeprefix("Linux qualification failed: ")
        if stage.startswith("qualifier_") and detail in allowed:
            stage += "/" + detail.replace(" ", "_")
        raise QualificationFailure(stage)
    return result.stdout.strip()


def safe_helper_lines(text: str) -> list[str]:
    allowed = {
        "Collector token file renewed",
        "Token exchange unavailable; bounded retry",
        'Error: "SDK returned a token with less than 10 seconds remaining"',
        'Error: "SDK token expiry unavailable"',
        'Error: "token exchange failed after five bounded attempts"',
        'Error: "private token creation failed"',
        'Error: "token write failed"',
        'Error: "token sync failed"',
        'Error: "token replacement failed"',
        'Error: "token directory sync failed"',
    }
    return [line for line in text.splitlines() if line in allowed][-32:]


def docker(*args: str, stage: str = "docker_operation") -> str:
    return command(["docker", *args], stage)


def check_owned(kind: str, identity: str, token: str) -> None:
    field = ".Config.Labels" if kind == "container" else ".Labels"
    labels = json.loads(
        docker(
            kind, "inspect", identity, "--format", "{{json " + field + "}}", stage="ownership_read"
        )
    )
    if not isinstance(labels, dict) or labels.get(OWNER) != token:
        raise QualificationFailure("foreign_resource_refused")


def private_write(path: Path, value: str | bytes) -> None:
    flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL
    descriptor = os.open(path, flags, 0o600)
    with os.fdopen(descriptor, "wb") as file:
        file.write(value.encode() if isinstance(value, str) else value)


def generated_keys(path: Path) -> None:
    from cryptography.hazmat.primitives.asymmetric import ec

    for name in ["app", "producer"]:
        key = ec.generate_private_key(ec.SECP256R1()).private_numbers()

        def encoded(number: int) -> str:
            return base64.urlsafe_b64encode(number.to_bytes(32, "big")).rstrip(b"=").decode()

        public = {
            "kty": "EC",
            "crv": "P-256",
            "x": encoded(key.public_numbers.x),
            "y": encoded(key.public_numbers.y),
            "kid": uuid.uuid4().hex,
            "alg": "ES256",
            "use": "sig",
        }
        private_write(
            path / f"{name}-private.json", json.dumps(dict(public, d=encoded(key.private_value)))
        )
        private_write(
            path / f"{name}-public.json",
            json.dumps({"keys": [public]} if name == "app" else public),
        )


def fixture_module():
    import sys

    sys.path.insert(0, str(ROOT / "scripts"))
    spec = importlib.util.spec_from_file_location(
        "o11y_fixture", ROOT / "scripts/spiral_fixture.py"
    )
    if spec is None or spec.loader is None:
        raise QualificationFailure("fixture_loader_unavailable")
    loader = spec.loader
    module = importlib.util.module_from_spec(spec)
    loader.exec_module(module)
    return module


def certificate(path: Path) -> None:
    from datetime import datetime, timedelta

    from cryptography import x509
    from cryptography.hazmat.primitives import hashes, serialization
    from cryptography.hazmat.primitives.asymmetric import rsa
    from cryptography.x509.oid import NameOID

    key = rsa.generate_private_key(public_exponent=65537, key_size=2048)
    name = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, "o11y-owned-proxy")])
    now = datetime.now(UTC)
    cert = (
        x509.CertificateBuilder()
        .subject_name(name)
        .issuer_name(name)
        .public_key(key.public_key())
        .serial_number(x509.random_serial_number())
        .not_valid_before(now - timedelta(minutes=1))
        .not_valid_after(now + timedelta(days=1))
        .add_extension(x509.SubjectAlternativeName([x509.DNSName("proxy")]), critical=False)
        .add_extension(x509.BasicConstraints(ca=True, path_length=0), critical=True)
        .sign(key, hashes.SHA256())
    )
    private_write(
        path / "key.pem",
        key.private_bytes(
            serialization.Encoding.PEM,
            serialization.PrivateFormat.TraditionalOpenSSL,
            serialization.NoEncryption(),
        ),
    )
    private_write(path / "cert.pem", cert.public_bytes(serialization.Encoding.PEM))
    (path / "cert.pem").chmod(0o644)


def port(container: str, internal: int) -> str:
    return docker("port", container, f"{internal}/tcp", stage="port_lookup").rsplit(":", 1)[1]


def wait(predicate, stage: str, seconds: int = 45) -> None:
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        try:
            if predicate():
                return
        except (QualificationFailure, OSError):
            pass
        time.sleep(0.2)
    raise QualificationFailure(stage)


def healthy(origin: str) -> bool:
    try:
        with urllib.request.urlopen(origin + "/api/health", timeout=2) as response:
            return response.status == 200
    except OSError:
        return False


class OwnedRun:
    def __init__(self, token: str, state: Path):
        self.token = token
        self.state = state
        self.history: list[dict] = []
        self.containers: list[str] = []
        self.volumes: list[str] = []
        self.network: str | None = None

    def persist(self) -> None:
        temporary = self.state / "resources.tmp"
        temporary.write_text(
            json.dumps(
                {
                    "owner": self.token,
                    "containers": self.containers,
                    "volumes": self.volumes,
                    "network": self.network,
                    "history": self.history,
                },
                indent=2,
            )
            + "\n"
        )
        temporary.replace(self.state / "resources.json")

    def volume(self, suffix: str) -> str:
        name = "o11y-linux-" + self.token + "-" + suffix
        docker("volume", "create", "--label", f"{OWNER}={self.token}", name)
        self.volumes.append(name)
        self.history.append({"kind": "volume", "identity": name})
        self.persist()
        check_owned("volume", name, self.token)
        return name

    def start(self, suffix: str, image: str, args: list[str], tail: list[str] | None = None) -> str:
        identity = docker(
            "create",
            "--name",
            "o11y-linux-" + self.token + "-" + suffix,
            "--label",
            f"{OWNER}={self.token}",
            *args,
            image,
            *(tail or []),
            stage="create_" + suffix,
        )
        self.containers.append(identity)
        self.history.append({"kind": "container", "identity": identity, "role": suffix})
        self.persist()
        check_owned("container", identity, self.token)
        docker("start", identity, stage="start_" + suffix)
        return identity

    def remove(self, identity: str) -> None:
        check_owned("container", identity, self.token)
        docker("rm", "-f", identity, stage="remove_owned_container")
        self.containers.remove(identity)
        self.persist()

    def stop_runtime(self) -> None:
        for identity in self.containers[:][::-1]:
            self.remove(identity)
        if self.network:
            check_owned("network", self.network, self.token)
            docker("network", "rm", self.network, stage="remove_owned_network")
            self.network = None
            self.persist()

    def remove_volumes(self) -> None:
        for name in self.volumes[::-1]:
            check_owned("volume", name, self.token)
            docker("volume", "rm", name, stage="remove_owned_volume")
            self.volumes.remove(name)
            self.persist()


def run(args) -> None:
    token = uuid.uuid4().hex
    state = Path(tempfile.mkdtemp(prefix="o11y-configured-linux-"))
    state.chmod(0o700)
    private = state / "private"
    private.mkdir(mode=0o700)
    payload = private / "payload"
    payload.mkdir(mode=0o700)
    owned = OwnedRun(token, state)
    fixture = None
    cloud = fixture_module()
    client = cloud.services(
        cloud.sdk(), Path.home() / "Library/Application Support/pyspiral/auth.json"
    )
    evidence = {
        "owner": token,
        "harness_source_sha256": hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
        "qualifier_base": "ccd17a1",
        "qualifier_source_sha256": hashlib.sha256(
            (ROOT / "crates/o11y/examples/qualify_linux_runtime.rs").read_bytes()
        ).hexdigest(),
        "backend_source": "2b9b92035c25a549d6e56dcaa174fe963b38eeab",
        "backend_image": BACKEND_ID,
        "human_oauth_qualified": False,
    }
    report(
        json.dumps({"state": str(state), "scope": "owned configured Linux intake only"}), flush=True
    )
    try:
        if not args.qualifier.is_file() or not os.access(args.qualifier, os.X_OK):
            raise QualificationFailure("explicit_qualifier_unavailable")
        for image in [BACKEND_ID, POSTGRES, COLLECTOR, NGINX]:
            platform = docker(
                "image",
                "inspect",
                image,
                "--format",
                "{{.Os}}/{{.Architecture}}",
                stage="public_image_preflight",
            )
            if platform != "linux/arm64":
                raise QualificationFailure("linux_arm64_image_required")
        generated_keys(private)
        origin = "https://linux-" + token + ".invalid"
        create = argparse.Namespace(
            organization_id=args.organization_id,
            origin=origin,
            app_public_jwks=private / "app-public.json",
            producer_public_jwk=private / "producer-public.json",
            execute=False,
        )
        cloud.create(create, client, cloud.sdk())
        create.execute = True
        original_save = cloud.save

        def record_fixture(directory, manifest):
            nonlocal fixture
            fixture = directory
            original_save(directory, manifest)

        cloud.save = record_fixture
        try:
            cloud.create(create, client, cloud.sdk())
        finally:
            cloud.save = original_save
        if fixture is None:
            raise QualificationFailure("fixture_manifest_not_recorded")
        manifest = cloud.load(fixture)
        evidence["fixture_manifest"] = str(fixture / "manifest.json")
        evidence["owned_cloud_ids"] = dict(manifest["resources"])
        (state / "manifest.json").write_text(json.dumps(evidence, indent=2) + "\n")
        image = json.loads(
            docker("image", "inspect", BACKEND_ID, "--format", "{{json .Architecture}}")
        )
        if image != "arm64":
            raise QualificationFailure("linux_arm64_image_required")
        owned.network = docker(
            "network", "create", "--label", f"{OWNER}={token}", "o11y-linux-" + token
        )
        owned.history.append({"kind": "network", "identity": owned.network})
        owned.persist()
        pgvol, appvol, producervol, tokenvol = [
            owned.volume(s) for s in ["pg", "app", "producer", "token"]
        ]
        password = secrets.token_urlsafe(24)
        private_write(
            private / "postgres.env",
            f"POSTGRES_USER=o11y\nPOSTGRES_DB=o11y\nPOSTGRES_PASSWORD={password}\n",
        )
        pg = owned.start(
            "pg",
            POSTGRES,
            [
                "--network",
                owned.network,
                "--network-alias",
                "pg",
                "--env-file",
                str(private / "postgres.env"),
                "-v",
                pgvol + ":/var/lib/postgresql/data",
                "-p",
                "127.0.0.1::5432",
                "-p",
                "127.0.0.1::8080",
            ],
        )
        wait(
            lambda: (
                subprocess.run(
                    ["docker", "exec", pg, "pg_isready", "-U", "o11y", "-d", "o11y"],
                    capture_output=True,
                ).returncode
                == 0
            ),
            "postgres_readiness",
        )
        prep = owned.start(
            "secret-init",
            BACKEND_ID,
            [
                "--network",
                "none",
                "--user",
                "0:0",
                "--entrypoint",
                "/bin/sleep",
                "-v",
                appvol + ":/run/app",
                "-v",
                producervol + ":/run/producer",
                "-v",
                tokenvol + ":/run/token",
            ],
            ["600"],
        )
        for name in ["app", "producer"]:
            docker(
                "cp",
                str(private / f"{name}-private.json"),
                prep + f":/run/{name}/private.json",
                stage="private_volume_copy",
            )
            docker(
                "exec", prep, "chmod", "0600", f"/run/{name}/private.json", stage="private_key_mode"
            )
            docker(
                "exec",
                prep,
                "chown",
                "65532:65532",
                f"/run/{name}/private.json",
                stage="private_key_owner",
            )
        for directory in ["/run/app", "/run/producer", "/run/token"]:
            docker("exec", prep, "chmod", "0700", directory, stage="private_volume_mode")
            docker("exec", prep, "chown", "65532:65532", directory, stage="private_volume_owner")
        owned.remove(prep)
        env = os.environ.copy()
        env["O11Y_DATABASE_URL"] = f"postgresql://o11y:{password}@127.0.0.1:{port(pg, 5432)}/o11y"
        private_write(
            private / "oracle.env", "O11Y_DATABASE_URL=" + env["O11Y_DATABASE_URL"] + "\n"
        )
        common = [
            str(args.qualifier.resolve()),
            "",
            str(fixture / "manifest.json"),
            str(private / "app-private.json"),
            str(payload),
        ]

        def qualify(mode: str, *tail: str) -> str:
            call = common.copy()
            call[1] = mode
            return command(call + list(tail), "qualifier_" + mode, env=env)

        qualify("seed")
        runtime_env = f"O11Y_APP_CLIENT_ID={manifest['resources']['application_id']}\nO11Y_PUBLIC_ORIGIN={origin}\nO11Y_BROWSER_COOKIE_KEY={base64.b64encode(secrets.token_bytes(64)).decode('ascii')}\nO11Y_APP_JWK_FILE=/run/app/private.json\nO11Y_DATABASE_URL=postgresql://o11y:{password}@127.0.0.1:5432/o11y\nO11Y_PROMETHEUS_WORKER=/usr/local/bin/o11y-prometheus\n"
        private_write(private / "backend.env", runtime_env)
        backend_args = [
            "--network",
            "container:" + pg,
            "--env-file",
            str(private / "backend.env"),
            "-v",
            appvol + ":/run/app:ro",
        ]
        backend = owned.start("backend", BACKEND_ID, backend_args)
        runtime = "http://127.0.0.1:" + port(pg, 8080)
        wait(lambda: healthy(runtime), "configured_backend_readiness")
        helper = owned.start(
            "renew",
            BACKEND_ID,
            [
                "--network",
                owned.network,
                "--entrypoint",
                "/usr/local/bin/o11y-renew-collector-token",
                "-v",
                producervol + ":/run/producer:ro",
                "-v",
                tokenvol + ":/run/token",
            ],
            [
                manifest["auth_url"],
                manifest["resources"]["workload_id"],
                "/run/producer/private.json",
                origin,
                "/run/token",
            ],
        )

        def copy_token(target: str) -> bool:
            result = subprocess.run(
                ["docker", "cp", helper + ":/run/token/access.token", str(payload / target)],
                capture_output=True,
            )
            if result.returncode:
                return False
            (payload / target).chmod(0o600)
            return True

        wait(lambda: copy_token("original.token"), "linux_token_initial")
        certificate(private)
        proxy = """events {}
http { server {
  listen 8443 ssl; http2 on;
  ssl_certificate /run/cert.pem; ssl_certificate_key /run/key.pem;
  location /opentelemetry.proto.collector. {
    grpc_pass grpc://pg:8080; grpc_read_timeout 40s;
  }
  location / { proxy_pass http://pg:8080; proxy_read_timeout 40s; }
} }
"""
        private_write(private / "nginx.conf", proxy)
        owned.start(
            "proxy",
            NGINX,
            [
                "--network",
                owned.network,
                "--network-alias",
                "proxy",
                "-v",
                str(private / "nginx.conf") + ":/etc/nginx/nginx.conf:ro",
                "-v",
                str(private / "cert.pem") + ":/run/cert.pem:ro",
                "-v",
                str(private / "key.pem") + ":/run/key.pem:ro",
            ],
        )
        config = {
            "receivers": {
                "otlp/http": {"protocols": {"http": {"endpoint": "0.0.0.0:4318"}}},
                "otlp/grpc": {"protocols": {"http": {"endpoint": "0.0.0.0:4319"}}},
            },
            "extensions": {"bearertokenauth": {"filename": "/run/token/access.token"}},
            "exporters": {
                "otlp": {
                    "endpoint": "proxy:8443",
                    "headers": {"x-o11y-sink-id": manifest["sink_id"]},
                    "tls": {"ca_file": "/run/ca.pem"},
                    "auth": {"authenticator": "bearertokenauth"},
                    "compression": "none",
                    "retry_on_failure": {"enabled": False},
                    "sending_queue": {"enabled": False},
                    "timeout": "40s",
                },
                "otlphttp": {
                    "endpoint": "https://proxy:8443/sinks/" + manifest["sink_id"],
                    "tls": {"ca_file": "/run/ca.pem"},
                    "auth": {"authenticator": "bearertokenauth"},
                    "compression": "none",
                    "retry_on_failure": {"enabled": False},
                    "sending_queue": {"enabled": False},
                    "timeout": "40s",
                },
            },
            "service": {
                "extensions": ["bearertokenauth"],
                "pipelines": {
                    signal + "/" + transport: {
                        "receivers": ["otlp/" + transport],
                        "exporters": ["otlphttp" if transport == "http" else "otlp"],
                    }
                    for signal in ["logs", "traces", "metrics"]
                    for transport in ["http", "grpc"]
                },
            },
        }
        private_write(private / "collector.json", json.dumps(config))
        (private / "collector.json").chmod(0o644)
        evidence["public_config_sha256"] = {
            name: hashlib.sha256((private / name).read_bytes()).hexdigest()
            for name in ["collector.json", "nginx.conf"]
        }
        collector = owned.start(
            "collector",
            COLLECTOR,
            [
                "--network",
                owned.network,
                "--user",
                "65532:65532",
                "-v",
                tokenvol + ":/run/token:ro",
                "-v",
                str(private / "collector.json") + ":/etc/otelcol/config.json:ro",
                "-v",
                str(private / "cert.pem") + ":/run/ca.pem:ro",
                "-p",
                "127.0.0.1::4318",
                "-p",
                "127.0.0.1::4319",
            ],
            ["--config=/etc/otelcol/config.json"],
        )
        receivers = ["http://127.0.0.1:" + port(collector, p) for p in [4318, 4319]]
        wait(
            lambda: (
                b"Everything is ready"
                in subprocess.run(["docker", "logs", collector], capture_output=True).stderr
            ),
            "collector_readiness",
        )
        wait(lambda: copy_token("original.token"), "original_token_observation")
        initial_started = time.monotonic()
        qualify("original", runtime)
        qualify("payloads", "initial")
        wait(lambda: copy_token("access.token"), "fresh_negative_token")
        qualify("send", "initial", *receivers, runtime)
        evidence["initial_exports_acknowledged"] = True
        evidence["producer_denied_401_and_wrong_sink_denied_404"] = True
        qualify("verify", "initial")
        report(
            json.dumps(
                {"stage": "initial_all_signals_passed", "waiting_for_original_expiry": True}
            ),
            flush=True,
        )
        while time.monotonic() - initial_started < 100:
            time.sleep(1)
        qualify("expired", runtime)
        logs = subprocess.run(
            ["docker", "logs", "--tail", "64", helper], capture_output=True, text=True, timeout=10
        )
        helper_status = docker(
            "inspect",
            helper,
            "--format",
            "{{.State.Status}} {{.State.ExitCode}}",
            stage="helper_state",
        )
        renewal_count = (logs.stdout + logs.stderr).count("Collector token file renewed")
        copied = copy_token("access.token")
        changed = (
            copied
            and (payload / "access.token").read_bytes() != (payload / "original.token").read_bytes()
        )
        evidence["renewal_observation"] = {
            "last64_renewal_messages": renewal_count,
            "helper_status": helper_status,
            "token_changed": changed,
            "known_helper_lines": safe_helper_lines(logs.stdout + logs.stderr),
            "original_admitted_200_then_denied_401": True,
        }
        (state / "manifest.json").write_text(json.dumps(evidence, indent=2) + "\n")
        if helper_status != "running 0" or not changed:
            raise QualificationFailure("renewal_helper_not_running_or_token_unchanged")
        check_owned("container", backend, token)
        docker("stop", "--time", "20", backend, stage="backend_graceful_restart")
        if docker("wait", backend, stage="backend_restart_exit") != "0":
            raise QualificationFailure("backend_restart_not_graceful")
        owned.remove(backend)
        backend = owned.start("backend-restarted", BACKEND_ID, backend_args)
        wait(lambda: healthy(runtime), "restarted_backend_readiness")
        qualify("payloads", "restarted")
        wait(lambda: copy_token("access.token"), "renewed_negative_token")
        qualify("send", "restarted", *receivers, runtime)
        qualify("verify", "initial", "restarted")
        evidence.update(json.loads((payload / "verification.json").read_text()))
        evidence.update(
            renewal_count=renewal_count,
            original_token_denied_401=True,
            backend_restart_retained_targets=True,
            all_signals_both_exporters=True,
            image_qualified=(
                "Linux arm64 backend and renewable helper; Go packaged/configured; "
                "positive interactive evaluation unqualified"
            ),
        )
        report(
            json.dumps(
                {
                    "stage": "configured_linux_proof_passed",
                    "matched_rows": evidence["matched_rows"],
                    "renewals": renewal_count,
                }
            ),
            flush=True,
        )
    except QualificationFailure as failure:
        evidence["failed_stage"] = str(failure)
        raise
    finally:
        # Preserve nonsecret evidence. Recheck identity ownership before every removal.
        evidence["owned_containers"] = owned.containers[:]
        evidence["owned_volumes"] = owned.volumes[:]
        evidence["owned_network"] = owned.network
        (state / "manifest.json").write_text(json.dumps(evidence, indent=2) + "\n")
        owned.stop_runtime()
        evidence["local_runtime_stopped"] = True
        if fixture:
            manifest = cloud.load(fixture)
            fully_provisioned = bool(manifest.get("provisioned"))
            ids = dict(manifest["resources"])
            evidence["owned_cloud_ids"] = ids
            cloud.cleanup(fixture, client, execute=False)
            cloud.cleanup(fixture, client, execute=True)
            statuses = {}
            for field, read in [
                ("project_id", client.projects.read_project),
                ("application_id", client.apps.get_application),
                ("installation_id", client.apps.get_installation),
                ("workload_id", client.workloads.read_workload),
            ]:
                if field not in ids:
                    continue
                try:
                    read(ids[field])
                except Exception as error:
                    if getattr(error, "status", None) != 404:
                        raise QualificationFailure("cloud_cleanup_verification") from None
                    statuses[field] = 404
                else:
                    raise QualificationFailure("cloud_resource_remains")
            if cloud.load(fixture)["resources"] != {}:
                raise QualificationFailure("cloud_manifest_not_empty")
            evidence["cloud_cleanup_statuses"] = statuses
            evidence["project_removal"] = "lifecycle deletion; no physical GC claim"
            if not fully_provisioned:
                (state / "manifest.json").write_text(json.dumps(evidence, indent=2) + "\n")
                raise QualificationFailure("partial_provisioning_requires_review")
        owned.remove_volumes()
        evidence["local_cleanup_complete"] = True
        shutil.rmtree(private)
        evidence["generated_private_material_destroyed"] = True
        (state / "manifest.json").write_text(json.dumps(evidence, indent=2) + "\n")
        report(json.dumps({"state": str(state), "cleanup_complete": True}), flush=True)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--organization-id", required=True)
    parser.add_argument("--qualifier", type=Path, required=True)
    args = parser.parse_args()
    try:
        run(args)
    except QualificationFailure as error:
        report(
            json.dumps(
                {
                    "failed": True,
                    "stage": str(error),
                    "guidance": "inspect owned manifest; no raw subprocess output printed",
                }
            ),
            flush=True,
        )
        raise SystemExit(1) from None
    except Exception:
        report(
            json.dumps(
                {
                    "failed": True,
                    "stage": "unexpected_or_sdk_failure",
                    "guidance": (
                        "inspect owned manifest; secrets retained if cleanup could not be verified"
                    ),
                }
            ),
            flush=True,
        )
        raise SystemExit(1) from None


if __name__ == "__main__":
    main()
