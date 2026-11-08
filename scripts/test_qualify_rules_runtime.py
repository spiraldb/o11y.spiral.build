"""Credential-free artifact/episode/owned-grant guards; not an SDK integration proof."""

import argparse
import copy
import hashlib
import json
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock, patch

import qualify_rules_runtime as subject


def observation(condition="pending", health="ok"):
    return {
        "isEvaluating": False,
        "evaluation": {
            "health": health,
            "instances": [
                {
                    "labels": {"fixture": "owned"},
                    "condition": condition,
                    "activeSinceMs": 1000,
                    "firingSinceMs": 16000 if condition != "pending" else None,
                    "lastSeenMs": 1000,
                    "value": "1",
                }
            ],
        },
    }


def build_info(worker, version="go1.25.3", revision="a" * 40):
    module = "github.com/spiraldb/o11y.spiral.build/adapters/prometheus"
    sums = (subject.ROOT / subject.GO_MODULE / "go.sum").read_text().splitlines()
    dependencies = []
    for name, value in {
        "github.com/prometheus/prometheus": "v0.316.0",
        "github.com/prometheus/otlptranslator": "v1.0.0",
    }.items():
        row = next(line.split() for line in sums if line.startswith(f"{name} {value} "))
        dependencies.append("\tdep\t" + "\t".join(row))
    return "\n".join(
        [
            f"{worker}: {version}",
            f"\tpath\t{module}",
            f"\tmod\t{module}\t(devel)",
            *dependencies,
            "\tbuild\tGOOS=darwin",
            "\tbuild\tGOARCH=arm64",
            "\tbuild\t-trimpath=true",
            f"\tbuild\tvcs.revision={revision}",
            "\tbuild\tvcs.modified=false",
        ]
    )


