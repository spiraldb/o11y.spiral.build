"""Stage and promote one pair of images on an already configured Cloud Run service."""

from __future__ import annotations

import copy
import hashlib
import json
import os
import re
import secrets
import subprocess
import sys
import tempfile
import time
from contextlib import suppress
from dataclasses import dataclass, replace
from pathlib import Path
from urllib.error import URLError
from urllib.parse import urlsplit
from urllib.request import HTTPRedirectHandler, Request, build_opener

RELEASE_SHA_LABEL = "o11y-release-sha"
# The self-traces Collector's configuration ships with each release. It names no secret; the
# Collector's private key stays in Secret Manager.
COLLECTOR_CONFIG_PATH = Path(__file__).with_name("self-traces-collector.yaml")
COLLECTOR_CONFIG_ENV = "O11Y_TRACE_COLLECTOR_CONFIG"
COLLECTOR_ARGS = [f"--config=env:{COLLECTOR_CONFIG_ENV}"]
# Releases before the configuration shipped with them mounted it from Secret Manager. A serving
# revision in that form is replaced by the next release.
LEGACY_COLLECTOR_ARGS = ["--config=/etc/o11y-traces/config.yaml"]
LEGACY_COLLECTOR_CONFIG_MOUNT = "/etc/o11y-traces"
COLLECTOR_KEY_MOUNT = "/etc/o11y-traces-key"
TRACE_SECRET_REF = r"o11y-self-traces-[a-z0-9-]+:[1-9][0-9]*"
IMAGE_REVISION_LABEL = "org.opencontainers.image.revision"
# The files that decide how the backend image is built from the Rust and Go sources. The recipe
# copies no web inputs, so a web-only release may reuse the serving backend. Any change to these
# files changes REVIEWED_BACKEND_RECIPE, the SHA-256 of their `git ls-tree` listing: review the
# boundary again, then update it (test_release.py checks it against HEAD).
BACKEND_RECIPE_PATHS = (
    ".dockerignore",
    "deploy/container/backend.Dockerfile",
    "deploy/container/build-images.sh",
)
REVIEWED_BACKEND_RECIPE = "06094921a6033c8a71e759fa49e97637917578484e5b7d5d176336ed3cc08d8a"
RUN_API = "https://run.googleapis.com/v2/"
REVISION_TARGET = "TRAFFIC_TARGET_ALLOCATION_TYPE_REVISION"
MAX_RESPONSE = 1024 * 1024
SUCCEEDED = "CONDITION_SUCCEEDED"
FAILED = "CONDITION_FAILED"


class ReleaseError(Exception):
    """An operator-safe error. External response bodies never belong here."""


class NoRedirect(HTTPRedirectHandler):
    def redirect_request(self, request, fp, code, message, headers, url):
        return None


def command(args: list[str], deadline: float, stage: str, *, stdin: bytes | None = None) -> bytes:
    env = {key: value for key, value in os.environ.items() if key != "GITHUB_TOKEN"}
    try:
        result = subprocess.run(
            args, input=stdin, capture_output=True, timeout=deadline, check=False, env=env
        )
    except (OSError, subprocess.TimeoutExpired):
        raise ReleaseError(f"{stage} failed or timed out") from None
    if result.returncode:
        raise ReleaseError(f"{stage} failed")
    return result.stdout


def json_request(url: str, token: str, stage: str, body: dict | None = None) -> dict:
    request = Request(
        url,
        data=json.dumps(body).encode() if body is not None else None,
        headers={"Authorization": f"Bearer {token}", "Content-Type": "application/json"},
        method="PUT" if body is not None else "GET",
    )
    try:
        with build_opener(NoRedirect()).open(request, timeout=10) as response:
            data = response.read(MAX_RESPONSE + 1)
        value = json.loads(data)
        if len(data) <= MAX_RESPONSE and isinstance(value, dict):
            return value
    except (OSError, URLError, ValueError):
        pass
    raise ReleaseError(f"{stage} failed")


def https_origin(value: str) -> str:
    parsed = urlsplit(value)
    if (
        not parsed.hostname
        or not re.fullmatch(r"[a-z0-9.-]+\.[a-z0-9]+", parsed.hostname)
        or value != f"https://{parsed.hostname}"
    ):
        raise ReleaseError("expected a canonical HTTPS origin")
    return value


