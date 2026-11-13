# /// script
# requires-python = ">=3.12"
# dependencies = ["cryptography==46.0.3", "opentelemetry-api==1.38.0"]
# ///
"""Opt-in bounded real-SDK mixed-signal/queue proof. Never prints child output or credentials."""

from __future__ import annotations

import argparse
import base64
import hashlib
import http.client
import importlib.util
import json
import os
import secrets
import shutil
import socket
import subprocess
import tempfile
import threading
import time
import uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import prepare_mixed_artifacts as artifacts

ROOT = Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location(
    "configured_qualification", ROOT / "deploy/container/qualify_configured.py"
)
assert spec is not None and spec.loader is not None
common = importlib.util.module_from_spec(spec)
spec.loader.exec_module(common)
Failure = common.QualificationFailure


class Pending(Failure):
    """Only a correctly decoded expected payload is not visible yet."""


def grant_matches(grant, project_ids, scopes):
    return (
        not grant.projects.all
        and set(grant.projects.project_ids) == set(project_ids)
        and set(grant.scopes) == set(scopes)
    )


HISTORICAL_SOURCE = "93503810616923700d3051dbfafca2a9b7df403b"
HISTORICAL_BINARY_HASHES = {
    "o11y": "807c176e545251e507f84c21761bd36d41b39fb3b59e536ac35d1d71e1670b2e",
    "renew_collector_token": "5324d760f7372527b389d589b9e97c8535862071e1e8381e36900a858ad16af7",
}
HISTORICAL_QUALIFIER_SHA256 = "760eafa34422ed6fb89093edbc3b61b97de223a6df58b2e41cb79bdaf9127df0"
HISTORICAL_QUALIFIER_CHECKPOINT = "23782d820cec7a7b663823b7326be0e72a686515"
HISTORICAL_LIBRARY_SOURCE = "52eebfcdd98a3d56dbc75cfe00c38e98f7b76503"


def write_json(path, value):
    path.write_text(json.dumps(value, indent=2) + "\n")


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


class ResponseFault:
    """Trusted local test proxy: no auth/body persistence; fail once AFTER upstream success."""

    def __init__(self, runtime_port, sink, marker, evidence):
        self.runtime_port, self.sink, self.marker, self.evidence = (
            runtime_port,
            sink,
            marker.encode(),
            evidence,
        )
        self.allowed_sinks: list[str] = [sink]
        self.seen = set()
        self.lock = threading.Lock()
        self.bound = threading.BoundedSemaphore(8)

    def handler(self):
        owner = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, format: str, *_args):
                pass

            def do_POST(self):
                if not owner.bound.acquire(blocking=False):
                    self.send_error(503)
                    return
                try:
                    self.forward()
                except (OSError, http.client.HTTPException, ValueError):
                    self.send_response(503)
                    self.send_header("Content-Length", "0")
                    self.end_headers()
                finally:
                    owner.bound.release()

            def forward(self):
                self.connection.settimeout(10)
                if self.path not in {
                    f"/sinks/{sink}/v1/{signal}"
                    for sink in owner.allowed_sinks
                    for signal in ["logs", "traces", "metrics"]
                }:
                    self.send_error(404)
                    return
                size = int(self.headers.get("Content-Length", "-1"))
                if not 0 <= size <= 8 * 1024 * 1024:
                    self.send_error(413)
                    return
                body = self.rfile.read(size)
                digest = hashlib.sha256(body).hexdigest()
                headers = {
                    key: self.headers[key]
                    for key in ["Authorization", "Content-Type"]
                    if key in self.headers
                }
                started = time.time_ns()
                conn = http.client.HTTPConnection("127.0.0.1", owner.runtime_port, timeout=40)
                try:
                    conn.request("POST", self.path, body, headers)
                    upstream = conn.getresponse()
                    response = upstream.read(1024 * 1024 + 1)
                    if len(response) > 1024 * 1024:
                        raise ValueError("bounded response exceeded")
                    status = upstream.status
                    content_type = upstream.getheader("Content-Type", "application/x-protobuf")
                finally:
                    conn.close()
                fault_key = (self.path, digest)
                with owner.lock:
                    fail = (
                        status == 200
                        and self.path.startswith(f"/sinks/{owner.sink}/")
                        and owner.marker in body
                        and fault_key not in owner.seen
                    )
                    if fail:
                        owner.seen.add(fault_key)
                    event = {
                        "path": self.path,
                        "body_sha256": digest,
                        "upstream_status": status,
                        "downstream_status": 503 if fail else status,
                        "started_unix_nanos": str(started),
                        "completed_unix_nanos": str(time.time_ns()),
                    }
                    with owner.evidence.open("a") as file:
                        file.write(json.dumps(event) + "\n")
                self.send_response(503 if fail else status)
                self.send_header("Content-Type", content_type)
                self.send_header("Content-Length", "0" if fail else str(len(response)))
                self.end_headers()
                if not fail:
                    self.wfile.write(response)

        return Handler