class Policy(unittest.TestCase):
    def test_profiles_are_isolated(self):
        import prepare_mixed_artifacts as mixed
        import qualify_resource_runtime as resource

        profile = subject.artifact_profile()
        self.assertEqual(profile.NAMES[-1], "qualify_rules_runtime")
        self.assertEqual(profile.BUILD_COMMANDS[0][-1], "qualify_rules_runtime")
        self.assertNotEqual(profile.KIND, resource.artifact_profile().KIND)
        self.assertEqual(mixed.NAMES[-1], "qualify_mixed_runtime")
        self.assertEqual(resource.artifact_profile().NAMES[-1], "qualify_resource_runtime")

    def test_invalid_artifacts_never_discover_credentials(self):
        with tempfile.TemporaryDirectory() as directory:
            profile = subject.artifact_profile()
            args = argparse.Namespace(
                artifacts=Path(directory), organization_id="org_test", exercise_grant_change=False
            )
            with (
                patch.object(subject, "artifact_profile", return_value=profile),
                patch.object(subject.common, "fixture_module") as fixture,
            ):
                with self.assertRaises(profile.ArtifactError):
                    subject.run(args)
                fixture.assert_not_called()

    def test_pending_firing_resolved_keep_identity_but_errors_are_not_absence(self):
        pending = observation()
        firing = observation("firing")
        resolved = observation("resolved")
        subject.require_same_episode(pending, firing)
        subject.require_same_episode(firing, resolved)
        self.assertTrue(subject.one_instance(pending, "pending"))
        self.assertFalse(subject.one_instance(observation("resolved", "error"), "resolved"))
        self.assertFalse(
            subject.one_instance(
                {"isEvaluating": False, "evaluation": {"health": "ok", "instances": []}}, "resolved"
            )
        )
        for field, value in [
            ("labels", {"fixture": "other"}),
            ("activeSinceMs", 2000),
            ("value", "0"),
            ("firingSinceMs", 17000),
        ]:
            changed = copy.deepcopy(firing)
            changed["evaluation"]["instances"][0][field] = value
            with self.assertRaises(subject.common.QualificationFailure):
                subject.require_same_episode(firing, changed)

    def test_resolution_requires_zero_snapshot_and_nonstale_first_sample(self):
        proof = {"points": [{"time": 1_000_000_000}, {"time": 2_000_000_000}]}
        resolved = {"evaluation": {"source": {"versionId": "final"}, "evaluationTimeMs": 3000}}
        self.assertEqual(subject.check_resolution(resolved, proof, "final"), 2000)
        for version, evaluation in [("old", 3000), ("final", 1999), ("final", 301000)]:
            changed = {
                "evaluation": {"source": {"versionId": version}, "evaluationTimeMs": evaluation}
            }
            with self.assertRaises(subject.common.QualificationFailure):
                subject.check_resolution(changed, proof, "final")

    def test_graceful_restart_does_not_accept_killed_or_failed_worker(self):
        subject.require_graceful_worker(SimpleNamespace(returncode=0))
        for code in [None, -9, 1]:
            with self.assertRaises(subject.common.QualificationFailure):
                subject.require_graceful_worker(SimpleNamespace(returncode=code))
        subject.require_live_worker(Mock(poll=Mock(return_value=None)))
        with self.assertRaises(subject.common.QualificationFailure):
            subject.require_live_worker(Mock(poll=Mock(return_value=0)))

    def test_build_info_requires_exact_module_locked_engine_and_clean_native_revision(self):
        worker = Path("/tmp/owned/prometheus-worker")
        go = {"go_version": "go1.25.3", "source_app_commit": "a" * 40}
        native = {"system": "Darwin", "machine": "arm64"}
        info = build_info(worker)
        subject.check_go_build_info(info, worker, go, native)
        for changed in [
            info.replace("v0.316.0", "v0.315.0"),
            info.replace("vcs.modified=false", "vcs.modified=true"),
            info.replace("GOARCH=arm64", "GOARCH=amd64"),
            info.replace("vcs.revision=" + "a" * 40, "vcs.revision=" + "b" * 40),
            info + "\n\t=>\t/tmp/other\t(devel)",
        ]:
            with self.assertRaises(subject.common.QualificationFailure):
                subject.check_go_build_info(changed, worker, go, native)

    def test_grant_error_requires_logical_slot_after_successful_approval(self):
        denied = {"evaluation": {"health": "error", "error": "not_found", "evaluationTimeMs": 999}}
        self.assertFalse(subject.post_grant_denial(denied, 1000))
        denied["evaluation"]["evaluationTimeMs"] = 1000
        self.assertTrue(subject.post_grant_denial(denied, 1000))
        denied["evaluation"]["health"] = "ok"
        self.assertFalse(subject.post_grant_denial(denied, 1000))

    def test_go_source_commit_shape_rejected_without_subprocess(self):
        with patch.object(subject.subprocess, "run") as run:
            for commit in [None, "HEAD", "../elsewhere", "a" * 39]:
                with self.assertRaises(subject.common.QualificationFailure):
                    subject.go_source_identity(commit)
            run.assert_not_called()

    def test_go_tamper_rejected_before_tool_execution(self):
        with tempfile.TemporaryDirectory() as directory:
            bundle = Path(directory).resolve()
            worker = bundle / "prometheus-worker"
            worker.write_bytes(b"owned")
            worker.chmod(0o700)
            identity = {
                "source_tree_sha256": "a" * 64,
                "go_mod_sha256": "b" * 64,
                "go_sum_sha256": "c" * 64,
            }
            go = {
                "version": 1,
                "path": "prometheus-worker",
                "size": 5,
                "sha256": "0" * 64,
                "source_app_commit": "a" * 40,
                "go_version": "go1.25.3",
                **identity,
            }
            (bundle / "go-worker.json").write_text(json.dumps(go))
            profile = subject.artifact_profile()
            profile.validate = Mock(return_value={"source": {"app_commit": "b" * 40}})
            profile.run_text = Mock()
            with (
                patch.object(subject, "artifact_profile", return_value=profile),
                patch.object(subject, "go_source_identity", return_value=identity),
                self.assertRaises(subject.common.QualificationFailure),
            ):
                subject.validate_artifacts(bundle)
            profile.run_text.assert_not_called()

    def test_validated_paths_are_absolute_and_go_source_reuse_is_exact(self):
        with tempfile.TemporaryDirectory() as directory:
            bundle = Path(directory).resolve()
            worker = bundle / "prometheus-worker"
            worker.write_bytes(b"owned")
            worker.chmod(0o700)
            identity = {
                "source_tree_sha256": "a" * 64,
                "go_mod_sha256": "b" * 64,
                "go_sum_sha256": "c" * 64,
            }
            go = {
                "version": 1,
                "path": "prometheus-worker",
                "size": 5,
                "sha256": hashlib.sha256(b"owned").hexdigest(),
                "source_app_commit": "a" * 40,
                "go_version": "go1.25.3",
                **identity,
            }
            (bundle / "go-worker.json").write_text(json.dumps(go))
            profile = subject.artifact_profile()
            profile.validate = Mock(
                return_value={
                    "source": {"app_commit": "b" * 40},
                    "build": {"system": "Darwin", "machine": "arm64"},
                }
            )
            profile.run_text = Mock(return_value=build_info(worker))
            with (
                patch.object(subject, "artifact_profile", return_value=profile),
                patch.object(subject, "go_source_identity", return_value=identity),
            ):
                validated, _, _ = subject.validate_artifacts(bundle)
                self.assertTrue(validated.is_absolute())
                self.assertEqual(validated / "prometheus-worker", worker)
            different = dict(identity, source_tree_sha256="d" * 64)
            with (
                patch.object(subject, "artifact_profile", return_value=profile),
                patch.object(subject, "go_source_identity", side_effect=[identity, different]),
                self.assertRaises(subject.common.QualificationFailure),
            ):
                subject.validate_artifacts(bundle)

    def test_grant_changes_only_owned_project_and_read_scope(self):
        ids = {
            "installation_id": "inst_owned",
            "application_id": "client_owned",
            "project_id": "o11y-fixture-test",
        }
        cloud = Mock()
        cloud.load.return_value = {"resources": ids}
        constructors = SimpleNamespace(
            AppsInstallationProjects=SimpleNamespace,
            AppsInstallationRequest=SimpleNamespace,
            AppsInstallationGrant=SimpleNamespace,
            AppsInstallationReview=SimpleNamespace,
        )
        cloud.wire.return_value = constructors
        client = Mock()
        client.apps.request_installation.return_value = SimpleNamespace(id=ids["installation_id"])
        client.apps.review_installation.side_effect = lambda _id, review: SimpleNamespace(
            status="active", approved=review.requested
        )
        original = SimpleNamespace(scopes=["tables:read", "tables:write", "catalog:read"])
        subject.change_grant(cloud, client, Path("/tmp/owned"), original, True)
        request = client.apps.request_installation.call_args.args[0]
        self.assertEqual(request.projects.project_ids, [ids["project_id"]])
        self.assertFalse(request.projects.all)
        self.assertEqual(request.scopes, ["tables:write", "catalog:read"])
        subject.change_grant(cloud, client, Path("/tmp/owned"), original, False)
        self.assertEqual(client.apps.request_installation.call_args.args[0].scopes, original.scopes)
        self.assertEqual(original.scopes, ["tables:read", "tables:write", "catalog:read"])


if __name__ == "__main__":
    unittest.main()
