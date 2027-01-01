/**
 * A feedback trigger's tokens (#1852): secrets pinned to a destination for `feedback-source` or
 * `feedback-publisher`, read only for a principal whose current credential names exactly that use,
 * and never usable as a judge's key or by an agent. Values are fakes; nothing reads the
 * environment or the network.
 */
import { describe, expect, it, vi } from "vitest";
import { secretHostBinding, secretSourceBinding } from "@orrery/agents";
import { judgeSecretRef, secretJudgeCredentials } from "@orrery/agents/review-judge";
import { sharesPinnedSource, validateSecretReferences, type HostSpec, type SecretsConfig } from "@orrery/core";
import {
  CredentialRecordSchema,
  CredentialStore,
  feedbackEnrollmentToken,
  feedbackSecretGrantEntry,
  feedbackSecrets,
  feedbackSecretToken,
  FeedbackSecretRefused,
  type AuditRecord,
  type FeedbackSecretGrantEntry,
  type FeedbackSecretsOptions,
  type Principal,
} from "@orrery/daemon";

const API = "https://api.github.com";
const PRINCIPAL = "feedback-trigger.b1";
const local = { id: "local", type: "local" } as HostSpec;
const box = { id: "box", type: "ssh", host: "box.invalid", sshArgs: [], sshBinary: "ssh", remoteShell: "sh" } as never;
const hosts: Record<string, HostSpec> = { local, box };
const host = (id: string) => hosts[id];

const catalog = (): SecretsConfig => ({
  "gh-read": { host: "local", provider: "env", name: "GH_READ", destination: API, purpose: "feedback-source" },
  "gh-write": { host: "local", provider: "env", name: "GH_WRITE", destination: API, purpose: "feedback-publisher" },
  "judge-key": { host: "local", provider: "env", name: "JUDGE", destination: "https://judge.invalid/v0" },
  plain: { host: "local", provider: "env", name: "PLAIN" },
});

const entry = (secret: string, overrides: Partial<FeedbackSecretGrantEntry> = {}): FeedbackSecretGrantEntry => ({
  secret,
  provider: "env",
  host: "local",
  binding: secretHostBinding(local),
  purpose: secret === "gh-write" ? "feedback-publisher" : "feedback-source",
  destination: API,
  source: secretSourceBinding({ provider: "env", name: secret === "gh-write" ? "GH_WRITE" : "GH_READ" }),
  ...overrides,
});

const principal = (grants: Partial<Principal> = {}): Principal => ({
  id: PRINCIPAL,
  kind: "credential",
  permissions: new Set(["runs.start", "runs.read", "artifacts.read", "runs.control"]),
  scope: { workflows: ["address-feedback"], runs: "owned" },
  feedbackSecrets: [entry("gh-read"), entry("gh-write")],
  ...grants,
});

function harness(overrides: Partial<FeedbackSecretsOptions> = {}) {
  const audit: AuditRecord[] = [];
  let secrets = catalog();
  let held: Principal[] = [principal()];
  const read = vi.fn(async (id: string) => `value-of-${id}`);
  const service = feedbackSecrets({
    secrets: () => secrets,
    host,
    principals: () => held,
    read,
    audit: { record: (r) => audit.push(r) },
    enabled: () => true,
    ...overrides,
  });
  return {
    service,
    read,
    audit,
    setSecrets: (next: SecretsConfig) => (secrets = next),
    setPrincipals: (next: Principal[]) => (held = next),
    attempt: (req: Partial<Parameters<typeof service.read>[0]> = {}) =>
      service
        .read({ principalId: PRINCIPAL, secret: "gh-read", purpose: "feedback-source", destination: API, ...req })
        .catch((e: unknown) => {
          if (e instanceof FeedbackSecretRefused) return `refused:${e.code}`;
          throw e;
        }),
  };
}