class Processes:
    def __init__(self, state):
        self.state, self.handles, self.history = state, [], []

    def start(self, role, args, env):
        log = (self.state / (role + ".log")).open("ab")
        try:
            proc = subprocess.Popen(args, env=env, stdout=log, stderr=log)
        finally:
            log.close()
        self.handles.append(proc)
        self.history.append({"pid": proc.pid, "role": role})
        write_json(self.state / "processes.json", self.history)
        return proc

    def stop(self, proc):
        if proc.poll() is None:
            proc.terminate()
            try:
                proc.wait(timeout=35)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait(timeout=10)
        self.handles.remove(proc)

    def close(self):
        for proc in self.handles[:][::-1]:
            self.stop(proc)


def select_artifacts(args):
    if args.artifacts.is_symlink():
        raise Failure("artifact_directory_symlink")
    args.artifacts = args.artifacts.resolve(strict=True)
    artifact_manifest = None
    if args.historical_935:
        for name, expected in HISTORICAL_BINARY_HASHES.items():
            if artifacts.binary_digest(args.artifacts / name) != expected:
                raise Failure("historical_frozen_binary_identity")
        if args.qualifier is None or not args.qualifier.is_file():
            raise Failure("historical_qualifier_required")
        artifacts.regular(args.qualifier, artifacts.MAX_BINARY_BYTES, executable=True)
        args.qualifier = args.qualifier.resolve(strict=True)
        if artifacts.binary_digest(args.qualifier) != HISTORICAL_QUALIFIER_SHA256:
            raise Failure("historical_qualifier_identity")
        source = HISTORICAL_SOURCE
        binary_hashes = HISTORICAL_BINARY_HASHES
    else:
        artifact_manifest = artifacts.validate(args.artifacts)
        selected = args.artifacts / "qualify_mixed_runtime"
        if args.qualifier is not None and args.qualifier.resolve() != selected.resolve():
            raise Failure("qualifier_must_match_prepared_bundle")
        args.qualifier = selected
        source = artifact_manifest["source"]["app_commit"]
        binary_hashes = {
            name: entry["sha256"] for name, entry in artifact_manifest["artifacts"].items()
        }
    return artifact_manifest, source, binary_hashes


