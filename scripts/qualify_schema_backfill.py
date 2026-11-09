# /// script
# requires-python = ">=3.12"
# dependencies = ["cryptography==46.0.3", "opentelemetry-api==1.38.0"]
# ///
"""Opt-in owned operational schema/backfill proof; no app promotion or enrichment API."""

from __future__ import annotations

import argparse
import importlib.util
import json
import os
import shutil
import subprocess
import tempfile
import uuid
from pathlib import Path

import prepare_mixed_artifacts as artifacts

ROOT = Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location(
    "configured_qualification", ROOT / "deploy/container/qualify_configured.py"
)
assert spec is not None and spec.loader is not None
common = importlib.util.module_from_spec(spec)
spec.loader.exec_module(common)
NAME = "qualify_schema_backfill"


def save(state, evidence):
    temporary = state / "evidence.tmp"
    temporary.write_text(json.dumps(evidence, indent=2) + "\n")
    temporary.replace(state / "evidence.json")


def build():
    before = artifacts.source_identity(ROOT)
    if (
        any(os.environ.get(name) for name in ["CARGO_TARGET_DIR", "CARGO_BUILD_TARGET"])
        or (ROOT / "target").is_symlink()
    ):
        raise common.QualificationFailure("ordinary_native_target_required")
    command = [
        "cargo",
        "build",
        "--locked",
        "--message-format=json",
        "-p",
        "o11y-storage",
        "--example",
        NAME,
    ]
    selected = None
    with tempfile.TemporaryFile() as output, tempfile.TemporaryFile() as errors:
        subprocess.run(
            command,
            cwd=ROOT,
            env=dict(os.environ, CARGO_UNSTABLE_BINDEPS="true"),
            stdout=output,
            stderr=errors,
            timeout=900,
            check=True,
        )
        output.seek(0)
        for line in output:
            event = json.loads(line)
            if (
                event.get("reason") == "compiler-artifact"
                and event.get("target", {}).get("name") == NAME
                and event.get("executable")
            ):
                selected = Path(event["executable"]).resolve(strict=True)
    if (
        selected != ROOT / "target/debug/examples" / NAME
        or artifacts.source_identity(ROOT) != before
    ):
        raise common.QualificationFailure("native_qualifier_source_or_path_changed")
    return selected, before, command


def require_404(read):
    try:
        read()
    except Exception as error:
        if getattr(error, "status", None) == 404:
            return
    raise common.QualificationFailure("owned_resource_not_404")


def run(args):
    executable, source, command = build()
    state = Path(tempfile.mkdtemp(prefix="o11y-schema-backfill-"))
    state.chmod(0o700)
    private = state / "private"
    private.mkdir(mode=0o700)
    public = state / "artifact"
    public.mkdir(mode=0o700)
    binary = artifacts.freeze(executable, public, NAME)
    if artifacts.source_identity(ROOT) != source:
        raise common.QualificationFailure("source_changed_during_freeze")
    evidence = {
        "source": source,
        "binary": binary,
        "build_command": command,
        "rustc": artifacts.run_text(ROOT, "rustc", "-vV"),
        "cargo": artifacts.run_text(ROOT, "cargo", "--version"),
        "cloud_qualification": False,
        "configured_promotion_qualified": False,
        "additional_table_enrichment_qualified": False,
        "raw_file_identity_proven": False,
    }
    save(state, evidence)
    common.report(
        json.dumps(
            {
                "state": str(state),
                "source_commit": source["app_commit"],
                "scope": "one owned Project/installation; <=12 published logs",
            }
        )
    )
    cloud = common.fixture_module()
    client = cloud.services(
        cloud.sdk(), Path.home() / "Library/Application Support/pyspiral/auth.json"
    )
    fixture = None
    cleanup_verified = False
    try:
        cloud.user_organization(client, args.organization_id)
        common.generated_keys(private)
        create = argparse.Namespace(
            organization_id=args.organization_id,
            origin=f"https://schema-backfill-{uuid.uuid4().hex}.invalid",
            app_public_jwks=private / "app-public.json",
            producer_public_jwk=private / "producer-public.json",
            execute=False,
        )
        cloud.create(create, client, cloud.sdk())
        original_save = cloud.save

        def record(directory, manifest):
            nonlocal fixture
            fixture = directory
            original_save(directory, manifest)

        cloud.save = record
        try:
            create.execute = True
            cloud.create(create, client, cloud.sdk())
        finally:
            cloud.save = original_save
        if fixture is None:
            raise common.QualificationFailure("owned_manifest_not_recorded")
        evidence["owned_cloud_ids"] = dict(cloud.load(fixture)["resources"])
        save(state, evidence)
        result = subprocess.run(
            [
                str(public / NAME),
                str(fixture / "manifest.json"),
                str(private / "app-private.json"),
                str(state / "operational-proof.json"),
            ],
            capture_output=True,
            text=True,
            timeout=260,
            check=False,
        )
        if result.returncode:
            # The qualifier's error type is static, but do not copy arbitrary child/SDK text.
            stages = {
                "public nullable alter_schema failed",
                "schema-aware app append failed or ambiguous",
                "RowID patch rejected",
                "patch version finish failed",
                "stale patch did not produce definite conflict",
                "canonical native/proto values changed",
                "partial backfill/null coverage mismatch",
                "duplicate known marker observed",
                "old exact snapshot changed",
                "retained exact schema mismatch",
            }
            stage = result.stderr.strip().removeprefix("Schema/backfill qualification failed: ")
            evidence["failed_stage"] = stage if stage in stages else "qualifier_failed"
            raise common.QualificationFailure(evidence["failed_stage"])
        evidence["proof"] = json.loads((state / "operational-proof.json").read_text())
        evidence["cloud_qualification"] = True
    except Exception as error:
        evidence.setdefault("failed_stage", type(error).__name__)
        raise
    finally:
        save(state, evidence)
        try:
            if fixture:
                ids = dict(cloud.load(fixture)["resources"])
                evidence["owned_cloud_ids"] = ids
                save(state, evidence)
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
                    raise common.QualificationFailure("owned_manifest_not_empty")
                evidence["cleanup_statuses"] = {field: 404 for field in ids}
            cleanup_verified = True
            shutil.rmtree(private)
            evidence["generated_keys_destroyed"] = True
            evidence["fixture_resources_empty"] = True
            evidence["project_deletion"] = "lifecycle removal; physical GC not proven"
        finally:
            evidence["cleanup_verified"] = cleanup_verified
            save(state, evidence)
            common.report(
                json.dumps(
                    {
                        "state": str(state),
                        "passed": evidence["cloud_qualification"],
                        "cleanup_verified": cleanup_verified,
                    }
                )
            )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--organization-id", required=True)
    try:
        run(parser.parse_args())
    except Exception:
        raise SystemExit(
            "Schema/backfill qualification stopped; inspect static stage/owned cleanup evidence"
        ) from None


if __name__ == "__main__":
    main()
