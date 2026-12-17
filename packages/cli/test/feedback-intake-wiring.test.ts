/**
 * The daemon's intake wiring (#451; feedback triggers #1852): off without the flag; bindings as
 * sources, enabled and suspended by revision; the token read for the binding's own principal with
 * purpose `feedback-source` and the API URL as destination, and blocked without a principal.
 */
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { silentLogger, FeedbackBindingSchema, type FeedbackBinding, type OrreryConfig } from "@orrery/core";
import { InMemoryFeedbackBindingStore, InMemoryLeaseStore } from "@orrery/store";
import { startFakeGitHub, type FakeGitHub } from "@orrery/testing/fake-github";
import type { FeedbackIntakePoller, IntakeRouteInput, IntakeSource } from "@orrery/integrations/github";
import {
  bindingRouter,
  bindingSources,
  startFeedbackIntake,
  type FeedbackIntakeWiring,
} from "../src/feedback-intake.js";

const SHA = "a".repeat(40);

let gh: FakeGitHub;
let dir: string;
let store: InMemoryFeedbackBindingStore;
let repositoryId: number;
let reviewerId: number;
const pollers: FeedbackIntakePoller[] = [];

const binding = (patch: Partial<FeedbackBinding> = {}): FeedbackBinding =>
  FeedbackBindingSchema.parse({
    v: 1,
    bindingId: "fb-0000000000000001",
    revision: 1,
    provider: "github",
    repositoryId,
    repositoryName: "octo/widgets",
    workspaceId: "ws_1",
    state: "enrolling",
    reviewers: [{ id: reviewerId, login: "cal" }],
    tokenAccountId: 6001,
    sourceSecret: "gh-read",
    publishSecret: "gh-write",
    workflowId: "address-feedback",
    agentId: "codex",
    verify: [["pnpm", "test"]],
    profileDigest: `sha256:${"d".repeat(64)}`,
    ...patch,
  });

beforeEach(async () => {
  gh = await startFakeGitHub();
  const owner = gh.addUser("octo");
  reviewerId = gh.addUser("cal").id;
  repositoryId = gh.addRepository("octo", "widgets").id;
  gh.addToken("t-source", owner.id, { write: false });
  dir = await mkdtemp(join(tmpdir(), "orrery-feedback-intake-"));
  store = new InMemoryFeedbackBindingStore();
});
afterEach(async () => {
  for (const p of pollers.splice(0)) await p.close();
  await gh.close();
  await rm(dir, { recursive: true, force: true });
});

const wiring = (patch: Partial<FeedbackIntakeWiring> = {}): FeedbackIntakeWiring => ({
  configDir: dir,
  storeDir: join(dir, "store"),
  workspaceId: "ws_1",
  config: () => ({}) as OrreryConfig,
  credentials: { currentForPrincipal: () => [] },
  leases: new InMemoryLeaseStore(),
  holder: "daemon-a",
  logger: silentLogger,
  enabled: () => true,
  store,
  baseUrl: gh.url,
  ...patch,
});
const start = (patch: Partial<FeedbackIntakeWiring> = {}) => {
  const poller = startFeedbackIntake(wiring(patch));
  if (poller) pollers.push(poller);
  return poller;
};

describe("startFeedbackIntake", () => {
  it("starts nothing while the flag is off", () => {
    expect(start({ enabled: () => false })).toBeUndefined();
  });

  it("reads the source token for the binding's own principal, then baselines and enables it", async () => {
    gh.openPullRequest(repositoryId, { head: { ref: "feature", sha: SHA } });
    await store.create(binding({ principal: { id: "feedback-trigger.fb1", credentialId: "c1" } }));
    const read = vi.fn(async () => "t-source");
    const poller = start({ secrets: { read } });
    await expect.poll(async () => (await store.get("fb-0000000000000001"))?.state).toBe("enabled");
    expect(read).toHaveBeenCalledWith({
      principalId: "feedback-trigger.fb1",
      secret: "gh-read",
      purpose: "feedback-source",
      destination: gh.url,
    });
    expect(await store.get("fb-0000000000000001")).toMatchObject({ revision: 2, baseline: { maxPrNumber: 1 } });
    expect(poller?.health()).toMatchObject([{ state: "ok" }]);
  });

  it("reads no conversation comments while Orrery's own effects are not routed", async () => {
    const pr = gh.openPullRequest(repositoryId, { head: { ref: "feature", sha: SHA } });
    gh.addIssueComment(repositoryId, pr.number, { userId: reviewerId, body: "a conversation comment" });
    await store.create(binding({ principal: { id: "feedback-trigger.fb1", credentialId: "c1" } }));
    start({ secrets: { read: async () => "t-source" } });
    await expect.poll(async () => (await store.get("fb-0000000000000001"))?.state).toBe("enabled");
    expect(gh.requests.some((r) => r.path.includes("/pulls/"))).toBe(true);
    expect(gh.requests.filter((r) => /\/issues\/\d+\/comments/.test(r.path))).toEqual([]);
  });

  it("blocks a binding without a trigger principal before any request", async () => {
    await store.create(binding());
    const read = vi.fn(async () => "t-source");
    const poller = start({ secrets: { read } });
    await expect.poll(() => poller?.health()[0]?.state).toBe("blocked");
    expect(poller?.health()[0]).toMatchObject({ reason: "source-secret-unavailable" });
    expect(read).not.toHaveBeenCalled();
    expect(gh.requests).toEqual([]);
  });
});