@dataclass(frozen=True)
class Config:
    project: str
    region: str
    service: str
    sha: str
    origin: str
    client_id: str
    backend_image: str
    web_image: str
    collector_image: str = ""
    collector_config: str = ""
    collector_key: str = ""

    @classmethod
    def read(cls, *, require_images: bool = True) -> Config:
        config = cls(
            project=os.environ["GCP_PROJECT"],
            region=os.environ["GCP_REGION"],
            service=os.environ["GCP_CLOUD_RUN_SERVICE"],
            sha=os.environ["O11Y_RELEASE_SHA"],
            origin=https_origin(os.environ["O11Y_PUBLIC_ORIGIN"]),
            client_id=os.environ["O11Y_APP_CLIENT_ID"],
            backend_image=os.environ["O11Y_BACKEND_IMAGE"] if require_images else "",
            web_image=os.environ["O11Y_WEB_IMAGE"] if require_images else "",
            collector_image=os.environ.get("O11Y_TRACE_COLLECTOR_IMAGE", ""),
            collector_key=os.environ.get("O11Y_TRACE_KEY_SECRET", ""),
        )
        if config.collector_image:
            config = replace(config, collector_config=COLLECTOR_CONFIG_PATH.read_text())
        if not all(
            re.fullmatch(pattern, value)
            for pattern, value in (
                (r"[a-z][a-z0-9-]{4,28}[a-z0-9]", config.project),
                (r"[a-z]+-[a-z]+[0-9]+", config.region),
                (r"[a-z][a-z0-9-]{0,37}[a-z0-9]", config.service),
                (r"[a-f0-9]{40}", config.sha),
                (r"client_[a-zA-Z0-9_-]+", config.client_id),
            )
        ):
            raise ReleaseError("invalid release target or commit")
        registry = re.escape(f"{config.region}-docker.pkg.dev/{config.project}/")
        image_ref = registry + r"[a-z0-9][a-z0-9._-]*/[a-z0-9][a-z0-9._/-]*@sha256:[a-f0-9]{64}"
        if any((config.collector_image, config.collector_key)) and not (
            re.fullmatch(image_ref, config.collector_image)
            and re.fullmatch(TRACE_SECRET_REF, config.collector_key)
        ):
            raise ReleaseError("expected a pinned Collector image and a pinned trace key secret")
        if not require_images:
            return config
        if config.backend_image == config.web_image or not all(
            re.fullmatch(image_ref, image) for image in (config.backend_image, config.web_image)
        ):
            raise ReleaseError("expected distinct image digests in the target Artifact Registry")
        return config

    @property
    def name(self) -> str:
        return f"projects/{self.project}/locations/{self.region}/services/{self.service}"

    def revision(self, name: str) -> str:
        revision = name.rsplit("/", 1)[-1]
        if not re.fullmatch(re.escape(self.service) + r"-[a-z0-9-]+", revision):
            raise ReleaseError("unexpected revision name")
        return revision


@dataclass(frozen=True, order=True)
class Route:
    revision: str
    percent: int
    tag: str = ""

    def wire(self) -> dict:
        target = {"revisionName": self.revision, "percent": self.percent}
        if self.tag:
            target["tag"] = self.tag
        return target


def routes(config: Config, service: dict) -> tuple[Route, ...]:
    result = tuple(
        sorted(
            Route(
                config.revision(target["revision"]), target.get("percent", 0), target.get("tag", "")
            )
            for target in service["trafficStatuses"]
        )
    )
    tags = [route.tag for route in result if route.tag]
    if (
        sum(route.percent == 100 for route in result) != 1
        or any(route.percent != 100 and (route.percent != 0 or not route.tag) for route in result)
        or len(tags) != len(set(tags))
    ):
        raise ReleaseError("expected one exact serving revision and optional zero-traffic tags")
    return result


def serving(traffic: tuple[Route, ...]) -> str:
    return next(route.revision for route in traffic if route.percent == 100)


def recoverable_traffic(
    config: Config, service: dict, traffic: tuple[Route, ...]
) -> tuple[Route, ...] | None:
    """Return exact traffic without the failed stage's zero-traffic tag, if present."""
    latest_ready = config.revision(service["latestReadyRevision"])
    desired = service.get("traffic") or [
        {"type": "TRAFFIC_TARGET_ALLOCATION_TYPE_LATEST", "percent": 100}
    ]
    intended = set()
    for target in desired:
        if target["type"] == REVISION_TARGET:
            revision = config.revision(target["revision"])
        elif target["type"] == "TRAFFIC_TARGET_ALLOCATION_TYPE_LATEST":
            revision = latest_ready
        else:
            raise ReleaseError("unexpected desired traffic after failed reconciliation")
        intended.add(Route(revision, target.get("percent", 0), target.get("tag", "")))
    actual = set(traffic)
    latest_created = config.revision(service.get("latestCreatedRevision", latest_ready))
    tag = latest_created.removeprefix(f"{config.service}-")
    failed = Route(latest_created, 0, tag)
    if (
        latest_created != latest_ready
        and re.fullmatch(r"c-[a-f0-9]{8}-[a-f0-9]{6}", tag)
        and failed in actual | intended
        and intended - {failed} == actual - {failed}
    ):
        return tuple(sorted(actual - {failed}))
    if intended != actual:
        raise ReleaseError(
            "desired traffic differs from the serving revision after failed reconciliation"
        )
    return None


