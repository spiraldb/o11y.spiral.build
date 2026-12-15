import type { Objects } from "@o11y/api";

type Trust = Objects.O11yProducerTrust;

export const GOOGLE_ISSUER = "https://accounts.google.com";
export const GITHUB_ISSUER = "https://token.actions.githubusercontent.com";
const KUBERNETES_SUBJECT = /^system:serviceaccount:([^:]+):([^:]+)$/;
/** Where the generated configurations read a platform token file. */
export const TOKEN_FILE = "/var/run/secrets/spiral/token";
/** GitHub's runner user cannot write under /var/run, so a job keeps its token in the job's temp. */
export const GITHUB_TOKEN_FILE = "spiral-token";

/** Where o11y's setup asks the Collector runs. It only pre-fills the trust Studio shows. */
export type CollectorLocation =
  | { kind: "gcp"; uniqueId: string }
  | { kind: "kubernetes"; issuer: string; namespace: string; serviceAccount: string }
  | { kind: "github"; repository: string; ref: string }
  | { kind: "skip" };

/**
 * The identity setup suggests for the producer Workload, and a short note for the person
 * approving it. Studio's trust form opens on this suggestion; the approver decides.
 */
export function suggestion(location: CollectorLocation): Objects.O11ySinkSetupRequest {
  switch (location.kind) {
    case "gcp": {
      const id = location.uniqueId.trim();
      if (!/^\d+$/.test(id))
        throw new Error("Use the service account's numeric unique ID, not its email.");
      return {
        suggestedTrust: { issuer: GOOGLE_ISSUER, conditions: [{ key: "sub", value: id }] },
        note: `The Collector runs on Google Cloud as service account ${id}.`,
      };
    }
    case "kubernetes": {
      const issuer = httpsUrl(location.issuer, "the cluster's service account issuer");
      const [namespace, account] = [location.namespace.trim(), location.serviceAccount.trim()];
      if (!namespace || !account) throw new Error("Enter the namespace and service account.");
      if (`${namespace}${account}`.includes(":"))
        throw new Error("Namespace and service account names cannot contain a colon.");
      return {
        suggestedTrust: {
          issuer,
          conditions: [{ key: "sub", value: `system:serviceaccount:${namespace}:${account}` }],
        },
        note: `The Collector runs on Kubernetes as ${namespace}/${account}.`,
      };
    }
    case "github": {
      const repository = location.repository.trim();
      if (!/^[^/\s]+\/[^/\s]+$/.test(repository))
        throw new Error("Repository must be OWNER/REPO.");
      const ref = location.ref.trim();
      return {
        suggestedTrust: {
          issuer: GITHUB_ISSUER,
          conditions: [
            { key: "repository", value: repository },
            ...(ref ? [{ key: "ref", value: ref }] : []),
          ],
        },
        note: `The Collector runs in GitHub Actions for ${repository}${ref ? ` on ${ref}` : ""}.`,
      };
    }
    case "skip":
      return {};
  }
}

function httpsUrl(value: string, name: string): string {
  try {
    const url = new URL(value.trim());
    if (url.protocol === "https:" && !url.username && !url.password && !url.search && !url.hash)
      return url.href.replace(/\/$/, "");
  } catch {
    // Reported below.
  }
  throw new Error(`Enter ${name} as an HTTPS URL.`);
}

/** The platform an applied trust policy names, read from the policy rather than setup's question. */
export type TrustedPlatform =
  | { kind: "gcp" }
  | { kind: "kubernetes"; namespace: string; serviceAccount: string }
  | { kind: "github" }
  | { kind: "custom" };

export function trustedPlatform(trust: Trust): TrustedPlatform {
  if (trust.issuer === GOOGLE_ISSUER) return { kind: "gcp" };
  if (trust.issuer === GITHUB_ISSUER) return { kind: "github" };
  const subject = trust.conditions.find((condition) => condition.key === "sub")?.value;
  const match = subject?.match(KUBERNETES_SUBJECT);
  if (match) return { kind: "kubernetes", namespace: match[1]!, serviceAccount: match[2]! };
  return { kind: "custom" };
}

/** The audience the platform token must carry: the policy's, or else Spiral's issuer. */
export function tokenAudience(trust: Trust, authUrl: string): string {
  return trust.audience || authUrl;
}