def run(args):
    artifact_manifest, source, binary_hashes = select_artifacts(args)
    token = uuid.uuid4().hex
    state = Path(tempfile.mkdtemp(prefix="o11y-mixed-"))
    state.chmod(0o700)
    private = state / "private"
    private.mkdir(mode=0o700)
    owned = common.OwnedRun(token, state)
    processes = Processes(state)
    fixture = None
    extra_project = None
    server = thread = None
    cloud = common.fixture_module()
    client = cloud.services(
        cloud.sdk(), Path.home() / "Library/Application Support/pyspiral/auth.json"
    )
    evidence = {
        "owner": token,
        "backend_source": source,
        "binary_hashes": binary_hashes,
        "artifact_manifest": artifact_manifest,
        "historical_935": args.historical_935,
        "qualifier_sha256": HISTORICAL_QUALIFIER_SHA256
        if args.historical_935
        else binary_hashes["qualify_mixed_runtime"],
        "backend_artifact_role": "o11y",
        "qualifier_source_checkpoint": HISTORICAL_QUALIFIER_CHECKPOINT
        if args.historical_935
        else source,
        "human_oauth_qualified": False,
        "two_installations_qualified": False,
    }
    common.report(
        json.dumps(
            {"state": str(state), "scope": "one installation; two owned Projects/sinks; <=500 rows"}
        )
    )
    try:
        cloud.user_organization(client, args.organization_id)
        common.generated_keys(private)
        origin = f"https://mixed-{token}.invalid"
        create = argparse.Namespace(
            organization_id=args.organization_id,
            origin=origin,
            app_public_jwks=private / "app-public.json",
            producer_public_jwk=private / "producer-public.json",
            execute=False,
        )
        cloud.create(create, client, cloud.sdk())
        old_save = cloud.save

        def record(directory, manifest):
            nonlocal fixture
            fixture = directory
            old_save(directory, manifest)

        cloud.save = record
        try:
            create.execute = True
            cloud.create(create, client, cloud.sdk())
        finally:
            cloud.save = old_save
        if fixture is None:
            raise Failure("fixture_not_recorded")
        first = cloud.load(fixture)
        evidence["owned_cloud_ids"] = dict(first["resources"])
        project_wire, apps_wire, workloads_wire = [
            cloud.wire(cloud.sdk(), name) for name in ["project", "apps", "workloads"]
        ]
        project = client.projects.create_project(
            project_wire.ProjectCreateProjectRequest(
                description=first["name"], id_prefix="o11y-fixture"
            )
        ).project
        extra_project = project.id
        evidence["extra_project_id"] = extra_project
        write_json(
            state / "extra-project.json",
            {
                "project_id": extra_project,
                "organization_id": first["organization_id"],
                "description": first["name"],
            },
        )
        if project.organization_id != first["organization_id"]:
            raise Failure("extra_Project_scope")
        projects = apps_wire.AppsInstallationProjects(
            all=False, project_ids=[first["resources"]["project_id"], extra_project]
        )
        install = client.apps.request_installation(
            apps_wire.AppsInstallationRequest(
                application_id=first["resources"]["application_id"],
                projects=projects,
                scopes=cloud.SCOPES,
            )
        )
        if install.id != first["resources"]["installation_id"]:
            raise Failure("installation_extension_identity")
        if not grant_matches(install.requested, projects.project_ids, cloud.SCOPES):
            raise Failure("installation_extension_requested_grant")
        install = client.apps.review_installation(
            install.id, apps_wire.AppsInstallationReview(approve=True, requested=install.requested)
        )
        if install.status != "active" or not grant_matches(
            install.approved, projects.project_ids, cloud.SCOPES
        ):
            raise Failure("installation_extension_grant")
        second = json.loads(json.dumps(first))
        second["resources"]["project_id"] = extra_project
        second["sink_id"] = str(uuid.uuid4())
        manifests = [first, second]
        client.workloads.update_workload(
            first["resources"]["workload_id"],
            workloads_wire.WorkloadsUpdateWorkloadRequest(name=first["name"], audiences=[origin]),
        )
        evidence["owned_cloud_ids"] = dict(first["resources"])
        evidence["extra_project_id"] = extra_project
        evidence["sinks"] = [m["sink_id"] for m in manifests]
        owned.network = common.docker(
            "network", "create", "--label", f"{common.OWNER}={token}", "o11y-mixed-" + token
        )
        owned.history.append({"kind": "network", "identity": owned.network})
        owned.persist()
        pgvol, queuevol = [owned.volume(s) for s in ["pg", "queue"]]
        password = secrets.token_urlsafe(24)
        common.private_write(
            private / "postgres.env",
            f"POSTGRES_USER=o11y\nPOSTGRES_DB=o11y\nPOSTGRES_PASSWORD={password}\n",
        )
        pg = owned.start(
            "pg",
            common.POSTGRES,
            [
                "--network",
                owned.network,
                "--env-file",
                str(private / "postgres.env"),
                "-v",
                pgvol + ":/var/lib/postgresql/data",
                "-p",
                "127.0.0.1::5432",
            ],
        )
        common.wait(
            lambda: (
                subprocess.run(
                    ["docker", "exec", pg, "pg_isready", "-U", "o11y", "-d", "o11y"],
                    capture_output=True,
                ).returncode
                == 0
            ),
            "postgres_readiness",
        )
        env = {key: value for key, value in os.environ.items() if not key.startswith("O11Y_")}
        env["O11Y_DATABASE_URL"] = (
            f"postgresql://o11y:{password}@127.0.0.1:{common.port(pg, 5432)}/o11y"
        )
        runs = []
        for index, manifest in enumerate(manifests):
            run_dir = private / str(index)
            run_dir.mkdir(mode=0o700)
            manifest_file = state / f"sink-{index}.json"
            write_json(manifest_file, manifest)
            runs.append((manifest_file, run_dir))

        def qualify(index, mode, *tail):
            path, directory = runs[index]
            try:
                result = subprocess.run(
                    [
                        str(args.qualifier),
                        mode,
                        str(path),
                        str(private / "app-private.json"),
                        str(directory),
                        *tail,
                    ],
                    capture_output=True,
                    text=True,
                    env=env,
                    timeout=300,
                    check=False,
                )
            except (OSError, subprocess.TimeoutExpired):
                raise Failure("qualifier_" + mode) from None
            if result.returncode:
                detail = result.stderr.strip().removeprefix("Mixed qualification failed: ")
                if mode.startswith("verify") and detail == "publication pending":
                    raise Pending("publication_pending")
                # Only exact source-defined static diagnoses; never arbitrary child/SDK text.
                allowed = {
                    "native time/revision/context mismatch",
                    "unexpected known protobuf payload",
                    "missing/duplicate protobuf payload multiset mismatch",
                    "native numeric bits/null mismatch",
                    "required native oracle cell null",
                    "native oracle column missing/type invalid",
                    "native family invalid",
                    "native name mismatch",
                    "retained stable target changed",
                    "reader target unavailable",
                    "native oracle scan unavailable",
                    "native oracle batch unavailable",
                    "Collector export not acknowledged",
                }
                suffix = "/" + detail.replace(" ", "_") if detail in allowed else ""
                raise Failure("qualifier_" + mode + suffix)
            return result.stdout.strip()

        for i in range(2):
            qualify(i, "seed")
        runtime_port = free_port()
        runtime = f"http://127.0.0.1:{runtime_port}"
        env.update(
            O11Y_BIND=f"127.0.0.1:{runtime_port}",
            O11Y_APP_CLIENT_ID=first["resources"]["application_id"],
            O11Y_PUBLIC_ORIGIN=origin,
            O11Y_BROWSER_COOKIE_KEY=base64.b64encode(secrets.token_bytes(64)).decode("ascii"),
            O11Y_APP_JWK_FILE=str(private / "app-private.json"),
        )
        toggle = private / "reject-publication"
        publication_events = state / "publication-events.jsonl"
        backend_command = (
            [
                str(args.qualifier),
                "serve",
                first["resources"]["project_id"],
                str(toggle),
                str(publication_events),
            ]
            if args.publication_only or args.catalog_response_loss
            else [str(args.artifacts / "o11y")]
        )
        if args.publication_only or args.catalog_response_loss:
            evidence["backend_source"] = (
                HISTORICAL_LIBRARY_SOURCE if args.historical_935 else source
            )
            evidence["backend_artifact_role"] = "qualify_mixed_runtime"
            evidence["qualifier_library_source"] = (
                HISTORICAL_LIBRARY_SOURCE if args.historical_935 else source
            )
            evidence["backend_composition"] = (
                "public configured_router_with_http; one SDK attempt; "
                "trusted exact-Project publication fault"
            )
        backend = processes.start("backend", backend_command, env)
        common.wait(lambda: common.healthy(runtime), "native_backend_readiness")
        for i, manifest in enumerate(manifests):
            processes.start(
                f"renew-{i}",
                [
                    str(args.artifacts / "renew_collector_token"),
                    manifest["auth_url"],
                    first["resources"]["workload_id"],
                    str(private / "producer-private.json"),
                    origin,
                    str(runs[i][1]),
                ],
                os.environ.copy(),
            )
            common.wait(lambda i=i: (runs[i][1] / "access.token").is_file(), "initial_token")
            shutil.copyfile(runs[i][1] / "access.token", runs[i][1] / "original.token")
            (runs[i][1] / "original.token").chmod(0o600)
        original_hash = hashlib.sha256((runs[0][1] / "original.token").read_bytes()).digest()
        qualify(0, "original", runtime)
        original_at = time.monotonic()
        fault = ResponseFault(
            runtime_port,
            first["sink_id"],
            f"mixed-{first['run_id']}-{first['sink_id']}-ambiguous-http",
            state / "requests.jsonl",
        )
        fault.allowed_sinks = evidence["sinks"]
        server = ThreadingHTTPServer(("127.0.0.1", 0), fault.handler())
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        common.certificate(private)
        proxy_config = f"""events {{}}
http {{
 access_log off;
 server {{
  listen 8443 ssl; http2 on;
  ssl_certificate /run/cert.pem;
  ssl_certificate_key /run/key.pem;
  location /opentelemetry.proto.collector. {{
   grpc_pass grpc://host.docker.internal:{runtime_port};
   grpc_read_timeout 40s;
  }}
  location / {{
   proxy_pass http://host.docker.internal:{server.server_port};
   proxy_read_timeout 40s;
  }}
 }}
}}
"""
        common.private_write(private / "nginx.conf", proxy_config)
        owned.start(
            "proxy",
            common.NGINX,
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
            "receivers": {},
            "extensions": {
                "file_storage": {
                    "directory": "/queue",
                    "fsync": True,
                    "create_directory": True,
                    "recreate": False,
                }
            },
            "exporters": {},
            "service": {"extensions": ["file_storage"], "pipelines": {}},
        }
        for i, manifest in enumerate(manifests):
            auth = f"bearertokenauth/sink{i}"
            config["extensions"][auth] = {"filename": f"/run/token{i}/access.token"}
            config["service"]["extensions"].append(auth)
            for j, transport in enumerate(["http", "grpc"]):
                key = f"otlp/sink{i}{transport}"
                config["receivers"][key] = {
                    "protocols": {"http": {"endpoint": f"0.0.0.0:{4318 + i * 2 + j}"}}
                }
                export_key = f"{'otlphttp' if transport == 'http' else 'otlp'}/sink{i}"
                config["exporters"][export_key] = {
                    "endpoint": f"https://proxy:8443/sinks/{manifest['sink_id']}"
                    if transport == "http"
                    else "proxy:8443",
                    **(
                        {"headers": {"x-o11y-sink-id": manifest["sink_id"]}}
                        if transport == "grpc"
                        else {}
                    ),
                    "tls": {"ca_file": "/run/ca.pem"},
                    "auth": {"authenticator": auth},
                    "compression": "none",
                    "timeout": "40s",
                    "retry_on_failure": {
                        "enabled": True,
                        "initial_interval": "1s",
                        "max_interval": "2s",
                        "max_elapsed_time": "0s",
                    },
                    "sending_queue": {
                        "enabled": True,
                        "storage": "file_storage",
                        "sizer": "bytes",
                        "queue_size": 65536,
                        "num_consumers": 1,
                        "block_on_overflow": False,
                        "wait_for_result": False,
                    },
                }
                for signal in ["logs", "traces", "metrics"]:
                    config["service"]["pipelines"][f"{signal}/sink{i}{transport}"] = {
                        "receivers": [key],
                        "exporters": [export_key],
                    }
        common.private_write(private / "collector.json", json.dumps(config))
        collector_args = [
            "--network",
            owned.network,
            "--user",
            "0:0",
            "-v",
            queuevol + ":/queue",
            "-v",
            str(private / "collector.json") + ":/etc/otelcol/config.json:ro",
            "-v",
            str(private / "cert.pem") + ":/run/ca.pem:ro",
        ]
        for i, (_, directory) in enumerate(runs):
            collector_args += ["-v", str(directory) + f":/run/token{i}:ro"]
        for port in range(4318, 4322):
            collector_args += ["-p", f"127.0.0.1::{port}"]

        def start_collector(role):
            container = owned.start(
                role, common.COLLECTOR, collector_args, ["--config=/etc/otelcol/config.json"]
            )
            common.wait(
                lambda: (
                    b"Everything is ready"
                    in subprocess.run(["docker", "logs", container], capture_output=True).stderr
                ),
                "collector_ready",
            )
            receivers = [
                [f"http://127.0.0.1:{common.port(container, 4318 + i * 2 + j)}" for j in range(2)]
                for i in range(2)
            ]
            return container, receivers

        collector, receivers = start_collector("collector")
        monitors = [
            processes.start(
                f"monitor-{i}",
                [
                    str(args.qualifier),
                    "monitor",
                    str(path),
                    str(private / "app-private.json"),
                    str(directory),
                ],
                env,
            )
            for i, (path, directory) in enumerate(runs)
        ]

        def send_phase(phase, indices=range(2)):
            for i in indices:
                qualify(i, "payloads", phase)
                qualify(
                    i, "enqueue" if phase == "queued" else "send", phase, *receivers[i], runtime
                )

        def verify(phases, indices=range(2)):
            for i in indices:
                qualify(i, "verify-mixed", *phases)

        send_phase("initial")
        common.wait(lambda: verify_ready(verify, ["initial"]), "initial_publication", seconds=90)
        if args.catalog_response_loss:
            before = json.loads((runs[0][1] / "verification.json").read_text())
            common.docker("pause", collector, stage="serial_catalog_response_probe")
            common.private_write(toggle, "after")
            qualify(0, "payloads", "catalog-loss")
            statuses = []
            hashes = []
            for signal in ["logs", "traces", "metrics"]:
                body = (runs[0][1] / f"catalog-loss-http-{signal}.pb").read_bytes()
                hashes.append(hashlib.sha256(body).hexdigest())
                connection = http.client.HTTPConnection("127.0.0.1", runtime_port, timeout=40)
                try:
                    connection.request(
                        "POST",
                        f"/sinks/{first['sink_id']}/v1/{signal}",
                        body,
                        {
                            "Authorization": "Bearer " + (runs[0][1] / "access.token").read_text(),
                            "Content-Type": "application/x-protobuf",
                        },
                    )
                    response = connection.getresponse()
                    statuses.append(response.status)
                    response.read(1024 * 1024)
                finally:
                    connection.close()
                if statuses[-1] != 503:
                    raise Failure("catalog_response_loss_app_status")
            events = [json.loads(line) for line in publication_events.read_text().splitlines()]
            if len(events) != 3 or not all(
                event.get("catalog_response_lost_after_200") is True for event in events
            ):
                raise Failure("catalog_response_loss_forwarding")

            def catalog_ready(mode):
                try:
                    qualify(0, mode)
                    return True
                except Pending:
                    return False

            common.wait(
                lambda: catalog_ready("verify-catalog-once"), "committed_before_replay", seconds=60
            )
            committed = json.loads((runs[0][1] / "verification.json").read_text())
            if any(
                old == new
                for old, new in zip(before["versions"], committed["versions"], strict=True)
            ):
                raise Failure("catalog_response_loss_version_not_changed")
            toggle.unlink()
            qualify(0, "direct-http", "catalog-loss", runtime, runtime, runtime)
            common.wait(
                lambda: catalog_ready("verify-catalog-twice"), "exact_payload_replay", seconds=60
            )
            replay = json.loads((runs[0][1] / "verification.json").read_text())
            evidence["catalog_commit_response_loss"] = {
                "app_statuses": statuses,
                "upstream_publish_200_responses_replaced": len(events),
                "payload_sha256_replayed_unchanged": hashes,
                "before_versions": before["versions"],
                "committed_before_replay_versions": committed["versions"],
                "committed_before_replay_counts": committed["matched_rows"],
                "after_exact_replay_counts": replay["matched_rows"],
                "serial_project_writes": True,
                "sdk_transport_retries": False,
            }
        elif args.publication_only:
            before = json.loads((runs[0][1] / "verification.json").read_text())
            toggle.touch(mode=0o600)
            qualify(0, "payloads", "publication")
            body = (runs[0][1] / "publication-http-logs.pb").read_bytes()
            connection = http.client.HTTPConnection("127.0.0.1", runtime_port, timeout=40)
            connection.request(
                "POST",
                f"/sinks/{first['sink_id']}/v1/logs",
                body,
                {
                    "Authorization": "Bearer " + (runs[0][1] / "access.token").read_text(),
                    "Content-Type": "application/x-protobuf",
                },
            )
            response = connection.getresponse()
            rejected_status = response.status
            response.read(1024 * 1024)
            connection.close()
            if rejected_status not in [503, 504]:
                raise Failure("publication_failure_ack_or_status")
            qualify(0, "enqueue", "publication", *receivers[0], runtime)
            common.wait(
                lambda: len(publication_events.read_text().splitlines()) >= 7,
                "first_publication_rejections",
                seconds=20,
            )
            # Freeze retry producers after the first wave, keeping unpublished attempts bounded.
            common.docker("pause", collector, stage="pause_publication_retries")
            qualify(1, "payloads", "publication")
            qualify(1, "direct", "publication", runtime, runtime, runtime)
            common.wait(
                lambda: verify_ready(verify, ["initial", "publication"], [1]),
                "unaffected_Project_publication",
                seconds=90,
            )

            def unpublished():
                hits = publication_events.read_text().splitlines()
                rows = (runs[0][1] / "read-observations.jsonl").read_text().splitlines()
                if len(hits) < 7 or not rows:
                    return False
                last = json.loads(rows[-1])
                fresh = int(last["started_unix_nanos"]) > int(
                    json.loads(hits[0])["time_unix_nanos"]
                )
                if fresh and (
                    last["versions"] != before["versions"] or last["rows"] != before["matched_rows"]
                ):
                    raise Failure("failed_publication_changed_namespace")
                return fresh

            common.wait(unpublished, "unpublished_native_oracle", seconds=20)
            hits = len(publication_events.read_text().splitlines())
            if hits > 50:
                raise Failure("publication_fault_attempt_budget")
            evidence["publication_failure"] = {
                "direct_app_status": rejected_status,
                "catalog_publish_interceptions_before_release": hits,
                "unchanged_published_versions": before["versions"],
                "unchanged_rows": before["matched_rows"],
                "other_Project_published_during_fault": True,
                "unpublished_versions_may_exist": True,
            }
            toggle.unlink()
            common.docker("unpause", collector, stage="release_publication_retries")
            common.wait(
                lambda: verify_ready(verify, ["initial", "publication"], [0]),
                "publication_retry_oracle",
                seconds=90,
            )
            evidence["publication_fault_qualified"] = True
        else:
            processes.stop(backend)
            send_phase("queued")
            common.docker("kill", "--signal", "KILL", collector, stage="collector_crash")
            owned.remove(collector)
            collector, receivers = start_collector("collector-restarted")
            backend = processes.start("backend-restarted", [str(args.artifacts / "o11y")], env)
            common.wait(lambda: common.healthy(runtime), "backend_restart")
            common.wait(
                lambda: verify_ready(verify, ["initial", "queued"]), "queue_replay", seconds=90
            )
            send_phase("ambiguous", [0])
            common.wait(
                lambda: (
                    len(fault.seen) == 3
                    and verify_ready(verify, ["initial", "queued", "ambiguous"], [0])
                ),
                "ambiguous_retry",
                seconds=90,
            )
            remaining = max(0, 100 - (time.monotonic() - original_at))
            if remaining:
                time.sleep(remaining)
            qualify(0, "expired", runtime)
            evidence["token_changed"] = (
                hashlib.sha256((runs[0][1] / "access.token").read_bytes()).digest() != original_hash
            )
            if not evidence["token_changed"]:
                raise Failure("renewal_not_observed")
            send_phase("restarted")
            common.wait(
                lambda: (
                    verify_ready(verify, ["initial", "queued", "ambiguous", "restarted"], [0])
                    and verify_ready(verify, ["initial", "queued", "restarted"], [1])
                ),
                "final_oracle",
                seconds=90,
            )
        for (_, directory), proc in zip(runs, monitors, strict=True):
            (directory / "monitor.stop").touch()
            proc.wait(timeout=30)
            if proc.returncode:
                raise Failure("concurrent_reader_failed")
        evidence["verification"] = [
            json.loads((directory / "verification.json").read_text()) for _, directory in runs
        ]
        evidence["actual_lost_response_faults"] = len(fault.seen)
        evidence["queue_profile"] = {
            "fsync": True,
            "queue_bytes_per_exporter": 65536,
            "pre_wal_batch": False,
            "collector_crash": (
                "not performed in isolated publication probes"
                if args.publication_only or args.catalog_response_loss
                else "SIGKILL then same retained volume"
            ),
        }
        evidence["catalog_response_loss_qualified"] = "catalog_commit_response_loss" in evidence
        evidence.setdefault("publication_fault_qualified", False)
        evidence["passed"] = True
    except Exception as error:
        evidence["failed_stage"] = (
            str(error) if isinstance(error, Failure) else type(error).__name__
        )
        raise
    finally:
        write_json(state / "evidence.json", evidence)
        if server:
            server.shutdown()
            server.server_close()
        if thread:
            thread.join(timeout=5)
        processes.close()
        owned.stop_runtime()
        if extra_project:
            extra = client.projects.read_project(extra_project)
            original = cloud.load(fixture)
            if (
                extra.organization_id != original["organization_id"]
                or extra.description != original["name"]
            ):
                raise Failure("extra_Project_cleanup_ownership")
            client.projects.delete_project(extra_project)
            require_404(lambda: client.projects.read_project(extra_project))
            evidence["extra_project_cleanup_status"] = 404
        if fixture:
            ids = dict(cloud.load(fixture)["resources"])
            evidence.setdefault("owned_cloud_ids", ids)
            write_json(state / "evidence.json", evidence)
            cloud.cleanup(fixture, client, execute=False)
            cloud.cleanup(fixture, client, execute=True)
            for field, read in [
                ("project_id", client.projects.read_project),
                ("application_id", client.apps.get_application),
                ("installation_id", client.apps.get_installation),
                ("workload_id", client.workloads.read_workload),
            ]:
                if field in ids:
                    require_404(lambda field=field, read=read: read(ids[field]))
            if cloud.load(fixture)["resources"]:
                raise Failure("cleanup_manifest_not_empty")
            evidence["cloud_cleanup"] = {field: 404 for field in ids}
            evidence["fixture_resources_empty"] = True
        owned.remove_volumes()
        evidence["local_tracking_empty"] = (
            not owned.containers and not owned.volumes and owned.network is None
        )
        evidence["owned_process_handles_empty"] = not processes.handles
        for i in range(2):
            observed = private / str(i) / "read-observations.jsonl"
            if observed.exists():
                shutil.copyfile(observed, state / f"read-observations-{i}.jsonl")
        shutil.rmtree(private)
        evidence["cleanup_complete"] = True
        evidence["project_deletion"] = (
            "lifecycle removal; physical garbage collection not qualified"
        )
        write_json(state / "evidence.json", evidence)
        common.report(
            json.dumps(
                {
                    "state": str(state),
                    "passed": evidence.get("passed", False),
                    "cleanup_complete": True,
                }
            )
        )


def verify_ready(verify, phases, indices=range(2)):
    try:
        verify(phases, indices)
        return True
    except Pending:
        return False


def require_404(read):
    try:
        read()
    except Exception as error:
        if getattr(error, "status", None) == 404:
            return
    raise Failure("cloud_cleanup_not_404")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--organization-id", required=True)
    parser.add_argument("--artifacts", type=Path, required=True)
    parser.add_argument(
        "--qualifier", type=Path, help="Historical mode only; prepared mode freezes it too"
    )
    parser.add_argument(
        "--historical-935",
        action="store_true",
        help="Explicit original frozen935 compatibility mode; never a fallback",
    )
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument(
        "--publication-only",
        action="store_true",
        help="Use public host composition to fail only owned Catalog publication, then retry",
    )
    modes.add_argument(
        "--catalog-response-loss",
        action="store_true",
        help="Forward owned Catalog commit, lose its SDK response, verify commit then replay",
    )
    args = parser.parse_args()
    try:
        run(args)
    except Exception:
        common.report(
            "Mixed qualification failed; inspect bounded stage evidence, not raw child output"
        )
        raise SystemExit(1) from None


if __name__ == "__main__":
    main()