def normalize_tracing(config: Config, template: dict, containers: dict, desired: bool) -> None:
    """Remove only the exact opt-in tracing delta before comparing all other runtime inputs."""
    collector = containers.pop("trace-collector", None)
    if desired and bool(collector) != bool(config.collector_image):
        raise ReleaseError("Collector presence must match the desired release")
    if collector is not None:
        collector.setdefault("resources", {}).setdefault("cpuIdle", False)
        image = collector.get("image", "")
        if not re.fullmatch(
            re.escape(f"{config.region}-docker.pkg.dev/{config.project}/")
            + r"[a-z0-9][a-z0-9._-]*/[a-z0-9][a-z0-9._/-]*@sha256:[a-f0-9]{64}",
            image,
        ) or (desired and image != config.collector_image):
            raise ReleaseError("Collector image must match a pinned release reference")
        args = collector.get("args")
        is_legacy = args == LEGACY_COLLECTOR_ARGS
        if is_legacy and desired:
            raise ReleaseError("Collector configuration must ship with the release")
        env = collector.get("env", [])
        if not is_legacy and not (
            len(env) == 1
            and env[0].get("name") == COLLECTOR_CONFIG_ENV
            and set(env[0]) == {"name", "value"}
            and isinstance(env[0]["value"], str)
            and (not desired or env[0]["value"] == config.collector_config)
        ):
            raise ReleaseError("Collector configuration must match the release")
        expected = {
            "name": "trace-collector",
            "image": image,
            "args": LEGACY_COLLECTOR_ARGS if is_legacy else COLLECTOR_ARGS,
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
        }
        allowed = set(expected) | {"volumeMounts"} | (set() if is_legacy else {"env"})
        if set(collector) != allowed or any(
            collector.get(key) != value for key, value in expected.items()
        ):
            raise ReleaseError("Collector image, resources or startup configuration changed")
        secret_files = {COLLECTOR_KEY_MOUNT: ("collector.pem", config.collector_key)}
        if is_legacy:
            secret_files[LEGACY_COLLECTOR_CONFIG_MOUNT] = ("config.yaml", None)
        mounts = {entry["mountPath"]: entry["name"] for entry in collector["volumeMounts"]}
        if len(collector["volumeMounts"]) != len(secret_files) or set(mounts) != set(secret_files):
            raise ReleaseError("unexpected Collector secret mounts")
        volumes = {entry["name"]: entry for entry in template.get("volumes", [])}
        for path, (filename, ref) in secret_files.items():
            volume = volumes.pop(mounts[path])
            source = volume.get("secret", {})
            items = source.get("items", [])
            actual_ref = (
                f"{source.get('secret', '')}:{items[0].get('version', '')}"
                if len(items) == 1
                else ""
            )
            if (
                set(volume) != {"name", "secret"}
                or not re.fullmatch(TRACE_SECRET_REF, actual_ref)
                or (desired and actual_ref != ref)
                or set(source) - {"secret", "items", "defaultMode"}
                or source.get("defaultMode", 292) not in (0, 292)
                or len(items) != 1
                or items[0].get("path") != filename
                or set(items[0]) - {"path", "version", "mode"}
                or items[0].get("mode", 292) not in (0, 292)
            ):
                raise ReleaseError("Collector secrets must match the pinned release references")
        template["volumes"] = list(volumes.values())
        if not template["volumes"]:
            template.pop("volumes")
        backend = containers["backend"]
        endpoint = {"name": "O11Y_SELF_TRACE_ENDPOINT", "value": "http://127.0.0.1:4318/v1/traces"}
        if (
            backend.get("env", []).count(endpoint) != 1
            or backend.get("dependsOn", []).count("trace-collector") != 1
        ):
            raise ReleaseError("backend must use the ready local Collector")
        backend["env"].remove(endpoint)
        backend["dependsOn"].remove("trace-collector")
        if not backend["dependsOn"]:
            backend.pop("dependsOn")
    for container in containers.values():
        resources = container.setdefault("resources", {})
        if collector is not None and resources.get("cpuIdle", False) is not False:
            raise ReleaseError("self tracing requires CPU outside requests")
        if resources.get("cpuIdle") is False or (config.collector_image and not desired):
            resources.pop("cpuIdle", None)
        if not resources:
            container.pop("resources")


