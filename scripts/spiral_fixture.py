# /// script
# requires-python = ">=3.12"
# dependencies = ["opentelemetry-api==1.38.0"]
# ///
"""Opt-in, uniquely owned Spiral Organization fixtures using generated public SDK clients."""

from __future__ import annotations

import argparse
import importlib.util
import json
import re
import sys
import tempfile
import uuid
from pathlib import Path
from types import ModuleType
from urllib.parse import urlsplit

from spiral_source import verify_source

API = "https://api.spiraldb.dev"
AUTH = "https://auth.spiraldb.com"
SCOPES = ["projects:read", "catalog:read", "catalog:write", "tables:read", "tables:write"]
PRIVATE_JWK_FIELDS = {"d", "p", "q", "dp", "dq", "qi", "oth", "k"}


def sdk() -> ModuleType:
    """Load the pinned generated service package without importing the native query engine."""
    source = verify_source()
    directory = source / "lang/python/spiral-sdk/python/spiral/services"
    name = "_o11y_fixture_spiral_services"
    if name in sys.modules:
        return sys.modules[name]
    spec = importlib.util.spec_from_file_location(
        name, directory / "__init__.py", submodule_search_locations=[str(directory)]
    )
    if spec is None or spec.loader is None:
        raise ValueError("generated SDK services unavailable")
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    spec.loader.exec_module(module)
    return module


def wire(module: ModuleType, service: str) -> ModuleType:
    return __import__(f"{module.__name__}.{service}.wire", fromlist=["wire"])


def services(module: ModuleType, auth_file: Path):
    def token() -> str:
        # Never retain a copy on disk, print the token or implement a refresh flow here.
        value = json.loads(auth_file.read_text())["tokens"]["access_token"]
        if not isinstance(value, str) or not value:
            raise ValueError("saved user access token unavailable")
        return value

    return module.Services(API, token)


def user_organization(client, expected: str | None = None) -> str:
    caller = client.authorization.verify_forwarded_credential().caller
    if caller.type != "user":
        raise ValueError("an existing user login is required")
    organization = caller.user.organization_id
    if expected is not None and organization != expected:
        raise ValueError("saved login is not in the explicitly selected Organization")
    return organization


def canonical_origin(origin: str) -> str:
    value = urlsplit(origin)
    if (
        value.scheme != "https"
        or not value.hostname
        or value.username is not None
        or value.password is not None
        or value.path
        or value.query
        or value.fragment
        or origin != f"https://{value.netloc}"
    ):
        raise ValueError("origin must be an HTTPS origin without a path or credentials")
    return origin


def public_jwk(path: Path, *, keyset: bool = False):
    value = json.loads(path.read_text())
    if not isinstance(value, dict) or (keyset and set(value) != {"keys"}):
        raise ValueError("expected only public JWK material")
    keys = value.get("keys") if keyset else [value]
    if not isinstance(keys, list) or not keys:
        raise ValueError("public JWK set is empty")
    for key in keys:
        if not isinstance(key, dict) or PRIVATE_JWK_FIELDS.intersection(key):
            raise ValueError("private or symmetric key material is forbidden")
        if key.get("kty") not in {"RSA", "EC"} or not key.get("kid"):
            raise ValueError("public RSA/EC JWK with kid is required")
    return value


def save(state: Path, manifest: dict) -> None:
    temporary = state / "manifest.tmp"
    temporary.write_text(json.dumps(manifest, indent=2) + "\n")
    temporary.chmod(0o600)
    temporary.replace(state / "manifest.json")


def load(state: Path) -> dict:
    manifest = json.loads((state / "manifest.json").read_text())
    token = manifest.get("run_id", "")
    if (
        manifest.get("version") != 1
        or not re.fullmatch(r"[a-f0-9]{32}", token)
        or manifest.get("name") != f"o11y-fixture-{token}"
        or manifest.get("api_url") != API
        or manifest.get("auth_url") != AUTH
    ):
        raise ValueError("invalid fixture manifest")
    canonical_origin(manifest["origin"])
    return manifest


