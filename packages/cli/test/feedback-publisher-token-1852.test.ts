/**
 * The publish token `orrery serve` gives git (#1852, experimental flag `feedback-triggers`): the
 * binding's pinned `feedback-publisher` secret, read for its trigger principal through
 * `feedbackSecrets` (grant and catalog checked at the read, the pin compared with the endpoint),
 * and only for exactly the git remote that endpoint serves for the binding's repository. Values
 * are fakes; nothing reads the environment or the network.
 */
import { describe, expect, it, vi } from "vitest";
import { secretHostBinding, secretSourceBinding } from "@orrery/agents";
import { FeedbackBindingSchema, type FeedbackBinding, type HostSpec, type SecretsConfig } from "@orrery/core";
import { feedbackSecrets, type FeedbackSecretGrantEntry, type FeedbackSecrets, type Principal } from "@orrery/daemon";
import { GITHUB_API_URL } from "@orrery/integrations/github";
import { feedbackGitRemote, feedbackPublisherToken } from "../src/feedback-pipeline.js";

const API = GITHUB_API_URL;
const PRINCIPAL = "feedback-trigger.b1";
const REMOTE = "https://github.com/octo/widgets.git";
const local = { id: "local", type: "local" } as HostSpec;

const catalog = (destination = API): SecretsConfig => ({
  "gh-read": { host: "local", provider: "env", name: "GH_READ", destination: API, purpose: "feedback-source" },
  "gh-write": { host: "local", provider: "env", name: "GH_WRITE", destination, purpose: "feedback-publisher" },
});
const entry = (secret: "gh-read" | "gh-write"): FeedbackSecretGrantEntry => ({
  secret,
  provider: "env",
  host: "local",
  binding: secretHostBinding(local),
  purpose: secret === "gh-write" ? "feedback-publisher" : "feedback-source",
  destination: API,
  source: secretSourceBinding({ provider: "env", name: secret === "gh-write" ? "GH_WRITE" : "GH_READ" }),
});
const principal = (grants: FeedbackSecretGrantEntry[]): Principal => ({
  id: PRINCIPAL,
  kind: "credential",
  permissions: new Set(["runs.start"]),
  scope: { workflows: ["address-feedback"], runs: "owned" },
  feedbackSecrets: grants,
});
const binding = (patch: Partial<FeedbackBinding> = {}): FeedbackBinding =>
  FeedbackBindingSchema.parse({
    v: 1,
    bindingId: "fb-0000000000000001",
    revision: 1,
    provider: "github",
    repositoryId: 42,
    repositoryName: "octo/widgets",
    workspaceId: "ws_1",
    state: "enrolling",
    reviewers: [{ id: 7, login: "cal" }],
    tokenAccountId: 6001,
    sourceSecret: "gh-read",
    publishSecret: "gh-write",
    workflowId: "address-feedback",
    agentId: "codex",
    verify: [["pnpm", "test"]],
    profileDigest: `sha256:${"d".repeat(64)}`,
    principal: { id: PRINCIPAL, credentialId: "cred-1" },
    ...patch,
  });

function harness(options: { secrets?: SecretsConfig; grants?: FeedbackSecretGrantEntry[] } = {}) {
  const read = vi.fn(async (id: string) => `value-of-${id}`);
  const service = feedbackSecrets({
    secrets: () => options.secrets ?? catalog(),
    host: (id) => (id === "local" ? local : undefined),
    principals: () => [principal(options.grants ?? [entry("gh-read"), entry("gh-write")])],
    read,
    enabled: () => true,
  });
  return { service, read };
}

describe("the git remote of a provider endpoint", () => {
  it("is GitHub's for api.github.com only, for an owner/name", () => {
    expect(feedbackGitRemote(API, "octo/widgets")).toBe(REMOTE);
    expect(feedbackGitRemote("https://ghe.example/api/v3", "octo/widgets")).toBeUndefined();
    expect(feedbackGitRemote("http://127.0.0.1:9", "octo/widgets")).toBeUndefined();
    for (const name of ["octo", "octo/widgets/x", "octo/wid gets", "octo/w?x", "octo/w#x", "@x/y"])
      expect(feedbackGitRemote(API, name)).toBeUndefined();
  });
});

describe("serve's publish token for git", () => {
  it("is the binding's publish secret, for its principal, pinned to the endpoint, for its own remote", async () => {
    const { service, read } = harness();
    expect(await feedbackPublisherToken(service, API, binding(), REMOTE)).toBe("value-of-gh-write");
    expect(read).toHaveBeenCalledTimes(1);
    expect(read.mock.calls[0]?.[0]).toBe("gh-write");
  });

  it("is none for any other remote, reading nothing", async () => {
    const { service, read } = harness();
    for (const remote of [
      "https://github.com/octo/other.git",
      "https://github.com/octo/widgets",
      "https://evil.test/octo/widgets.git",
      "http://github.com/octo/widgets.git",
      "file:///tmp/widgets.git",
    ])
      expect(await feedbackPublisherToken(service, API, binding(), remote)).toBeUndefined();
    // An endpoint that serves no known git remote, and a binding with no principal.
    expect(await feedbackPublisherToken(service, "https://ghe.example/api/v3", binding(), REMOTE)).toBeUndefined();
    expect(await feedbackPublisherToken(service, API, binding({ principal: undefined }), REMOTE)).toBeUndefined();
    expect(read).not.toHaveBeenCalled();
  });

  it("is none when the grant, the catalog or the value refuses it", async () => {
    // No grant for the publish secret on the principal's credential.
    const ungranted = harness({ grants: [entry("gh-read")] });
    expect(await feedbackPublisherToken(ungranted.service, API, binding(), REMOTE)).toBeUndefined();
    expect(ungranted.read).not.toHaveBeenCalled();
    // Pinned elsewhere: the pin must be the endpoint.
    const elsewhere = harness({ secrets: catalog("https://ghe.example/api/v3") });
    expect(await feedbackPublisherToken(elsewhere.service, API, binding(), REMOTE)).toBeUndefined();
    // Not configured at all.
    const missing = harness({ secrets: { "gh-read": catalog()["gh-read"]! } });
    expect(await feedbackPublisherToken(missing.service, API, binding(), REMOTE)).toBeUndefined();
    // Not readable.
    const unreadable: FeedbackSecrets = feedbackSecrets({
      secrets: () => catalog(),
      host: () => local,
      principals: () => [principal([entry("gh-read"), entry("gh-write")])],
      read: () => Promise.reject(new Error("GH_WRITE is not set")),
      enabled: () => true,
    });
    expect(await feedbackPublisherToken(unreadable, API, binding(), REMOTE)).toBeUndefined();
  });

  it("throws anything but a refusal, by its own error", async () => {
    const broken: FeedbackSecrets = { read: () => Promise.reject(new TypeError("broken")) };
    await expect(feedbackPublisherToken(broken, API, binding(), REMOTE)).rejects.toThrow(TypeError);
  });
});