def runtime_config(config: Config, service: dict, *, desired: bool = False) -> dict:
    """Validate the prepared runtime and compare its inputs across image replacement."""
    template = copy.deepcopy(service["template"])
    containers = {container["name"]: container for container in template["containers"]}
    if len(containers) != len(template["containers"]) or containers.keys() - {
        "cloud-sql",
        "trace-collector",
    } != {
        "backend",
        "web",
    }:
        raise ReleaseError("expected backend and web containers with an optional cloud-sql sidecar")
    backend, web = containers["backend"], containers["web"]
    normalize_tracing(config, template, containers, desired)
    if (cloud_sql := containers.get("cloud-sql")) is not None:
        image = cloud_sql.get("image")
        if (
            cloud_sql.get("ports")
            or not isinstance(image, str)
            or not re.fullmatch(r"[^@\s]+@sha256:[a-f0-9]{64}", image)
        ):
            raise ReleaseError(
                "cloud-sql sidecar must have a pinned image digest and no ingress ports"
            )

    def settings(container: dict) -> dict:
        values = container.get("env", [])
        by_name = {value["name"]: value for value in values}
        if len(by_name) != len(values):
            raise ReleaseError("duplicate runtime setting")
        return by_name

    backend_env, web_env = settings(backend), settings(web)

    def pinned_secret(name: str) -> bool:
        secret = backend_env.get(name, {}).get("valueSource", {}).get("secretKeyRef", {})
        return bool(
            secret.get("secret") and re.fullmatch(r"[1-9][0-9]*", secret.get("version", ""))
        )

    if backend_env.get("O11Y_DATABASE_MIGRATIONS", {}).get("value") != "verify":
        raise ReleaseError("backend must use O11Y_DATABASE_MIGRATIONS=verify")
    if (
        not template.get("serviceAccount")
        or backend.get("ports")
        or [port.get("containerPort") for port in web.get("ports", [])] != [8080]
        or web_env.get("O11Y_BACKEND_ORIGIN", {}).get("value") != "http://127.0.0.1:8081"
        or backend_env.get("O11Y_BIND", {}).get("value") != "0.0.0.0:8081"
        or backend_env.get("O11Y_PUBLIC_ORIGIN", {}).get("value") != config.origin
        or backend_env.get("O11Y_APP_CLIENT_ID", {}).get("value") != config.client_id
        or "O11Y_APP_JWK_FILE" in backend_env
        or not pinned_secret("O11Y_BROWSER_COOKIE_KEY")
        or not pinned_secret("O11Y_APP_JWK_JSON")
        or not pinned_secret("O11Y_DATABASE_URL")
    ):
        raise ReleaseError("existing service does not match the configured runtime")
    # gcloud stamps its client version on the revision. Compare runtime inputs, including
    # secret references, without logging them.
    return {
        "template": {
            **{
                key: value
                for key, value in template.items()
                if key not in {"client", "clientVersion", "containers", "labels", "revision"}
            },
            "labels": {
                key: value
                for key, value in template.get("labels", {}).items()
                if key != RELEASE_SHA_LABEL
            },
            "containers": {
                name: {
                    key: value
                    for key, value in container.items()
                    if key != "image" or name == "cloud-sql"
                }
                for name, container in containers.items()
            },
        },
        "ingress": service.get("ingress"),
        "invokerIamDisabled": service.get("invokerIamDisabled", False),
        "defaultUriDisabled": service.get("defaultUriDisabled", False),
        "iapEnabled": service.get("iapEnabled", False),
        "scaling": service.get("scaling", {}),
    }