def doctor(client) -> dict:
    organization = user_organization(client)
    organizations = client.organization.list_organizations(page_size=100)
    current = next((item for item in organizations.items if item.id == organization), None)
    projects = client.projects.list_projects(page_size=1)
    return {
        "organization_id": organization,
        "organization_name": None if current is None else current.name,
        "api_url": API,
        "auth_url": AUTH,
        "verified_user": True,
        "projects_readable": True,
        "more_projects": projects.next_page_token is not None,
        "native_sdk_or_installed_app_qualification": False,
    }


def create(args, client, module: ModuleType) -> Path | None:
    organization = user_organization(client, args.organization_id)
    origin = canonical_origin(args.origin)
    app_keys = public_jwk(args.app_public_jwks, keyset=True)
    producer_key = public_jwk(args.producer_public_jwk)
    if not args.execute:
        print(  # noqa: T201
            json.dumps(
                {
                    "dry_run": True,
                    "organization_id": organization,
                    "new_resources": ["Project", "Application", "installation", "Workload"],
                    "project_grant": "new Project only",
                    "origin": origin,
                }
            )
        )
        return None
    state = Path(tempfile.mkdtemp(prefix="o11y-spiral-fixture-"))
    state.chmod(0o700)
    run_id = uuid.uuid4().hex
    manifest = {
        "version": 1,
        "run_id": run_id,
        "name": f"o11y-fixture-{run_id}",
        "organization_id": organization,
        "api_url": API,
        "auth_url": AUTH,
        "origin": origin,
        "sink_id": str(uuid.uuid4()),
        "resources": {},
    }
    save(state, manifest)
    print(state, flush=True)  # noqa: T201
    project_wire = wire(module, "project")
    apps_wire = wire(module, "apps")
    workloads_wire = wire(module, "workloads")
    project = client.projects.create_project(
        project_wire.ProjectCreateProjectRequest(
            description=manifest["name"], id_prefix="o11y-fixture"
        )
    ).project
    manifest["resources"]["project_id"] = project.id
    save(state, manifest)
    if project.organization_id != organization:
        raise ValueError("created Project Organization mismatch")
    app = client.apps.create_application(
        project.id,
        apps_wire.AppsApplicationConfiguration(
            enabled=True,
            name=manifest["name"],
            scopes=SCOPES,
            audiences=[origin],
            jwks=app_keys,
            redirect_uris=[f"{origin}/oauth/callback"],
            allowed_cors_origins=[origin],
            install_on_sign_in=False,
        ),
    )
    manifest["resources"]["application_id"] = app.id
    save(state, manifest)
    projects = apps_wire.AppsInstallationProjects(all=False, project_ids=[project.id])
    grant = apps_wire.AppsInstallationGrant(projects=projects, scopes=SCOPES)
    installation = client.apps.request_installation(
        apps_wire.AppsInstallationRequest(application_id=app.id, projects=projects, scopes=SCOPES)
    )
    manifest["resources"]["installation_id"] = installation.id
    save(state, manifest)
    installation = client.apps.review_installation(
        installation.id, apps_wire.AppsInstallationReview(approve=True, requested=grant)
    )
    approved = installation.approved
    if (
        installation.status != "active"
        or approved is None
        or approved.projects != grant.projects
        or sorted(approved.scopes) != sorted(grant.scopes)
    ):
        raise ValueError("installation is not active with the exact requested grant")
    workload = client.workloads.create_workload(
        project.id, workloads_wire.WorkloadsCreateWorkloadRequest(name=manifest["name"])
    ).workload
    manifest["resources"]["workload_id"] = workload.id
    save(state, manifest)
    audience_policy = workloads_wire.WorkloadsWorkloadAudiences(
        only=workloads_wire.WorkloadsApplicationAudiences(urls=[origin])
    )
    updated = client.workloads.patch_workload(
        workload.id,
        workloads_wire.WorkloadsPatchWorkloadRequest(
            revision=workload.revision,
            operations=[
                workloads_wire.WorkloadsWorkloadUpdateOperation(
                    set_audiences=workloads_wire.WorkloadsSetAudiences(audiences=audience_policy)
                )
            ],
        ),
    )
    if updated.audiences != audience_policy:
        raise ValueError("Workload audience does not match the fixture origin")
    client.workloads.add_key(
        workload.id, workloads_wire.WorkloadsCreateKeyRequest(jwk=producer_key)
    )
    manifest["provisioned"] = True
    save(state, manifest)
    return state


