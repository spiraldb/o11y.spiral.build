"""Policy-only tests; no Docker, credentials or cloud qualification is simulated."""

import importlib.util
import json
import stat
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

spec = importlib.util.spec_from_file_location(
    "configured_fixture", Path(__file__).with_name("qualify_configured.py")
)
assert spec is not None and spec.loader is not None
fixture = importlib.util.module_from_spec(spec)
spec.loader.exec_module(fixture)


class OwnedPolicyTests(unittest.TestCase):
    def test_foreign_labels_stop_before_any_mutation(self):
        with tempfile.TemporaryDirectory() as directory:
            run = fixture.OwnedRun("expected", Path(directory))
            run.containers = ["immutable-id"]
            with patch.object(
                fixture, "docker", return_value=json.dumps({fixture.OWNER: "foreign"})
            ) as call:
                with self.assertRaisesRegex(
                    fixture.QualificationFailure, "foreign_resource_refused"
                ):
                    run.stop_runtime()
                self.assertEqual(call.call_count, 1)
                self.assertEqual(call.call_args.args[:3], ("container", "inspect", "immutable-id"))
            self.assertEqual(run.containers, ["immutable-id"])

    def test_stopping_runtime_retains_secret_volumes_for_cloud_verification(self):
        with tempfile.TemporaryDirectory() as directory:
            run = fixture.OwnedRun("owner", Path(directory))
            run.containers, run.volumes, run.network = (
                ["container-id"],
                ["secret-volume"],
                "network-id",
            )

            def response(*args, **_kwargs):
                return json.dumps({fixture.OWNER: "owner"}) if "inspect" in args else ""

            with patch.object(fixture, "docker", side_effect=response) as call:
                run.stop_runtime()
                self.assertEqual(run.volumes, ["secret-volume"])
                self.assertFalse(any(c.args[:2] == ("volume", "rm") for c in call.call_args_list))
                run.remove_volumes()
                self.assertEqual(run.volumes, [])
            self.assertEqual(
                json.loads((Path(directory) / "resources.json").read_text())["volumes"], []
            )

    def test_failed_start_keeps_created_container_id_for_cleanup(self):
        with tempfile.TemporaryDirectory() as directory:
            run = fixture.OwnedRun("owner", Path(directory))

            def response(*args, **kwargs):
                if args[0] == "create":
                    return "created-id"
                if args[0] == "start":
                    raise fixture.QualificationFailure("start_failed")
                if "inspect" in args:
                    return json.dumps({fixture.OWNER: "owner"})
                return ""

            with patch.object(fixture, "docker", side_effect=response):
                with self.assertRaises(fixture.QualificationFailure):
                    run.start("backend", "public-image", [])
                self.assertEqual(run.containers, ["created-id"])
                recorded = json.loads((Path(directory) / "resources.json").read_text())
                self.assertEqual(recorded["containers"], ["created-id"])
                run.stop_runtime()
                self.assertEqual(run.containers, [])

    def test_failed_volume_inspection_keeps_created_name_recorded(self):
        with tempfile.TemporaryDirectory() as directory:
            run = fixture.OwnedRun("owner", Path(directory))

            def response(*args, **_kwargs):
                if "inspect" in args:
                    raise fixture.QualificationFailure("inspect_unavailable")
                return "created"

            with (
                patch.object(fixture, "docker", side_effect=response),
                self.assertRaises(fixture.QualificationFailure),
            ):
                run.volume("secret")
            recorded = json.loads((Path(directory) / "resources.json").read_text())
            self.assertEqual(recorded["volumes"], ["o11y-linux-owner-secret"])

    def test_subprocess_failure_discards_sensitive_output(self):
        output = subprocess.CompletedProcess(
            ["fake"], 1, "private-token-value", "private-database-dsn"
        )
        with (
            patch.object(fixture.subprocess, "run", return_value=output),
            self.assertRaises(fixture.QualificationFailure) as raised,
        ):
            fixture.command(["fake"], "static_stage")
        self.assertEqual(str(raised.exception), "static_stage")
        self.assertNotIn("private", repr(raised.exception))

    def test_helper_diagnostics_allow_only_known_static_lines(self):
        text = "private-bearer-value\nCollector token file renewed\nError: secret-database-dsn\n"
        self.assertEqual(fixture.safe_helper_lines(text), ["Collector token file renewed"])

    def test_private_writes_are_exclusive_and_mode0600(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "private"
            fixture.private_write(path, "owned")
            self.assertEqual(stat.S_IMODE(path.stat().st_mode), 0o600)
            with self.assertRaises(FileExistsError):
                fixture.private_write(path, "overwrite")
            self.assertEqual(path.read_text(), "owned")


if __name__ == "__main__":
    unittest.main()