class CloudRun:
    def __init__(self, config: Config):
        self.config = config
        self.token = ""

    def request(self, path: str, stage: str) -> dict:
        return self.admin_request(RUN_API + path, stage)

    def admin_request(self, url: str, stage: str, body: dict | None = None) -> dict:
        if not self.token:
            self.token = (
                command(
                    ["gcloud", "auth", "print-access-token", "--quiet"], 20, "GCP authentication"
                )
                .decode()
                .strip()
            )
            if not self.token or any(char.isspace() for char in self.token):
                raise ReleaseError("invalid GCP access credential")
        return json_request(url, self.token, stage, body)

    def service(self, *, allow_failed: bool = False) -> dict:
        service = self.request(self.config.name, "Cloud Run service read")
        project = rf"(?:{re.escape(self.config.project)}|[0-9]+)"
        name = rf"projects/{project}/locations/{self.config.region}/services/{self.config.service}"
        allowed = {SUCCEEDED, FAILED} if allow_failed else {SUCCEEDED}
        if (
            not re.fullmatch(name, service.get("name", ""))
            or not service.get("uid")
            or not service.get("etag")
            or service.get("reconciling")
            or service.get("terminalCondition", {}).get("state") not in allowed
        ):
            raise ReleaseError("expected an existing, reconciled Cloud Run service")
        return service

    def revision(self, name: str) -> dict:
        config = self.config
        revision = self.request(
            f"{config.name}/revisions/{name}", "serving Cloud Run revision read"
        )
        if config.revision(revision["name"]) != name:
            raise ReleaseError("unexpected serving Cloud Run revision")
        return revision

    def stage(self, tag: str) -> None:
        config = self.config
        backend_flags = []
        collector_flags = []
        template = self.service(allow_failed=True)["template"]
        backend = next(c for c in template["containers"] if c["name"] == "backend")
        collector = next(
            (c for c in template["containers"] if c["name"] == "trace-collector"), None
        )
        if collector and not config.collector_image:
            dependencies = [d for d in backend.get("dependsOn", []) if d != "trace-collector"]
            backend_flags = [
                "--remove-env-vars=O11Y_SELF_TRACE_ENDPOINT",
                "--depends-on=" + ",".join(dependencies),
            ]
            collector_flags = []
        if config.collector_image:
            dependencies = sorted(set(backend.get("dependsOn", [])) | {"trace-collector"})
            backend_flags = [
                "--update-env-vars=O11Y_SELF_TRACE_ENDPOINT=http://127.0.0.1:4318/v1/traces",
                "--depends-on=" + ",".join(dependencies),
            ]
            collector_flags = [
                "--container=trace-collector",
                f"--image={config.collector_image}",
                f"--args={COLLECTOR_ARGS[0]}",
                "--cpu=1",
                "--memory=256Mi",
                "--startup-probe=httpGet.path=/,httpGet.port=13133,failureThreshold=30,periodSeconds=2,timeoutSeconds=1",
                f"--update-secrets={COLLECTOR_KEY_MOUNT}/collector.pem={config.collector_key}",
            ]
        # The configuration mount of a release before it shipped with the release.
        legacy_config_volumes = [
            mount["name"]
            for mount in (collector or {}).get("volumeMounts", [])
            if mount["mountPath"] == LEGACY_COLLECTOR_CONFIG_MOUNT
        ]
        if config.collector_image and legacy_config_volumes:
            collector_flags.append(f"--remove-volume-mount={LEGACY_COLLECTOR_CONFIG_MOUNT}")
        with tempfile.NamedTemporaryFile("w", suffix=".yaml") as collector_env:
            # gcloud splits `--update-env-vars` on commas, which the YAML contains.
            json.dump({COLLECTOR_CONFIG_ENV: config.collector_config}, collector_env)
            collector_env.flush()
            if config.collector_image:
                collector_flags.append(f"--env-vars-file={collector_env.name}")
            command(
                [
                    "gcloud",
                    "run",
                    "deploy",
                    config.service,
                    f"--project={config.project}",
                    f"--region={config.region}",
                    "--quiet",
                    "--no-traffic",
                    f"--tag={tag}",
                    f"--revision-suffix={tag}",
                    f"--update-labels={RELEASE_SHA_LABEL}={config.sha}",
                    *(["--no-cpu-throttling"] if config.collector_image else []),
                    *(
                        [
                            "--remove-containers=trace-collector",
                            "--remove-volume="
                            + ",".join(m["name"] for m in collector["volumeMounts"]),
                        ]
                        if collector and not config.collector_image
                        else []
                    ),
                    *(
                        ["--remove-volume=" + ",".join(legacy_config_volumes)]
                        if config.collector_image and legacy_config_volumes
                        else []
                    ),
                    "--container=backend",
                    f"--image={config.backend_image}",
                    *backend_flags,
                    "--container=web",
                    f"--image={config.web_image}",
                    "--port=8080",
                    *collector_flags,
                ],
                360,
                "no-traffic deployment",
            )

    def set_traffic(self, snapshot: dict, traffic: tuple[Route, ...]) -> dict:
        # The v1 update keeps the existing template and uses resourceVersion for concurrency.
        config = self.config
        url = (
            f"https://{config.region}-run.googleapis.com/apis/serving.knative.dev/v1/"
            f"namespaces/{config.project}/services/{config.service}"
        )
        current = self.admin_request(url, "Cloud Run traffic state read")
        metadata = current["metadata"]
        if (
            metadata.get("uid") != snapshot["uid"]
            or int(metadata["generation"]) != int(snapshot["generation"])
            or not metadata.get("resourceVersion")
        ):
            raise ReleaseError("service changed before the Cloud Run traffic update")
        current.pop("status", None)
        current["spec"]["traffic"] = [route.wire() for route in traffic]
        updated = self.admin_request(url, "conditional Cloud Run traffic update", current)
        generation = int(updated["metadata"]["generation"])

        deadline = time.monotonic() + 60
        while time.monotonic() < deadline:
            observed = self.request(config.name, "Cloud Run traffic reconciliation")
            observed_generation = int(observed["generation"])
            if observed["uid"] != snapshot["uid"] or observed_generation > generation:
                raise ReleaseError("service changed during Cloud Run traffic reconciliation")
            if observed_generation == generation and not observed.get("reconciling"):
                if not observed.get("etag") or (
                    observed.get("terminalCondition", {}).get("state") != SUCCEEDED
                ):
                    raise ReleaseError("Cloud Run traffic reconciliation failed")
                return observed
            time.sleep(1)
        raise ReleaseError("Cloud Run traffic reconciliation timed out")