describe("bindingSources", () => {
  it("lists this workspace's bindings, and enables and suspends only at the revision read", async () => {
    await store.create(binding());
    await store.create(binding({ bindingId: "fb-0000000000000002", workspaceId: "ws_2" }));
    const sources = bindingSources(store, "ws_1");
    const [source] = await sources.list();
    expect(source).toEqual({
      bindingId: "fb-0000000000000001",
      revision: 1,
      repositoryId,
      repositoryName: "octo/widgets",
      state: "enrolling",
      reviewerIds: [reviewerId],
    });
    const baseline = {
      v: 1 as const,
      repositoryId,
      bindingId: source!.bindingId,
      maxPrNumber: 4,
      prNumbers: [],
      completedAt: "2026-01-01T00:00:00.000Z",
      adopted: [],
    };
    await sources.enable(source!, baseline);
    expect(await store.get(source!.bindingId)).toMatchObject({
      state: "enabled",
      revision: 2,
      baseline: { maxPrNumber: 4, completedAt: baseline.completedAt },
    });
    await expect(sources.suspend(source!, "repository-mismatch")).rejects.toMatchObject({ code: "REVISION_STALE" });
    await sources.suspend({ ...source!, revision: 2 }, "repository-mismatch");
    expect(await store.get(source!.bindingId)).toMatchObject({ state: "suspended", reason: "repository-mismatch" });
  });
});

describe("bindingRouter", () => {
  const source = (b: FeedbackBinding): IntakeSource => ({
    bindingId: b.bindingId,
    revision: b.revision,
    repositoryId: b.repositoryId,
    repositoryName: b.repositoryName,
    reviewerIds: b.reviewers.map((r) => r.id),
    state: "enabled",
  });
  const input = (patch: { kind?: "review" | "issue_comment"; nativeId?: number; actorId?: number } = {}) =>
    ({
      observation: {
        v: 1,
        eventId: "pending",
        source: { provider: "github", bindingId: "fb-0000000000000001", repositoryId },
        subject: { prNumber: 7, prNodeId: "PR_7" },
        kind: patch.kind ?? "review",
        nativeId: patch.nativeId ?? 900,
        ...((patch.kind ?? "review") === "review" ? { reviewState: "CHANGES_REQUESTED" } : {}),
        actor: { id: patch.actorId ?? reviewerId, login: "cal" },
        observedAt: new Date(0).toISOString(),
        observationSeq: 0,
        headSha: SHA,
      },
      repository: { id: repositoryId, defaultBranch: "main" },
      pr: {
        number: 7,
        nodeId: "PR_7",
        state: "open",
        draft: false,
        base: { repositoryId },
        head: { repositoryId, ref: "feature", sha: SHA },
        labels: [],
      },
      body: "please fix",
    }) as unknown as IntakeRouteInput;

  it("accepts an enrolled reviewer's review on the binding as the store has it now", async () => {
    const b = binding({ state: "enabled", baseline: { maxPrNumber: 0, completedAt: new Date(0).toISOString() } });
    await store.create(b);
    expect(await bindingRouter(store, source(b))(input())).toEqual({ decision: "accept" });
    expect(await bindingRouter(store, source(b))(input({ actorId: reviewerId + 1000 }))).toEqual({
      decision: "drop",
      reason: "actor-not-enrolled",
    });
  });

  it("fails closed when the binding is gone or at another revision than the scan read", async () => {
    const b = binding({ state: "enabled", baseline: { maxPrNumber: 0, completedAt: new Date(0).toISOString() } });
    const route = bindingRouter(store, source(b));
    expect(await route(input())).toEqual({ decision: "suppress", reason: "binding-disabled" });
    await store.create(b);
    const stale = bindingRouter(store, { ...source(b), revision: b.revision + 1 });
    expect(await stale(input())).toEqual({ decision: "suppress", reason: "binding-disabled" });
  });

  it("routes an inline comment on its parent review's state, and refuses one whose review was not read", async () => {
    const b = binding({ state: "enabled", baseline: { maxPrNumber: 0, completedAt: new Date(0).toISOString() } });
    await store.create(b);
    const route = bindingRouter(store, source(b));
    const inline = (parentReviewState?: string) => {
      const base = input() as unknown as { observation: Record<string, unknown> } & Record<string, unknown>;
      const { reviewState: _state, ...observation } = base.observation;
      return {
        ...base,
        observation: { ...observation, kind: "review_comment", nativeId: 950, reviewId: 900 },
        ...(parentReviewState === undefined ? {} : { parentReviewState }),
      } as unknown as IntakeRouteInput;
    };
    expect(await route(inline("CHANGES_REQUESTED"))).toEqual({ decision: "accept" });
    expect(await route(inline("APPROVED"))).toEqual({ decision: "suppress", reason: "review-state-unsupported" });
    expect(await route(inline())).toEqual({ decision: "suppress", reason: "review-state-unsupported" });
  });

  it("suppresses Orrery's own comments when the effect outbox is wired", async () => {
    const b = binding({ state: "enabled", baseline: { maxPrNumber: 0, completedAt: new Date(0).toISOString() } });
    await store.create(b);
    const own = vi.fn(async () => ({ commentIds: new Set([901]) }));
    const route = bindingRouter(store, source(b), own);
    expect(await route(input({ kind: "issue_comment", nativeId: 901 }))).toEqual({
      decision: "suppress",
      reason: "own-effect",
    });
    expect(own).toHaveBeenCalledWith(repositoryId);
  });
});