describe("feedback trigger tokens (#1852)", () => {
  it("reads a token for its principal, purpose and pinned destination, and audits ids only", async () => {
    const h = harness();
    expect(await h.attempt()).toBe("value-of-gh-read");
    expect(await h.attempt({ secret: "gh-write", purpose: "feedback-publisher" })).toBe("value-of-gh-write");
    expect(h.audit.map((r) => [r.event, r.outcome, r.target?.secrets, r.target?.purpose])).toEqual([
      ["secret.use", "succeeded", "gh-read", "feedback-source"],
      ["secret.use", "succeeded", "gh-write", "feedback-publisher"],
    ]);
    expect(JSON.stringify(h.audit)).not.toContain("value-of");
  });

  it("refuses while the flag is off, before anything is read", async () => {
    const h = harness({ enabled: () => false });
    expect(await h.attempt()).toBe("refused:disabled");
    expect(h.read).not.toHaveBeenCalled();
  });

  it("refuses another purpose, another destination, a judge's key, an unpinned secret and an unknown one", async () => {
    const h = harness();
    expect(await h.attempt({ purpose: "feedback-publisher" })).toBe("refused:wrong-purpose");
    expect(await h.attempt({ destination: "https://evil.example" })).toBe("refused:wrong-destination");
    expect(await h.attempt({ secret: "judge-key" })).toBe("refused:wrong-purpose");
    expect(await h.attempt({ secret: "plain" })).toBe("refused:not-pinned");
    expect(await h.attempt({ secret: "absent" })).toBe("refused:undefined");
    expect(h.read).not.toHaveBeenCalled();
    expect(h.audit.every((r) => r.outcome === "denied")).toBe(true);
  });

  it("refuses a file source, a remote host and a value read from a source pinned for something else", async () => {
    const h = harness();
    const pin = { destination: API, purpose: "feedback-source" as const };
    h.setSecrets({ "gh-read": { host: "local", provider: "file", path: "/etc/gh", ...pin } });
    expect(await h.attempt()).toBe("refused:file-unsupported");
    h.setSecrets({ "gh-read": { host: "box", provider: "env", name: "GH_READ", ...pin } });
    expect(await h.attempt()).toBe("refused:unsupported-host");
    h.setSecrets({
      "gh-read": { host: "local", provider: "env", name: "GH", ...pin },
      "gh-write": { host: "local", provider: "env", name: "GH", destination: API, purpose: "feedback-publisher" },
    });
    expect(await h.attempt()).toBe("refused:aliased-source");
    expect(h.read).not.toHaveBeenCalled();
  });

  it("needs a current credential of that principal naming exactly this use; '*' and judge grants do not count", async () => {
    const h = harness();
    const attempts: Principal[][] = [
      [],
      [principal({ feedbackSecrets: undefined, secrets: "*" })],
      [principal({ feedbackSecrets: [entry("gh-read", { purpose: "feedback-publisher" })] })],
      [principal({ feedbackSecrets: [entry("gh-read", { destination: "https://ghe.invalid/api/v3" })] })],
      [
        principal({
          feedbackSecrets: [entry("gh-read", { source: secretSourceBinding({ provider: "env", name: "X" }) })],
        }),
      ],
      [principal({ feedbackSecrets: [entry("gh-read", { binding: secretHostBinding(box) })] })],
      [{ ...principal(), id: "someone-else" }],
    ];
    for (const held of attempts) {
      h.setPrincipals(held);
      expect(await h.attempt()).toBe("refused:unauthorized");
    }
    expect(h.read).not.toHaveBeenCalled();
  });

  it("refuses a missing value without naming it", async () => {
    const h = harness({
      read: async () => {
        throw new Error("GH_READ is not set");
      },
    });
    expect(await h.attempt()).toBe("refused:missing");
    expect(JSON.stringify(h.audit)).not.toContain("GH_READ");
  });

  it("refuses when the catalog or the grant changes while the value is read", async () => {
    const h = harness();
    h.read.mockImplementationOnce(async (id) => {
      h.setSecrets({ ...catalog(), "gh-read": { ...catalog()["gh-read"]!, name: "OTHER" } as never });
      return `value-of-${id}`;
    });
    expect(await h.attempt()).toBe("refused:reconfigured");
    h.setSecrets(catalog());
    h.read.mockImplementationOnce(async (id) => {
      h.setPrincipals([]);
      return `value-of-${id}`;
    });
    expect(await h.attempt()).toBe("refused:unauthorized");
    h.setPrincipals([principal()]);
    h.read.mockImplementationOnce(async (id) => {
      h.setSecrets({ ...catalog(), "gh-read": { ...catalog()["gh-read"]!, destination: "https://x.invalid" } });
      return `value-of-${id}`;
    });
    expect(await h.attempt()).toBe("refused:wrong-destination");
  });

  it("decides both checks and the audit on one copy of the request taken on entry", async () => {
    const h = harness();
    const request = {
      principalId: PRINCIPAL,
      secret: "gh-read",
      purpose: "feedback-source" as const,
      destination: API,
    };
    h.read.mockImplementationOnce(async (id) => {
      // The caller's object changes while the value is read: another secret, purpose and place.
      Object.assign(request, {
        secret: "gh-write",
        purpose: "feedback-publisher",
        destination: "https://evil.example",
      });
      return `value-of-${id}`;
    });
    expect(await h.service.read(request)).toBe("value-of-gh-read");
    expect(h.read).toHaveBeenCalledTimes(1);
    expect(h.audit.at(-1)).toMatchObject({
      outcome: "succeeded",
      target: { secrets: "gh-read", purpose: "feedback-source" },
    });

    // A principal swapped mid-read is not the one the second check uses either.
    const swap = { principalId: PRINCIPAL, secret: "gh-read", purpose: "feedback-source" as const, destination: API };
    h.read.mockImplementationOnce(async (id) => {
      swap.principalId = "someone-else";
      h.setPrincipals([principal()]);
      return `value-of-${id}`;
    });
    expect(await h.service.read(swap)).toBe("value-of-gh-read");
    expect(h.audit.at(-1)!.actor).toMatchObject({ principal: PRINCIPAL });
  });

  it("compares destinations as canonical endpoints, never as spellings", async () => {
    const h = harness();
    expect(await h.attempt({ destination: "https://API.github.com/" })).toBe("value-of-gh-read");
    expect(await h.attempt({ destination: "https://api.github.com:443" })).toBe("value-of-gh-read");
    for (const destination of [
      "https://api.github.com/x",
      "https://api.github.com?x=1",
      "https://u:p@api.github.com",
      "http://api.github.com",
      "api.github.com",
      "https://api.github.com.evil.example",
    ])
      expect(await h.attempt({ destination })).toMatch(/^refused:wrong-destination$/);
    // A pin not written canonically is refused at read too (config validation also rejects it).
    h.setSecrets({ ...catalog(), "gh-read": { ...catalog()["gh-read"]!, destination: `${API}/` } });
    expect(await h.attempt()).toBe("refused:wrong-destination");
    expect(h.read).toHaveBeenCalledTimes(2);
  });

  it("reads a token at the hand-off for the transport's endpoint, refusing a URL off it", async () => {
    const h = harness();
    const token = feedbackSecretToken(h.service, {
      principalId: PRINCIPAL,
      secret: "gh-read",
      purpose: "feedback-source",
    });
    const send = (endpoint: string, url: string) =>
      token({ endpoint, url }).catch((e: unknown) => (e instanceof FeedbackSecretRefused ? `refused:${e.code}` : e));
    expect(await send(API, `${API}/repositories/1/pulls?page=2`)).toBe("value-of-gh-read");
    // The transport's endpoint is the destination: another endpoint is refused by the pin.
    expect(await send("https://ghe.example/api/v3", "https://ghe.example/api/v3/user")).toBe(
      "refused:wrong-destination",
    );
    // A URL that is not on the endpoint it names is refused before anything is read.
    const reads = h.read.mock.calls.length;
    for (const url of [
      "https://evil.example/user",
      "https://api.github.com.evil.example/user",
      "https://x:y@api.github.com/user",
      "not a url",
    ])
      expect(await send(API, url)).toBe("refused:wrong-destination");
    expect(h.read.mock.calls.length).toBe(reads);
  });

  it("reads the source token for enrollment on the catalog's checks alone, never the publisher's", async () => {
    let secrets = catalog();
    let flip = false;
    const read = vi.fn(async (id: string) => {
      if (id === "gh-read" && flip)
        secrets = {
          ...catalog(),
          "gh-read": { host: "local", provider: "env", name: "OTHER", destination: API, purpose: "feedback-source" },
        };
      return `value-of-${id}`;
    });
    const token = (secret: string, enabled = true) =>
      feedbackEnrollmentToken({ secrets: () => secrets, host, read, enabled: () => enabled }, secret);
    const send = (secret: string, url = `${API}/user`, endpoint = API, enabled = true) =>
      token(
        secret,
        enabled,
      )({ endpoint, url }).catch((e: unknown) => (e instanceof FeedbackSecretRefused ? `refused:${e.code}` : e));
    expect(await send("gh-read")).toBe("value-of-gh-read");
    expect(await send("gh-read", `${API}/repos/acme/widgets`)).toBe("value-of-gh-read");
    const reads = read.mock.calls.length;
    // Only feedback-source: the publish token, a judge key or a plain secret is never read here.
    expect(await send("gh-write")).toBe("refused:wrong-purpose");
    expect(await send("judge-key")).toBe("refused:wrong-purpose");
    expect(await send("plain")).toBe("refused:not-pinned");
    expect(await send("nope")).toBe("refused:undefined");
    // Only to the pinned endpoint, and only a URL on it.
    expect(await send("gh-read", "https://ghe.example/api/v3/user", "https://ghe.example/api/v3")).toBe(
      "refused:wrong-destination",
    );
    expect(await send("gh-read", "https://evil.example/user")).toBe("refused:wrong-destination");
    expect(await send("gh-read", undefined, undefined, false)).toBe("refused:disabled");
    expect(read.mock.calls.length).toBe(reads);
    // Re-pinned while the value was read: not handed over.
    flip = true;
    expect(await send("gh-read")).toBe("refused:reconfigured");
    // Not set: refused as missing.
    flip = false;
    secrets = catalog();
    read.mockRejectedValueOnce(new Error("unset"));
    expect(await send("gh-read")).toBe("refused:missing");
  });

  it("builds the grant entry enrollment writes, refusing what a read would refuse", () => {
    expect(feedbackSecretGrantEntry(catalog(), host, "gh-read")).toEqual(entry("gh-read"));
    expect(feedbackSecretGrantEntry(catalog(), host, "gh-write")).toEqual(entry("gh-write"));
    expect(() => feedbackSecretGrantEntry(catalog(), host, "judge-key")).toThrow(FeedbackSecretRefused);
    expect(() => feedbackSecretGrantEntry(catalog(), host, "plain")).toThrow(FeedbackSecretRefused);
  });
});

