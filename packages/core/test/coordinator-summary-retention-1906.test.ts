// Thread summaries and what a purge may remove (#1906; incubating flag `coordinator`, ADR 0014).
import { describe, expect, it } from "vitest";
import {
  COORDINATOR_SETTLED_ACTION_STATUSES,
  COORDINATOR_UNRECONCILED_ACTION_OUTCOMES,
  CoordinatorEventSchema,
  OrreryError,
  coordinatorPurgeBlocker,
  purgeCoordinatorEvents,
  purgedCoordinatorThread,
  reduceCoordinatorThread,
  type CoordinatorAction,
  type CoordinatorEvent,
  type CoordinatorEventInput,
  type CoordinatorOrigin,
  type CoordinatorThread,
} from "../src/index.js";

const THREAD = "thr_01JF0000000000000000000000";
const casey: CoordinatorOrigin = { kind: "person", principal: "casey" };
const agent: CoordinatorOrigin = { kind: "agent", agentId: "claude", sessionId: "ses_1" };
const daemon: CoordinatorOrigin = { kind: "daemon" };
const DIGEST = `sha256:${"a".repeat(64)}`;

function journal(inputs: readonly CoordinatorEventInput[]): CoordinatorEvent[] {
  return inputs.map((input, i) =>
    CoordinatorEventSchema.parse({
      ...input,
      id: `cev_${i}`,
      seq: i,
      at: new Date(Date.UTC(2026, 11, 10, 0, 0, i)).toISOString(),
    }),
  );
}

const conversation: CoordinatorEventInput[] = [
  { type: "thread.opened", origin: casey, payload: { threadId: THREAD, owner: "casey" } },
  { type: "message.user", origin: casey, payload: { text: "Which workflow ships nightly?" } },
  { type: "turn.started", origin: daemon, payload: { turnId: "turn_1", cause: "message", sessionId: "ses_1" } },
  { type: "message.agent", origin: agent, payload: { turnId: "turn_1", text: "nightly-ship, at 02:00." } },
];
const summarized = (
  throughSeq: number,
  text = "The person asked which workflow ships nightly: nightly-ship.",
): CoordinatorEventInput => ({
  type: "thread.summarized",
  origin: daemon,
  payload: { throughSeq, writtenBy: "model", agentId: "claude", turnId: "turn_1", text },
});
const finished: CoordinatorEventInput = {
  type: "turn.finished",
  origin: daemon,
  payload: { turnId: "turn_1", outcome: "completed" },
};
const closed: CoordinatorEventInput = { type: "thread.closed", origin: casey, payload: {} };

function refusal(inputs: CoordinatorEventInput[]): string {
  try {
    reduceCoordinatorThread(journal(inputs));
  } catch (error) {
    expect(error).toBeInstanceOf(OrreryError);
    return (error as OrreryError).message;
  }
  throw new Error("expected a refusal");
}

