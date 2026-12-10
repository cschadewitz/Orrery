/**
 * The publication gates (#1852, design 9.3) against real git objects: one passing candidate, then
 * each gate refused on its own with its reason, and a refusal held in the outbox with nothing
 * pushed.
 */
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { FeedbackBindingSchema, type FeedbackBinding } from "@orrery/core";
import { EffectOutbox, FeedbackEffectRecordSchema, InMemoryDurableInbox } from "@orrery/store";
import {
  checkFeedbackPublicationGates,
  FEEDBACK_PROTECTED_PATHS,
  GitPublisher,
  protectedPathMatches,
  type FeedbackGateInput,
} from "../src/triggers/publish/index.js";
import type { FeedbackPullRequestFacts } from "../src/triggers/router.js";
import { commitIn, publishFixture, pushIntent, spyGit, type PublishFixture } from "./feedback-git-publisher-fixture.js";

const digest = (c: string) => `sha256:${c.repeat(64)}`;
const SECRET = "ghp_theDaemonsPublisherSecret42";
let f: PublishFixture;
let scratchRoot: string;

beforeAll(async () => {
  f = await publishFixture();
  scratchRoot = await mkdtemp(join(tmpdir(), "orrery-gates-"));
});
afterAll(async () => {
  await f.remote.close();
  await rm(scratchRoot, { recursive: true, force: true });
});

const binding: FeedbackBinding = FeedbackBindingSchema.parse({
  v: 1,
  bindingId: "fb_1",
  revision: 3,
  provider: "github",
  repositoryId: 42,
  repositoryName: "acme/widgets",
  workspaceId: "ws",
  state: "enabled",
  reviewers: [{ id: 5001, login: "cal" }],
  tokenAccountId: 6001,
  sourceSecret: "gh-read",
  publishSecret: "gh-write",
  workflowId: "address-feedback",
  agentId: "codex",
  verify: [
    ["pnpm", "lint"],
    ["pnpm", "test"],
  ],
  profileDigest: digest("d"),
  protectedPaths: ["docs/secret-plans/**"],
  baseline: { maxPrNumber: 1, completedAt: "2026-12-10T00:00:00Z" },
});
const pr: FeedbackPullRequestFacts = {
  repositoryId: 42,
  prNumber: 7,
  prNodeId: "PR_7",
  state: "open",
  draft: false,
  headRepositoryId: 42,
  headBranch: "feature",
  defaultBranch: "main",
  labelIds: [],
};

function input(candidate = f.candidate, patch: Partial<FeedbackGateInput> = {}): FeedbackGateInput {
  return {
    intent: pushIntent(f.head, candidate),
    batch: {
      batchId: digest("b"),
      headSha: f.head,
      bindingId: "fb_1",
      profileDigest: digest("d"),
      lane: { workspaceId: "ws", repositoryId: 42, prNumber: 7 },
    },
    binding,
    profileDigest: digest("d"),
    pr,
    evidence: { verify: [{ exitCode: 0 }, { exitCode: 0 }], candidate: { commit: candidate, parent: f.head } },
    secrets: [SECRET, ""],
    objectsDir: f.objectsDir,
    ...patch,
  };
}
const gate = (i: FeedbackGateInput, options: { maxFiles?: number; maxBytes?: number } = {}) =>
  checkFeedbackPublicationGates(i, { scratchRoot, ...options });
const candidateWith = (file: string, options?: { content?: string; link?: string }) =>
  commitIn(f.remote, f.clone, f.head, file, options);