/** The hosted collector URL that exchanges a platform token for this Workload. */
export function sinkEndpoint(collectorUrl: string, projectId: string, workloadId: string) {
  return `${collectorUrl}/projects/${encodeURIComponent(projectId)}/workloads/${encodeURIComponent(workloadId)}`;
}

export type CollectorSetup = {
  platform: TrustedPlatform;
  /** The stock contrib Collector configuration. */
  config: string;
  /** What runs beside the Collector to supply its token, if anything. */
  companion?: { title: string; text: string };
};

/**
 * A stock OpenTelemetry Collector Contrib configuration that attaches the platform token the
 * applied trust policy admits. The hosted collector exchanges it for the Workload; no key or
 * secret is involved.
 */
export function collectorSetup({
  trust,
  workloadId,
  projectId,
  collectorUrl,
  authUrl,
}: {
  trust: Trust;
  workloadId: string;
  projectId: string;
  collectorUrl: string;
  authUrl: string;
}): CollectorSetup {
  const platform = trustedPlatform(trust);
  const audience = tokenAudience(trust, authUrl);
  const endpoint = sinkEndpoint(collectorUrl, projectId, workloadId);
  const [extension, settings] =
    platform.kind === "gcp"
      ? [
          "googleclientauth",
          `    token_type: id_token\n    audience: ${JSON.stringify(audience)}`,
        ]
      : [
          "bearertokenauth",
          `    filename: ${platform.kind === "github" ? `\${env:RUNNER_TEMP}/${GITHUB_TOKEN_FILE}` : TOKEN_FILE}`,
        ];
  const config = `extensions:
  ${extension}:
${settings}
receivers:
  otlp:
    protocols:
      grpc:
        endpoint: 127.0.0.1:4317
      http:
        endpoint: 127.0.0.1:4318
exporters:
  otlp_http/o11y:
    endpoint: ${JSON.stringify(endpoint)}
    auth:
      authenticator: ${extension}
service:
  extensions: [${extension}]
  pipelines:
    logs:
      receivers: [otlp]
      exporters: [otlp_http/o11y]
    traces:
      receivers: [otlp]
      exporters: [otlp_http/o11y]
    metrics:
      receivers: [otlp]
      exporters: [otlp_http/o11y]
`;
  return { platform, config, companion: companion(platform, trust, audience) };
}

function companion(
  platform: TrustedPlatform,
  trust: Trust,
  audience: string,
): CollectorSetup["companion"] {
  switch (platform.kind) {
    case "gcp":
      return undefined;
    case "kubernetes":
      return {
        title: "Pod spec",
        text: `# Run the Collector as service account ${platform.serviceAccount} in namespace ${platform.namespace}.
serviceAccountName: ${platform.serviceAccount}
volumes:
  - name: spiral-token
    projected:
      sources:
        - serviceAccountToken:
            path: token
            audience: ${JSON.stringify(audience)}
            expirationSeconds: 3600
# In the Collector container:
volumeMounts:
  - name: spiral-token
    mountPath: /var/run/secrets/spiral
    readOnly: true
`,
      };
    case "github":
      return {
        title: "Workflow step",
        text: `# The job needs \`permissions: id-token: write\`. GitHub's token expires after a few
# minutes: fetch it again before it does in a long job. Run the Collector in the same job.
- name: Fetch the Collector's token
  run: |
    curl -sSf -H "Authorization: bearer $ACTIONS_ID_TOKEN_REQUEST_TOKEN" \\
      "$ACTIONS_ID_TOKEN_REQUEST_URL&audience=${encodeURIComponent(audience)}" \\
      | jq -r .value > "$RUNNER_TEMP/${GITHUB_TOKEN_FILE}"
`,
      };
    case "custom":
      return {
        title: "Token",
        text: `# Write an OpenID Connect token from ${trust.issuer}
# with audience ${audience} and these claims to ${TOKEN_FILE},
# and replace it before it expires:
${trust.conditions.map(({ key, value }) => `#   ${key} = ${value}`).join("\n")}
`,
      };
  }
}

/**
 * What a platform token must carry for Spiral to exchange it, for when no data arrives.
 * Spiral does not yet report why an exchange failed, so this lists every requirement.
 */
export function trustRequirements(trust: Trust, authUrl: string): string[] {
  return [
    `Issuer: ${trust.issuer}`,
    `Audience: ${tokenAudience(trust, authUrl)}`,
    ...trust.conditions.map(({ key, value }) => `Claim ${key}: ${value}`),
  ];
}
