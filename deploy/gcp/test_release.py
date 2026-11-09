"""Exercise revision routing and failure recovery without GCP or GitHub."""

import copy
import unittest
from unittest.mock import patch

import release

SHA = "a" * 40
OLDER_SHA = "b" * 40
ORIGIN = "https://o11y.spiral.build"
REGISTRY = "us-east4-docker.pkg.dev/spiral-o11y/o11y"
BACKEND = f"{REGISTRY}/backend@sha256:{'1' * 64}"
WEB = f"{REGISTRY}/web@sha256:{'2' * 64}"
PROXY = f"gcr.io/cloud-sql-connectors/cloud-sql-proxy@sha256:{'3' * 64}"
PREVIOUS = release.Route("o11y-00001-before", 100, "stable")
CANDIDATE = release.Route("o11y-c-aaaaaaaa-000001", 100)
TAGGED = release.Route("o11y-00000-tagged", 0, "keep")
CONFIG = release.Config(
    "spiral-o11y", "us-east4", "o11y", SHA, ORIGIN, "client_fixture", BACKEND, WEB
)


def status(route: release.Route) -> dict:
    result = route.wire()
    if route.tag:
        result["uri"] = f"https://{route.tag}---o11y-example.a.run.app"
    return result


class FakeCloud:
    def __init__(self):
        self.staged = []
        self.updates = []
        self.version = 1
        self.data = {
            "name": CONFIG.name,
            "uid": "approved-service",
            "etag": "1",
            "terminalCondition": {"state": "CONDITION_SUCCEEDED"},
            "trafficStatuses": [status(PREVIOUS), status(TAGGED)],
            "traffic": [PREVIOUS.wire(), TAGGED.wire()],
            "latestReadyRevision": f"{CONFIG.name}/revisions/{PREVIOUS.revision}",
            "template": {
                "client": "gcloud",
                "clientVersion": "571.0.0",
                "serviceAccount": "runtime@example.iam.gserviceaccount.com",
                "containers": [
                    {
                        "name": "web",
                        "image": "previous-web",
                        "ports": [{"containerPort": 8080}],
                        "env": [{"name": "O11Y_BACKEND_ORIGIN", "value": "http://127.0.0.1:8081"}],
                    },
                    {
                        "name": "backend",
                        "image": "previous-backend",
                        "env": [
                            {"name": "O11Y_BIND", "value": "0.0.0.0:8081"},
                            {"name": "O11Y_PUBLIC_ORIGIN", "value": ORIGIN},
                            {"name": "O11Y_APP_CLIENT_ID", "value": "client_fixture"},
                            {
                                "name": "O11Y_APP_JWK_JSON",
                                "valueSource": {
                                    "secretKeyRef": {"secret": "o11y-jwk", "version": "3"}
                                },
                            },
                            {"name": "O11Y_DATABASE_MIGRATIONS", "value": "verify"},
                            {
                                "name": "O11Y_DATABASE_URL",
                                "valueSource": {
                                    "secretKeyRef": {"secret": "o11y-dsn", "version": "5"}
                                },
                            },
                        ],
                    },
                ],
            },
        }

    def advance_etag(self):
        self.version += 1
        self.data["etag"] = str(self.version)

    def add_proxy(self, **overrides):
        proxy = {"name": "cloud-sql", "image": PROXY, "args": ["--port=5432"], **overrides}
        self.data["template"]["containers"].append(proxy)
        return proxy

    def service(self, *, allow_failed=False):
        assert allow_failed or self.data["terminalCondition"]["state"] == release.SUCCEEDED
        return copy.deepcopy(self.data)

    def stage(self, tag):
        self.staged.append(tag)
        self.advance_etag()
        self.data["terminalCondition"]["state"] = release.SUCCEEDED
        self.data["latestReadyRevision"] = f"{CONFIG.name}/revisions/{CANDIDATE.revision}"
        self.data["template"]["clientVersion"] = "572.0.0"
        for container in self.data["template"]["containers"]:
            if container["name"] in {"backend", "web"}:
                container["image"] = {"backend": BACKEND, "web": WEB}[container["name"]]
        self.data["trafficStatuses"].append(status(release.Route(CANDIDATE.revision, 0, tag)))

    def set_traffic(self, snapshot, traffic):
        assert snapshot["etag"] == self.data["etag"], "traffic must use the observed etag"
        self.updates.append(traffic)
        self.advance_etag()
        self.data["trafficStatuses"] = [status(route) for route in traffic]
        self.data["traffic"] = [route.wire() for route in traffic]