describe("publication gates", () => {
  it("pass a tested candidate on the pull request's own branch", async () => {
    expect(await gate(input())).toEqual({ ok: true });
  });

  it("hold when a verify step failed or did not run (verify-failed)", async () => {
    const one = input();
    expect(await gate({ ...one, evidence: { ...one.evidence, verify: [{ exitCode: 0 }, { exitCode: 1 }] } })).toEqual({
      ok: false,
      reason: "verify-failed",
    });
    expect(await gate({ ...one, evidence: { ...one.evidence, verify: [{ exitCode: 0 }] } })).toEqual({
      ok: false,
      reason: "verify-failed",
    });
  });

  it("hold without a recorded candidate, or for any other commit or head (no-candidate, candidate-mismatch)", async () => {
    const one = input();
    expect(await gate({ ...one, evidence: { verify: one.evidence.verify } })).toEqual({
      ok: false,
      reason: "no-candidate",
    });
    const other = await candidateWith("other.txt");
    // The intent names a commit the run did not record.
    expect(await gate({ ...one, intent: pushIntent(f.head, other) })).toEqual({
      ok: false,
      reason: "candidate-mismatch",
    });
    // The run's candidate was made on another parent than the batch's head.
    const onSeed = await commitIn(f.remote, f.clone, f.remote.seed, "seeded.txt");
    expect(
      await gate({
        ...input(onSeed),
        evidence: { verify: one.evidence.verify, candidate: { commit: onSeed, parent: f.remote.seed } },
      }),
    ).toEqual({ ok: false, reason: "candidate-mismatch" });
    // The record claims the head as parent, but git says otherwise.
    expect(
      await gate({
        ...input(onSeed),
        evidence: { verify: one.evidence.verify, candidate: { commit: onSeed, parent: f.head } },
      }),
    ).toEqual({
      ok: false,
      reason: "candidate-mismatch",
    });
    // A commit the source does not hold.
    const missing = "e".repeat(40);
    expect(await gate({ ...input(missing) })).toEqual({ ok: false, reason: "candidate-mismatch" });
  });

  it("hold a push to anything but the pull request's own, unprotected head branch (protected-ref)", async () => {
    const one = input();
    expect(await gate({ ...one, intent: { ...one.intent, ref: "refs/heads/main" } })).toEqual({
      ok: false,
      reason: "protected-ref",
    });
    expect(await gate({ ...one, intent: { ...one.intent, ref: "refs/heads/other" } })).toEqual({
      ok: false,
      reason: "protected-ref",
    });
    const onRelease = {
      ...one,
      intent: { ...one.intent, ref: "refs/heads/release/1.0" },
      pr: { ...pr, headBranch: "release/1.0" },
    };
    expect(await gate(onRelease)).toEqual({ ok: false, reason: "protected-ref" });
  });

  it("hold a diff that touches a protected path, a symbolic link or a submodule (protected-path)", async () => {
    for (const file of [
      ".github/workflows/ci.yml",
      ".GitHub/workflows/x.yml",
      "sub/orrery.config.yaml",
      ".orrery/feedback/out.md",
      "pkg/.gitattributes",
      "docs/secret-plans/a.md",
    ])
      expect(await gate(input(await candidateWith(file))), file).toEqual({ ok: false, reason: "protected-path" });
    expect(await gate(input(await candidateWith("link", { link: "/etc/passwd" })))).toEqual({
      ok: false,
      reason: "protected-path",
    });
  });

  it("hold a diff over the file or byte bound (diff-too-large)", async () => {
    const big = await candidateWith("big.txt", { content: "x".repeat(10_000) });
    expect(await gate(input(big), { maxBytes: 5_000 })).toEqual({ ok: false, reason: "diff-too-large" });
    expect(await gate(input(big), { maxFiles: 0 })).toEqual({ ok: false, reason: "diff-too-large" });
    expect(await gate(input(big), { maxBytes: 20_000 })).toEqual({ ok: true });
  });

  it("hold a diff or commit that carries a secret's value (secret-in-diff)", async () => {
    const inFile = await candidateWith("config.ts", { content: `export const token = "${SECRET}";\n` });
    expect(await gate(input(inFile))).toEqual({ ok: false, reason: "secret-in-diff" });
    const inPath = await candidateWith(`notes/${SECRET}.txt`);
    expect(await gate(input(inPath))).toEqual({ ok: false, reason: "secret-in-diff" });
    expect(await gate({ ...input(inFile), secrets: [] })).toEqual({ ok: true });
  });

  it("hold when the binding or the pull request is no longer what the batch was made for", async () => {
    const one = input();
    const expectHeld = async (patch: Partial<FeedbackGateInput>, reason: string) =>
      expect(await gate({ ...one, ...patch })).toEqual({ ok: false, reason });
    await expectHeld({ binding: { ...binding, state: "disabled" } }, "binding-not-current");
    await expectHeld({ binding: { ...binding, state: "suspended", reason: "profile-changed" } }, "binding-not-current");
    await expectHeld({ profileDigest: digest("e") }, "binding-not-current");
    await expectHeld({ binding: { ...binding, profileDigest: digest("e") } }, "binding-not-current");
    await expectHeld({ binding: { ...binding, bindingId: "fb_2" } }, "binding-not-current");
    await expectHeld({ pr: { ...pr, state: "closed" } }, "pr-not-open");
    await expectHeld({ pr: { ...pr, draft: true } }, "pr-draft");
    await expectHeld({ pr: { ...pr, headRepositoryId: 99 } }, "pr-fork");
  });

  it("fails closed when git cannot answer whole", async () => {
    const spy = spyGit({ after: (sub) => (sub === "diff-tree" ? 128 : undefined) });
    expect(await checkFeedbackPublicationGates(input(), { scratchRoot, git: spy.git })).toEqual({
      ok: false,
      reason: "candidate-mismatch",
    });
    const truncating = spyGit();
    const cut = await checkFeedbackPublicationGates(
      input(await candidateWith("long.txt", { content: "y".repeat(5_000) })),
      {
        scratchRoot,
        git: async (call) => {
          const r = await truncating.git(call);
          return call.args[1] === "blob" ? { ...r, truncated: true } : r;
        },
      },
    );
    expect(cut).toEqual({ ok: false, reason: "secret-in-diff" });
  });

  it("matches protected patterns by segment, case-insensitively", () => {
    expect(FEEDBACK_PROTECTED_PATHS).toContain(".github/**");
    expect(protectedPathMatches(".github", ".github/**")).toBe(true);
    expect(protectedPathMatches("a/b/orrery.config.json", "**/orrery.config.json")).toBe(true);
    expect(protectedPathMatches("orrery.config.json", "**/orrery.config.json")).toBe(true);
    expect(protectedPathMatches("not.github/x", ".github/**")).toBe(false);
    expect(protectedPathMatches("src/a.ts", "src/*.ts")).toBe(true);
    expect(protectedPathMatches("src/a/b.ts", "src/*.ts")).toBe(false);
  });

  it("holds a refused candidate in the outbox, and pushes nothing", async () => {
    const outbox = new EffectOutbox(new InMemoryDurableInbox(FeedbackEffectRecordSchema));
    const spy = spyGit();
    const publisher = new GitPublisher({ outbox, outboxId: "github-42", scratchRoot, git: spy.git });
    const result = await gate(input(await candidateWith(".github/workflows/steal.yml")));
    expect(result.ok).toBe(false);
    const intent = pushIntent(f.head, f.candidate, "push-held");
    if (!result.ok)
      expect(await publisher.hold(intent, result.reason)).toMatchObject({
        state: "held",
        outcome: { reason: "protected-path" },
      });
    expect(spy.calls).toEqual([]);
    expect(await outbox.get("github-42", "push-held")).toMatchObject({ state: "held" });
    // An intent already recorded and unsettled may have been pushed: it is not held blindly.
    await outbox.recordIntent("github-42", pushIntent(f.head, f.candidate, "push-open"));
    await expect(publisher.hold(pushIntent(f.head, f.candidate, "push-open"), "protected-path")).rejects.toMatchObject({
      code: "REVISION_STALE",
    });
  });
});
