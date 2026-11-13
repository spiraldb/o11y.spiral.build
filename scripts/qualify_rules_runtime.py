# /// script
# requires-python = ">=3.12"
# dependencies = ["cryptography==46.0.3", "opentelemetry-api==1.38.0"]
# ///
"""Opt-in real rules-worker fixture, with seeded PG and no delegated-human/notification claim."""

from __future__ import annotations

import argparse
import base64
import hashlib
import json
import os
import re
import secrets
import shutil
import subprocess
import tempfile
import time
import uuid
from pathlib import Path

from qualify_mixed_runtime import Processes, common, free_port, require_404
from qualify_resource_runtime import artifact_profile as resource_profile
from qualify_resource_runtime import save_evidence

ROOT = Path(__file__).resolve().parents[1]
NAME = "qualify_rules_runtime"
GO_MODULE = "adapters/prometheus"


def artifact_profile():
    profile = resource_profile()  # A fresh isolated module; no mixed/resource globals mutate.
    profile.__dict__["NAMES"] = ("o11y", "renew_collector_token", NAME)
    profile.__dict__["KIND"] = "o11y-rules-runtime-artifacts"
    profile.__dict__["BUILD_COMMANDS"][0][-1] = NAME
    return profile


def go_source_identity(commit):
    """Bound the source identity to the actual tracked module, including its tests/locks."""
    if not isinstance(commit, str) or not re.fullmatch(r"[a-f0-9]{40}", commit):
        raise common.QualificationFailure("invalid_go_source_commit")
    profile = artifact_profile()
    names = profile.run_text(ROOT, "git", "ls-tree", "-r", "--name-only", commit, GO_MODULE)
    names = sorted(
        name
        for name in names.splitlines()
        if name.endswith(".go") or name in {f"{GO_MODULE}/go.mod", f"{GO_MODULE}/go.sum"}
    )
    if not names or f"{GO_MODULE}/go.mod" not in names or f"{GO_MODULE}/go.sum" not in names:
        raise common.QualificationFailure("go_module_source_missing")
    tree = hashlib.sha256()
    files = {}
    for name in names:
        result = subprocess.run(
            ["git", "show", f"{commit}:{name}"],
            cwd=ROOT,
            capture_output=True,
            timeout=15,
            check=True,
        )
        tree.update(
            name.encode() + b"\0" + str(len(result.stdout)).encode() + b"\0" + result.stdout
        )
        files[name] = hashlib.sha256(result.stdout).hexdigest()
    return {
        "source_tree_sha256": tree.hexdigest(),
        "go_mod_sha256": files[f"{GO_MODULE}/go.mod"],
        "go_sum_sha256": files[f"{GO_MODULE}/go.sum"],
    }


