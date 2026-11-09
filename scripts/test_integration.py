"""Negative lifecycle guards without contacting Docker."""

import hashlib
import json
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import integration


class OwnershipTests(unittest.TestCase):
    def setUp(self) -> None:
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.state = Path(self.temp.name)
        self.token = "a" * 32
        self.config = b"{}"
        (self.state / "compose.json").write_bytes(self.config)
        self.manifest = {
            "token": self.token,
            "project": f"o11y-local-{self.token}",
            "compose_sha256": hashlib.sha256(self.config).hexdigest(),
        }
        self.save()

    def save(self) -> None:
        (self.state / "manifest.json").write_text(json.dumps(self.manifest))

    def test_unrelated_project_rejected_before_docker(self) -> None:
        self.manifest["project"] = "production"
        self.save()
        with patch.object(integration, "docker") as docker:
            with self.assertRaisesRegex(ValueError, "project identity"):
                integration.owned_resources(self.state)
            docker.assert_not_called()

    def test_modified_compose_rejected_before_docker(self) -> None:
        (self.state / "compose.json").write_text('{"services": {}}')
        with patch.object(integration, "docker") as docker:
            with self.assertRaisesRegex(ValueError, "compose changed"):
                integration.owned_resources(self.state)
            docker.assert_not_called()

    def test_missing_or_mismatched_run_label_refuses_every_resource_kind(self) -> None:
        for kind in ("container", "volume", "network"):
            for labels in ({}, {integration.OWNER: "b" * 32}):
                with self.subTest(kind=kind, labels=labels):

                    def fake_docker(
                        *args: str, kind: str = kind, labels: dict[str, str] = labels
                    ) -> str:
                        if "inspect" in args:
                            result = (
                                {"Config": {"Labels": labels}}
                                if kind == "container"
                                else {"Labels": labels}
                            )
                            return json.dumps([result])
                        command_kind = "container" if args[0] == "ps" else args[0]
                        return "foreign-resource" if command_kind == kind else ""

                    with (
                        patch.object(integration, "docker", side_effect=fake_docker),
                        self.assertRaisesRegex(ValueError, "refusing unowned"),
                    ):
                        integration.owned_resources(self.state)


if __name__ == "__main__":
    unittest.main()
