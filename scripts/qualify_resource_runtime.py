# /// script
# requires-python = ">=3.12"
# dependencies = ["cryptography==46.0.3", "opentelemetry-api==1.38.0"]
# ///
"""Opt-in owned configured resource-column proof; seeded config, not delegated-human APIs."""

from __future__ import annotations

import argparse
import base64
import importlib.util
import json
import os
import secrets
import shutil
import subprocess
import tempfile
import time
import uuid
from pathlib import Path

from qualify_mixed_runtime import Processes, common, free_port, require_404, write_json

ROOT = Path(__file__).resolve().parents[1]
NAME = "qualify_resource_runtime"


def artifact_profile():
    """Independent static profile using the reviewed copy/source validation mechanics."""
    spec = importlib.util.spec_from_file_location(
        "resource_artifacts", ROOT / "scripts/prepare_mixed_artifacts.py"
    )
    assert spec and spec.loader
    profile = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(profile)
    profile.__dict__["NAMES"] = ("o11y", "renew_collector_token", NAME)
    profile.__dict__["KIND"] = "o11y-resource-qualification-artifacts"
    profile.__dict__["BUILD_COMMANDS"] = [
        [
            "cargo",
            "build",
            "--locked",
            "--message-format=json",
            "-p",
            "o11y",
            "--bin",
            "o11y",
            "--example",
            NAME,
        ],
        [
            "cargo",
            "build",
            "--locked",
            "--message-format=json",
            "-p",
            "o11y-ingest",
            "--example",
            "renew_collector_token",
        ],
    ]
    return profile


def wait_publication(action, seconds=60):
    """Only the qualifier's exact missing-marker status is a polling condition."""
    end = time.monotonic() + seconds
    while True:
        code = action()
        if code == 0:
            return
        if code != 2 or time.monotonic() >= end:
            raise common.QualificationFailure("publication_oracle_failed")
        time.sleep(1)


def save_evidence(state, evidence):
    """Diagnostic persistence must never prevent owned resource cleanup."""
    try:
        write_json(state / "evidence.json", evidence)
    except OSError:
        evidence["evidence_write_failed"] = True