describe("feedback trigger tokens in config and credentials (#1852)", () => {
  it("is a config error to name a purpose without a destination, or to pin one source for two purposes", () => {
    const check = (secrets: SecretsConfig) =>
      validateSecretReferences({ secrets, hosts: [{ id: "local", type: "local" }], agents: [] }).map((i) => i.path);
    expect(check(catalog())).toEqual([]);
    expect(check({ a: { host: "local", provider: "env", name: "A", purpose: "feedback-source" } })).toEqual([
      "secrets.a.purpose",
    ]);
    const twice: SecretsConfig = {
      a: { host: "local", provider: "env", name: "K", destination: API, purpose: "feedback-source" },
      b: { host: "local", provider: "env", name: "K", destination: API, purpose: "feedback-publisher" },
    };
    expect(check(twice)).toEqual(["secrets.a", "secrets.b"]);
    // A feedback pin is written as a canonical endpoint, so it compares by identity.
    for (const destination of [`${API}/`, "https://API.github.com", "https://api.github.com/x/../y", "ftp://x"])
      expect(
        check({ a: { host: "local", provider: "env", name: "A", destination, purpose: "feedback-source" } }),
      ).toEqual(["secrets.a.destination"]);
    expect(
      check({
        a: {
          host: "local",
          provider: "env",
          name: "A",
          destination: "https://ghe.example/api/v3",
          purpose: "feedback-publisher",
        },
      }),
    ).toEqual([]);
    expect(sharesPinnedSource(twice, "a")).toBe(true);
    // A judge key's implicit purpose and an explicit `review-judge` are the same pin.
    expect(
      check({
        a: { host: "local", provider: "env", name: "K", destination: API },
        b: { host: "local", provider: "env", name: "K", destination: API, purpose: "review-judge" },
      }),
    ).toEqual([]);
  });

  it("is never a judge's key", async () => {
    const judge = secretJudgeCredentials({
      secrets: catalog,
      host: { id: "local", spec: local },
      authorize: async () => {},
      authorizedNow: () => true,
      agentId: "a",
      read: async () => "value",
    });
    const signal = new AbortController().signal;
    expect(await judge.describe(judgeSecretRef("gh-read"), signal)).toMatchObject({ available: false });
    await expect(
      judge.withCredential(
        judgeSecretRef("gh-read"),
        { purpose: "review-judge", destination: API, grantRef: "g" },
        signal,
        async () => "sent",
      ),
    ).rejects.toMatchObject({ code: "wrong-purpose" });
  });

  it("stores the grant apart from secrets, keeps it on rotation, and an older reader drops it", async () => {
    const store = new CredentialStore();
    const { credential } = await store.issue({
      principal: PRINCIPAL,
      permissions: ["runs.start", "runs.read", "artifacts.read", "runs.control"],
      scope: { workflows: ["address-feedback"], runs: "owned" },
      feedbackSecrets: [entry("gh-read")],
    });
    expect(credential.secrets).toBeUndefined();
    expect(store.currentForPrincipal(PRINCIPAL)[0]!.feedbackSecrets).toEqual([entry("gh-read")]);
    await store.rotate(credential.id);
    const current = store.currentForPrincipal(PRINCIPAL);
    expect(current).toHaveLength(1);
    expect(current[0]!.feedbackSecrets).toEqual([entry("gh-read")]);
    // A reader from before the field (no `feedbackSecrets` key in its schema) strips it.
    const older = CredentialRecordSchema.omit({ feedbackSecrets: true });
    const record = { ...store.list()[1]!, secretSha256: "0".repeat(64) };
    expect(older.parse(record)).not.toHaveProperty("feedbackSecrets");
  });
});