def revision_source(config: Config, name: str, revision: dict) -> str:
    sha = revision.get("labels", {}).get(RELEASE_SHA_LABEL)
    if sha is None:
        # Existing releases recorded the source prefix in the immutable revision name.
        match = re.fullmatch(rf"{re.escape(config.service)}-c-([a-f0-9]{{8}})-[a-f0-9]{{6}}", name)
        if not match:
            raise ReleaseError("serving revision has no release source")
        sha = (
            command(
                ["git", "rev-parse", "--verify", match[1] + "^{commit}"],
                10,
                "resolve legacy serving revision source",
            )
            .decode()
            .strip()
        )
    if not isinstance(sha, str) or not re.fullmatch(r"[a-f0-9]{40}", sha):
        raise ReleaseError("invalid serving revision source")
    return sha


def tracing_matches(config: Config, revision: dict) -> bool:
    template = copy.deepcopy(revision)
    containers = {c["name"]: c for c in template["containers"]}
    try:
        normalize_tracing(config, template, containers, desired=True)
        return True
    except ReleaseError:
        return False


def needs_release(config: Config, previous_sha: str, *, config_changed: bool = False) -> bool:
    if previous_sha == config.sha and not config_changed:
        smoke(config.origin)
        sys.stdout.write("The qualified source is already serving and passed origin smoke.\n")
        return False
    command(
        ["git", "merge-base", "--is-ancestor", previous_sha, config.sha],
        10,
        "forward release ancestry check",
    )
    return True


def revision_backend_image(revision: dict) -> str:
    images = [
        container.get("image")
        for container in revision.get("containers", [])
        if container.get("name") == "backend"
    ]
    return images[0] if len(images) == 1 and isinstance(images[0], str) else ""


def only_web_source_changed(before: str, after: str) -> bool:
    # Report both paths when a file moves across the reuse boundary.
    changed = command(
        ["git", "diff", "--no-renames", "--name-only", "-z", before, after, "--"],
        10,
        "inspect release changes",
    )
    return bool(changed) and all(
        path == b"apps/web/index.html" or path.startswith((b"apps/web/src/", b"apps/web/public/"))
        for path in changed.removesuffix(b"\0").split(b"\0")
    )


def reuse_backend(
    config: Config, serving_sha: str, revision: dict, registry: str, token: str
) -> str:
    if not token or not re.fullmatch(
        re.escape(f"{config.region}-docker.pkg.dev/{config.project}/") + r"[a-z0-9-]+", registry
    ):
        return ""
    try:
        image = revision_backend_image(revision)
        if not re.fullmatch(re.escape(f"{registry}/o11y-backend@sha256:") + r"[a-f0-9]{64}", image):
            return ""
        if not only_web_source_changed(serving_sha, config.sha):
            return ""
        recipe = command(
            ["git", "ls-tree", config.sha, "--", *BACKEND_RECIPE_PATHS],
            10,
            "verify the reviewed backend build recipe",
        )
        if hashlib.sha256(recipe).hexdigest() != REVIEWED_BACKEND_RECIPE:
            return ""

        host = registry.split("/", 1)[0]
        with tempfile.TemporaryDirectory() as docker_config:
            docker = ["docker", "--config", docker_config]
            try:
                command(
                    [*docker, "login", "--username", "oauth2accesstoken", "--password-stdin", host],
                    20,
                    "Artifact Registry login",
                    stdin=(token + "\n").encode(),
                )
                command(
                    [*docker, "pull", "--platform", "linux/amd64", image],
                    120,
                    "pull serving backend",
                )
            finally:
                with suppress(ReleaseError):
                    command([*docker, "logout", host], 10, "Artifact Registry logout")

        (metadata,) = json.loads(
            command(["docker", "image", "inspect", image], 10, "inspect serving backend")
        )
        build_sha = metadata["Config"]["Labels"][IMAGE_REVISION_LABEL]
        if (metadata["Os"], metadata["Architecture"]) != ("linux", "amd64") or not re.fullmatch(
            r"[a-f0-9]{40}", build_sha
        ):
            return ""
        if build_sha != serving_sha:
            command(
                ["git", "merge-base", "--is-ancestor", build_sha, serving_sha],
                10,
                "verify backend build ancestry",
            )
            if not only_web_source_changed(build_sha, config.sha):
                return ""
        return image
    except (ReleaseError, AttributeError, KeyError, OSError, TypeError, ValueError):
        # A reuse miss only changes which backend is used for the required paired smoke.
        return ""