def unique_object(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError("duplicate manifest key")
        result[key] = value
    return result


def check_go_build_info(info, worker, go, build):
    first, *settings = info.splitlines()
    if first != f"{worker}: {go['go_version']}" or not re.fullmatch(
        r"go\d+\.\d+(?:\.\d+)?", go["go_version"]
    ):
        raise common.QualificationFailure("go_compiler_identity")
    records = [line.strip().split("\t") for line in settings]
    module = "github.com/spiraldb/o11y.spiral.build/adapters/prometheus"
    if [row for row in records if row and row[0] == "path"] != [["path", module]] or [
        row for row in records if row and row[0] == "mod"
    ] != [["mod", module, "(devel)"]]:
        raise common.QualificationFailure("go_main_module_identity")
    if any(row and row[0] == "=>" for row in records):
        raise common.QualificationFailure("go_replaced_dependency")
    locked = {}
    sums = (ROOT / GO_MODULE / "go.sum").read_text().splitlines()
    for dependency, version in {
        "github.com/prometheus/prometheus": "v0.316.0",
        "github.com/prometheus/otlptranslator": "v1.0.0",
    }.items():
        expected = [line.split() for line in sums if line.startswith(f"{dependency} {version} ")]
        observed = [
            row[1:] for row in records if len(row) > 1 and row[0] == "dep" and row[1] == dependency
        ]
        if len(expected) != 1 or observed != expected:
            raise common.QualificationFailure("go_engine_dependency_identity")
        locked[dependency] = version
    native_os = {"Darwin": "darwin", "Linux": "linux"}.get(build["system"])
    native_arch = {"arm64": "arm64", "aarch64": "arm64", "x86_64": "amd64"}.get(build["machine"])
    expected_settings = [
        f"GOOS={native_os}",
        f"GOARCH={native_arch}",
        "-trimpath=true",
        f"vcs.revision={go['source_app_commit']}",
        "vcs.modified=false",
    ]
    if (
        not native_os
        or not native_arch
        or any(records.count(["build", value]) != 1 for value in expected_settings)
    ):
        raise common.QualificationFailure("go_native_or_clean_build_identity")
    return locked


def validate_artifacts(directory):
    if directory.is_symlink():
        raise common.QualificationFailure("artifact_directory_symlink")
    bundle = directory.resolve(strict=True)
    profile = artifact_profile()
    manifest = profile.validate(bundle, ROOT)
    path = bundle / "go-worker.json"
    profile.regular(path, 65536)
    go = json.loads(path.read_text(), object_pairs_hook=unique_object)
    keys = {
        "version",
        "path",
        "size",
        "sha256",
        "source_app_commit",
        "source_tree_sha256",
        "go_mod_sha256",
        "go_sum_sha256",
        "go_version",
    }
    if (
        not isinstance(go, dict)
        or set(go) != keys
        or type(go["version"]) is not int
        or go["version"] != 1
        or go["path"] != "prometheus-worker"
    ):
        raise common.QualificationFailure("invalid_go_manifest_schema")
    if (
        type(go["size"]) is not int
        or go["size"] <= 0
        or not all(
            isinstance(go[k], str) and re.fullmatch(r"[a-f0-9]{64}", go[k])
            for k in ["sha256", "source_tree_sha256", "go_mod_sha256", "go_sum_sha256"]
        )
    ):
        raise common.QualificationFailure("invalid_go_artifact_identity")
    built_source = go_source_identity(go["source_app_commit"])
    current_source = go_source_identity(manifest["source"]["app_commit"])
    if built_source != current_source or any(go[key] != built_source[key] for key in built_source):
        raise common.QualificationFailure("go_source_or_locks_differ")
    worker = bundle / "prometheus-worker"
    metadata = profile.regular(worker, profile.MAX_BINARY_BYTES, executable=True)
    if metadata.st_size != go["size"] or profile.binary_digest(worker) != go["sha256"]:
        raise common.QualificationFailure("go_worker_integrity")
    info = profile.run_text(ROOT, "go", "version", "-m", str(worker))
    check_go_build_info(info, worker, go, manifest["build"])
    return bundle, manifest, go


def one_instance(observation, condition):
    state = observation["evaluation"]
    return (
        state["health"] == "ok"
        and len(state["instances"]) == 1
        and state["instances"][0]["condition"] == condition
        and not observation["isEvaluating"]
    )


def require_same_episode(before, after):
    a, b = before["evaluation"]["instances"], after["evaluation"]["instances"]
    if (
        len(a) != 1
        or len(b) != 1
        or any(a[0][k] != b[0][k] for k in ["labels", "activeSinceMs", "value"])
    ):
        raise common.QualificationFailure("episode_identity_or_pending_origin_changed")
    if a[0]["firingSinceMs"] is not None and a[0]["firingSinceMs"] != b[0]["firingSinceMs"]:
        raise common.QualificationFailure("firing_origin_changed")


def check_resolution(resolved, proof, final_version):
    state = resolved["evaluation"]
    if state["source"]["versionId"] != final_version:
        raise common.QualificationFailure("resolution_not_from_zero_point_snapshot")
    logical_time = state["evaluationTimeMs"]
    first_age = logical_time - proof["points"][0]["time"] // 1_000_000
    if logical_time < proof["points"][-1]["time"] // 1_000_000 or not 0 <= first_age < 300_000:
        raise common.QualificationFailure("resolution_precedes_zero_or_can_be_staleness")
    return first_age


def post_grant_denial(observation, approved_at_ms):
    state = observation["evaluation"]
    logical = state["evaluationTimeMs"]
    return (
        state["health"] == "error"
        and state["error"] == "not_found"
        and isinstance(logical, int)
        and logical >= approved_at_ms
    )


def require_graceful_worker(worker):
    if worker.returncode != 0:
        raise common.QualificationFailure("pending_worker_did_not_drain_gracefully")


def require_live_worker(worker):
    if worker.poll() is not None:
        raise common.QualificationFailure("rules_worker_exited")


def change_grant(cloud, client, fixture, original, remove_read):
    """Only this manifest's exact installation/Project grant; no broad fallback or extra Org."""
    current = cloud.load(fixture)
    cloud.owned(client, current)
    ids = current["resources"]
    wire = cloud.wire(cloud.sdk(), "apps")
    scopes = (
        [scope for scope in original.scopes if scope != "tables:read"]
        if remove_read
        else list(original.scopes)
    )
    projects = wire.AppsInstallationProjects(all=False, project_ids=[ids["project_id"]])
    installation = client.apps.request_installation(
        wire.AppsInstallationRequest(
            application_id=ids["application_id"], projects=projects, scopes=scopes
        )
    )
    if installation.id != ids["installation_id"]:
        raise common.QualificationFailure("changed_installation_identity")
    grant = wire.AppsInstallationGrant(projects=projects, scopes=scopes)
    installation = client.apps.review_installation(
        installation.id, wire.AppsInstallationReview(approve=True, requested=grant)
    )
    if installation.status != "active" or installation.approved != grant:
        raise common.QualificationFailure("changed_grant_not_exact")


def run(args):
    bundle, manifest, go = validate_artifacts(args.artifacts)
    token = uuid.uuid4().hex
    state = Path(tempfile.mkdtemp(prefix="o11y-rules-runtime-"))
    state.chmod(0o700)
    private = state / "private"
    private.mkdir(mode=0o700)
    owned, processes = common.OwnedRun(token, state), Processes(state)
    observations: dict[str, dict] = {}
    evidence = {
        "artifact_manifest": manifest,
        "go_worker": go,
        "owner": token,
        "core_qualified": False,
        "grant_denial_qualified": False,
        "configuration_control_api_qualified": False,
        "delegated_query_api_qualified": False,
        "human_oauth_qualified": False,
        "notification_delivery_qualified": False,
        "uninstall_during_worker_qualified": False,
        "observations": observations,
    }
    cloud = common.fixture_module()
    fixture = original_grant = client = None
    grant_changed = False
    started = time.monotonic()
    common.report(
        json.dumps(
            {
                "state": str(state),
                "source": manifest["source"]["app_commit"],
                "scope": "one owned fixture/points Table; two points; 360s scenario budget",
            }
        )
    )

    def remaining():
        value = 360 - (time.monotonic() - started)
        if value <= 0:
            raise common.QualificationFailure("scenario_deadline")
        return value

    try:
        remaining()
        client = cloud.services(
            cloud.sdk(), Path.home() / "Library/Application Support/pyspiral/auth.json"
        )
        cloud.user_organization(client, args.organization_id)
        common.generated_keys(private)
        (private / "tokens").mkdir(mode=0o700)
        create = argparse.Namespace(
            organization_id=args.organization_id,
            origin=f"https://rules-{token}.invalid",
            app_public_jwks=private / "app-public.json",
            producer_public_jwk=private / "producer-public.json",
            execute=False,
        )
        remaining()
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
            remaining()
            cloud.create(create, client, cloud.sdk())
        finally:
            cloud.save = old_save
        if fixture is None:
            raise common.QualificationFailure("fixture_not_recorded")
        f = cloud.load(fixture)
        fixture_file = fixture / "manifest.json"
        evidence["owned_cloud_ids"] = dict(f["resources"])
        remaining()
        original_grant = client.apps.get_installation(f["resources"]["installation_id"]).approved
        if original_grant.projects.all or original_grant.projects.project_ids != [
            f["resources"]["project_id"]
        ]:
            raise common.QualificationFailure("original_grant_not_owned_project_only")
        remaining()
        owned.network = common.docker(
            "network", "create", "--label", f"{common.OWNER}={token}", "o11y-rules-" + token
        )
        owned.history.append({"kind": "network", "identity": owned.network})
        owned.persist()
        remaining()
        volume = owned.volume("pg")
        password = secrets.token_urlsafe(24)
        common.private_write(
            private / "postgres.env",
            f"POSTGRES_USER=o11y\nPOSTGRES_DB=o11y\nPOSTGRES_PASSWORD={password}\n",
        )

        def start_container(*values):
            remaining()
            return owned.start(*values)

        def start_process(*values):
            remaining()
            return processes.start(*values)

        pg = start_container(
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
                    timeout=min(10, remaining()),
                ).returncode
                == 0
            ),
            "PG_ready",
            seconds=min(45, remaining()),
        )
        env = {k: v for k, v in os.environ.items() if not k.startswith("O11Y_")}
        env["O11Y_DATABASE_URL"] = (
            f"postgresql://o11y:{password}@127.0.0.1:{common.port(pg, 5432)}/o11y"
        )

        def qualify(mode, *tail, pending=False):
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
                timeout=min(85, remaining()),
            )
            if result.returncode == 2 and pending:
                return None
            if result.returncode:
                raise common.QualificationFailure("qualifier_" + mode)
            return json.loads(result.stdout) if result.stdout.strip() else {}

        def wait_value(action, seconds=60):
            deadline = time.monotonic() + min(seconds, remaining())
            while True:
                result = action()
                if result is not None:
                    return result
                if time.monotonic() >= deadline:
                    raise common.QualificationFailure("expected_phase_not_observed")
                time.sleep(0.5)

        def wait_status(name, predicate, seconds=75):
            def read():
                require_live_worker(worker)
                observation = qualify("observe")
                return observation if predicate(observation) else None

            value = wait_value(read, seconds)
            observations[name] = value
            save_evidence(state, evidence)
            return value

        qualify("seed")
        port = free_port()
        runtime = f"http://127.0.0.1:{port}"
        env.update(
            O11Y_BIND=f"127.0.0.1:{port}",
            O11Y_APP_CLIENT_ID=f["resources"]["application_id"],
            O11Y_PUBLIC_ORIGIN=f["origin"],
            O11Y_BROWSER_COOKIE_KEY=base64.b64encode(secrets.token_bytes(64)).decode("ascii"),
            O11Y_APP_JWK_FILE=str(private / "app-private.json"),
            O11Y_PROMETHEUS_WORKER=str(bundle / "prometheus-worker"),
        )
        start_process("backend", [str(bundle / "o11y")], env)
        common.wait(lambda: common.healthy(runtime), "backend_ready", seconds=min(45, remaining()))
        start_process(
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
        common.wait(
            lambda: (private / "tokens/access.token").is_file(),
            "token_ready",
            seconds=min(45, remaining()),
        )
        common.certificate(private)
        common.private_write(
            private / "nginx.conf",
            f"""events {{}}
http {{ access_log off; server {{ listen 8443 ssl;
ssl_certificate /run/cert.pem; ssl_certificate_key /run/key.pem;
location / {{ proxy_pass http://host.docker.internal:{port}; proxy_read_timeout 45s; }} }} }}
""",
        )
        start_container(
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
                "pipelines": {"metrics": {"receivers": ["otlp"], "exporters": ["otlphttp"]}},
            },
        }
        common.private_write(private / "collector.json", json.dumps(config))
        collector = start_container(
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
                in subprocess.run(
                    ["docker", "logs", collector], capture_output=True, timeout=min(10, remaining())
                ).stderr
            ),
            "Collector_ready",
            seconds=min(45, remaining()),
        )
        endpoint = "http://127.0.0.1:" + common.port(collector, 4318)
        qualify("emit", "1", endpoint, runtime)
        evidence["first_native_oracle"] = wait_value(lambda: qualify("verify-points", pending=True))
        qualify("create-rule", str(bundle / "prometheus-worker"))
        worker = start_process("rules-worker", [str(bundle / "o11y"), "rules-worker"], env)
        pending_state = wait_status(
            "pending",
            lambda v: (
                one_instance(v, "pending")
                and v["nextEvaluationAtMs"] - time.time_ns() // 1_000_000 >= 2000
            ),
        )
        processes.stop(worker)  # SIGTERM drains; only a quiet finalized pending state qualifies.
        require_graceful_worker(worker)
        stopped = qualify("observe")
        if stopped != pending_state:
            raise common.QualificationFailure("pending_changed_before_restart")
        observations["stopped_pending"] = stopped
        worker = start_process(
            "rules-worker-restarted", [str(bundle / "o11y"), "rules-worker"], env
        )
        firing = wait_status("firing_after_restart", lambda v: one_instance(v, "firing"))
        require_same_episode(pending_state, firing)
        if firing["evaluation"]["instances"][0]["value"] != "1":
            raise common.QualificationFailure("official_vector_value_mismatch")
        if args.exercise_grant_change:
            changed_at = time.monotonic()
            grant_changed = True  # Restoration is attempted even if an exchange is ambiguous.
            remaining()
            change_grant(cloud, client, fixture, original_grant, True)
            approved_at_ms = time.time_ns() // 1_000_000
            approved_monotonic = time.monotonic()
            evidence["grant_approved_at_unix_ms"] = approved_at_ms
            evidence["grant_reduction_call_seconds"] = round(approved_monotonic - changed_at, 3)
            wait_value(lambda: qualify("check-denial", pending=True), 60)
            evidence["grant_denial_observed_after_seconds"] = round(
                time.monotonic() - changed_at, 3
            )
            evidence["read_denial_after_approval_seconds"] = round(
                time.monotonic() - approved_monotonic, 3
            )
            denied_state = wait_status(
                "grant_error",
                lambda v: post_grant_denial(v, approved_at_ms),
                60,
            )
            if (
                len(denied_state["evaluation"]["instances"]) != 1
                or denied_state["evaluation"]["instances"][0]["condition"] != "firing"
            ):
                raise common.QualificationFailure("error_changed_condition")
            require_same_episode(firing, denied_state)
            remaining()
            change_grant(cloud, client, fixture, original_grant, False)
            grant_changed = False
            restored_at_ms = time.time_ns() // 1_000_000
            evidence["grant_restored_at_unix_ms"] = restored_at_ms
            recovered = wait_status(
                "grant_recovered",
                lambda v: (
                    one_instance(v, "firing")
                    and v["evaluation"]["evaluationTimeMs"] >= restored_at_ms
                ),
            )
            require_same_episode(firing, recovered)
            evidence["grant_denial_qualified"] = True
        qualify("emit", "0", endpoint, runtime)
        evidence["final_native_oracle"] = wait_value(lambda: qualify("verify-points", pending=True))
        resolved = wait_status("resolved", lambda v: one_instance(v, "resolved"))
        require_same_episode(firing, resolved)
        proof = json.loads((private / "rules-proof.json").read_text())
        evidence["first_sample_age_at_resolution_ms"] = check_resolution(
            resolved, proof, evidence["final_native_oracle"]["versionId"]
        )
        qualify("enabled", "false")
        disabled = qualify("observe")
        if (
            disabled["definition"]["spec"]["isEnabled"]
            or disabled["evaluation"]["health"] != "never"
            or disabled["evaluation"]["instances"]
        ):
            raise common.QualificationFailure("disable_reset_mismatch")
        require_live_worker(worker)
        time.sleep(min(16, remaining()))
        require_live_worker(worker)
        if qualify("observe") != disabled:
            raise common.QualificationFailure("disabled_rule_evaluated")
        observations["disabled"] = disabled
        evidence["proof"] = json.loads((private / "rules-proof.json").read_text())
        evidence["core_qualified"] = True
        evidence["duration_seconds"] = round(time.monotonic() - started, 3)
    except Exception as error:
        evidence["failed_stage"] = (
            str(error) if type(error) is common.QualificationFailure else type(error).__name__
        )
        raise
    finally:
        elapsed = time.monotonic() - started
        evidence["scenario_elapsed_seconds"] = round(elapsed, 3)
        evidence["scenario_budget_seconds"] = 360
        evidence["scenario_budget_overrun_seconds"] = round(max(0, elapsed - 360), 3)
        cleanup_started = time.monotonic()
        save_evidence(state, evidence)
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
        try:
            if grant_changed and fixture and client and original_grant:
                try:
                    change_grant(cloud, client, fixture, original_grant, False)
                    evidence["grant_restored_during_cleanup"] = True
                except Exception:
                    evidence["grant_restore_failed_cleanup_continues"] = True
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
        finally:
            evidence["cleanup_elapsed_seconds"] = round(time.monotonic() - cleanup_started, 3)
            save_evidence(state, evidence)
            common.report(
                json.dumps(
                    {
                        "state": str(state),
                        "passed": evidence["core_qualified"],
                        "cleanup": evidence.get("private_material_destroyed", False),
                    }
                )
            )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--artifacts", type=Path, required=True)
    parser.add_argument("--organization-id", required=True)
    parser.add_argument(
        "--exercise-grant-change",
        action="store_true",
        help="Mutate only the owned grant; bounded observation, no immediate-revocation claim",
    )
    args = parser.parse_args()
    try:
        run(args)
    except Exception:
        raise SystemExit(
            "Rules qualification stopped; inspect static stage/owned cleanup evidence"
        ) from None


if __name__ == "__main__":
    main()
