/**
 * The publication gates (#1852, design 9.3) against real git objects: one passing candidate, then
 * each gate refused on its own with its reason, and a refusal held in the outbox with nothing
 * pushed.
 */
import { execFile } from "node:child_process";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { promisify } from "node:util";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { FeedbackBindingSchema, type FeedbackBinding } from "@orrery/core";
import { EffectOutbox, FeedbackEffectRecordSchema, InMemoryDurableInbox } from "@orrery/store";
import {
  checkFeedbackPublicationGates,
  FEEDBACK_PUBLISHABLE_VERIFY_ASSURANCE,
  FEEDBACK_PROTECTED_PATHS,
  GitPublisher,
  protectedPathMatches,
  type FeedbackGateInput,
  type FeedbackVerifyReceipt,
} from "../src/triggers/publish/index.js";
import type { FeedbackPullRequestFacts } from "../src/triggers/router.js";
import { commitIn, publishFixture, pushIntent, spyGit, type PublishFixture } from "./feedback-git-publisher-fixture.js";

const exec = promisify(execFile);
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

const treeOf = async (commit: string) =>
  (
    await exec("git", ["rev-parse", "--verify", "--quiet", `${commit}^{tree}`], {
      cwd: f.clone,
      env: f.remote.env,
    }).catch(() => ({ stdout: "f".repeat(40) }))
  ).stdout.trim();
/**
 * Passing receipts for the binding's verify vectors, run against `commit`'s tree. Synthetic: they
 * claim the `input-bound` assurance that no producer records yet, to exercise the other gates.
 */
const receipts = async (commit: string) => {
  const tree = await treeOf(commit);
  return binding.verify.map((argv) => ({
    argv,
    tree,
    exitCode: 0,
    assurance: FEEDBACK_PUBLISHABLE_VERIFY_ASSURANCE,
    inputs: `sha256:${"9".repeat(64)}`,
  }));
};

