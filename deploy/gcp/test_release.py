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


def v2_target(route: release.Route) -> dict:
    result = {
        "type": release.REVISION_TARGET,
        "revision": route.revision,
        "percent": route.percent,
    }
    if route.tag:
        result["tag"] = route.tag
    return result


def status(route: release.Route) -> dict:
    result = v2_target(route)
    if route.tag:
        result["uri"] = f"https://{route.tag}---o11y-example.a.run.app"
    return result


class FakeCloud:
    def __init__(self):
        self.staged = []
        self.updates = []
        self.version = 1
        self.source_sha = OLDER_SHA
        self.staged_source_sha = None
        self.data = {
            "name": CONFIG.name,
            "uid": "approved-service",
            "etag": "1",
            "generation": "1",
            "terminalCondition": {"state": "CONDITION_SUCCEEDED"},
            "trafficStatuses": [status(PREVIOUS), status(TAGGED)],
            "traffic": [v2_target(PREVIOUS), v2_target(TAGGED)],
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

    def advance_generation(self):
        self.advance_etag()
        self.data["generation"] = str(int(self.data["generation"]) + 1)

    def add_proxy(self, **overrides):
        proxy = {"name": "cloud-sql", "image": PROXY, "args": ["--port=5432"], **overrides}
        self.data["template"]["containers"].append(proxy)
        return proxy

    def service(self, *, allow_failed=False):
        assert allow_failed or self.data["terminalCondition"]["state"] == release.SUCCEEDED
        return copy.deepcopy(self.data)

    def revision(self, name):
        if name == CANDIDATE.revision and self.staged:
            return {"labels": {release.RELEASE_SHA_LABEL: self.staged_source_sha}}
        assert name == PREVIOUS.revision, "source must come from the revision serving traffic"
        return {"labels": {release.RELEASE_SHA_LABEL: self.source_sha}}

    def stage(self, tag):
        self.staged.append(tag)
        self.staged_source_sha = SHA
        self.advance_generation()
        self.data["terminalCondition"]["state"] = release.SUCCEEDED
        self.data["latestReadyRevision"] = f"{CONFIG.name}/revisions/{CANDIDATE.revision}"
        self.data["template"]["clientVersion"] = "572.0.0"
        self.data["template"].setdefault("labels", {})[release.RELEASE_SHA_LABEL] = SHA
        for container in self.data["template"]["containers"]:
            if container["name"] in {"backend", "web"}:
                container["image"] = {"backend": BACKEND, "web": WEB}[container["name"]]
        self.data["trafficStatuses"].append(status(release.Route(CANDIDATE.revision, 0, tag)))

    def set_traffic(self, snapshot, traffic):
        assert snapshot["etag"] == self.data["etag"], "traffic must use the observed etag"
        self.updates.append(traffic)
        self.advance_generation()
        self.data["trafficStatuses"] = [status(route) for route in traffic]
        self.data["traffic"] = [v2_target(route) for route in traffic]
        self.data["terminalCondition"]["state"] = release.SUCCEEDED
        return self.service()


class ReleaseTest(unittest.TestCase):
    def run_release(self, cloud, probe, *, ancestry_error=None):
        with (
            patch.object(release, "command", return_value=b"", side_effect=ancestry_error) as git,
            patch.object(release, "smoke", side_effect=probe),
            patch.object(release.secrets, "token_hex", return_value="000001"),
            patch.object(release.sys, "stdout"),
        ):
            release.release(CONFIG, cloud)
        return git

    def test_already_serving_source_smokes_origin_and_skips_staging(self):
        cloud = FakeCloud()
        cloud.source_sha = SHA
        origins = []
        git = self.run_release(cloud, origins.append)
        git.assert_not_called()
        self.assertEqual(origins, [ORIGIN])
        self.assertEqual(cloud.staged, [])
        self.assertEqual(cloud.updates, [])

    def test_already_serving_source_surfaces_a_failed_origin_smoke(self):
        cloud = FakeCloud()
        cloud.source_sha = SHA

        def unhealthy(origin):
            self.assertEqual(origin, ORIGIN)
            raise release.ReleaseError("unhealthy origin")

        with self.assertRaisesRegex(release.ReleaseError, "unhealthy origin"):
            self.run_release(cloud, unhealthy)
        self.assertEqual(cloud.staged, [])
        self.assertEqual(cloud.updates, [])

    def test_non_forward_candidate_never_stages(self):
        cloud = FakeCloud()
        with self.assertRaisesRegex(release.ReleaseError, "forward release ancestry check"):
            self.run_release(
                cloud,
                self.fail,
                ancestry_error=release.ReleaseError("forward release ancestry check failed"),
            )
        self.assertEqual(cloud.staged, [])
        self.assertEqual(cloud.updates, [])

    def test_legacy_source_resolves_the_revision_name_to_a_full_commit(self):
        cloud = FakeCloud()
        with (
            patch.object(cloud, "revision", return_value={}),
            patch.object(release, "command", return_value=(OLDER_SHA + "\n").encode()) as git,
        ):
            self.assertEqual(
                release.revision_source(CONFIG, cloud, "o11y-c-bbbbbbbb-000001"), OLDER_SHA
            )
        git.assert_called_once_with(
            ["git", "rev-parse", "--verify", "bbbbbbbb^{commit}"],
            10,
            "resolve legacy serving revision source",
        )

    def test_unrecognized_serving_source_refuses_automatic_release(self):
        cloud = FakeCloud()
        with (
            patch.object(cloud, "revision", return_value={}),
            self.assertRaisesRegex(release.ReleaseError, "serving revision has no release source"),
        ):
            self.run_release(cloud, self.fail)
        self.assertEqual(cloud.staged, [])

    def test_staged_revision_must_have_the_exact_source_label(self):
        cloud = FakeCloud()
        stage = cloud.stage

        def stage_with_wrong_source(tag):
            stage(tag)
            cloud.staged_source_sha = OLDER_SHA

        with (
            patch.object(cloud, "stage", side_effect=stage_with_wrong_source),
            self.assertRaisesRegex(
                release.ReleaseError, "staged revision does not have the exact release source"
            ),
        ):
            self.run_release(cloud, self.fail)
        self.assertEqual(cloud.updates, [tuple(sorted((PREVIOUS, TAGGED)))])

    def test_success_promotes_exact_pair_and_preserves_other_tags(self):
        cloud = FakeCloud()
        origins = []
        git = self.run_release(cloud, origins.append)
        git.assert_called_once_with(
            ["git", "merge-base", "--is-ancestor", OLDER_SHA, SHA],
            10,
            "forward release ancestry check",
        )
        self.assertEqual(origins, [f"https://{cloud.staged[0]}---o11y-example.a.run.app", ORIGIN])
        self.assertEqual(
            cloud.updates,
            [tuple(sorted((CANDIDATE, release.Route(PREVIOUS.revision, 0, "stable"), TAGGED)))],
        )

    def test_success_preserves_the_existing_cloud_sql_sidecar(self):
        cloud = FakeCloud()
        proxy = copy.deepcopy(cloud.add_proxy())
        self.run_release(cloud, lambda _origin: b"docs")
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
                    self.run_release(cloud, self.fail)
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
                    self.run_release(cloud, self.fail)
                self.assertEqual(cloud.updates, [])

    def test_failed_candidate_smoke_leaves_previous_traffic(self):
        cloud = FakeCloud()

        def probe(_origin):
            raise release.ReleaseError("unhealthy candidate")

        with self.assertRaisesRegex(release.ReleaseError, "Removed the zero-traffic candidate tag"):
            self.run_release(cloud, probe)
        self.assertEqual(cloud.updates, [tuple(sorted((PREVIOUS, TAGGED)))])

    def test_failed_candidate_smoke_never_overwrites_concurrent_traffic(self):
        cloud = FakeCloud()

        def probe(_origin):
            cloud.advance_etag()
            raise release.ReleaseError("unhealthy candidate")

        with self.assertRaisesRegex(release.ReleaseError, "cleanup skipped"):
            self.run_release(cloud, probe)
        self.assertEqual(cloud.updates, [])

    def test_a_failed_zero_traffic_stage_can_be_replaced(self):
        for observed_tag in [False, True]:
            with self.subTest(observed_tag=observed_tag):
                cloud = FakeCloud()
                failed = release.Route("o11y-c-bbbbbbbb-000002", 0, "c-bbbbbbbb-000002")
                cloud.data["terminalCondition"]["state"] = release.FAILED
                cloud.data["latestCreatedRevision"] = failed.revision
                cloud.data["traffic"].append(v2_target(failed))
                if observed_tag:
                    cloud.data["trafficStatuses"].append(status(failed))
                self.run_release(cloud, lambda _origin: b"docs")
                self.assertEqual(cloud.updates[0], tuple(sorted((PREVIOUS, TAGGED))))
                self.assertEqual(
                    release.serving(release.routes(CONFIG, cloud.service())), CANDIDATE.revision
                )

    def test_failed_reconciliation_with_unrelated_desired_traffic_is_rejected(self):
        cloud = FakeCloud()
        cloud.data["terminalCondition"]["state"] = release.FAILED
        cloud.data["traffic"] = [v2_target(CANDIDATE)]
        with self.assertRaisesRegex(release.ReleaseError, "desired traffic differs"):
            self.run_release(cloud, self.fail)
        self.assertEqual(cloud.staged, [])
        self.assertEqual(cloud.updates, [])

    def test_ambiguous_promotion_restores_exact_prior_traffic(self):
        cloud = FakeCloud()
        set_traffic = cloud.set_traffic
        origins = []

        def apply_then_lose_response(snapshot, traffic):
            observed = set_traffic(snapshot, traffic)
            if CANDIDATE in traffic:
                raise release.ReleaseError("Cloud Run traffic reconciliation request failed")
            return observed

        with (
            patch.object(cloud, "set_traffic", side_effect=apply_then_lose_response),
            self.assertRaisesRegex(
                release.ReleaseError,
                "reconciliation request failed.*Restored the prior exact revision",
            ),
        ):
            self.run_release(cloud, origins.append)
        self.assertNotIn(ORIGIN, origins)
        self.assertEqual(len(cloud.updates), 2)
        self.assertEqual(release.routes(CONFIG, cloud.service()), tuple(sorted((PREVIOUS, TAGGED))))

    def test_ambiguous_promotion_does_not_overwrite_a_competing_update(self):
        competing = release.Route("o11y-c-cccccccc-000001", 100)
        for change in ("routes", "later_scaling", "same_generation_template"):
            with self.subTest(change=change):
                cloud = FakeCloud()
                set_traffic = cloud.set_traffic

                def promote_then_change_service(
                    snapshot,
                    traffic,
                    *,
                    set_traffic=set_traffic,
                    cloud=cloud,
                    change=change,
                ):
                    set_traffic(snapshot, (competing,) if change == "routes" else traffic)
                    if change == "later_scaling":
                        cloud.data["scaling"] = {"minInstanceCount": 1}
                        cloud.advance_generation()
                    if change == "same_generation_template":
                        cloud.data["template"]["timeout"] = "45s"
                    raise release.ReleaseError("Cloud Run traffic reconciliation request failed")

                with (
                    patch.object(cloud, "set_traffic", side_effect=promote_then_change_service),
                    self.assertRaisesRegex(release.ReleaseError, "traffic changed before rollback"),
                ):
                    self.run_release(cloud, lambda _origin: b"docs")
                self.assertEqual(len(cloud.updates), 1)
                self.assertEqual(release.routes(CONFIG, cloud.service()), cloud.updates[-1])

    def test_promotion_failure_before_traffic_change_preserves_the_original_error(self):
        cloud = FakeCloud()
        error = release.ReleaseError("conditional Cloud Run traffic update failed")
        with (
            patch.object(cloud, "set_traffic", side_effect=error),
            self.assertRaises(release.ReleaseError) as failure,
        ):
            self.run_release(cloud, lambda _origin: b"docs")
        self.assertIs(failure.exception, error)
        self.assertEqual(cloud.updates, [])
        self.assertEqual(
            release.serving(release.routes(CONFIG, cloud.service())), PREVIOUS.revision
        )

    def test_failed_origin_smoke_restores_exact_prior_traffic(self):
        cloud = FakeCloud()

        def probe(origin):
            if origin == ORIGIN:
                raise release.ReleaseError("unhealthy origin")

        with self.assertRaisesRegex(release.ReleaseError, "Restored the prior exact revision"):
            self.run_release(cloud, probe)
        self.assertEqual(len(cloud.updates), 2)
        self.assertEqual(cloud.updates[-1], tuple(sorted((PREVIOUS, TAGGED))))

    def test_rollback_refuses_a_concurrent_operator_change(self):
        cloud = FakeCloud()

        def probe(origin):
            if origin == ORIGIN:
                cloud.advance_etag()
                raise release.ReleaseError("unhealthy origin")

        with self.assertRaisesRegex(release.ReleaseError, "traffic changed before rollback"):
            self.run_release(cloud, probe)
        self.assertEqual(len(cloud.updates), 1)

    def test_promotion_receipt_does_not_adopt_a_later_service_update(self):
        cloud = FakeCloud()
        set_traffic = cloud.set_traffic

        def promote_then_change_scaling(snapshot, traffic):
            observed = set_traffic(snapshot, traffic)
            cloud.data["scaling"] = {"minInstanceCount": 1}
            cloud.advance_generation()
            return observed

        with (
            patch.object(cloud, "set_traffic", side_effect=promote_then_change_scaling),
            self.assertRaisesRegex(release.ReleaseError, "traffic changed before rollback"),
        ):
            self.run_release(cloud, lambda origin: origin.encode())
        self.assertEqual(len(cloud.updates), 1)

    def test_wrong_existing_configuration_stops_before_mutation(self):
        cloud = FakeCloud()
        cloud.data["template"]["containers"][0]["env"] = []
        with self.assertRaisesRegex(release.ReleaseError, "does not match the configured runtime"):
            self.run_release(cloud, self.fail)
        self.assertEqual(cloud.staged, [])

    def test_candidate_startup_must_use_verify_only_migrations(self):
        cloud = FakeCloud()
        env = cloud.data["template"]["containers"][1]["env"]
        next(value for value in env if value["name"] == "O11Y_DATABASE_MIGRATIONS")["value"] = (
            "apply"
        )
        with self.assertRaisesRegex(release.ReleaseError, "O11Y_DATABASE_MIGRATIONS=verify"):
            self.run_release(cloud, self.fail)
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
                    self.run_release(cloud, self.fail)
                self.assertEqual(cloud.staged, [])

    def test_traffic_replacement_preserves_the_template_and_resource_version(self):
        cloud = release.CloudRun(CONFIG)
        url = (
            "https://us-east4-run.googleapis.com/apis/serving.knative.dev/v1/"
            "namespaces/spiral-o11y/services/o11y"
        )
        service = {
            "metadata": {"uid": "fixture", "generation": 7, "resourceVersion": "observed"},
            "spec": {"template": {"spec": {"containers": [{"name": "web"}]}}, "traffic": []},
            "status": {"traffic": []},
        }
        original = copy.deepcopy(service)
        updated = {"metadata": {"generation": 8}}
        observed = {
            "uid": "fixture",
            "generation": "8",
            "etag": "reconciled",
            "terminalCondition": {"state": release.SUCCEEDED},
        }
        with (
            patch.object(cloud, "admin_request", side_effect=[service, updated]) as admin,
            patch.object(cloud, "request", return_value=observed) as read,
        ):
            receipt = cloud.set_traffic({"uid": "fixture", "generation": "7"}, (PREVIOUS,))
        self.assertEqual(receipt, observed)
        admin.assert_any_call(url, "Cloud Run traffic state read")
        admin.assert_called_with(
            url,
            "conditional Cloud Run traffic update",
            {
                "metadata": original["metadata"],
                "spec": {
                    "template": original["spec"]["template"],
                    "traffic": [
                        {"revisionName": PREVIOUS.revision, "percent": 100, "tag": PREVIOUS.tag}
                    ],
                },
            },
        )
        read.assert_called_once_with(CONFIG.name, "Cloud Run traffic reconciliation")
        with (
            patch.object(cloud, "admin_request", return_value=original) as admin,
            self.assertRaisesRegex(release.ReleaseError, "service changed before"),
        ):
            cloud.set_traffic({"uid": "fixture", "generation": "6"}, (PREVIOUS,))
        admin.assert_called_once_with(url, "Cloud Run traffic state read")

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
                f"--update-labels={release.RELEASE_SHA_LABEL}={SHA}",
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
