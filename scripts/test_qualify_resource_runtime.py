"""Credential-free policy tests for the bounded configured resource proof."""

import argparse
import tempfile
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

import qualify_resource_runtime as subject


class ResourceQualificationPolicy(unittest.TestCase):
    def test_static_artifact_profile_is_distinct_and_does_not_change_mixed_profile(self):
        import prepare_mixed_artifacts as mixed

        profile = subject.artifact_profile()
        self.assertEqual(
            profile.NAMES, ("o11y", "renew_collector_token", "qualify_resource_runtime")
        )
        self.assertNotEqual(profile.KIND, mixed.KIND)
        self.assertIn("qualify_resource_runtime", profile.BUILD_COMMANDS[0])
        self.assertEqual(mixed.NAMES[-1], "qualify_mixed_runtime")

    def test_invalid_bundle_never_discovers_credentials_or_provisions(self):
        with tempfile.TemporaryDirectory() as directory:
            args = argparse.Namespace(
                artifacts=Path(directory), prepare=False, organization_id="org_test"
            )
            profile = subject.artifact_profile()
            with (
                patch.object(subject, "artifact_profile", return_value=profile),
                patch.object(subject.common, "fixture_module") as fixture,
            ):
                with self.assertRaises(profile.ArtifactError):
                    subject.run(args)
                fixture.assert_not_called()

    def test_only_explicit_pending_status_is_polled(self):
        action = Mock(side_effect=[2, 0])
        with patch.object(subject.time, "sleep"):
            subject.wait_publication(action)
        self.assertEqual(action.call_count, 2)
        action = Mock(return_value=1)
        with patch.object(subject.time, "sleep") as sleep:
            with self.assertRaises(subject.common.QualificationFailure):
                subject.wait_publication(action)
            sleep.assert_not_called()
            self.assertEqual(action.call_count, 1)

    def test_prepare_has_no_fixture_discovery(self):
        profile = Mock()
        with (
            patch.object(subject, "artifact_profile", return_value=profile),
            patch.object(subject.common, "fixture_module") as fixture,
        ):
            args = argparse.Namespace(artifacts=Path("/tmp/resource-profile"), prepare=True)
            subject.run(args)
            profile.prepare.assert_called_once_with(subject.ROOT, args.artifacts)
            fixture.assert_not_called()


class EvidencePolicy(unittest.TestCase):
    def test_disk_failure_is_diagnostic_not_cleanup_gate(self):
        evidence = {}
        with patch.object(subject, "write_json", side_effect=OSError("disk full")):
            subject.save_evidence(Path("/tmp/owned-state"), evidence)
        self.assertEqual(evidence, {"evidence_write_failed": True})


if __name__ == "__main__":
    unittest.main()
