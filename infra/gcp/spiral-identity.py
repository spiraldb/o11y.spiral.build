"""Creates the Spiral side of workload identity for the deployed o11y services. Idempotent.

Reuses or creates the Workload in the owner project, adds a trust policy for the GCP service
account's Google ID tokens, and grants the Workload `editor` on the target project. Prints
`SPIRAL_WORKLOAD_ID=<id>` for infra/gcp/env.sh.

Environment: O11Y_TARGET_PROJECT (required), GCP_SA_UNIQUE_ID (required: numeric uniqueId of
the o11y-logs service account), O11Y_OWNER_PROJECT (default o11y-630344), O11Y_WORKLOAD_NAME
(default o11y-logs). Credentials come from SPIRAL_TOKEN or a saved `spiral login`.
"""

import logging
import os
import sys

import spiral
from spiral.services.authorization.raw import AuthorizationConflictError
from spiral.services.authorization.wire import (
    AuthorizationGrantRoleRequest,
    AuthorizationPrincipal,
    AuthorizationWorkloadPrincipal,
)
from spiral.services.workloads.wire import (
    WorkloadsCreatePolicyRequest,
    WorkloadsCreateWorkloadRequest,
    WorkloadsPolicyCondition,
)

GOOGLE_ISSUER = "https://accounts.google.com"
log = logging.getLogger("spiral-identity")


def main() -> None:
    logging.basicConfig(level=logging.INFO, format="%(message)s")
    owner = os.environ.get("O11Y_OWNER_PROJECT", "o11y-630344")
    target = os.environ["O11Y_TARGET_PROJECT"]
    name = os.environ.get("O11Y_WORKLOAD_NAME", "o11y-logs")
    sa_unique_id = os.environ["GCP_SA_UNIQUE_ID"]
    c = spiral.Client()

    existing = [w for w in c.workloads.list_workloads_items(owner) if w.name == name]
    if existing:
        workload = existing[0]
        log.info("reusing workload %s (%s) in %s", name, workload.id, owner)
    else:
        request = WorkloadsCreateWorkloadRequest(name=name)
        workload = c.workloads.create_workload(owner, request).workload
        log.info("created workload %s (%s) in %s", name, workload.id, owner)

    policies = list(c.workloads.list_policies_items(workload.id))
    if any(p.issuer == GOOGLE_ISSUER for p in policies):
        log.info("workload already trusts %s", GOOGLE_ISSUER)
    else:
        condition = WorkloadsPolicyCondition(key="sub", value=sa_unique_id)
        request = WorkloadsCreatePolicyRequest(
            name=f"gcp-{name}", issuer=GOOGLE_ISSUER, conditions=[condition]
        )
        policy = c.workloads.create_policy(workload.id, request).policy
        log.info("created trust policy %s for sub %s", policy.name, sa_unique_id)

    principal = AuthorizationPrincipal(
        workload=AuthorizationWorkloadPrincipal(workload_id=workload.id)
    )
    try:
        request = AuthorizationGrantRoleRequest(role="editor", principal=principal)
        c.authorization.grant_role(target, request)
        log.info("granted editor on %s", target)
    except AuthorizationConflictError as e:
        log.info("editor on %s already granted: %s", target, e)

    sys.stdout.write(f"SPIRAL_WORKLOAD_ID={workload.id}\n")


if __name__ == "__main__":
    main()
