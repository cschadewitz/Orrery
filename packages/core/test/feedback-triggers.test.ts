// Feedback-triggered workflows (#1852, experimental `feedback-triggers`): the records' schemas.
// Every rule a later slice relies on is pinned by one row that breaks exactly that rule.
import { describe, expect, it } from "vitest";
import {
  FEATURES,
  FEEDBACK_LIMIT_DEFAULTS,
  FEEDBACK_REASON_CODES,
  FeedbackBatchSchema,
  FeedbackBindingSchema,
  FeedbackBranchRefSchema,
  FeedbackDispatchIntentSchema,
  FeedbackEffectIntentSchema,
  FeedbackEffectOutcomeSchema,
  FeedbackEventSchema,
  FeedbackLaneSchema,
  FeedbackReasonCodeSchema,
  GitHubNumericIdSchema,
  GitObjectIdSchema,
  featureEnabled,
  type FeedbackBatch,
  type FeedbackBindingInput,
  type FeedbackDispatchIntent,
  type FeedbackEffectIntent,
  type FeedbackEffectOutcome,
  type FeedbackEvent,
  type FeedbackLane,
} from "../src/index.js";
import * as browserSafe from "../src/schemas.js";

const sha = (c: string) => c.repeat(40);
const digest = (c: string) => `sha256:${c.repeat(64)}`;
const at = "2026-12-10T12:00:00Z";
const lane = { workspaceId: "ws_1", repositoryId: 7001, prNumber: 42 };

const event: FeedbackEvent = {
  v: 1,
  eventId: "fev_1",
  source: { provider: "github", bindingId: "fb_1", repositoryId: 7001 },
  subject: { prNumber: 42, prNodeId: "PR_kwDOAbc" },
  kind: "review",
  nativeId: 900001,
  reviewState: "CHANGES_REQUESTED",
  actor: { id: 5001, login: "calciferschadewitz", type: "user" },
  observedAt: at,
  observationSeq: 0,
  headSha: sha("a"),
  contentDigest: digest("b"),
  payloadRef: "feedback/fev_1",
  state: "accepted",
};

const batch: FeedbackBatch = {
  v: 1,
  batchId: digest("c"),
  lane,
  sequence: 1,
  headSha: sha("a"),
  bindingId: "fb_1",
  bindingRevision: 1,
  profileDigest: digest("d"),
  ruleVersion: 1,
  events: [
    { eventId: "fev_1", kind: "review", nativeId: 900001, contentDigest: digest("b") },
    { eventId: "fev_2", kind: "review_comment", nativeId: 900002, contentDigest: digest("e") },
  ],
  sealedAt: at,
};

const idleLane: FeedbackLane = {
  v: 1,
  key: lane,
  generation: 0,
  fence: 0,
  state: "idle",
  lastSequence: 0,
  pending: [],
  rounds: 0,
  quota: { day: "2026-12-10", batches: 0 },
  updatedAt: at,
};

const binding: FeedbackBindingInput = {
  v: 1,
  bindingId: "fb_1",
  revision: 1,
  provider: "github",
  repositoryId: 7001,
  repositoryName: "cschadewitz/orrery",
  workspaceId: "ws_1",
  state: "enabled",
  reviewers: [{ id: 5001, login: "calciferschadewitz" }],
  tokenAccountId: 5002,
  sourceSecret: "github-feedback-read",
  publishSecret: "github-feedback-publish",
  workflowId: "address-feedback",
  agentId: "codex",
  verify: [
    ["pnpm", "run", "lint"],
    ["pnpm", "test"],
  ],
  profileDigest: digest("d"),
  baseline: { maxPrNumber: 41, completedAt: at },
};

const intent: FeedbackDispatchIntent = {
  v: 1,
  batchId: digest("c"),
  lane,
  idempotencyKey: "feedback:cccc",
  principalId: "feedback-trigger:fb_1",
  command: {
    workflowId: "address-feedback",
    expectedWorkflowRevision: "rev_1",
    gitRef: "refs/heads/claude/fix-thing",
    expectedGitRefObject: sha("a"),
    vars: { batchId: digest("c"), repositoryId: 7001, prNumber: 42 },
  },
  createdAt: at,
};

