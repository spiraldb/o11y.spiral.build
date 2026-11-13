# Owned Spiral service fixtures

`scripts/spiral_fixture.py` uses the pinned public Python SDK's generated service
clients for read-only discovery and opt-in ephemeral provisioning. It loads the
source service package without importing the native query engine. The only Python
runtime dependency is the generated transport's OpenTelemetry API. No HTTP endpoint
JSON client, new identity scheme, browser login or OAuth refresh implementation is
added. The tool reads an existing default saved user access token into memory for
requests; it never copies that credential into a manifest, repository or CI.

Prepare the exact source using `scripts/setup-spiral.py`, then run:

```sh
uv run --script scripts/spiral_fixture.py doctor
```

The default saved-login path is the SDK's macOS
`~/Library/Application Support/pyspiral/auth.json`. Other hosts can pass
`--auth-file /path/to/existing/auth.json` before the action. Expired access tokens
fail with HTTP 401; the tool does not sign in or refresh. Use the ordinary SDK/CLI
login/refresh facility separately. Errors report only type/status, omitting SDK
response bodies and credentials. The configured API/auth origins are explicitly
`https://api.spiraldb.dev` and `https://auth.spiraldb.com`; there are no GCP calls.
The doctor verifies the current User/Organization and reads a bounded Project page.
It does not prove app authority, Table writes or the deployed query runtime.

For a bounded fixture, generate two ephemeral signing keys with standard crypto
tooling in a private directory (0700, private files 0600): one Application key and
one producer Workload key. Keep private keys there. Supply only a public JWK set
with `keys` for the Application and one public JWK for the producer. RSA/EC public
keys need `kid`; private and symmetric JWK fields are rejected before provisioning.
Use a unique HTTPS audience owned by the run, such as a unique `.invalid` origin
for a protocol-only fixture. No telemetry is sent to that origin by this tool.

```sh
uv run --script scripts/spiral_fixture.py create \
  --organization-id ORG_ID --origin https://UNIQUE-FIXTURE.invalid \
  --app-public-jwks /private/run/app-public.jwks.json \
  --producer-public-jwk /private/run/producer-public.jwk.json
# Add --execute to create; the default is a read-only preview.
```

The verified user's Organization must match the explicitly selected Organization;
this tool never switches it. An executed run prints its private state directory
before the first mutation. It creates exactly one uniquely named Project,
Application, installation and Workload. The installation requests and approves only
that new Project, with projects/catalog/Table read/write scopes. It adds the public
producer key and exact application `origin` audience to the new
Workload. It does not add Project roles, change organization
app policy, reuse registrations or overwrite existing grants. Application redirect
and CORS configuration names only the local `127.0.0.1:5183` fixture UI. Use the manifest's sink UUID and
configured exact application-origin audience with the producer's ordinary SDK auth provider.

The 0600 manifest records the run UUID, ownership name, created resource IDs,
Organization, endpoints, origin and generated sink UUID. It stores no keys or bearer
credentials. IDs are recorded after each successful create. A timeout after a POST
can leave an unrecorded result: do not retry creation blindly or expand cleanup by
name searches. Inspect the uniquely named run with its operator; the script does
not claim transactional resource creation.

```sh
uv run --script scripts/spiral_fixture.py status /exact/run/path
uv run --script scripts/spiral_fixture.py cleanup /exact/run/path
uv run --script scripts/spiral_fixture.py cleanup /exact/run/path --execute
```

Cleanup previews by default. Before any mutation it verifies the current
Organization, exact Project description, Application name/parent/Organization,
installation app/Organization binding and Workload name/parent against the private
manifest. Any mismatch or failed read stops cleanup. Executed cleanup deactivates
only the recorded Workload, uninstalls only the recorded installation, deletes
only the recorded Application and finally deletes its own Project. Each completed
step updates the remaining IDs. There is no broad list-and-delete, sweep or Docker
prune. Keep shared fixture resources and keys until all participating tests finish;
then perform cleanup and remove generated private keys separately. The state
directory remains for inspection. Deleted resources may follow platform lifecycle
semantics; the tool does not delete storage objects itself.

On 2026-11-07, the existing saved login initially returned 401. The public Rust
`DeviceAuthBuilder.refresh_tokens(None)` refreshed it noninteractively; the
refreshed User verified in the Spiral Organization. The provisioner successfully
created one bounded unique fixture through deployed Project/Apps/Workload APIs.
Public Rust SDK Application discovery/authentication and a renewable
`Client::builder().trusted_issuer(installation_id, app_source)` then obtained live
active installation metadata using that fixture's ephemeral key. No user credential
was copied. The simplified `SpiralInstallationAdmission` also passed against the
real active installation. The shared storage worker subsequently created one
stable logs Table, appended and published two batches, and independently read it
using this installation.
A diagnostic preflight found a distinct API namespace boundary:
`table:write` against that Table's UUID returned `allowed: false`, while the same
permission against its owning Project ID returned `allowed: true` with the
expected installation caller. The generic Authz API accepts registered resource
IDs; a native Table UUID need not be one. Synchronous intake consequently checks live installation admission,
then relies on the actual installation-authenticated Table write and Catalog
publication for destination authorization before mutation and acknowledgement.
The redundant generic preflight was removed without a Project-ID fallback or
broader grant. Integrated Collector intake qualification remains a separate check.
That installed-service run used SDK source `effb33017ee6039e2b0a69528200df81ec61e19d`.
The current development pin is recorded in [spiral-source.json](../toolchains/spiral-source.json);
advancing it does not extend this earlier service proof.
No GCP deployment or external notification was performed.

Guard tests are local and do not substitute for the installed-service run:

```sh
python3 -m unittest discover -s scripts -p test_spiral_fixture.py
uv tool run ruff@0.17.4 check scripts/spiral_fixture.py scripts/test_spiral_fixture.py
```
