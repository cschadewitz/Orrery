// Feedback triggers on the wire (#1852, protocol 2.79): the read views and `triggers.changed`.
import { describe, expect, it } from "vitest";
import {
  NOTIFICATION_METHODS,
  PROTOCOL_VERSION,
  TRIGGERS_CHANGED,
  TriggerSummaryViewSchema,
  TriggerEffectViewSchema,
  TriggersGetParamsSchema,
  TriggersSetEnabledParamsSchema,
  TriggersListParamsSchema,
  TRIGGER_LANES_MAX,
  TRIGGERS_LIST_LIMIT_MAX,
  parseNotification,
  triggerAttention,
} from "../src/index.js";

const summary = {
  bindingId: "fb_1",
  revision: 1,
  provider: "github",
  repositoryId: 7001,
  repositoryName: "acme/widgets",
  state: "enabled",
  workflowId: "address-feedback",
  agentId: "codex",
  reviewers: [{ id: 5001, login: "reviewer-one" }],
  omittedReviewers: 0,
  source: { state: "unknown", dropped: 0, saturatedPrs: 0 },
  events: { baseline: 0, accepted: 0, suppressed: 0, superseded: 0, tombstoned: 0 },
  lanes: { idle: 2, held: 1 },
};

describe("feedback trigger views", () => {
  it("is 2.79", () => {
    expect(PROTOCOL_VERSION.minor).toBeGreaterThanOrEqual(79);
    expect(NOTIFICATION_METHODS).toContain(TRIGGERS_CHANGED);
  });

  it("parses a summary, and refuses a field it does not name (no prose can ride along)", () => {
    expect(TriggerSummaryViewSchema.parse(summary)).toEqual(summary);
    expect(TriggerSummaryViewSchema.safeParse({ ...summary, body: "please rename" }).success).toBe(false);
    expect(TriggerSummaryViewSchema.safeParse({ ...summary, lanes: { stale: 1 } }).success).toBe(false);
  });

  it("takes a reason code it has not heard of: the codes grow", () => {
    expect(TriggerSummaryViewSchema.parse({ ...summary, state: "suspended", reason: "some-later-code" })).toMatchObject(
      {
        reason: "some-later-code",
      },
    );
    expect(
      TriggerEffectViewSchema.parse({
        effectId: "e1",
        kind: "comment",
        runId: "r1",
        createdAt: "2026-12-10T12:00:00Z",
        outcome: { outcome: "uncertain", reason: "effect-uncertain", at: "2026-12-10T12:00:00Z" },
      }).outcome?.outcome,
    ).toBe("uncertain");
  });

  it("raises attention for a suspended binding and for held and uncertain lanes only", () => {
    expect(triggerAttention(TriggerSummaryViewSchema.parse(summary))).toEqual({
      suspended: false,
      held: 1,
      uncertain: 0,
    });
    expect(triggerAttention({ state: "suspended", lanes: { uncertain: 2, running: 1 } })).toEqual({
      suspended: true,
      held: 0,
      uncertain: 2,
    });
  });

  it("names a binding by id, strictly", () => {
    expect(TriggersGetParamsSchema.safeParse({ bindingId: "" }).success).toBe(false);
    expect(TriggersGetParamsSchema.safeParse({ bindingId: "fb_1", extra: 1 }).success).toBe(false);
  });

  it("bounds every page a caller may ask for", () => {
    expect(TriggersListParamsSchema.safeParse({ limit: TRIGGERS_LIST_LIMIT_MAX }).success).toBe(true);
    expect(TriggersListParamsSchema.safeParse({ limit: TRIGGERS_LIST_LIMIT_MAX + 1 }).success).toBe(false);
    expect(TriggersListParamsSchema.safeParse({ cursor: "" }).success).toBe(false);
    expect(TriggersGetParamsSchema.safeParse({ bindingId: "fb_1", laneLimit: TRIGGER_LANES_MAX + 1 }).success).toBe(
      false,
    );
    expect(TriggersGetParamsSchema.safeParse({ bindingId: "fb_1", laneCursor: 0 }).success).toBe(false);
    expect(TriggersGetParamsSchema.safeParse({ bindingId: "fb_1", laneStates: [] }).success).toBe(false);
    expect(TriggersGetParamsSchema.safeParse({ bindingId: "fb_1", laneStates: ["stale"] }).success).toBe(false);
    expect(
      TriggersGetParamsSchema.parse({ bindingId: "fb_1", laneStates: ["held", "uncertain"], laneCursor: 42 }),
    ).toEqual({ bindingId: "fb_1", laneStates: ["held", "uncertain"], laneCursor: 42 });
  });

  it("says what a view leaves out: a summary without its omitted count does not parse", () => {
    const { omittedReviewers: _omitted, ...older } = summary;
    expect(TriggerSummaryViewSchema.safeParse(older).success).toBe(false);
  });
});

describe("triggers.changed", () => {
  it("parses ids-only frames and drops a kind it does not know", () => {
    const params = { subscriptionId: "s1", bindingId: "fb_1", kind: "lane", prNumber: 42, at: "2026-12-10T12:00:00Z" };
    expect(parseNotification({ method: TRIGGERS_CHANGED, params })).toEqual({ method: TRIGGERS_CHANGED, params });
    expect(parseNotification({ method: TRIGGERS_CHANGED, params: { ...params, kind: "other" } })).toBeUndefined();
  });
});

describe("triggers.setEnabled", () => {
  it("cancels only with a pause", () => {
    const at = { bindingId: "fb_1", revision: 3 };
    expect(TriggersSetEnabledParamsSchema.safeParse({ ...at, enabled: false, cancel: true }).success).toBe(true);
    expect(TriggersSetEnabledParamsSchema.safeParse({ ...at, enabled: true, cancel: true }).success).toBe(false);
    expect(TriggersSetEnabledParamsSchema.safeParse({ bindingId: "fb_1" }).success).toBe(false);
    // The revision the caller read is required: a change never applies to a binding it did not see.
    expect(TriggersSetEnabledParamsSchema.safeParse({ bindingId: "fb_1", enabled: false }).success).toBe(false);
    expect(TriggersSetEnabledParamsSchema.safeParse({ ...at, revision: 0, enabled: false }).success).toBe(false);
  });
});