describe("thread.summarized", () => {
  it("keeps the latest summary, labelled as the model's, inside the running turn or after it", () => {
    const thread = reduceCoordinatorThread(journal([...conversation, summarized(3), finished])).thread!;
    expect(thread.summary).toEqual({
      seq: 4,
      at: "2026-12-10T00:00:04.000Z",
      throughSeq: 3,
      writtenBy: "model",
      agentId: "claude",
      turnId: "turn_1",
      text: "The person asked which workflow ships nightly: nightly-ship.",
    });
    // The messages it covers stay: a summary replaces nothing.
    expect(thread.messages).toHaveLength(2);
    const later = reduceCoordinatorThread(
      journal([...conversation, summarized(3), finished, summarized(5, "Later.")]),
    ).thread!;
    expect(later.summary).toMatchObject({ seq: 6, throughSeq: 5, text: "Later." });
  });

  it("is written only by the daemon, labelled model-written, covers only earlier events and more than the last", () => {
    expect(refusal([...conversation, { ...summarized(3), origin: agent }])).toMatch(/written by the daemon/);
    expect(refusal([...conversation, { ...summarized(3), origin: casey }])).toMatch(/written by the daemon/);
    expect(refusal([...conversation, summarized(4)])).toMatch(/only events before it/);
    expect(refusal([...conversation, summarized(3), summarized(3)])).toMatch(/more than the last/);
    expect(
      refusal([
        ...conversation,
        { ...summarized(3), payload: { ...summarized(3).payload, turnId: "turn_x" } } as CoordinatorEventInput,
      ]),
    ).toMatch(/no turn turn_x/);
    expect(
      CoordinatorEventSchema.safeParse({
        ...summarized(3),
        payload: { ...summarized(3).payload, writtenBy: "person" },
        id: "cev_9",
        seq: 9,
        at: "2026-12-10T00:00:09.000Z",
      }).success,
    ).toBe(false);
    expect(refusal([...conversation, finished, closed, summarized(5)])).toMatch(/is closed/);
  });

  it("is redacted by a purge, and a purged thread has no summary", () => {
    const events = journal([...conversation, summarized(3), finished, closed]);
    const before = reduceCoordinatorThread(events).thread!;
    const purged = purgeCoordinatorEvents(events, "2027-01-10T00:00:00.000Z")!;
    expect(purged[4]).toMatchObject({ type: "thread.redacted", origin: daemon, payload: { was: "thread.summarized" } });
    expect(JSON.stringify(purged)).not.toContain("nightly");
    const after = reduceCoordinatorThread(purged).thread!;
    expect(after.summary).toBeUndefined();
    expect(after).toEqual(purgedCoordinatorThread(before, "2027-01-10T00:00:00.000Z"));
  });
});

