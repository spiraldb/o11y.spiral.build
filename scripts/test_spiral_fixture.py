"""Local ownership and secret-input guards; no real service claims."""

import json
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock, patch

import spiral_fixture as fixture


class FixtureTests(unittest.TestCase):
    def test_public_inputs_reject_private_or_symmetric_material(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "key.json"
            for key in [
                {"kty": "EC", "kid": "fixture", "d": "private"},
                {"kty": "oct", "kid": "fixture", "k": "secret"},
            ]:
                path.write_text(json.dumps(key))
                with self.assertRaises(ValueError):
                    fixture.public_jwk(path)
                path.write_text(json.dumps({"keys": [key]}))
                with self.assertRaises(ValueError):
                    fixture.public_jwk(path, keyset=True)

    def test_wrong_organization_stops_before_resource_calls(self) -> None:
        client = Mock()
        client.authorization.verify_forwarded_credential.return_value.caller = SimpleNamespace(
            type="user", user=SimpleNamespace(organization_id="org_other")
        )
        with self.assertRaises(ValueError):
            fixture.user_organization(client, "org_fixture")
        client.projects.assert_not_called()
        client.apps.assert_not_called()

    def test_create_preview_does_not_provision_or_allocate_state(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            public = Path(directory) / "public.json"
            keyset = Path(directory) / "public-set.json"
            key = {"kty": "EC", "kid": "fixture"}
            public.write_text(json.dumps(key))
            keyset.write_text(json.dumps({"keys": [key]}))
            client = Mock()
            client.authorization.verify_forwarded_credential.return_value.caller = SimpleNamespace(
                type="user", user=SimpleNamespace(organization_id="org_fixture")
            )
            args = SimpleNamespace(
                organization_id="org_fixture",
                origin="https://fixture.invalid",
                app_public_jwks=keyset,
                producer_public_jwk=public,
                execute=False,
            )
            with patch.object(fixture.tempfile, "mkdtemp") as allocate, patch("builtins.print"):
                self.assertIsNone(fixture.create(args, client, Mock()))
                allocate.assert_not_called()
            client.projects.create_project.assert_not_called()
            client.apps.create_application.assert_not_called()
            client.workloads.create_workload.assert_not_called()

    def test_wrong_project_ownership_blocks_cleanup(self) -> None:
        client = Mock()
        client.authorization.verify_forwarded_credential.return_value.caller = SimpleNamespace(
            type="user", user=SimpleNamespace(organization_id="org_fixture")
        )
        client.projects.read_project.return_value = SimpleNamespace(
            organization_id="org_fixture", description="unrelated Project"
        )
        manifest = {
            "organization_id": "org_fixture",
            "name": "owned fixture",
            "resources": {"project_id": "project_fixture", "application_id": "client_fixture"},
        }
        with self.assertRaises(ValueError):
            fixture.owned(client, manifest)
        client.apps.get_application.assert_not_called()
        client.projects.delete_project.assert_not_called()

    def test_manifest_edits_cannot_select_other_endpoints(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            state = Path(directory)
            token = "a" * 32
            manifest = {
                "version": 1,
                "run_id": token,
                "name": f"o11y-fixture-{token}",
                "api_url": "https://unrelated.example",
                "auth_url": fixture.AUTH,
            }
            fixture.save(state, manifest)
            with self.assertRaises(ValueError):
                fixture.load(state)


if __name__ == "__main__":
    unittest.main()
