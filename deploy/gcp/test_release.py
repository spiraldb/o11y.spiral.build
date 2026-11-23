"""Exercise revision routing and failure recovery without GCP or GitHub."""

import copy
import hashlib
import json
import os
import subprocess
import unittest
from unittest.mock import patch

import release

SHA = "a" * 40
OLDER_SHA = "b" * 40
BUILD_SHA = "c" * 40
ORIGIN = "https://o11y.spiral.build"
REGISTRY = "us-east4-docker.pkg.dev/spiral-o11y/o11y"
BACKEND = f"{REGISTRY}/o11y-backend@sha256:{'1' * 64}"
WEB = f"{REGISTRY}/o11y-web@sha256:{'2' * 64}"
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
        self.serving_backend = BACKEND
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
                            {
                                "name": "O11Y_BROWSER_COOKIE_KEY",
                                "valueSource": {
                                    "secretKeyRef": {"secret": "o11y-cookie-key", "version": "1"}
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
        return {
            "labels": {release.RELEASE_SHA_LABEL: self.source_sha},
            "containers": [
                {**c, "image": self.serving_backend} if c["name"] == "backend" else c
                for c in copy.deepcopy(self.data["template"]["containers"])
            ],
        }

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


def reviewed_recipe() -> bytes:
    """The backend build recipe's listing at HEAD, as reuse_backend reads it at a release."""
    return subprocess.check_output(["git", "ls-tree", "HEAD", "--", *release.BACKEND_RECIPE_PATHS])


class BackendRecipeTest(unittest.TestCase):
    def test_the_reviewed_recipe_is_the_committed_one(self):
        # A change to the backend build recipe must re-review that it copies no web inputs and
        # update REVIEWED_BACKEND_RECIPE.
        listing = reviewed_recipe()
        self.assertEqual(listing.count(b"\n"), len(release.BACKEND_RECIPE_PATHS))
        self.assertEqual(hashlib.sha256(listing).hexdigest(), release.REVIEWED_BACKEND_RECIPE)


class BackendReuseTest(unittest.TestCase):
    def test_reuses_the_pulled_digest_across_successive_web_releases(self):
        self.assertEqual(self.reuse(), BACKEND)
        self.assertIn(
            ["git", "merge-base", "--is-ancestor", BUILD_SHA, OLDER_SHA],
            [args.args[0] for args in self.run.call_args_list],
        )
        self.assertIn(
            ["git", "diff", "--no-renames", "--name-only", "-z", BUILD_SHA, SHA, "--"],
            [args.args[0] for args in self.run.call_args_list],
        )
        login = next(call for call in self.run.call_args_list if "login" in call.args[0])
        self.assertEqual(
            login.args[0][3:],
            [
                "login",
                "--username",
                "oauth2accesstoken",
                "--password-stdin",
                "us-east4-docker.pkg.dev",
            ],
        )
        self.assertEqual(login.kwargs, {"stdin": b"fixture-token\n"})
        pull = next(call for call in self.run.call_args_list if "pull" in call.args[0])
        self.assertEqual(pull.args[0][3:], ["pull", "--platform", "linux/amd64", BACKEND])

    def test_requires_an_exact_serving_digest(self):
        for image in (
            "",
            f"{REGISTRY}/o11y-backend:latest",
            WEB,
            BACKEND.replace(REGISTRY, "other"),
        ):
            with self.subTest(image=image):
                self.assertEqual(self.reuse(image=image), "")
                self.run.assert_not_called()

    def test_reuses_backend_for_the_web_entry_page_and_public_assets(self):
        changes = b"apps/web/index.html\0apps/web/public/icons/favicon.svg\0"
        self.assertEqual(self.reuse(changes=changes, build_changes=changes), BACKEND)

    def test_falls_back_for_changes_outside_web_source_or_unknown_build_recipe(self):
        for options in (
            {"changes": b""},
            {"changes": b"apps/web/src/view.tsx\0crates/migrations/001.sql\0"},
            {"changes": b"apps/web/src/view.tsx\0toolchains/spiral-source.json\0"},
            {"failure": "verify the reviewed backend build recipe"},
            {"recipe": b"100644 blob 0000000000000000000000000000000000000000\t.dockerignore\n"},
        ):
            with self.subTest(options=options):
                self.assertEqual(self.reuse(**options), "")
                self.assertFalse(any("pull" in call.args[0] for call in self.run.call_args_list))

    def test_falls_back_when_a_web_change_includes_a_file_outside_the_allowlist(self):
        for path in (
            b"apps/web/index.html.backup",
            b"apps/web/publicity/asset.svg",
            b"apps/web/package.json",
            b"apps/web/vite.config.ts",
            b"apps/sibling/src/index.html",
            b"package-lock.json",
            b"packages/api/index.ts",
            b"contracts/o11y.yaml",
            b"deploy/container/default.conf.template",
        ):
            with self.subTest(path=path):
                self.assertEqual(self.reuse(changes=b"apps/web/index.html\0" + path + b"\0"), "")
                self.assertFalse(any("pull" in call.args[0] for call in self.run.call_args_list))

    def test_falls_back_for_invalid_image_provenance_or_unavailable_digest(self):
        for options in (
            {"architecture": "arm64"},
            {"build_sha": ""},
            {"build_sha": "abc123"},
            {"build_changes": b"crates/o11y/src/main.rs\0apps/web/src/view.tsx\0"},
            {"failure": "verify backend build ancestry"},
            {"failure": "pull serving backend"},
        ):
            with self.subTest(options=options):
                self.assertEqual(self.reuse(**options), "")

    def reuse(
        self,
        *,
        image=BACKEND,
        architecture="amd64",
        build_sha=BUILD_SHA,
        changes=b"apps/web/src/view.tsx\0",
        build_changes=b"apps/web/src/view.tsx\0",
        failure=None,
        recipe=None,
    ):
        recipe = reviewed_recipe() if recipe is None else recipe

        def command(args, _timeout, stage, **_kwargs):
            if stage == failure:
                raise release.ReleaseError(stage)
            if stage == "verify the reviewed backend build recipe":
                return recipe
            if stage == "inspect release changes":
                return build_changes if BUILD_SHA in args else changes
            if stage == "inspect serving backend":
                return json.dumps(
                    [
                        {
                            "Os": "linux",
                            "Architecture": architecture,
                            "Config": {"Labels": {release.IMAGE_REVISION_LABEL: build_sha}},
                        }
                    ]
                ).encode()
            return b""

        revision = {"containers": [{"name": "backend", "image": image}]}
        with patch.object(release, "command", side_effect=command) as self.run:
            return release.reuse_backend(CONFIG, OLDER_SHA, revision, REGISTRY, "fixture-token")


class ReleaseTest(unittest.TestCase):
    def run_release(self, cloud, probe, *, ancestry_error=None, reused_backend_revision=""):
        with (
            patch.object(release, "command", return_value=b"", side_effect=ancestry_error) as git,
            patch.object(release, "smoke", side_effect=probe),
            patch.object(release.secrets, "token_hex", return_value="000001"),
            patch.object(release.sys, "stdout"),
        ):
            release.release(CONFIG, cloud, reused_backend_revision=reused_backend_revision)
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
        with patch.object(release, "command", return_value=(OLDER_SHA + "\n").encode()) as git:
            self.assertEqual(
                release.revision_source(CONFIG, "o11y-c-bbbbbbbb-000001", {}), OLDER_SHA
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

    def test_reused_backend_must_still_belong_to_the_serving_revision(self):
        for revision, image in ((PREVIOUS.revision, WEB), (TAGGED.revision, BACKEND)):
            with self.subTest(revision=revision, image=image):
                cloud = FakeCloud()
                cloud.serving_backend = image
                with self.assertRaisesRegex(release.ReleaseError, "changed after image reuse"):
                    self.run_release(cloud, self.fail, reused_backend_revision=revision)
                self.assertEqual(cloud.staged, [])

    def test_reused_backend_can_promote_with_a_new_web_image(self):
        cloud = FakeCloud()
        self.run_release(cloud, lambda _origin: b"docs", reused_backend_revision=PREVIOUS.revision)
        self.assertEqual(
            release.serving(release.routes(CONFIG, cloud.service())), CANDIDATE.revision
        )

    def test_reused_backend_rechecks_service_state_immediately_before_staging(self):
        cloud = FakeCloud()
        previous = cloud.service()
        cloud.advance_etag()
        current = cloud.service()
        with (
            patch.object(cloud, "service", side_effect=[previous, current]),
            self.assertRaisesRegex(release.ReleaseError, "changed after image reuse"),
        ):
            self.run_release(cloud, self.fail, reused_backend_revision=PREVIOUS.revision)
        self.assertEqual(cloud.staged, [])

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
                "O11Y_BROWSER_COOKIE_KEY",
                {"valueSource": {"secretKeyRef": {"secret": "key", "version": "latest"}}},
            ),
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
        with (
            patch.object(release, "command") as run,
            patch.object(cloud, "service", return_value=FakeCloud().data),
        ):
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


class TraceCollectorTest(unittest.TestCase):
    def config(self):
        from dataclasses import replace

        return replace(
            CONFIG,
            collector_image=f"{REGISTRY}/o11y-trace-collector@sha256:{'4' * 64}",
            collector_config="receivers: {otlp: {}}\n",
            collector_key="o11y-self-traces-key-fixture:2",
        )

    def prepared(self):
        config, cloud = self.config(), FakeCloud()
        cloud.add_proxy()
        before = release.runtime_config(config, cloud.data)
        template = cloud.data["template"]
        backend = next(c for c in template["containers"] if c["name"] == "backend")
        backend["env"].append(
            {"name": "O11Y_SELF_TRACE_ENDPOINT", "value": "http://127.0.0.1:4318/v1/traces"}
        )
        backend["dependsOn"] = ["trace-collector"]
        for container in template["containers"]:
            container.setdefault("resources", {})["cpuIdle"] = False
        template["volumes"] = [
            {
                "name": "key",
                "secret": {
                    "secret": "o11y-self-traces-key-fixture",
                    "items": [{"path": "collector.pem", "version": "2"}],
                },
            }
        ]
        template["containers"].append(
            {
                "name": "trace-collector",
                "image": config.collector_image,
                "args": ["--config=env:O11Y_TRACE_COLLECTOR_CONFIG"],
                "env": [{"name": "O11Y_TRACE_COLLECTOR_CONFIG", "value": config.collector_config}],
                "resources": {
                    "limits": {"cpu": "1", "memory": "256Mi"},
                    "cpuIdle": False,
                    "startupCpuBoost": True,
                },
                "startupProbe": {
                    "httpGet": {"path": "/", "port": 13133},
                    "failureThreshold": 30,
                    "periodSeconds": 2,
                    "timeoutSeconds": 1,
                },
                "volumeMounts": [{"name": "key", "mountPath": "/etc/o11y-traces-key"}],
            }
        )
        return config, cloud, before

    def legacy(self, cloud):
        """Mount the configuration from Secret Manager, as releases before it shipped did."""
        template = cloud.data["template"]
        template["volumes"].append(
            {
                "name": "config",
                "secret": {
                    "secret": "o11y-self-traces-collector-fixture",
                    "items": [{"path": "config.yaml", "version": "1"}],
                },
            }
        )
        collector = template["containers"][-1]
        collector["args"] = ["--config=/etc/o11y-traces/config.yaml"]
        collector.pop("env")
        collector["volumeMounts"].insert(0, {"name": "config", "mountPath": "/etc/o11y-traces"})

    def test_only_reviewed_trace_delta_is_removed_from_runtime_comparison(self):
        config, cloud, before = self.prepared()
        self.assertEqual(release.runtime_config(config, cloud.data), before)
        omitted = copy.deepcopy(cloud.data)
        for container in omitted["template"]["containers"]:
            container["resources"].pop("cpuIdle")
        self.assertEqual(release.runtime_config(config, omitted), before)
        for change in ("image", "secret", "env", "cpu"):
            with self.subTest(change=change):
                altered = copy.deepcopy(cloud.data)
                if change == "image":
                    altered["template"]["containers"][-1]["image"] = "unexpected:latest"
                elif change == "secret":
                    altered["template"]["volumes"][0]["secret"]["items"][0]["version"] = "latest"
                elif change == "env":
                    altered["template"]["containers"][-1]["env"].append({"name": "X", "value": "1"})
                else:
                    altered["template"]["containers"][0]["resources"]["cpuIdle"] = True
                with self.assertRaises(release.ReleaseError):
                    release.runtime_config(config, altered)
        cloud.data["template"]["timeout"] = "45s"
        self.assertNotEqual(release.runtime_config(config, cloud.data), before)

    def test_trace_rotation_and_disable_preserve_unrelated_runtime(self):
        from dataclasses import replace

        old, cloud, baseline = self.prepared()
        new = replace(
            old,
            collector_image=old.collector_image.replace("4" * 64, "5" * 64),
            collector_key="o11y-self-traces-key-fixture:3",
            collector_config="receivers: {otlp: {protocols: {http: {}}}}\n",
        )
        self.assertEqual(release.runtime_config(new, cloud.data), baseline)
        self.assertFalse(release.tracing_matches(new, cloud.data["template"]))
        rotated = copy.deepcopy(cloud.data)
        rotated["template"]["containers"][-1]["image"] = new.collector_image
        rotated["template"]["containers"][-1]["env"][0]["value"] = new.collector_config
        rotated["template"]["volumes"][0]["secret"]["items"][0]["version"] = "3"
        self.assertEqual(release.runtime_config(new, rotated, desired=True), baseline)
        # A desired latest template must not hide an old serving revision on retry.
        self.assertTrue(release.tracing_matches(new, rotated["template"]))
        self.assertFalse(release.tracing_matches(new, cloud.data["template"]))
        latest = FakeCloud()
        latest.data = rotated
        serving_revision = {**cloud.data["template"], "labels": {release.RELEASE_SHA_LABEL: SHA}}
        with (
            patch.object(latest, "revision", return_value=serving_revision),
            patch.object(latest, "stage", side_effect=RuntimeError("retry staged")) as stage,
            patch("release.command"),
            self.assertRaisesRegex(RuntimeError, "retry staged"),
        ):
            release.release(new, latest)
        stage.assert_called_once()
        disabled = replace(new, collector_image="", collector_config="", collector_key="")
        self.assertEqual(release.runtime_config(disabled, rotated), baseline)
        self.assertFalse(release.tracing_matches(disabled, rotated["template"]))
        backend = next(c for c in rotated["template"]["containers"] if c["name"] == "backend")
        backend["dependsOn"] = ["cloud-sql", "trace-collector"]
        api = release.CloudRun(disabled)
        with patch.object(api, "service", return_value=rotated), patch("release.command") as run:
            api.stage("candidate")
        flags = run.call_args.args[0]
        self.assertIn("--remove-containers=trace-collector", flags)
        self.assertIn("--remove-volume=key", flags)
        self.assertIn("--depends-on=cloud-sql", flags)
        rotated["template"]["containers"].pop()
        rotated["template"].pop("volumes")
        backend["env"] = [v for v in backend["env"] if v["name"] != "O11Y_SELF_TRACE_ENDPOINT"]
        backend["dependsOn"].remove("trace-collector")
        # The SQL dependency is unrelated and must remain in both snapshots.
        baseline["template"]["containers"]["backend"]["dependsOn"] = ["cloud-sql"]
        self.assertEqual(release.runtime_config(disabled, rotated, desired=True), baseline)
        with patch("release.command") as command, patch("release.smoke") as smoke:
            self.assertTrue(release.needs_release(new, new.sha, config_changed=True))
        command.assert_called_once()
        smoke.assert_not_called()

    def test_stage_adds_collector_without_losing_existing_dependencies(self):
        cloud = release.CloudRun(self.config())
        data = FakeCloud().data
        next(c for c in data["template"]["containers"] if c["name"] == "backend")["dependsOn"] = [
            "cloud-sql"
        ]
        with (
            patch.object(cloud, "service", return_value=data) as service,
            patch("release.command") as command,
        ):
            cloud.stage("candidate")
        service.assert_called_once_with(allow_failed=True)
        args = command.call_args.args[0]
        self.assertIn("--depends-on=cloud-sql,trace-collector", args)
        self.assertIn("--no-cpu-throttling", args)
        self.assertIn("--container=trace-collector", args)
        self.assertIn("--args=--config=env:O11Y_TRACE_COLLECTOR_CONFIG", args)
        self.assertFalse(any(arg.startswith("--remove-volume") for arg in args))

    def test_next_release_replaces_a_secret_mounted_configuration(self):
        config, cloud, baseline = self.prepared()
        self.legacy(cloud)
        self.assertEqual(release.runtime_config(config, cloud.data), baseline)
        self.assertFalse(release.tracing_matches(config, cloud.data["template"]))
        with self.assertRaises(release.ReleaseError):
            release.runtime_config(config, cloud.data, desired=True)
        api = release.CloudRun(config)
        written = {}

        def deploy(args, *_):
            env_file = next(a for a in args if a.startswith("--env-vars-file="))
            with open(env_file.split("=", 1)[1]) as file:
                written.update(json.load(file))

        with (
            patch.object(api, "service", return_value=cloud.data),
            patch("release.command", side_effect=deploy) as command,
        ):
            api.stage("candidate")
        args = command.call_args.args[0]
        self.assertIn("--remove-volume=config", args)
        self.assertIn("--remove-volume-mount=/etc/o11y-traces", args)
        self.assertIn(
            "--update-secrets=/etc/o11y-traces-key/collector.pem=o11y-self-traces-key-fixture:2",
            args,
        )
        self.assertEqual(written, {"O11Y_TRACE_COLLECTOR_CONFIG": config.collector_config})

    def test_release_reads_the_collector_configuration_from_the_repository(self):
        environment = {
            "GCP_PROJECT": "spiral-o11y",
            "GCP_REGION": "us-east4",
            "GCP_CLOUD_RUN_SERVICE": "o11y",
            "O11Y_RELEASE_SHA": SHA,
            "O11Y_PUBLIC_ORIGIN": ORIGIN,
            "O11Y_APP_CLIENT_ID": "client_fixture",
            "O11Y_TRACE_COLLECTOR_IMAGE": f"{REGISTRY}/o11y-trace-collector@sha256:{'4' * 64}",
            "O11Y_TRACE_KEY_SECRET": "o11y-self-traces-key-fixture:2",
        }
        with patch.dict(os.environ, environment):
            config = release.Config.read(require_images=False)
        self.assertEqual(config.collector_config, release.COLLECTOR_CONFIG_PATH.read_text())


if __name__ == "__main__":
    unittest.main()