def smoke(origin: str) -> bytes:
    deadline = time.monotonic() + 25
    docs = b""
    for path, marker in (
        ("/api/readiness", b"null"),
        ("/docs", b'<div id="root"></div>'),
        ("/docs/", b'<div id="root"></div>'),
    ):
        while (remaining := deadline - time.monotonic()) > 0:
            budget = min(5, remaining)
            try:
                output = command(
                    [
                        "curl",
                        "-q",
                        "--silent",
                        "--show-error",
                        "--proto",
                        "=https",
                        "--header",
                        "Cache-Control: no-cache",
                        "--max-time",
                        str(budget),
                        "--max-filesize",
                        str(MAX_RESPONSE),
                        "--write-out",
                        "\\n%{http_code}",
                        origin + path,
                    ],
                    budget + 0.2,
                    "HTTPS smoke",
                )
                body, _, code = output.rpartition(b"\n")
                if code == b"200" and (
                    body.strip() == marker if path == "/api/readiness" else marker in body
                ):
                    if path == "/docs":
                        docs = body
                    elif path == "/docs/" and body != docs:
                        raise ReleaseError("documentation routes served different shells")
                    break
            except ReleaseError:
                pass
            time.sleep(min(0.25, max(0, deadline - time.monotonic())))
        else:
            raise ReleaseError(f"HTTPS smoke failed for {path}")
    return docs


def clean_candidate(cloud: CloudRun, candidate: dict, previous: tuple[Route, ...]) -> str:
    try:
        current = cloud.service()
        if current["uid"] == candidate["uid"] and current["etag"] == candidate["etag"]:
            cloud.set_traffic(current, previous)
            return "Removed the zero-traffic candidate tag."
    except ReleaseError:
        return "Could not confirm cleanup of the zero-traffic candidate tag."
    return "Candidate tag cleanup skipped because the service changed."


