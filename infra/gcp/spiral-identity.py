"""Creates the Spiral side of installation identity for the deployed o11y services. Idempotent.

Registers the o11y Application in the owner project (or updates it) with a JWT-bearer issuer
that trusts the GCP service account's Google ID tokens, requests an installation of it on the
target projects and approves that request. Prints `O11Y_APP_CLIENT_ID=<client id>` and
`O11Y_INSTALLATION_ID=<inst id>` for infra/gcp/env.sh.

An Organization has one installation per Application; running again with another target
project requests and approves the union of the approved projects and the new ones.

Environment: O11Y_TARGET_PROJECT (required; comma-separated for several projects),
GCP_SA_UNIQUE_ID (required: numeric uniqueId of the o11y-logs service account),
O11Y_OWNER_PROJECT (default o11y-142819), O11Y_APP_NAME (default o11y-logs). Credentials come
from SPIRAL_TOKEN or a saved `spiral login`; approving needs the Organization `owner` role.
"""

import logging
import os
import sys

import spiral
from spiral.services.apps.wire import (
    AppsApplication,
    AppsApplicationConfiguration,
    AppsBackgroundIdentity,
    AppsInstallation,
    AppsInstallationProjects,
    AppsInstallationRequest,
    AppsInstallationReview,
    AppsListApplicationsRequest,
)

GOOGLE_ISSUER = "https://accounts.google.com"
SCOPES = ["projects:read", "catalog:read", "catalog:write", "tables:read", "tables:write"]
# The Apps API requires 1-20 redirect URIs; the services never use this one.
REDIRECT_URIS = ["http://localhost:8080/callback"]
log = logging.getLogger("spiral-identity")


def main() -> None:
    logging.basicConfig(level=logging.INFO, format="%(message)s")
    owner = os.environ.get("O11Y_OWNER_PROJECT", "o11y-142819")
    name = os.environ.get("O11Y_APP_NAME", "o11y-logs")
    targets = [p.strip() for p in os.environ["O11Y_TARGET_PROJECT"].split(",") if p.strip()]
    sa_unique_id = os.environ["GCP_SA_UNIQUE_ID"]
    if not targets:
        raise SystemExit("O11Y_TARGET_PROJECT names no project")
    c = spiral.Client()

    configuration = AppsApplicationConfiguration(
        name=name,
        enabled=True,
        scopes=SCOPES,
        redirect_uris=REDIRECT_URIS,
        jwt_bearer_issuers=[
            AppsBackgroundIdentity(issuer=GOOGLE_ISSUER, claims={"sub": sa_unique_id})
        ],
    )
    application = register_application(c, owner, configuration)
    installation = install(c, application.id, targets)

    sys.stdout.write(f"O11Y_APP_CLIENT_ID={application.id}\n")
    sys.stdout.write(f"O11Y_INSTALLATION_ID={installation.id}\n")


def register_application(
    c: spiral.Client, owner: str, configuration: AppsApplicationConfiguration
) -> AppsApplication:
    """Create the Application, or put the configuration onto the existing one of that name."""
    existing = [
        a
        for a in c.apps.list_applications_items(owner, AppsListApplicationsRequest())
        if a.configuration.name == configuration.name
    ]
    if existing:
        application = c.apps.put_application(existing[0].id, configuration)
        log.info("updated application %s (%s) in %s", configuration.name, application.id, owner)
    else:
        application = c.apps.create_application(owner, configuration)
        log.info("created application %s (%s) in %s", configuration.name, application.id, owner)
    return application


def install(c: spiral.Client, application_id: str, targets: list[str]) -> AppsInstallation:
    """Request and approve an installation covering ``targets`` plus any approved projects."""
    existing = next(
        (
            i
            for i in c.apps.list_installations_items(AppsListApplicationsRequest())
            if i.application_id == application_id
        ),
        None,
    )
    approved = existing.approved if existing is not None else None
    if approved is not None and approved.projects.all:
        projects = AppsInstallationProjects(all=True, project_ids=[])
    else:
        current = approved.projects.project_ids if approved is not None else []
        projects = AppsInstallationProjects(
            all=False, project_ids=sorted(set(current) | set(targets))
        )

    if (
        existing is not None
        and existing.status == "active"
        and approved is not None
        and set(SCOPES) == set(approved.scopes)
        and (projects.all or set(projects.project_ids) <= set(approved.projects.project_ids))
    ):
        log.info("installation %s already covers %s", existing.id, ", ".join(targets))
        return existing

    request = AppsInstallationRequest(
        application_id=application_id, scopes=SCOPES, projects=projects
    )
    requested = c.apps.request_installation(request)
    log.info("requested installation %s (status %s)", requested.id, requested.status)
    review = AppsInstallationReview(approve=True, requested=requested.requested)
    installation = c.apps.review_installation(requested.id, review)
    log.info("reviewed installation %s: status %s", installation.id, installation.status)
    if installation.status != "active":
        raise SystemExit(f"installation {installation.id} is {installation.status}, not active")
    return installation


if __name__ == "__main__":
    main()
