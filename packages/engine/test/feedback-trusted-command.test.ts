// The grant a feedback trigger's prepare and verify steps give their command steps (#449;
// experimental `feedback-triggers`, #1852): one run, one exact argv, and the binding re-read at the
// moment the command would run. Synthetic bindings only.
import { describe, expect, it } from "vitest";
import { FeedbackBindingSchema, type FeedbackBinding } from "@orrery/core";
import { feedbackTrustedCommand, feedbackTrustedCommandProblem } from "../src/triggers/trusted-command.js";

const binding: FeedbackBinding = FeedbackBindingSchema.parse({
  v: 1,
  bindingId: "fb_1",
  revision: 4,
  provider: "github",
  repositoryId: 7001,
  repositoryName: "acme/widgets",
  workspaceId: "ws_1",
  state: "enabled",
  reviewers: [{ id: 5001, login: "reviewer-a" }],
  tokenAccountId: 6001,
  sourceSecret: "gh-read",
  publishSecret: "gh-write",
  workflowId: "address-feedback",
  agentId: "codex",
  prepare: ["pnpm", "install", "--offline"],
  verify: [
    ["pnpm", "test"],
    ["pnpm", "run", "lint"],
  ],
  profileDigest: `sha256:${"d".repeat(64)}`,
  baseline: { maxPrNumber: 40, completedAt: "2026-12-10T12:00:00Z" },
});
const admitted = { bindingId: "fb_1", bindingRevision: 4 };
const problem = (patch: Partial<Parameters<typeof feedbackTrustedCommandProblem>[0]>) =>
  feedbackTrustedCommandProblem({ admitted, binding, role: "verify", argv: ["pnpm", "test"], ...patch });

describe("feedbackTrustedCommandProblem", () => {
  it("allows exactly the binding's own vectors for their role", () => {
    expect(problem({})).toBeUndefined();
    expect(problem({ argv: ["pnpm", "run", "lint"] })).toBeUndefined();
    expect(problem({ role: "prepare", argv: ["pnpm", "install", "--offline"] })).toBeUndefined();
  });

  it("refuses any other argv, a prefix or an extension, and a vector under the other role", () => {
    for (const argv of [["pnpm"], ["pnpm", "test", "--", "-u"], ["pnpm test"], ["sh", "-c", "pnpm test"], []])
      expect(problem({ argv })).toMatch(/no such verify command/);
    expect(problem({ role: "prepare", argv: ["pnpm", "test"] })).toMatch(/no such prepare command/);
    const { prepare: _none, ...noPrepare } = binding;
    expect(problem({ binding: noPrepare, role: "prepare", argv: ["pnpm", "install", "--offline"] })).toMatch(
      /no such prepare/,
    );
  });

  it("refuses once the binding is gone, changed, disabled or suspended", () => {
    expect(problem({ binding: undefined })).toMatch(/gone/);
    expect(problem({ binding: { ...binding, bindingId: "fb_2" } })).toMatch(/gone/);
    expect(problem({ binding: { ...binding, revision: 5 } })).toMatch(/revision 5, not 4/);
    expect(problem({ binding: { ...binding, revision: 5, state: "disabled" } })).toMatch(/revision/);
    expect(problem({ binding: { ...binding, state: "suspended", reason: "profile-changed" } })).toMatch(/suspended/);
  });
});

describe("feedbackTrustedCommand", () => {
  it("names its binding and revision, and re-reads the binding on every confirm", async () => {
    let now: FeedbackBinding | undefined = binding;
    let reads = 0;
    const grant = feedbackTrustedCommand({
      admitted,
      role: "verify",
      argv: ["pnpm", "test"],
      readBinding: async () => (reads++, now),
    });
    expect(grant.source).toBe("feedback-trigger:fb_1@4");
    expect(await grant.confirm()).toBe(true);
    now = { ...binding, revision: 5, state: "disabled" };
    expect(await grant.confirm()).toBe(false);
    now = undefined;
    expect(await grant.confirm()).toBe(false);
    expect(reads).toBe(3);
  });

  it("keeps its own copy of the argv, and throws (which the session takes as a refusal) when the binding cannot be read", async () => {
    const argv = ["pnpm", "test"];
    const grant = feedbackTrustedCommand({ admitted, role: "verify", argv, readBinding: async () => binding });
    argv[1] = "publish";
    expect(await grant.confirm()).toBe(true);
    const unreadable = feedbackTrustedCommand({
      admitted,
      role: "verify",
      argv,
      readBinding: () => Promise.reject(new Error("CONFIG_INVALID")),
    });
    await expect(unreadable.confirm()).rejects.toThrow("CONFIG_INVALID");
  });
});