def release(config: Config, cloud: CloudRun, *, reused_backend_revision: str = "") -> None:
    previous = cloud.service(allow_failed=True)
    previous_routes = routes(config, previous)
    previous_runtime = runtime_config(config, previous)
    previous_revision = serving(previous_routes)
    serving_revision = cloud.revision(previous_revision)
    if not needs_release(
        config,
        revision_source(config, previous_revision, serving_revision),
        config_changed=not tracing_matches(config, serving_revision),
    ):
        return

    clean_routes = (
        recoverable_traffic(config, previous, previous_routes)
        if previous["terminalCondition"]["state"] == FAILED
        else None
    )
    if clean_routes is not None:
        # The prior revision can still be serving while the latest template stays failed.
        # Check the resulting desired traffic before deciding whether staging is safe.
        with suppress(ReleaseError):
            cloud.set_traffic(previous, clean_routes)
        cleaned = cloud.service(allow_failed=True)
        if (
            cleaned["uid"] != previous["uid"]
            or routes(config, cleaned) != clean_routes
            or runtime_config(config, cleaned) != previous_runtime
            or recoverable_traffic(config, cleaned, clean_routes) is not None
        ):
            raise ReleaseError("could not confirm cleanup of the prior failed candidate tag")
        previous = cleaned
        previous_routes = clean_routes

    if reused_backend_revision:
        current = cloud.service(allow_failed=True)
        if (
            current["uid"] != previous["uid"]
            or current["etag"] != previous["etag"]
            or serving(routes(config, current)) != reused_backend_revision
            or revision_backend_image(cloud.revision(reused_backend_revision))
            != config.backend_image
        ):
            raise ReleaseError("serving revision or backend changed after image reuse preflight")

    tag = f"c-{config.sha[:8]}-{secrets.token_hex(3)}"
    cloud.stage(tag)
    candidate = cloud.service()
    candidate_routes = routes(config, candidate)
    tagged = [target for target in candidate["trafficStatuses"] if target.get("tag") == tag]
    if (
        candidate["uid"] != previous["uid"]
        or runtime_config(config, candidate, desired=True) != previous_runtime
        or tuple(route for route in candidate_routes if route.tag != tag) != previous_routes
        or len(tagged) != 1
        or tagged[0].get("percent", 0) != 0
    ):
        raise ReleaseError("staged service or traffic changed unexpectedly")
    revision = config.revision(tagged[0]["revision"])
    if (
        revision != f"{config.service}-{tag}"
        or revision != config.revision(candidate["latestReadyRevision"])
        or revision == serving(previous_routes)
    ):
        raise ReleaseError("tag does not name the newly ready revision")
    images = {
        container["name"]: container["image"]
        for container in candidate["template"]["containers"]
        if container["name"] != "cloud-sql"
    }
    expected_images = {"backend": config.backend_image, "web": config.web_image}
    if config.collector_image:
        expected_images["trace-collector"] = config.collector_image
    if images != expected_images:
        raise ReleaseError("staged revision does not contain the exact image pair")
    tagged_origin = https_origin(tagged[0]["uri"])
    if not tagged_origin.startswith(f"https://{tag}---") or not tagged_origin.endswith(".run.app"):
        raise ReleaseError("unexpected Cloud Run traffic tag URL")
    try:
        if cloud.revision(revision).get("labels", {}).get(RELEASE_SHA_LABEL) != config.sha:
            raise ReleaseError("staged revision does not have the exact release source")
        candidate_docs = smoke(tagged_origin)
    except ReleaseError as error:
        raise ReleaseError(
            f"{error}. {clean_candidate(cloud, candidate, previous_routes)}"
        ) from None

    current = cloud.service()
    if current["uid"] != candidate["uid"] or current["etag"] != candidate["etag"]:
        raise ReleaseError("service changed during candidate smoke")

    promoted_routes = tuple(
        sorted(
            (
                Route(revision, 100),
                *(Route(route.revision, 0, route.tag) for route in previous_routes if route.tag),
            )
        )
    )
    promoted = None
    try:
        observed = cloud.set_traffic(current, promoted_routes)
        if observed["uid"] != previous["uid"] or routes(config, observed) != promoted_routes:
            raise ReleaseError("promotion did not establish the exact candidate traffic")
        promoted = observed
        if smoke(config.origin) != candidate_docs:
            raise ReleaseError("origin served a different documentation shell")
    except ReleaseError as error:
        try:
            current = cloud.service()
        except ReleaseError:
            raise ReleaseError(
                f"{error}. Could not verify Cloud Run traffic before rollback."
            ) from None
        if promoted is None and (current["uid"], current["etag"]) == (
            candidate["uid"],
            candidate["etag"],
        ):
            raise
        # If the promotion response was lost, accept only the generation immediately after staging.
        is_expected_promotion = (
            current["etag"] == promoted["etag"]
            if promoted is not None
            else (
                int(current["generation"]) == int(candidate["generation"]) + 1
                and current["template"] == candidate["template"]
                and runtime_config(config, current) == previous_runtime
            )
        )
        if (
            current["uid"] != candidate["uid"]
            or not is_expected_promotion
            or routes(config, current) != promoted_routes
        ):
            raise ReleaseError(f"{error}. Cloud Run traffic changed before rollback.") from None
        cloud.set_traffic(current, previous_routes)
        restored = cloud.service()
        if restored["uid"] != previous["uid"] or routes(config, restored) != previous_routes:
            raise ReleaseError(f"{error}. Rollback did not restore exact traffic.") from None
        raise ReleaseError(f"{error}. Restored the prior exact revision.") from None
    current = cloud.service()
    if current["uid"] != promoted["uid"] or current["etag"] != promoted["etag"]:
        raise ReleaseError("service changed during origin smoke")
    sys.stdout.write(f"Promoted {revision} after candidate and origin smoke.\n")


def main() -> int:
    try:
        args = sys.argv[1:]
        if args == ["preflight"]:
            config = Config.read(require_images=False)
            cloud = CloudRun(config)
            service = cloud.service(allow_failed=True)
            runtime_config(config, service)
            name = serving(routes(config, service))
            revision = cloud.revision(name)
            sha = revision_source(config, name, revision)
            needed = needs_release(
                config, sha, config_changed=not tracing_matches(config, revision)
            )
            backend = (
                reuse_backend(
                    config,
                    sha,
                    revision,
                    os.environ.get("GCP_ARTIFACT_REGISTRY", ""),
                    os.environ.get("CLOUDSDK_AUTH_ACCESS_TOKEN", ""),
                )
                if needed
                else ""
            )
            with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as output:
                output.write(f"deploy={str(needed).lower()}\n")
                if backend:
                    output.write(f"backend={backend}\nbackend_revision={name}\n")
        elif not args:
            config = Config.read()
            release(
                config,
                CloudRun(config),
                reused_backend_revision=os.environ.get("O11Y_REUSED_BACKEND_REVISION", ""),
            )
        else:
            raise ReleaseError("usage: release.py [preflight]")
        return 0
    except ReleaseError as error:
        sys.stderr.write(f"Release stopped. {error}\n")
    except (KeyError, TypeError, ValueError, AttributeError):
        sys.stderr.write("Release stopped. Missing configuration or invalid service response.\n")
    return 1


if __name__ == "__main__":
    sys.exit(main())