def owned(client, manifest: dict) -> dict:
    user_organization(client, manifest["organization_id"])
    resources = manifest["resources"]
    if not resources:
        return resources
    project = client.projects.read_project(resources["project_id"])
    if (
        project.organization_id != manifest["organization_id"]
        or project.description != manifest["name"]
    ):
        raise ValueError("refusing Project outside fixture ownership")
    if app_id := resources.get("application_id"):
        app = client.apps.get_application(app_id)
        if (
            app.project_id != project.id
            or app.organization_id != manifest["organization_id"]
            or app.configuration.name != manifest["name"]
        ):
            raise ValueError("refusing Application outside fixture ownership")
    if installation_id := resources.get("installation_id"):
        installation = client.apps.get_installation(installation_id)
        if (
            installation.application_id != resources.get("application_id")
            or installation.organization_id != manifest["organization_id"]
        ):
            raise ValueError("refusing installation outside fixture ownership")
    if workload_id := resources.get("workload_id"):
        workload = client.workloads.read_workload(workload_id)
        if workload.project_id != project.id or workload.name != manifest["name"]:
            raise ValueError("refusing Workload outside fixture ownership")
    return resources


def cleanup(state: Path, client, *, execute: bool) -> None:
    manifest = load(state)
    resources = owned(client, manifest)
    print(json.dumps({"dry_run": not execute, "owned_resources": resources}))  # noqa: T201
    if not execute:
        return
    for key, remove in [
        ("workload_id", client.workloads.deactivate_workload),
        ("installation_id", client.apps.uninstall),
        ("application_id", client.apps.delete_application),
        ("project_id", client.projects.delete_project),
    ]:
        if identity := resources.get(key):
            remove(identity)
            del resources[key]
            save(state, manifest)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--auth-file",
        type=Path,
        default=Path.home() / "Library/Application Support/pyspiral/auth.json",
    )
    sub = parser.add_subparsers(dest="action", required=True)
    sub.add_parser("doctor")
    provision = sub.add_parser("create")
    provision.add_argument("--organization-id", required=True)
    provision.add_argument("--origin", required=True)
    provision.add_argument("--app-public-jwks", required=True, type=Path)
    provision.add_argument("--producer-public-jwk", required=True, type=Path)
    provision.add_argument("--execute", action="store_true")
    for action in ["status", "cleanup"]:
        command = sub.add_parser(action)
        command.add_argument("state", type=Path)
        if action == "cleanup":
            command.add_argument("--execute", action="store_true")
    args = parser.parse_args()
    try:
        module = sdk()
        client = services(module, args.auth_file)
        if args.action == "doctor":
            print(json.dumps(doctor(client), indent=2))  # noqa: T201
        elif args.action == "create":
            create(args, client, module)
        elif args.action == "status":
            print(json.dumps(owned(client, load(args.state)), indent=2))  # noqa: T201
        else:
            cleanup(args.state, client, execute=args.execute)
    except Exception as error:
        # Typed SDK errors can retain credential-adjacent response bodies; never print them.
        print(  # noqa: T201
            json.dumps(
                {
                    "failed": True,
                    "error_type": type(error).__name__,
                    "http_status": getattr(error, "status", None),
                    "guidance": (
                        "Inspect credentials/permissions and the printed run directory; "
                        "no automatic login or create retry."
                    ),
                }
            ),
            file=sys.stderr,
        )
        raise SystemExit(1) from None


if __name__ == "__main__":
    main()