async function input(candidate = f.candidate, patch: Partial<FeedbackGateInput> = {}): Promise<FeedbackGateInput> {
  return {
    intent: pushIntent(f.head, candidate),
    batch: {
      batchId: digest("b"),
      headSha: f.head,
      bindingId: "fb_1",
      bindingRevision: 3,
      profileDigest: digest("d"),
      lane: { workspaceId: "ws", repositoryId: 42, prNumber: 7 },
    },
    binding,
    profileDigest: digest("d"),
    pr,
    // `inputsBound: true` stands for verify inputs that are independently bound. Nothing records
    // that yet (every real receipt is provisional, held below), so these exercise the other gates.
    evidence: {
      verify: await receipts(candidate),
      candidate: { commit: candidate, parent: f.head },
      inputsBound: true,
    },
    secrets: async () => [SECRET, ""],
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
    expect(await gate(await input())).toEqual({ ok: true });
  });

  it("hold unless each approved check has a passing receipt by its exact argv (verify-failed)", async () => {
    const one = await input();
    const [lint, test] = one.evidence.verify as FeedbackVerifyReceipt[];
    const held = async (verify: FeedbackVerifyReceipt[]) =>
      expect(await gate({ ...one, evidence: { ...one.evidence, verify } })).toEqual({
        ok: false,
        reason: "verify-failed",
      });
    // A failed check, a missing one, an extra one, two swapped, and one that ran something else.
    await held([lint!, { ...test!, exitCode: 1 }]);
    await held([lint!]);
    await held([lint!, test!, { ...test!, argv: ["true"] }]);
    await held([test!, lint!]);
    await held([lint!, { ...test!, argv: ["pnpm", "test", "--", "--bail"] }]);
    await held([{ ...lint!, argv: ["true"] }, test!]);
  });

  it("hold receipts whose assurance is missing, unknown or provisional, even when every check passed (verify-failed)", async () => {
    const one = await input();
    const [lint, test] = one.evidence.verify as FeedbackVerifyReceipt[];
    const held = async (verify: FeedbackVerifyReceipt[]) =>
      expect(await gate({ ...one, evidence: { ...one.evidence, verify } })).toEqual({
        ok: false,
        reason: "verify-failed",
      });
    const { assurance: _dropped, ...unmarked } = test!;
    // What the verify step records today: provisional, which never authorizes publication.
    await held([
      { ...lint!, assurance: "provisional" },
      { ...test!, assurance: "provisional" },
    ]);
    await held([lint!, { ...test!, assurance: "provisional" }]);
    await held([lint!, unmarked]);
    await held([lint!, { ...test!, assurance: "Input-Bound" }]);
    await held([lint!, { ...test!, assurance: "" }]);
  });

  it("hold a candidate whose verify inputs are not bound, whatever else would pass (verify-provisional)", async () => {
    const one = await input();
    const provisional = { ...one, evidence: { ...one.evidence, inputsBound: false } };
    expect(await gate(provisional)).toEqual({ ok: false, reason: "verify-provisional" });
    // A failed or unapproved check is still named as such first.
    const [lint, test] = one.evidence.verify as FeedbackVerifyReceipt[];
    expect(
      await gate({ ...provisional, evidence: { ...provisional.evidence, verify: [lint!, { ...test!, exitCode: 1 }] } }),
    ).toEqual({ ok: false, reason: "verify-failed" });
    // Not a truthy stand-in: only `true` passes.
    const loose = { ...one.evidence, inputsBound: "provisional" } as unknown as FeedbackGateInput["evidence"];
    expect(await gate({ ...one, evidence: loose })).toEqual({ ok: false, reason: "verify-provisional" });
  });

  it("hold a candidate whose content is not what was verified (candidate-mismatch)", async () => {
    const one = await input();
    const other = await candidateWith("untested.txt");
    const [lint, test] = one.evidence.verify as FeedbackVerifyReceipt[];
    // The checks ran against another tree than the candidate's: a wrong candidate.
    expect(
      await gate({ ...one, evidence: { ...one.evidence, verify: [lint!, { ...test!, tree: await treeOf(other) }] } }),
    ).toEqual({ ok: false, reason: "candidate-mismatch" });
    expect(
      await gate({
        ...(await input(other)),
        evidence: { ...one.evidence, candidate: { commit: other, parent: f.head } },
      }),
    ).toEqual({ ok: false, reason: "candidate-mismatch" });
  });

  it("hold without a recorded candidate, or for any other commit or head (no-candidate, candidate-mismatch)", async () => {
    const one = await input();
    expect(await gate({ ...one, evidence: { verify: one.evidence.verify, inputsBound: true } })).toEqual({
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
        ...(await input(onSeed)),
        evidence: {
          verify: one.evidence.verify,
          candidate: { commit: onSeed, parent: f.remote.seed },
          inputsBound: true,
        },
      }),
    ).toEqual({ ok: false, reason: "candidate-mismatch" });
    // The record claims the head as parent, but git says otherwise.
    expect(
      await gate({
        ...(await input(onSeed)),
        evidence: { verify: one.evidence.verify, candidate: { commit: onSeed, parent: f.head }, inputsBound: true },
      }),
    ).toEqual({
      ok: false,
      reason: "candidate-mismatch",
    });
    // A commit the source does not hold.
    const missing = "e".repeat(40);
    expect(await gate(await input(missing))).toEqual({ ok: false, reason: "candidate-mismatch" });
  });

  it("hold a push to anything but the pull request's own, unprotected head branch (protected-ref)", async () => {
    const one = await input();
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
      expect(await gate(await input(await candidateWith(file))), file).toEqual({ ok: false, reason: "protected-path" });
    expect(await gate(await input(await candidateWith("link", { link: "/etc/passwd" })))).toEqual({
      ok: false,
      reason: "protected-path",
    });
  });

  it("hold a diff over the file or byte bound (diff-too-large)", async () => {
    const big = await candidateWith("big.txt", { content: "x".repeat(10_000) });
    expect(await gate(await input(big), { maxBytes: 5_000 })).toEqual({ ok: false, reason: "diff-too-large" });
    expect(await gate(await input(big), { maxFiles: 0 })).toEqual({ ok: false, reason: "diff-too-large" });
    expect(await gate(await input(big), { maxBytes: 20_000 })).toEqual({ ok: true });
  });

  it("hold a diff or commit that carries a secret's value (secret-in-diff)", async () => {
    const inFile = await candidateWith("config.ts", { content: `export const token = "${SECRET}";\n` });
    expect(await gate(await input(inFile))).toEqual({ ok: false, reason: "secret-in-diff" });
    const inPath = await candidateWith(`notes/${SECRET}.txt`);
    expect(await gate(await input(inPath))).toEqual({ ok: false, reason: "secret-in-diff" });
    expect(await gate({ ...(await input(inFile)), secrets: async () => [] })).toEqual({ ok: true });
    // The values are read only for this gate; a read that fails holds the push.
    const unreadable = async () => {
      throw new Error("unreadable");
    };
    expect(await gate({ ...(await input()), secrets: unreadable })).toEqual({ ok: false, reason: "secret-in-diff" });
  });

  it("read no secret value for a push an earlier gate holds (#2152)", async () => {
    let reads = 0;
    const counted = async () => {
      reads++;
      return [SECRET];
    };
    const one = await input();
    expect(await gate({ ...one, secrets: counted, evidence: { ...one.evidence, inputsBound: false } })).toEqual({
      ok: false,
      reason: "verify-provisional",
    });
    const touched = await input(await candidateWith(".github/workflows/x.yml"));
    expect(await gate({ ...touched, secrets: counted })).toEqual({ ok: false, reason: "protected-path" });
    expect(reads).toBe(0);
    expect(await gate({ ...one, secrets: counted })).toEqual({ ok: true });
    expect(reads).toBe(1);
  });

  it("hold when the binding or the pull request is no longer what the batch was made for", async () => {
    const one = await input();
    const expectHeld = async (patch: Partial<FeedbackGateInput>, reason: string) =>
      expect(await gate({ ...one, ...patch })).toEqual({ ok: false, reason });
    await expectHeld({ binding: { ...binding, state: "disabled" } }, "binding-not-current");
    await expectHeld({ binding: { ...binding, state: "suspended", reason: "profile-changed" } }, "binding-not-current");
    await expectHeld({ profileDigest: digest("e") }, "binding-not-current");
    await expectHeld({ binding: { ...binding, profileDigest: digest("e") } }, "binding-not-current");
    await expectHeld({ binding: { ...binding, bindingId: "fb_2" } }, "binding-not-current");
    // A binding changed since the batch was sealed (another revision), even with the same digest.
    await expectHeld({ binding: { ...binding, revision: 4 } }, "binding-not-current");
    await expectHeld({ pr: { ...pr, prNumber: 8 } }, "binding-not-current");
    await expectHeld({ pr: { ...pr, state: "closed" } }, "pr-not-open");
    await expectHeld({ pr: { ...pr, draft: true } }, "pr-draft");
    await expectHeld({ pr: { ...pr, headRepositoryId: 99 } }, "pr-fork");
  });

  it("fails closed when git cannot answer whole", async () => {
    const spy = spyGit({ after: (sub) => (sub === "diff-tree" ? 128 : undefined) });
    expect(await checkFeedbackPublicationGates(await input(), { scratchRoot, git: spy.git })).toEqual({
      ok: false,
      reason: "candidate-mismatch",
    });
    const truncating = spyGit();
    const cut = await checkFeedbackPublicationGates(
      await input(await candidateWith("long.txt", { content: "y".repeat(5_000) })),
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
    const result = await gate(await input(await candidateWith(".github/workflows/steal.yml")));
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
