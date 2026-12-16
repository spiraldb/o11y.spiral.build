import { describe, expect, it } from "vitest";

import {
  GITHUB_ISSUER,
  GOOGLE_ISSUER,
  TOKEN_FILE,
  collectorSetup,
  privateKeyConfig,
  suggestion,
  trustRequirements,
  trustedPlatform,
} from "./collector-config.ts";

const AUTH = "https://auth.spiraldb.com";
const base = {
  workloadId: "work_collector",
  sink: { projectId: "observability-12", tag: "k3x9" },
  o11yOrigin: "https://o11y.example",
  authUrl: AUTH,
};
const endpoint =
  '"https://o11y.example/projects/observability-12/sinks/k3x9/workloads/work_collector"';
const gke = "https://container.googleapis.com/v1/projects/p/locations/l/clusters/c";

describe("suggestions", () => {
  it("suggest the identity each platform's token carries, with a note", () => {
    expect(suggestion({ kind: "gcp", uniqueId: " 1234 " })).toEqual({
      suggestedTrust: { issuer: GOOGLE_ISSUER, conditions: [{ key: "sub", value: "1234" }] },
      note: "The Collector runs on Google Cloud as service account 1234.",
    });
    expect(
      suggestion({ kind: "kubernetes", issuer: `${gke}/`, namespace: "otel", serviceAccount: "collector" })
        .suggestedTrust,
    ).toEqual({
      issuer: gke,
      conditions: [{ key: "sub", value: "system:serviceaccount:otel:collector" }],
    });
    expect(
      suggestion({ kind: "github", repository: "acme/shop", ref: "" }).suggestedTrust?.conditions,
    ).toEqual([{ key: "repository", value: "acme/shop" }]);
    expect(suggestion({ kind: "skip" })).toEqual({});
  });

  it("refuse what Studio's trust form could not pre-fill", () => {
    expect(() => suggestion({ kind: "gcp", uniqueId: "collector@p.iam.gserviceaccount.com" })).toThrow(
      /numeric unique ID/,
    );
    expect(() =>
      suggestion({ kind: "kubernetes", issuer: "http://cluster", namespace: "a", serviceAccount: "b" }),
    ).toThrow(/HTTPS/);
    expect(() =>
      suggestion({ kind: "kubernetes", issuer: gke, namespace: "a:b", serviceAccount: "c" }),
    ).toThrow(/colon/);
    expect(() => suggestion({ kind: "github", repository: "shop", ref: "" })).toThrow(/OWNER\/REPO/);
  });
});

describe("Collector configuration from the applied trust", () => {
  it("attaches a Google ID token for Spiral's issuer, or the policy's own audience", () => {
    const trust = { issuer: GOOGLE_ISSUER, conditions: [{ key: "sub", value: "1234" }] };
    const setup = collectorSetup({ ...base, trust });
    expect(setup.platform.kind).toBe("gcp");
    expect(setup.config).toContain("googleclientauth:\n    token_type: id_token");
    expect(setup.config).toContain(`audience: "${AUTH}"`);
    expect(setup.config).toContain(`endpoint: ${endpoint}`);
    expect(setup.config).toContain("compression: none");
    expect(setup.config).toContain("authenticator: googleclientauth");
    expect(setup.companion).toBeUndefined();
    const custom = collectorSetup({ ...base, trust: { ...trust, audience: "https://aud.example" } });
    expect(custom.config).toContain('audience: "https://aud.example"');
  });

  it("projects a Kubernetes service account token for the Collector to read", () => {
    const trust = {
      issuer: gke,
      conditions: [{ key: "sub", value: "system:serviceaccount:otel:collector" }],
    };
    const setup = collectorSetup({ ...base, trust });
    expect(setup.platform).toEqual({ kind: "kubernetes", namespace: "otel", serviceAccount: "collector" });
    expect(setup.config).toContain(`bearertokenauth:\n    filename: ${TOKEN_FILE}`);
    expect(setup.config).toContain(`endpoint: ${endpoint}`);
    expect(setup.companion?.text).toContain(`audience: "${AUTH}"`);
    expect(setup.companion?.text).toContain("serviceAccountName: collector");
  });

  it("fetches a GitHub Actions token with the policy's audience into the token file", () => {
    const trust = { issuer: GITHUB_ISSUER, conditions: [{ key: "repository", value: "acme/shop" }] };
    const setup = collectorSetup({ ...base, trust });
    expect(setup.platform.kind).toBe("github");
    expect(setup.config).toContain("filename: ${env:RUNNER_TEMP}/spiral-token");
    expect(setup.companion?.text).toContain(`&audience=${encodeURIComponent(AUTH)}`);
    expect(setup.companion?.text).toContain('> "$RUNNER_TEMP/spiral-token"');
  });

  it("reads the platform from the policy the approver chose, not from setup's question", () => {
    // The approver may replace a suggested Google identity with any other issuer.
    const trust = { issuer: "https://idp.example", conditions: [{ key: "sub", value: "otel" }] };
    expect(trustedPlatform(trust).kind).toBe("custom");
    const setup = collectorSetup({ ...base, trust });
    expect(setup.config).toContain("bearertokenauth");
    expect(setup.companion?.text).toContain("https://idp.example");
    expect(setup.companion?.text).toContain("sub = otel");
    // A Kubernetes subject on a non-Kubernetes-looking issuer is still a service account.
    expect(
      trustedPlatform({
        issuer: "https://oidc.eks.example",
        conditions: [{ key: "sub", value: "system:serviceaccount:ns:sa" }],
      }).kind,
    ).toBe("kubernetes");
  });

  it("lists every requirement a token must meet when nothing arrives", () => {
    expect(
      trustRequirements(
        { issuer: GOOGLE_ISSUER, conditions: [{ key: "sub", value: "1234" }], audience: null },
        AUTH,
      ),
    ).toEqual([`Issuer: ${GOOGLE_ISSUER}`, `Audience: ${AUTH}`, "Claim sub: 1234"]);
  });
});

describe("private key alternative", () => {
  it("exchanges its own assertion at Spiral and sends to the sink's address", () => {
    const config = privateKeyConfig({
      ...base,
      appAudience: "https://api.example/apps/client_ui",
    });
    expect(config).toContain(`token_url: "${AUTH}/oauth/token"`);
    expect(config).toContain('client_id: "work_collector"');
    expect(config).toContain(
      'resource: ["https://api.example", "https://scandal.spiraldb.dev"]',
    );
    expect(config).toContain(
      'endpoint: "https://o11y.example/projects/observability-12/sinks/k3x9"\n',
    );
    expect(config).toContain("authenticator: oauth2client/spiral");
    expect(config).toContain("compression: none");
  });
});