describe("what a purge may remove", () => {
  const base = reduceCoordinatorThread(journal([...conversation, finished, closed])).thread!;
  const withAction = (action: Partial<CoordinatorAction>): CoordinatorThread => ({
    ...base,
    actions: {
      act_1: {
        id: "act_1",
        callId: "call_1",
        tool: "cancel_run",
        effect: "mutate",
        argsDigest: DIGEST,
        expiresAt: "2026-12-11T00:00:00.000Z",
        proposedAt: "2026-12-10T00:00:00.000Z",
        status: "proposed",
        ...action,
      },
    },
  });

  it("settles only on an allowlist: refused, expired, withdrawn, or executed with a known outcome", () => {
    expect([...COORDINATOR_SETTLED_ACTION_STATUSES].sort()).toEqual(["denied", "executed", "expired", "withdrawn"]);
    expect([...COORDINATOR_UNRECONCILED_ACTION_OUTCOMES]).toEqual(["unknown"]);
    expect(coordinatorPurgeBlocker(base)).toBeUndefined();
    for (const status of ["denied", "expired", "withdrawn"] as const)
      expect(coordinatorPurgeBlocker(withAction({ status }))).toBeUndefined();
    for (const outcome of ["ok", "failed"] as const)
      expect(coordinatorPurgeBlocker(withAction({ status: "executed", outcome }))).toBeUndefined();
    // A failed call the daemon refused before dispatch (no effect attempted) is settled.
    expect(
      coordinatorPurgeBlocker(withAction({ status: "executed", outcome: "failed", attempted: false })),
    ).toBeUndefined();
    // An approval that lapsed at its `executeBy` is expired: settled.
    expect(
      coordinatorPurgeBlocker(withAction({ status: "expired", lapsedAt: "2026-12-10T00:05:00.000Z" })),
    ).toBeUndefined();
  });

  it("keeps an action executed with an unknown outcome until it is reconciled (nothing reconciles yet)", () => {
    expect(coordinatorPurgeBlocker(withAction({ status: "executed", outcome: "unknown", receipt: "rcpt_1" }))).toEqual({
      reason: "action-unreconciled",
      actionId: "act_1",
    });
  });

  it("blocks an action still waiting, approved, started without a record, or in a status it does not know", () => {
    for (const status of ["proposed", "approved"] as const)
      expect(coordinatorPurgeBlocker(withAction({ status }))).toEqual({
        reason: "action-unsettled",
        actionId: "act_1",
      });
    // A call the action gate started (`action.started`) with no `action.executed` yet blocks.
    expect(
      coordinatorPurgeBlocker(
        withAction({ status: "approved", startedAt: "2026-12-10T00:01:00.000Z", idempotencyKey: "idem_1" }),
      ),
    ).toEqual({ reason: "action-unsettled", actionId: "act_1" });
    // A status it does not know is not on the list, so it blocks until added on purpose.
    expect(coordinatorPurgeBlocker(withAction({ status: "started" as never }))).toEqual({
      reason: "action-unsettled",
      actionId: "act_1",
    });
    // Executed with no outcome recorded is not settled.
    expect(coordinatorPurgeBlocker(withAction({ status: "executed" }))).toEqual({
      reason: "action-unsettled",
      actionId: "act_1",
    });
    expect(coordinatorPurgeBlocker({ ...base, status: "open" })).toEqual({ reason: "open" });
    expect(coordinatorPurgeBlocker({ ...base, runningTurn: "turn_1" })).toEqual({ reason: "turn-running" });
  });

  it("purges a closed thread whose actions settled, and refuses one holding an unreconciled unknown outcome", () => {
    const at = (s: number) => new Date(Date.UTC(2026, 11, 10, 0, 0, s)).toISOString();
    const events = journal([
      ...conversation,
      {
        type: "tool.called",
        origin: agent,
        payload: { turnId: "turn_1", callId: "c1", tool: "cancel_run", argsDigest: DIGEST, refs: [] },
      },
      {
        type: "action.proposed",
        origin: daemon,
        payload: {
          actionId: "a1",
          callId: "c1",
          tool: "cancel_run",
          effect: "mutate",
          argsDigest: DIGEST,
          expiresAt: "2026-12-11T00:00:00.000Z",
        },
      },
      {
        type: "tool.called",
        origin: agent,
        payload: { turnId: "turn_1", callId: "c2", tool: "cancel_run", argsDigest: DIGEST, refs: [] },
      },
      {
        type: "action.proposed",
        origin: daemon,
        payload: {
          actionId: "a2",
          callId: "c2",
          tool: "cancel_run",
          effect: "mutate",
          argsDigest: DIGEST,
          expiresAt: "2026-12-11T00:00:00.000Z",
        },
      },
      {
        type: "action.decided",
        origin: casey,
        payload: { actionId: "a2", decision: "approved", executeBy: "2026-12-12T00:00:00.000Z" },
      },
      { type: "action.started", origin: daemon, payload: { actionId: "a2", idempotencyKey: "rcpt_1" } },
      {
        type: "action.executed",
        origin: daemon,
        payload: { actionId: "a2", startedAt: at(9), outcome: "unknown", receipt: "rcpt_1" },
      },
      finished,
      closed,
    ]);
    const thread = reduceCoordinatorThread(events).thread!;
    expect(thread.actions.a1!.status).toBe("withdrawn");
    expect(thread.actions.a2).toMatchObject({ status: "executed", outcome: "unknown", receipt: "rcpt_1" });
    // The journal is the evidence that reconciles a2 (tool, args digest, receipt, approver): kept.
    expect(() => purgeCoordinatorEvents(events, "2027-01-10T00:00:00.000Z")).toThrow(
      /action a2, which ran with an unknown outcome; it is kept until that is reconciled/,
    );
    // The same thread with a2's outcome known is purged.
    const known = events.map((event) =>
      event.type === "action.executed" ? { ...event, payload: { ...event.payload, outcome: "ok" as const } } : event,
    );
    expect(reduceCoordinatorThread(known).thread!.actions.a2).toMatchObject({ status: "executed", outcome: "ok" });
    expect(purgeCoordinatorEvents(known, "2027-01-10T00:00:00.000Z")).toHaveLength(events.length);
  });
});