class ReleaseTest(unittest.TestCase):
    def run_release(self, cloud, tips, probe):
        with (
            patch.object(release, "develop_tip", side_effect=tips),
            patch.object(release, "smoke", side_effect=probe),
            patch.object(release.secrets, "token_hex", return_value="000001"),
            patch.object(release.sys, "stdout"),
        ):
            release.release(CONFIG, cloud)

    def test_superseded_before_staging_has_no_mutations(self):
        cloud = FakeCloud()
        self.run_release(cloud, [OLDER_SHA], self.fail)
        self.assertEqual(cloud.staged, [])
        self.assertEqual(cloud.updates, [])

    def test_superseded_after_smoke_cannot_promote(self):
        cloud = FakeCloud()
        origins = []
        self.run_release(cloud, [SHA, OLDER_SHA], origins.append)
        self.assertEqual(len(cloud.staged), 1)
        self.assertEqual(origins, [f"https://{cloud.staged[0]}---o11y-example.a.run.app"])
        self.assertEqual(cloud.updates, [tuple(sorted((PREVIOUS, TAGGED)))])
        self.assertEqual(
            release.serving(release.routes(CONFIG, cloud.service())), PREVIOUS.revision
        )

    def test_success_promotes_exact_pair_and_preserves_other_tags(self):
        cloud = FakeCloud()
        origins = []
        self.run_release(cloud, [SHA, SHA], origins.append)
        self.assertEqual(origins, [f"https://{cloud.staged[0]}---o11y-example.a.run.app", ORIGIN])
        self.assertEqual(
            cloud.updates,
            [tuple(sorted((CANDIDATE, release.Route(PREVIOUS.revision, 0, "stable"), TAGGED)))],
        )

    def test_success_preserves_the_existing_cloud_sql_sidecar(self):
        cloud = FakeCloud()
        proxy = copy.deepcopy(cloud.add_proxy())
        self.run_release(cloud, [SHA, SHA], lambda _origin: b"docs")
        self.assertEqual(cloud.data["template"]["containers"][-1], proxy)
        self.assertEqual(
            release.serving(release.routes(CONFIG, cloud.service())), CANDIDATE.revision
        )

    def test_invalid_existing_sidecar_is_rejected_before_staging(self):
        for overrides in (
            {"name": "unexpected"},
            {"name": "web"},
            {"image": "gcr.io/cloud-sql-connectors/cloud-sql-proxy:latest"},
            {"ports": [{"containerPort": 5432}]},
        ):
            with self.subTest(overrides=overrides):
                cloud = FakeCloud()
                cloud.add_proxy(**overrides)
                with self.assertRaises(release.ReleaseError):
                    self.run_release(cloud, [], self.fail)
                self.assertEqual(cloud.staged, [])

    def test_changed_sidecar_digest_or_settings_cannot_promote(self):
        for changes in ({"image": PROXY.replace("3" * 64, "4" * 64)}, {"args": ["--port=5433"]}):
            with self.subTest(changes=changes):
                cloud = FakeCloud()
                proxy = cloud.add_proxy()
                stage = cloud.stage

                def stage_with_drift(tag, stage=stage, proxy=proxy, changes=changes):
                    stage(tag)
                    proxy.update(changes)

                with (
                    patch.object(cloud, "stage", side_effect=stage_with_drift),
                    self.assertRaisesRegex(
                        release.ReleaseError, "staged service or traffic changed"
                    ),
                ):
                    self.run_release(cloud, [SHA], self.fail)
                self.assertEqual(cloud.updates, [])

    def test_failed_candidate_smoke_leaves_previous_traffic(self):
        cloud = FakeCloud()

        def probe(_origin):
            raise release.ReleaseError("unhealthy candidate")

        with self.assertRaisesRegex(release.ReleaseError, "Removed the zero-traffic candidate tag"):
            self.run_release(cloud, [SHA], probe)
        self.assertEqual(cloud.updates, [tuple(sorted((PREVIOUS, TAGGED)))])

    def test_failed_candidate_smoke_never_overwrites_concurrent_traffic(self):
        cloud = FakeCloud()

        def probe(_origin):
            cloud.advance_etag()
            raise release.ReleaseError("unhealthy candidate")

        with self.assertRaisesRegex(release.ReleaseError, "cleanup skipped"):
            self.run_release(cloud, [SHA], probe)
        self.assertEqual(cloud.updates, [])

    def test_a_failed_zero_traffic_stage_can_be_replaced(self):
        for observed_tag in [False, True]:
            with self.subTest(observed_tag=observed_tag):
                cloud = FakeCloud()
                failed = release.Route("o11y-c-bbbbbbbb-000002", 0, "c-bbbbbbbb-000002")
                cloud.data["terminalCondition"]["state"] = release.FAILED
                cloud.data["latestCreatedRevision"] = failed.revision
                cloud.data["traffic"].append(failed.wire())
                if observed_tag:
                    cloud.data["trafficStatuses"].append(status(failed))
                self.run_release(cloud, [SHA, SHA, SHA], lambda _origin: b"docs")
                self.assertEqual(cloud.updates[0], tuple(sorted((PREVIOUS, TAGGED))))
                self.assertEqual(
                    release.serving(release.routes(CONFIG, cloud.service())), CANDIDATE.revision
                )

    def test_failed_reconciliation_with_unrelated_desired_traffic_is_rejected(self):
        cloud = FakeCloud()
        cloud.data["terminalCondition"]["state"] = release.FAILED
        cloud.data["traffic"] = [CANDIDATE.wire()]
        with self.assertRaisesRegex(release.ReleaseError, "desired traffic differs"):
            self.run_release(cloud, [SHA], self.fail)
        self.assertEqual(cloud.staged, [])
        self.assertEqual(cloud.updates, [])

    def test_failed_origin_smoke_restores_exact_prior_traffic(self):
        cloud = FakeCloud()

        def probe(origin):
            if origin == ORIGIN:
                raise release.ReleaseError("unhealthy origin")

        with self.assertRaisesRegex(release.ReleaseError, "Restored the prior exact revision"):
            self.run_release(cloud, [SHA, SHA], probe)
        self.assertEqual(len(cloud.updates), 2)
        self.assertEqual(cloud.updates[-1], tuple(sorted((PREVIOUS, TAGGED))))

    def test_rollback_refuses_a_concurrent_operator_change(self):
        cloud = FakeCloud()

        def probe(origin):
            if origin == ORIGIN:
                cloud.advance_etag()
                raise release.ReleaseError("unhealthy origin")

        with self.assertRaisesRegex(release.ReleaseError, "traffic changed before rollback"):
            self.run_release(cloud, [SHA, SHA], probe)
        self.assertEqual(len(cloud.updates), 1)

    def test_wrong_existing_configuration_stops_before_mutation(self):
        cloud = FakeCloud()
        cloud.data["template"]["containers"][0]["env"] = []
        with self.assertRaisesRegex(release.ReleaseError, "does not match the configured runtime"):
            self.run_release(cloud, [], self.fail)
        self.assertEqual(cloud.staged, [])

    def test_candidate_startup_must_use_verify_only_migrations(self):
        cloud = FakeCloud()
        env = cloud.data["template"]["containers"][1]["env"]
        next(value for value in env if value["name"] == "O11Y_DATABASE_MIGRATIONS")["value"] = (
            "apply"
        )
        with self.assertRaisesRegex(release.ReleaseError, "O11Y_DATABASE_MIGRATIONS=verify"):
            self.run_release(cloud, [], self.fail)
        self.assertEqual(cloud.staged, [])

    def test_backend_must_match_the_build_application_and_pinned_secrets(self):
        for name, patch_value in (
            ("O11Y_APP_CLIENT_ID", {"value": "client_different"}),
            (
                "O11Y_APP_JWK_JSON",
                {"valueSource": {"secretKeyRef": {"secret": "key", "version": "latest"}}},
            ),
        ):
            with self.subTest(name=name):
                cloud = FakeCloud()
                env = cloud.data["template"]["containers"][1]["env"]
                next(value for value in env if value["name"] == name).update(patch_value)
                with self.assertRaisesRegex(
                    release.ReleaseError, "does not match the configured runtime"
                ):
                    self.run_release(cloud, [], self.fail)
                self.assertEqual(cloud.staged, [])

    def test_traffic_request_is_an_etag_guarded_field_patch(self):
        cloud = release.CloudRun(CONFIG)
        operation = CONFIG.name.rsplit("/services/", 1)[0] + "/operations/operation-id"
        with patch.object(cloud, "request", return_value={"name": operation, "done": True}) as call:
            cloud.set_traffic({"name": CONFIG.name, "etag": "observed"}, (PREVIOUS,))
        call.assert_called_once_with(
            CONFIG.name + "?updateMask=traffic",
            "conditional Cloud Run traffic update",
            {"name": CONFIG.name, "etag": "observed", "traffic": [PREVIOUS.wire()]},
        )

    def test_staging_updates_both_images_and_declares_ingress_without_traffic(self):
        cloud = release.CloudRun(CONFIG)
        with patch.object(release, "command") as run:
            cloud.stage("c-aaaaaaaa-000001")
        run.assert_called_once_with(
            [
                "gcloud",
                "run",
                "deploy",
                CONFIG.service,
                f"--project={CONFIG.project}",
                f"--region={CONFIG.region}",
                "--quiet",
                "--no-traffic",
                "--tag=c-aaaaaaaa-000001",
                "--revision-suffix=c-aaaaaaaa-000001",
                "--container=backend",
                f"--image={BACKEND}",
                "--container=web",
                f"--image={WEB}",
                "--port=8080",
            ],
            360,
            "no-traffic deployment",
        )


if __name__ == "__main__":
    unittest.main()