const push: FeedbackEffectIntent = {
  v: 1,
  effectId: "eff_1",
  batchId: digest("c"),
  runId: "run_1",
  lane,
  createdAt: at,
  kind: "push",
  ref: "refs/heads/claude/fix-thing",
  expectedHead: sha("a"),
  candidate: sha("f"),
};

const pushed: FeedbackEffectOutcome = {
  v: 1,
  effectId: "eff_1",
  kind: "push",
  outcome: "success",
  at,
  remoteHead: sha("f"),
};

const refuses = (schema: { safeParse(value: unknown): { success: boolean } }, value: unknown) =>
  expect(schema.safeParse(value).success).toBe(false);

describe("the feedback-triggers flag", () => {
  it("is experimental under #1852: off by default, on only by an owner opt-in, with a warning", () => {
    const flag = FEATURES.find((f) => f.name === "feedback-triggers");
    expect(flag).toMatchObject({ stage: "experimental", issue: 1852 });
    expect(featureEnabled("feedback-triggers", { env: {} })).toBe(false);
    expect(featureEnabled("feedback-triggers", { env: { ORRERY_EXPERIMENTAL: "feedback-triggers" } })).toBe(true);
    expect(featureEnabled("feedback-triggers", { env: {}, optIns: { "feedback-triggers": true } })).toBe(true);
    // The incubating switch no longer reaches it, `all` included.
    expect(featureEnabled("feedback-triggers", { env: { ORRERY_INCUBATING: "feedback-triggers,all" } })).toBe(false);
    // What the owner accepts: unattended runs, pushes to their branches, and no certified guard.
    const warning = flag?.warning ?? "";
    expect(warning).toMatch(/^Feedback triggers are experimental\./);
    expect(warning).toMatch(/with nobody watching/);
    expect(warning).toMatch(/push the result to that pull request's own branch/);
    expect(warning).toMatch(/never merges and never forces a push/);
    expect(warning).toMatch(/run code the agent just edited/);
    expect(warning).toMatch(/not certified guards/);
  });

  it("keeps the schemas on the node-free subpath", () => {
    expect(browserSafe.FeedbackEventSchema).toBe(FeedbackEventSchema);
  });
});

describe("provider identity", () => {
  it("accepts only exact numeric ids and full lowercase object ids", () => {
    expect(GitHubNumericIdSchema.safeParse(Number.MAX_SAFE_INTEGER).success).toBe(true);
    for (const bad of [0, -1, 1.5, Number.MAX_SAFE_INTEGER + 1, "7001"]) refuses(GitHubNumericIdSchema, bad);
    expect(GitObjectIdSchema.safeParse("b".repeat(64)).success).toBe(true);
    for (const bad of ["abc1234", "A".repeat(40), "a".repeat(41)]) refuses(GitObjectIdSchema, bad);
  });

  it.each([
    "refs/tags/v1",
    "main",
    "refs/heads/",
    "refs/heads/a..b",
    "refs/heads/a b",
    "refs/heads/x.lock",
    "refs/heads/a/.hidden",
    "refs/heads/a@{1}",
    "refs/heads/end.",
    "refs/heads/a:b",
  ])("refuses %s as a branch ref", (ref) => refuses(FeedbackBranchRefSchema, ref));

  it("accepts a nested branch ref", () => {
    expect(FeedbackBranchRefSchema.safeParse("refs/heads/claude/feedback-triggers-s0a").success).toBe(true);
  });
});

describe("reason codes", () => {
  it("are unique kebab-case strings", () => {
    expect(new Set(FEEDBACK_REASON_CODES).size).toBe(FEEDBACK_REASON_CODES.length);
    for (const code of FEEDBACK_REASON_CODES) expect(code).toMatch(/^[a-z]+(?:-[a-z]+)*$/);
    refuses(FeedbackReasonCodeSchema, "something-else");
  });
});

describe("the event envelope", () => {
  it("accepts a review, an inline comment and a tombstone", () => {
    expect(FeedbackEventSchema.parse(event)).toEqual(event);
    const inline = { ...event, kind: "review_comment", reviewState: undefined, reviewId: 900001, nativeId: 900002 };
    expect(FeedbackEventSchema.safeParse(inline).success).toBe(true);
    const gone = { ...event, state: "tombstoned", reason: "review-dismissed", payloadRef: undefined };
    expect(FeedbackEventSchema.safeParse(gone).success).toBe(true);
  });

  it.each([
    ["another version", { v: 2 }],
    ["an unknown field", { body: "please fix" }],
    ["a login instead of an id", { actor: { id: "calciferschadewitz", login: "x", type: "user" } }],
    ["an abbreviated head", { headSha: "abc1234" }],
    ["a bare digest", { contentDigest: "b".repeat(64) }],
    ["a review without its state", { reviewState: undefined }],
    ["an inline comment's review on a review", { reviewId: 1 }],
    ["an accepted event without its payload", { payloadRef: undefined }],
    ["an accepted event with a reason", { reason: "baseline" }],
    ["a suppressed event without a reason", { state: "suppressed" }],
    ["an unknown provider", { source: { provider: "gitlab", bindingId: "fb_1", repositoryId: 7001 } }],
    ["a timestamp without a zone", { observedAt: "2026-12-10T12:00:00" }],
  ] satisfies [string, Record<string, unknown>][])("refuses %s", (_, change) =>
    refuses(FeedbackEventSchema, { ...event, ...change }),
  );

  it("refuses an inline comment that names no review", () => {
    refuses(FeedbackEventSchema, { ...event, kind: "review_comment", reviewState: undefined });
  });
});

describe("a sealed batch", () => {
  it("is accepted as sealed", () => {
    expect(FeedbackBatchSchema.parse(batch)).toEqual(batch);
  });

  it.each([
    ["no events", { events: [] }],
    ["one event twice", { events: [batch.events[0], { ...batch.events[0], eventId: "fev_3" }] }],
    ["one observation twice", { events: [batch.events[0], { ...batch.events[1], eventId: "fev_1" }] }],
    ["sequence 0", { sequence: 0 }],
    ["a batch id that is not a digest", { batchId: "batch-1" }],
    ["an extra field", { prompt: "do this" }],
  ] satisfies [string, Record<string, unknown>][])("refuses %s", (_, change) =>
    refuses(FeedbackBatchSchema, { ...batch, ...change }),
  );
});

describe("a lane", () => {
  it("accepts an idle, an accumulating, a running and a held lane", () => {
    expect(FeedbackLaneSchema.safeParse(idleLane).success).toBe(true);
    const accumulating = {
      ...idleLane,
      state: "accumulating",
      pending: ["fev_1"],
      pendingFirstAt: at,
      pendingLastAt: at,
    };
    expect(FeedbackLaneSchema.safeParse(accumulating).success).toBe(true);
    const running = { ...idleLane, state: "running", activeBatchId: digest("c"), lastSequence: 1 };
    expect(FeedbackLaneSchema.safeParse(running).success).toBe(true);
    expect(FeedbackLaneSchema.safeParse({ ...idleLane, state: "held", reason: "round-limit" }).success).toBe(true);
    const uncertain = { ...running, state: "uncertain", reason: "admission-uncertain" };
    expect(FeedbackLaneSchema.safeParse(uncertain).success).toBe(true);
    // Events may arrive while a batch runs, with their times.
    const later = "2026-12-10T12:05:00Z";
    const busy = { ...running, pending: ["fev_9"], pendingFirstAt: at, pendingLastAt: later };
    expect(FeedbackLaneSchema.safeParse(busy).success).toBe(true);
    expect(FeedbackLaneSchema.safeParse({ ...idleLane, quota: { day: "2028-02-29", batches: 0 } }).success).toBe(true);
  });

  it.each([
    ["a running lane without its batch", { state: "running" }],
    ["an idle lane with a batch", { activeBatchId: digest("c") }],
    ["a held lane without a reason", { state: "held" }],
    ["an uncertain lane without a reason", { state: "uncertain", activeBatchId: digest("c") }],
    ["an uncertain lane without its batch", { state: "uncertain", reason: "admission-uncertain" }],
    ["an idle lane with events pending", { pending: ["fev_1"], pendingFirstAt: at, pendingLastAt: at }],
    ["nothing pending with a first time", { pendingFirstAt: at }],
    ["nothing pending with a last time", { pendingLastAt: at }],
    ["pending events with only a first time", { state: "accumulating", pending: ["fev_1"], pendingFirstAt: at }],
    [
      "a last pending time before the first",
      {
        state: "accumulating",
        pending: ["fev_1", "fev_2"],
        pendingFirstAt: at,
        pendingLastAt: "2026-12-10T11:59:59Z",
      },
    ],
    ["a quota day that does not exist", { quota: { day: "2026-99-99", batches: 0 } }],
    ["a quota day past the month's end", { quota: { day: "2026-02-30", batches: 0 } }],
    ["an idle lane with a reason", { reason: "round-limit" }],
    ["an accumulating lane with nothing pending", { state: "accumulating" }],
    ["pending events without their times", { pending: ["fev_1"] }],
    ["one event pending twice", { pending: ["fev_1", "fev_1"], pendingFirstAt: at, pendingLastAt: at }],
    ["a negative generation", { generation: -1 }],
    ["a quota day that is not a date", { quota: { day: "today", batches: 0 } }],
  ] satisfies [string, Record<string, unknown>][])("refuses %s", (_, change) =>
    refuses(FeedbackLaneSchema, { ...idleLane, ...change }),
  );
});

describe("a binding", () => {
  it("fills in the agreed limits and protected branches", () => {
    const parsed = FeedbackBindingSchema.parse(binding);
    expect(parsed.limits).toEqual({ runsPerPr: 1, runsPerRepository: 2, batchesPerPrPerDay: 6, rounds: 3 });
    expect(parsed.limits).toEqual(FEEDBACK_LIMIT_DEFAULTS);
    expect(parsed.protectedBranches).toEqual(["main", "release/*"]);
    expect(parsed.protectedPaths).toEqual([]);
    // Each parse gets its own copy: a caller changing one binding changes no other.
    expect(FeedbackBindingSchema.parse(binding).limits).not.toBe(parsed.limits);
    expect(FeedbackBindingSchema.parse(binding).protectedBranches).not.toBe(parsed.protectedBranches);
  });

  it("keeps a lower limit and a prepare vector", () => {
    const parsed = FeedbackBindingSchema.parse({
      ...binding,
      prepare: ["pnpm", "install", "--frozen-lockfile", "--offline"],
      limits: { runsPerRepository: 1 },
    });
    expect(parsed.limits.runsPerRepository).toBe(1);
    expect(parsed.limits.rounds).toBe(3);
  });

  it("accepts an enrolling binding without a baseline", () => {
    expect(FeedbackBindingSchema.safeParse({ ...binding, state: "enrolling", baseline: undefined }).success).toBe(true);
  });

  it("records a stop during enrollment, before any baseline", () => {
    const enrolling = { ...binding, state: "enrolling", baseline: undefined };
    for (const reason of ["baseline-incomplete", "source-secret-unavailable", "profile-changed"])
      expect(FeedbackBindingSchema.safeParse({ ...enrolling, state: "suspended", reason }).success, reason).toBe(true);
    expect(FeedbackBindingSchema.safeParse({ ...enrolling, state: "disabled" }).success).toBe(true);
  });

  it.each([
    ["more than one run per pull request", { limits: { runsPerPr: 2 } }],
    ["a zero limit", { limits: { rounds: 0 } }],
    ["no reviewers", { reviewers: [] }],
    [
      "a reviewer twice",
      {
        reviewers: [
          { id: 5001, login: "a" },
          { id: 5001, login: "b" },
        ],
      },
    ],
    ["a reviewer by login only", { reviewers: [{ login: "calciferschadewitz" }] }],
    ["an enabled binding without a baseline", { baseline: undefined }],
    ["a suspended binding without a reason", { state: "suspended" }],
    ["an enabled binding with a reason", { reason: "profile-changed" }],
    ["an enrolling binding with a reason", { state: "enrolling", baseline: undefined, reason: "baseline-incomplete" }],
    ["one secret to read and publish", { publishSecret: "github-feedback-read" }],
    ["no verify command", { verify: [] }],
    ["an empty argv", { verify: [[]] }],
    ["an unnamed command", { verify: [["", "test"]] }],
    ["a shell string instead of an argv", { verify: ["pnpm test"] }],
    ["a NUL in an argument", { prepare: ["pnpm", "a\0b"] }],
    ["a repository id as a name", { repositoryId: "cschadewitz/orrery" }],
  ] satisfies [string, Record<string, unknown>][])("refuses %s", (_, change) =>
    refuses(FeedbackBindingSchema, { ...binding, ...change }),
  );
});

describe("a dispatch intent", () => {
  it("is accepted with and without its receipt", () => {
    expect(FeedbackDispatchIntentSchema.safeParse(intent).success).toBe(true);
    const receipt = { operationId: "op_1", admissionId: "adm_1", runId: "run_1" };
    expect(FeedbackDispatchIntentSchema.safeParse({ ...intent, receipt }).success).toBe(true);
  });

  it.each([
    ["text in the launch vars", { vars: { ...intent.command.vars, note: "please fix" } }],
    ["a tag as the ref", { gitRef: "refs/tags/v1" }],
    ["an abbreviated expected object", { expectedGitRefObject: "abc1234" }],
    ["no expected object", { expectedGitRefObject: undefined }],
  ] satisfies [string, Record<string, unknown>][])("refuses %s", (_, change) =>
    refuses(FeedbackDispatchIntentSchema, { ...intent, command: { ...intent.command, ...change } }),
  );

  it.each([
    ["another batch", { batchId: digest("9") }],
    ["another repository", { repositoryId: 7002 }],
    ["another pull request", { prNumber: 43 }],
  ] satisfies [string, Record<string, unknown>][])("refuses launch vars that name %s", (_, change) =>
    refuses(FeedbackDispatchIntentSchema, {
      ...intent,
      command: { ...intent.command, vars: { ...intent.command.vars, ...change } },
    }),
  );
});

describe("effects", () => {
  it("accepts a push and a comment intent", () => {
    expect(FeedbackEffectIntentSchema.safeParse(push).success).toBe(true);
    const { ref: _ref, expectedHead: _head, candidate: _candidate, ...base } = push;
    expect(FeedbackEffectIntentSchema.safeParse({ ...base, kind: "comment", bodyDigest: digest("9") }).success).toBe(
      true,
    );
  });

  it.each([
    ["an unknown kind", { kind: "merge" }],
    ["a push to a tag", { ref: "refs/tags/v1" }],
    ["a push without its lease", { expectedHead: undefined }],
    ["a push with a comment body", { bodyDigest: digest("9") }],
    ["a force flag", { force: true }],
    ["a push that does not move the ref", { candidate: sha("a") }],
  ] satisfies [string, Record<string, unknown>][])("refuses %s", (_, change) =>
    refuses(FeedbackEffectIntentSchema, { ...push, ...change }),
  );

  it("accepts each outcome with what it must record", () => {
    expect(FeedbackEffectOutcomeSchema.safeParse(pushed).success).toBe(true);
    const posted = { v: 1, effectId: "eff_2", kind: "comment", outcome: "success", at, commentId: 77 };
    expect(FeedbackEffectOutcomeSchema.safeParse(posted).success).toBe(true);
    for (const [outcome, reason] of [
      ["failed", "head-moved"],
      ["uncertain", "effect-uncertain"],
      ["held", "protected-path"],
    ])
      expect(FeedbackEffectOutcomeSchema.safeParse({ ...pushed, outcome, reason, remoteHead: undefined }).success).toBe(
        true,
      );
  });

  it.each([
    ["a success with no remote head", { remoteHead: undefined }],
    ["a success with a reason", { reason: "head-moved" }],
    ["an uncertain outcome with no reason", { outcome: "uncertain" }],
    ["an outcome outside the four", { outcome: "succeeded" }],
  ] satisfies [string, Record<string, unknown>][])("refuses %s", (_, change) =>
    refuses(FeedbackEffectOutcomeSchema, { ...pushed, ...change }),
  );

  it("refuses a comment success with no id", () => {
    refuses(FeedbackEffectOutcomeSchema, { v: 1, effectId: "eff_2", kind: "comment", outcome: "success", at });
  });
});