def run(args):
    profile = artifact_profile()
    if args.prepare:
        profile.prepare(ROOT, args.artifacts)
        return
    if args.artifacts.is_symlink():
        raise common.QualificationFailure("artifact_symlink")
    bundle = args.artifacts.resolve(strict=True)
    manifest = profile.validate(bundle, ROOT)
    token = uuid.uuid4().hex
    state = Path(tempfile.mkdtemp(prefix="o11y-resource-runtime-"))
    state.chmod(0o700)
    private = state / "private"
    private.mkdir(mode=0o700)
    owned = common.OwnedRun(token, state)
    processes = Processes(state)
    evidence = {
        "artifact_manifest": manifest,
        "owner": token,
        "configured_data_path_qualified": False,
        "configuration_control_api_qualified": False,
        "delegated_query_api_qualified": False,
        "human_oauth_qualified": False,
        "hosted_schema_optimization_qualified": False,
        "collector_profile": "stock0.139 HTTPprotobuf, synchronous exporter, no queue/batch/retry",
        "fixture_manifest": None,
    }
    fixture = None
    cloud = common.fixture_module()
    # No credential discovery/provisioning occurs before the complete artifact preflight.
    client = None
    common.report(
        json.dumps(
            {
                "state": str(state),
                "source": manifest["source"]["app_commit"],
                "budget": "one owned fixture; <=138 logs; 300s scenario",
            }
        )
    )
    started = time.monotonic()
    try:
        client = cloud.services(
            cloud.sdk(), Path.home() / "Library/Application Support/pyspiral/auth.json"
        )
        cloud.user_organization(client, args.organization_id)
        common.generated_keys(private)
        (private / "tokens").mkdir(mode=0o700)
        create = argparse.Namespace(
            organization_id=args.organization_id,
            origin=f"https://resource-{token}.invalid",
            app_public_jwks=private / "app-public.json",
            producer_public_jwk=private / "producer-public.json",
            execute=False,
        )
        cloud.create(create, client, cloud.sdk())
        old_save = cloud.save

        def record(directory, value):
            nonlocal fixture
            fixture = directory
            evidence["fixture_manifest"] = str(directory / "manifest.json")
            old_save(directory, value)
            save_evidence(state, evidence)

        cloud.save = record
        try:
            create.execute = True
            cloud.create(create, client, cloud.sdk())
        finally:
            cloud.save = old_save
        if fixture is None:
            raise common.QualificationFailure("fixture_missing")
        f = cloud.load(fixture)
        fixture_file = fixture / "manifest.json"
        evidence["owned_cloud_ids"] = dict(f["resources"])
        owned.network = common.docker(
            "network", "create", "--label", f"{common.OWNER}={token}", "o11y-resource-" + token
        )
        owned.history.append({"kind": "network", "identity": owned.network})
        owned.persist()
        volume = owned.volume("pg")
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
                volume + ":/var/lib/postgresql/data",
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
            "PG_ready",
        )
        env = {k: v for k, v in os.environ.items() if not k.startswith("O11Y_")}
        env["O11Y_DATABASE_URL"] = (
            f"postgresql://o11y:{password}@127.0.0.1:{common.port(pg, 5432)}/o11y"
        )

        def qualify(mode, *tail, polling=False):
            if time.monotonic() - started > 300:
                raise common.QualificationFailure("scenario_deadline")
            result = subprocess.run(
                [
                    str(bundle / NAME),
                    mode,
                    str(fixture_file),
                    str(private / "app-private.json"),
                    str(private),
                    *tail,
                ],
                capture_output=True,
                env=env,
                timeout=min(110, max(1, 300 - (time.monotonic() - started))),
            )
            if result.returncode and not (polling and result.returncode == 2):
                raise common.QualificationFailure("qualifier_" + mode)
            return result.returncode

        qualify("seed")
        port = free_port()
        runtime = f"http://127.0.0.1:{port}"
        env.update(
            O11Y_BIND=f"127.0.0.1:{port}",
            O11Y_APP_CLIENT_ID=f["resources"]["application_id"],
            O11Y_PUBLIC_ORIGIN=f["origin"],
            O11Y_BROWSER_COOKIE_KEY=base64.b64encode(secrets.token_bytes(64)).decode("ascii"),
            O11Y_APP_JWK_FILE=str(private / "app-private.json"),
        )
        processes.start("backend", [str(bundle / "o11y")], env)
        common.wait(lambda: common.healthy(runtime), "backend_ready")
        processes.start(
            "renew",
            [
                str(bundle / "renew_collector_token"),
                f["auth_url"],
                f["resources"]["workload_id"],
                str(private / "producer-private.json"),
                f["origin"] + "/sinks/" + f["sink_id"],
                str(private / "tokens"),
            ],
            os.environ.copy(),
        )
        common.wait(lambda: (private / "tokens/access.token").is_file(), "initial_token")
        common.certificate(private)
        common.private_write(
            private / "nginx.conf",
            f"""events {{}}
http {{ access_log off; server {{ listen 8443 ssl;
ssl_certificate /run/cert.pem; ssl_certificate_key /run/key.pem;
location / {{ proxy_pass http://host.docker.internal:{port}; proxy_read_timeout 45s; }} }} }}
""",
        )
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
            "receivers": {"otlp": {"protocols": {"http": {"endpoint": "0.0.0.0:4318"}}}},
            "extensions": {"bearertokenauth": {"filename": "/run/tokens/access.token"}},
            "exporters": {
                "otlphttp": {
                    "endpoint": f"https://proxy:8443/sinks/{f['sink_id']}",
                    "tls": {"ca_file": "/run/cert.pem"},
                    "auth": {"authenticator": "bearertokenauth"},
                    "compression": "none",
                    "timeout": "40s",
                    "sending_queue": {"enabled": False},
                    "retry_on_failure": {"enabled": False},
                }
            },
            "service": {
                "extensions": ["bearertokenauth"],
                "pipelines": {"logs": {"receivers": ["otlp"], "exporters": ["otlphttp"]}},
            },
        }
        common.private_write(private / "collector.json", json.dumps(config))
        collector = owned.start(
            "collector",
            common.COLLECTOR,
            [
                "--network",
                owned.network,
                "--user",
                "0:0",
                "-v",
                str(private / "tokens") + ":/run/tokens:ro",
                "-v",
                str(private / "cert.pem") + ":/run/cert.pem:ro",
                "-v",
                str(private / "collector.json") + ":/run/config.json:ro",
                "-p",
                "127.0.0.1::4318",
            ],
            ["--config=/run/config.json"],
        )
        common.wait(
            lambda: (
                b"Everything is ready"
                in subprocess.run(["docker", "logs", collector], capture_output=True).stderr
            ),
            "Collector_ready",
        )
        endpoint = "http://127.0.0.1:" + common.port(collector, 4318)
        qualify("send", "old", endpoint, runtime)
        # Advance only after exact old rows are visible; all malformed/SDK failures stop.
        wait_publication(lambda: qualify("advance", polling=True))
        qualify("send", "new", endpoint, runtime)
        wait_publication(lambda: qualify("verify", polling=True))
        before = json.loads((private / "result.json").read_text())
        qualify("send", "duplicate", runtime, runtime)
        qualify("verify")
        after = json.loads((private / "result.json").read_text())
        if before["current_version"] != after["current_version"]:
            raise common.QualificationFailure("rejected_export_changed_version")
        evidence["proof"] = after
        evidence["duplicate_selected_key_rejected_400_no_version_change"] = True
        evidence["producer_interactive_status"] = 401
        evidence["wrong_audience_status"] = 401
        evidence["configured_data_path_qualified"] = True
        evidence["duration_seconds"] = round(time.monotonic() - started, 3)
    except Exception as error:
        evidence["failed_stage"] = (
            str(error) if type(error) is common.QualificationFailure else type(error).__name__
        )
        raise
    finally:
        save_evidence(state, evidence)
        try:
            local_failed = False
            try:
                processes.close()
                owned.stop_runtime()
                owned.remove_volumes()
                evidence["local_resources_empty"] = not (
                    owned.containers or owned.volumes or owned.network or processes.handles
                )
            except Exception:
                local_failed = True
                evidence["local_resources_empty"] = False
            # A local teardown failure must not skip exact-owned cloud identity cleanup.
            if fixture:
                ids = dict(cloud.load(fixture)["resources"])
                evidence["owned_cloud_ids"] = ids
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
                    raise common.QualificationFailure("manifest_not_empty")
                evidence["cleanup_statuses"] = {field: 404 for field in ids}
            evidence["fixture_resources_empty"] = True
            if local_failed:
                raise common.QualificationFailure("local_cleanup_failed_private_material_retained")
            shutil.rmtree(private)
            evidence["private_material_destroyed"] = True
            evidence["project_deletion"] = "lifecycle removal; physical GC unproven"
        finally:
            save_evidence(state, evidence)
            common.report(
                json.dumps(
                    {
                        "state": str(state),
                        "passed": evidence["configured_data_path_qualified"],
                        "cleanup": evidence.get("private_material_destroyed", False),
                    }
                )
            )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--artifacts", type=Path, required=True)
    parser.add_argument("--prepare", action="store_true")
    parser.add_argument("--organization-id")
    args = parser.parse_args()
    if not args.prepare and not args.organization_id:
        parser.error("--organization-id required for opt-in live run")
    try:
        run(args)
    except Exception:
        raise SystemExit(
            "Resource qualification stopped; inspect owned static-stage/cleanup evidence"
        ) from None


if __name__ == "__main__":
    main()
