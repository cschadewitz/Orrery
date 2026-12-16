// The coordinator thread journal, its reducer and its purge (incubating flag `coordinator`, ADR 0014).
import { describe, expect, it } from "vitest";
import {
  COORDINATOR_ASK_ALWAYS_TOOLS,
  CoordinatorEventSchema,
  EMPTY_COORDINATOR_STATE,
  OrreryError,
  applyCoordinatorEvent,
  coordinatorDeadlinePassed,
  coordinatorInstant,
  purgeCoordinatorEvents,
  purgedCoordinatorThread,
  reduceCoordinatorThread,
  type CoordinatorEvent,
  type CoordinatorEventInput,
  type CoordinatorOrigin,
} from "../src/index.js";

const THREAD = "thr_01JF0000000000000000000000";
const casey: CoordinatorOrigin = { kind: "person", principal: "casey" };
const someoneElse: CoordinatorOrigin = { kind: "person", principal: "tyler" };
const agent: CoordinatorOrigin = { kind: "agent", agentId: "claude", sessionId: "ses_1" };
const daemon: CoordinatorOrigin = { kind: "daemon" };
const DIGEST = `sha256:${"a".repeat(64)}`;

/** A test input may pin its event time (`at`); otherwise times are one second apart from 2026-12-10. */
type TimedInput = CoordinatorEventInput & { at?: string };

/**
 * A journal from inputs: seq from `from`, ids and times in order, each event parsed by its schema.
 * An `action.executed` with no `startedAt` started when its `action.started` was written (or at its
 * own event time when there is none).
 */
function journal(inputs: readonly TimedInput[], from = 0): CoordinatorEvent[] {
  const starts = new Map<string, string>();
  return inputs.map((input, i) => {
    const at = input.at ?? new Date(Date.UTC(2026, 11, 10, 0, 0, from + i)).toISOString();
    if (input.type === "action.started") starts.set(input.payload.actionId, at);
    const payload =
      input.type === "action.executed" && (input.payload as { startedAt?: string }).startedAt === undefined
        ? { ...input.payload, startedAt: starts.get(input.payload.actionId) ?? at }
        : input.payload;
    return CoordinatorEventSchema.parse({ ...input, payload, id: `cev_${from + i}`, seq: from + i, at });
  });
}

const opened = (origin: CoordinatorOrigin = casey, owner = "casey"): CoordinatorEventInput => ({
  type: "thread.opened",
  origin,
  payload: { threadId: THREAD, owner, title: "What failed overnight?" },
});
const said = (text: string, origin: CoordinatorOrigin = casey): CoordinatorEventInput => ({
  type: "message.user",
  origin,
  payload: { text },
});
const answered = (turnId: string, text: string): CoordinatorEventInput => ({
  type: "message.agent",
  origin: agent,
  payload: { turnId, text },
});
const started = (turnId: string): CoordinatorEventInput => ({
  type: "turn.started",
  origin: daemon,
  payload: { turnId, cause: "message", sessionId: "ses_1" },
});
const finished = (
  turnId: string,
  outcome: "completed" | "waiting" | "cancelled" = "completed",
): CoordinatorEventInput => ({
  type: "turn.finished",
  origin: daemon,
  payload: { turnId, outcome },
});
const called = (turnId: string, callId: string, tool = "list_runs"): CoordinatorEventInput => ({
  type: "tool.called",
  origin: agent,
  payload: { turnId, callId, tool, argsDigest: DIGEST, refs: [] },
});
const result = (callId: string, outcome: "ok" | "waiting" | "denied" = "ok"): CoordinatorEventInput => ({
  type: "tool.result",
  origin: daemon,
  payload: { callId, outcome, resultDigest: DIGEST, refs: ["run_1", "run_2"] },
});
const EXPIRES_AT = "2026-12-11T00:00:00.000Z";
const EXECUTE_BY = "2026-12-12T00:00:00.000Z";
const proposed = (
  actionId: string,
  callId: string,
  tool = "start_run",
  argsDigest = DIGEST,
): CoordinatorEventInput => ({
  type: "action.proposed",
  origin: daemon,
  payload: { actionId, callId, tool, effect: "run", argsDigest, expiresAt: EXPIRES_AT },
});
/** An approval sets `executeBy` (EXECUTE_BY unless given). */
const decided = (
  actionId: string,
  decision: "approved" | "denied" | "expired",
  origin: CoordinatorOrigin = casey,
  executeBy: string | undefined = decision === "approved" ? EXECUTE_BY : undefined,
): CoordinatorEventInput => ({
  type: "action.decided",
  origin,
  payload: { actionId, decision, ...(executeBy !== undefined ? { executeBy } : {}) },
});
const callStarted = (actionId: string): CoordinatorEventInput => ({
  type: "action.started",
  origin: daemon,
  payload: { actionId, idempotencyKey: `coordinator-${actionId}` },
});
const executed = (actionId: string, startedAt?: string): CoordinatorEventInput =>
  ({
    type: "action.executed",
    origin: daemon,
    payload: { actionId, outcome: "ok", receipt: "idem_1", ...(startedAt !== undefined ? { startedAt } : {}) },
  }) as CoordinatorEventInput;
/** `input` at a pinned event time. */
const at = (time: string, input: CoordinatorEventInput): TimedInput => ({ ...input, at: time });
const closed = (origin: CoordinatorOrigin = casey): CoordinatorEventInput => ({
  type: "thread.closed",
  origin,
  payload: {},
});

/** A whole conversation: a read, an approved run, and a denial, over three turns. */
const conversation: CoordinatorEventInput[] = [
  opened(),
  said("What failed overnight?"),
  started("turn_1"),
  called("turn_1", "call_1"),
  result("call_1"),
  answered("turn_1", "Two runs failed: run_1 and run_2."),
  finished("turn_1"),
  said("Start the nightly again."),
  started("turn_2"),
  called("turn_2", "call_2", "start_run"),
  proposed("act_1", "call_2"),
  result("call_2", "waiting"),
  finished("turn_2", "waiting"),
  decided("act_1", "approved"),
  callStarted("act_1"),
  executed("act_1"),
  result("call_2", "ok"),
  { type: "thread.renamed", origin: daemon, payload: { title: "Overnight failures" } },
];

function refusal(fn: () => unknown): string {
  try {
    fn();
  } catch (error) {
    expect(error).toBeInstanceOf(OrreryError);
    expect((error as OrreryError).code).toBe("COORDINATOR_INVALID");
    return (error as OrreryError).message;
  }
  throw new Error("expected a refusal");
}

/** Fold `inputs` after `before`: what appending them to that journal would do. */
const after = (before: readonly TimedInput[], ...inputs: TimedInput[]) => {
  const events = journal([...before, ...inputs]);
  return () => reduceCoordinatorThread(events);
};

describe("the coordinator thread reducer", () => {
  it("folds a conversation into its messages, turns, tool calls and actions", () => {
    const state = reduceCoordinatorThread(journal(conversation));
    const thread = state.thread!;
    expect(state.nextSeq).toBe(conversation.length);
    expect(thread).toMatchObject({ id: THREAD, owner: "casey", title: "Overnight failures", status: "open" });
    expect(thread.messages.map((m) => [m.role, m.text])).toEqual([
      ["user", "What failed overnight?"],
      ["agent", "Two runs failed: run_1 and run_2."],
      ["user", "Start the nightly again."],
    ]);
    expect(thread.runningTurn).toBeUndefined();
    expect(Object.values(thread.turns).map((t) => [t.id, t.status])).toEqual([
      ["turn_1", "completed"],
      ["turn_2", "waiting"],
    ]);
    expect(thread.toolCalls.call_1!.result).toMatchObject({ outcome: "ok", refs: ["run_1", "run_2"] });
    expect(thread.toolCalls.call_2!.result?.outcome).toBe("ok");
    expect(thread.actions.act_1).toMatchObject({
      status: "executed",
      decidedBy: "casey",
      outcome: "ok",
      receipt: "idem_1",
    });
  });

  it("replays to the same thread however the journal is batched, and never changes a state it is given", () => {
    const events = journal(conversation);
    const whole = reduceCoordinatorThread(events);
    for (let split = 0; split <= events.length; split++) {
      const first = reduceCoordinatorThread(events.slice(0, split));
      const snapshot = structuredClone(first);
      expect(reduceCoordinatorThread(events.slice(split), first)).toEqual(whole);
      expect(first).toEqual(snapshot);
    }
    let stepwise = EMPTY_COORDINATOR_STATE;
    for (const event of events) stepwise = applyCoordinatorEvent(stepwise, event);
    expect(stepwise).toEqual(whole);
    // Through JSON, as the store keeps it.
    const reread = events.map((e) => CoordinatorEventSchema.parse(JSON.parse(JSON.stringify(e))));
    expect(reduceCoordinatorThread(reread)).toEqual(whole);
  });

  it("refuses an event out of sequence", () => {
    const events = journal([opened(), said("hi")]);
    expect(refusal(() => reduceCoordinatorThread([events[0]!, { ...events[1]!, seq: 2 }]))).toMatch(
      /expected sequence number 1/,
    );
  });

  it("starts with thread.opened, by the person who owns it, once", () => {
    expect(refusal(() => reduceCoordinatorThread(journal([said("hi")])))).toMatch(/starts with thread.opened/);
    expect(refusal(after([], opened(someoneElse)))).toMatch(/opened by the person who owns it/);
    expect(refusal(after([], opened(daemon)))).toMatch(/opened by the person who owns it/);
    expect(refusal(after([opened()], opened()))).toMatch(/already open/);
  });

  it("takes the person's messages from the owner only, and renames and closes from the owner or the daemon", () => {
    expect(refusal(after([opened()], said("hi", someoneElse)))).toMatch(/only the thread's owner/);
    expect(refusal(after([opened()], said("hi", agent)))).toMatch(/only the thread's owner/);
    expect(refusal(after([opened()], { type: "thread.renamed", origin: agent, payload: { title: "x" } }))).toMatch(
      /only the thread's owner/,
    );
    expect(after([opened()], closed(daemon))().thread?.status).toBe("closed");
    expect(refusal(after([opened()], closed(someoneElse)))).toMatch(/only the thread's owner/);
  });

  it("runs one turn at a time, and keeps the agent's messages and calls inside it", () => {
    const running = [opened(), said("hi"), started("turn_1")];
    expect(refusal(after(running, started("turn_2")))).toMatch(/turn_1 is still running/);
    expect(refusal(after([opened()], answered("turn_1", "hello")))).toMatch(/not the running turn/);
    expect(refusal(after(running, answered("turn_9", "hello")))).toMatch(/not the running turn/);
    expect(refusal(after(running, called("turn_9", "call_1")))).toMatch(/not the running turn/);
    expect(refusal(after(running, { ...answered("turn_1", "hello"), origin: daemon }))).toMatch(/by the agent/);
    expect(refusal(after(running, { ...started("turn_2"), origin: agent }))).toMatch(/by the daemon/);
    expect(refusal(after([...running, finished("turn_1")], started("turn_1")))).toMatch(/turn_1 already ran/);
    expect(refusal(after([...running, finished("turn_1")], finished("turn_1")))).toMatch(/not the running turn/);
    expect(refusal(after([...running, called("turn_1", "call_1")], called("turn_1", "call_1")))).toMatch(
      /already made/,
    );
  });

  it("takes the agent's messages and calls only from the session the turn was started for", () => {
    const running = [opened(), said("hi"), started("turn_1")];
    const otherSession: CoordinatorOrigin = { kind: "agent", agentId: "claude", sessionId: "ses_2" };
    const noSession: CoordinatorOrigin = { kind: "agent", agentId: "claude" };
    expect(refusal(after(running, { ...answered("turn_1", "hello"), origin: otherSession }))).toMatch(
      /belongs to session ses_1/,
    );
    expect(refusal(after(running, { ...called("turn_1", "call_1"), origin: noSession }))).toMatch(
      /belongs to session ses_1/,
    );
    expect(after(running, answered("turn_1", "hello"))().thread?.turns.turn_1?.sessionId).toBe("ses_1");
  });

  it("marks a turn that was running when the daemon went away as interrupted", () => {
    const state = after([opened(), said("hi"), started("turn_1"), called("turn_1", "call_1")], {
      type: "turn.interrupted",
      origin: daemon,
      payload: { turnId: "turn_1", reason: "daemon-restart" },
    })();
    expect(state.thread?.turns.turn_1).toMatchObject({ status: "interrupted", code: "daemon-restart" });
    expect(state.thread?.runningTurn).toBeUndefined();
    // The call's outcome is unknown and stays open for reconciliation; it is never answered twice.
    expect(state.thread?.toolCalls.call_1?.result).toBeUndefined();
  });

  it("answers a call once, unless the answer was waiting, and only from the daemon", () => {
    const call = [opened(), said("hi"), started("turn_1"), called("turn_1", "call_1")];
    expect(refusal(after(call, result("call_9")))).toMatch(/no call call_9/);
    expect(refusal(after([...call, result("call_1")], result("call_1")))).toMatch(/already answered/);
    expect(refusal(after(call, { ...result("call_1"), origin: agent }))).toMatch(/by the daemon/);
    const settled = after([...call, result("call_1", "waiting")], result("call_1", "denied"))();
    expect(settled.thread?.toolCalls.call_1?.result?.outcome).toBe("denied");
  });

  it("records once, after its result, whether a call's answer reached the agent, and only from the daemon", () => {
    const call = [opened(), said("hi"), started("turn_1"), called("turn_1", "call_1")];
    const delivered = (
      callId: string,
      delivery: "delivered" | "withheld" | "unknown",
      code?: string,
    ): CoordinatorEventInput => ({
      type: "tool.delivered",
      origin: daemon,
      payload: { callId, delivery, ...(code ? { code } : {}) },
    });
    expect(refusal(after(call, delivered("call_9", "delivered")))).toMatch(/no call call_9/);
    expect(refusal(after(call, delivered("call_1", "delivered")))).toMatch(/no result to deliver/);
    const produced = [...call, result("call_1")];
    expect(refusal(after(produced, { ...delivered("call_1", "delivered"), origin: agent }))).toMatch(/by the daemon/);
    const withheld = after(produced, delivered("call_1", "withheld", "AUTH_INVALID"))();
    expect(withheld.thread?.toolCalls.call_1?.result?.outcome).toBe("ok");
    expect(withheld.thread?.toolCalls.call_1?.delivery).toMatchObject({ outcome: "withheld", code: "AUTH_INVALID" });
    expect(
      refusal(after([...produced, delivered("call_1", "withheld", "turn-ended")], delivered("call_1", "delivered"))),
    ).toMatch(/already recorded/);
    // A waiting answer's delivery does not carry over to the answer that settles it.
    const settled = after(
      [...call, result("call_1", "waiting"), delivered("call_1", "delivered")],
      result("call_1", "denied"),
    )();
    expect(settled.thread?.toolCalls.call_1?.delivery).toBeUndefined();
  });

  it("answers a gated call only as its action came out", () => {
    const call = [opened(), said("go"), started("turn_1"), called("turn_1", "call_1", "start_run")];
    const waiting = [...call, proposed("act_1", "call_1"), result("call_1", "waiting")];
    // While the action is open the call can only be waiting.
    expect(refusal(after(waiting, result("call_1", "ok")))).toMatch(/action is proposed; its answer cannot be ok/);
    expect(refusal(after(waiting, result("call_1", "denied")))).toMatch(/action is proposed/);
    const approved = [...waiting, decided("act_1", "approved")];
    expect(refusal(after(approved, result("call_1", "ok")))).toMatch(/action is approved/);
    // A denial, expiry or withdrawal answers `denied`, never `ok`.
    const denied = [...waiting, decided("act_1", "denied")];
    expect(refusal(after(denied, result("call_1", "ok")))).toMatch(/action is denied; its answer cannot be ok/);
    expect(after(denied, result("call_1", "denied"))().thread?.toolCalls.call_1?.result?.outcome).toBe("denied");
    // An execution answers `ok` or `error`, never `denied`.
    const ran = [...approved, callStarted("act_1"), executed("act_1")];
    expect(refusal(after(ran, result("call_1", "denied")))).toMatch(/action is executed/);
    expect(after(ran, result("call_1", "ok"))().thread?.toolCalls.call_1?.result?.outcome).toBe("ok");
  });

  it("records how a held message_agent came out once, and only for words that were held (#1888)", () => {
    const call = [opened(), said("tell it"), started("turn_1"), called("turn_1", "call_1", "message_agent")];
    const approved = [
      ...call,
      {
        ...proposed("act_1", "call_1", "message_agent"),
        payload: { ...proposed("act_1", "call_1", "message_agent").payload, effect: "message" },
      } as CoordinatorEventInput,
      result("call_1", "waiting"),
      decided("act_1", "approved"),
      callStarted("act_1"),
    ];
    const ran = (extra: Record<string, unknown>, outcome = "ok") =>
      ({ ...executed("act_1"), payload: { ...executed("act_1").payload, outcome, ...extra } }) as CoordinatorEventInput;
    const delivery = (outcome: "sent" | "dropped" | "unconfirmed"): CoordinatorEventInput => ({
      type: "action.delivery",
      origin: daemon,
      payload: { actionId: "act_1", outcome, eventSeq: 7 },
    });
    const held = [...approved, ran({ held: "next-prompt" })];
    expect(after(held, delivery("dropped"))().thread?.actions.act_1).toMatchObject({
      held: "next-prompt",
      delivery: "dropped",
    });
    // Once only.
    expect(refusal(after([...held, delivery("dropped")], delivery("sent")))).toMatch(/already came out dropped/);
    // Nothing held, nothing to tell; and only an ok message can hold anything.
    expect(refusal(after([...approved, ran({})], delivery("sent")))).toMatch(/held nothing/);
    expect(refusal(after(approved, ran({ held: "next-prompt" }, "failed")))).toMatch(/nothing of it is held/);
    // Only the daemon writes it.
    expect(refusal(after(held, { ...delivery("sent"), origin: casey }))).toBeTruthy();
    // Told is separate from the outcome: only after it, once, in a turn the journal knows.
    const notified = (turnId = "turn_1"): CoordinatorEventInput => ({
      type: "action.notified",
      origin: daemon,
      payload: { actionId: "act_1", turnId },
    });
    expect(refusal(after(held, notified()))).toMatch(/no outcome to tell/);
    const resolved = [...held, delivery("dropped")];
    expect(after(resolved, notified())().thread?.actions.act_1).toMatchObject({ delivery: "dropped", notified: true });
    expect(refusal(after([...resolved, notified()], notified()))).toMatch(/already told/);
    expect(refusal(after(resolved, notified("turn_9")))).toMatch(/no turn turn_9/);
  });

  it("keeps the reserved action records in order: proposed, decided, executed only when approved", () => {
    const call = [opened(), said("go"), started("turn_1"), called("turn_1", "call_1", "start_run")];
    const waiting = [...call, proposed("act_1", "call_1")];
    expect(refusal(after(call, proposed("act_1", "call_9")))).toMatch(/no call call_9/);
    expect(refusal(after(call, proposed("act_1", "call_1", "cancel_run")))).toMatch(/was to start_run/);
    expect(refusal(after(waiting, proposed("act_1", "call_1")))).toMatch(/already exists/);
    expect(refusal(after(waiting, proposed("act_2", "call_1")))).toMatch(/already has an action/);
    expect(refusal(after(call, decided("act_1", "approved")))).toMatch(/no action act_1/);
    expect(refusal(after(waiting, executed("act_1")))).toMatch(/is proposed, not approved/);
    expect(refusal(after(waiting, decided("act_1", "approved", agent)))).toMatch(/a person decides/);
    expect(refusal(after(waiting, decided("act_1", "expired", casey)))).toMatch(/by the daemon/);
    expect(refusal(after([...waiting, decided("act_1", "denied")], executed("act_1")))).toMatch(/is denied/);
    expect(refusal(after([...waiting, decided("act_1", "denied")], decided("act_1", "approved")))).toMatch(/is denied/);
    // An expiry is never a yes.
    expect(after(waiting, at(EXPIRES_AT, decided("act_1", "expired", daemon)))().thread?.actions.act_1?.status).toBe(
      "expired",
    );
    // A mandate only approves, and is applied by the daemon.
    const byMandate = (decision: "approved" | "denied"): CoordinatorEventInput => ({
      type: "action.decided",
      origin: daemon,
      payload: {
        actionId: "act_1",
        decision,
        mandateId: "mdt_1",
        ...(decision === "approved" ? { executeBy: EXECUTE_BY } : {}),
      },
    });
    // A mandate decides only what a granted mandate covers (#1894; coordinator-mandates-1894.test.ts).
    expect(refusal(after(waiting, byMandate("approved")))).toMatch(/no mandate mdt_1/);
    expect(refusal(after(waiting, byMandate("denied")))).toMatch(/a mandate only approves/);
  });

  it("never lets a mandate approve a publish or an answer: a person decides each (#1892)", () => {
    const byMandate: CoordinatorEventInput = {
      type: "action.decided",
      origin: daemon,
      payload: { actionId: "act_1", decision: "approved", mandateId: "mdt_1", executeBy: EXECUTE_BY },
    };
    for (const tool of COORDINATOR_ASK_ALWAYS_TOOLS) {
      const waiting = [
        opened(),
        said("go"),
        started("turn_1"),
        called("turn_1", "call_1", tool),
        proposed("act_1", "call_1", tool),
      ];
      expect(refusal(after(waiting, byMandate))).toMatch(new RegExp(`a mandate never covers ${tool}`));
      // The person still decides it.
      expect(after(waiting, decided("act_1", "approved"))().thread?.actions.act_1?.status).toBe("approved");
    }
    expect(COORDINATOR_ASK_ALWAYS_TOOLS).toContain("publish_workflow_draft");
  });

  it("refuses an action whose argument digest differs from the call it names", () => {
    const call = [opened(), said("go"), started("turn_1"), called("turn_1", "call_1", "start_run")];
    const other = `sha256:${"b".repeat(64)}`;
    expect(refusal(after(call, proposed("act_1", "call_1", "start_run", other)))).toMatch(/other arguments/);
    expect(after(call, proposed("act_1", "call_1"))().thread?.actions.act_1?.argsDigest).toBe(DIGEST);
  });

  it("links an answer's action to its call by the call's digest when the daemon stored more (#1889)", () => {
    const call = [opened(), said("go"), started("turn_1"), called("turn_1", "call_1", "start_run")];
    const whole = `sha256:${"c".repeat(64)}`;
    const withCall = (callArgsDigest: string): CoordinatorEventInput => {
      const event = proposed("act_1", "call_1", "start_run", whole);
      return { ...event, payload: { ...event.payload, callArgsDigest } } as CoordinatorEventInput;
    };
    expect(after(call, withCall(DIGEST))().thread?.actions.act_1?.argsDigest).toBe(whole);
    expect(refusal(after(call, withCall(`sha256:${"b".repeat(64)}`)))).toMatch(/other arguments/);
  });

  it("decides by event time at the expiry boundary, without an expiry event", () => {
    const waiting = [
      opened(),
      said("go"),
      started("turn_1"),
      called("turn_1", "call_1", "start_run"),
      proposed("act_1", "call_1"),
    ];
    const JUST_BEFORE = "2026-12-10T23:59:59.999Z";
    // Approved strictly before expiresAt: allowed. At it or after: refused, though no expiry was written.
    expect(after(waiting, at(JUST_BEFORE, decided("act_1", "approved")))().thread?.actions.act_1?.status).toBe(
      "approved",
    );
    expect(refusal(after(waiting, at(EXPIRES_AT, decided("act_1", "approved"))))).toMatch(/expired at/);
    expect(refusal(after(waiting, at("2026-12-11T00:00:01.000Z", decided("act_1", "approved"))))).toMatch(/expired at/);
    // The daemon cannot expire it early, and an expiry at the boundary is final.
    expect(refusal(after(waiting, at(JUST_BEFORE, decided("act_1", "expired", daemon))))).toMatch(/open until/);
    const expired = [...waiting, at(EXPIRES_AT, decided("act_1", "expired", daemon))];
    expect(refusal(after(expired, at(EXPIRES_AT, decided("act_1", "approved"))))).toMatch(/is expired/);
    // A proposal must leave time to decide, and an approval must set a later execution deadline.
    expect(refusal(after(waiting.slice(0, 4), at(EXPIRES_AT, proposed("act_1", "call_1"))))).toMatch(
      /expires after it is proposed/,
    );
    expect(
      refusal(
        after(waiting, {
          type: "action.decided",
          origin: casey,
          payload: { actionId: "act_1", decision: "approved" },
        }),
      ),
    ).toMatch(/sets an execution deadline/);
    expect(refusal(after(waiting, decided("act_1", "approved", casey, "2026-12-10T00:00:05.000Z")))).toMatch(
      /falls after the approval/,
    );
    expect(refusal(after(waiting, decided("act_1", "denied", casey, EXECUTE_BY)))).toMatch(/only an approval/);
  });

  it("enforces the execution deadline separately from the decision deadline", () => {
    const approved = [
      opened(),
      said("go"),
      started("turn_1"),
      called("turn_1", "call_1", "start_run"),
      proposed("act_1", "call_1"),
      at("2026-12-10T23:00:00.000Z", decided("act_1", "approved", casey, "2026-12-11T01:00:00.000Z")),
    ];
    const BY = "2026-12-11T01:00:00.000Z";
    // Starting after the approval's expiresAt is fine while the execution deadline holds.
    const begun = [...approved, at("2026-12-11T00:30:00.000Z", callStarted("act_1"))];
    const ran = after(begun, at("2026-12-11T00:30:01.000Z", executed("act_1")))().thread?.actions.act_1;
    expect(ran).toMatchObject({
      status: "executed",
      executeBy: BY,
      startedAt: "2026-12-11T00:30:00.000Z",
      idempotencyKey: "coordinator-act_1",
    });
    // A call started at or after executeBy is refused.
    expect(refusal(after(approved, at(BY, callStarted("act_1"))))).toMatch(/had to start before/);
    // A long call started in time may report after the deadline.
    expect(after(begun, at("2026-12-11T02:00:00.000Z", executed("act_1")))().thread?.actions.act_1?.status).toBe(
      "executed",
    );
    // The execution record repeats the start that was journaled, and nothing else; never one without it.
    expect(
      refusal(after(begun, at("2026-12-11T00:40:00.000Z", executed("act_1", "2026-12-11T00:20:00.000Z")))),
    ).toMatch(/call started at 2026-12-11T00:30:00.000Z/);
    expect(refusal(after(approved, at("2026-12-11T00:30:00.000Z", executed("act_1"))))).toMatch(/never started/);
    // A start is journaled once.
    expect(refusal(after(begun, at("2026-12-11T00:31:00.000Z", callStarted("act_1"))))).toMatch(/already started/);
    // An approval nobody acted on lapses at executeBy, not before, and is never executed after.
    expect(refusal(after(approved, at("2026-12-11T00:59:59.999Z", decided("act_1", "expired", daemon))))).toMatch(
      /may run until/,
    );
    const lapsed = [...approved, at(BY, decided("act_1", "expired", daemon))];
    expect(after(lapsed)().thread?.actions.act_1).toMatchObject({
      status: "expired",
      decidedBy: "casey",
      lapsedAt: BY,
    });
    expect(refusal(after(lapsed, at(BY, callStarted("act_1"))))).toMatch(/is expired, not approved/);
    // A call that was started never lapses: only its execution record settles it.
    expect(refusal(after(begun, at(BY, decided("act_1", "expired", daemon))))).toMatch(/was started; record how/);
  });

  it("binds an approval to the owner and the exact arguments", () => {
    const waiting = [
      opened(),
      said("go"),
      started("turn_1"),
      called("turn_1", "call_1", "start_run"),
      proposed("act_1", "call_1"),
    ];
    const approval = (digest: string, origin: CoordinatorOrigin = casey): CoordinatorEventInput => ({
      type: "action.decided",
      origin,
      payload: { actionId: "act_1", decision: "approved", executeBy: EXECUTE_BY, argsDigest: digest },
    });
    expect(after(waiting, approval(DIGEST))().thread?.actions.act_1?.status).toBe("approved");
    expect(refusal(after(waiting, approval(`sha256:${"b".repeat(64)}`)))).toMatch(/other arguments/);
    // Another person may not decide the owner's action.
    expect(refusal(after(waiting, approval(DIGEST, { kind: "person", principal: "mallory" })))).toMatch(
      /only the thread's owner/,
    );
    expect(
      refusal(
        after(waiting, {
          type: "action.decided",
          origin: casey,
          payload: { actionId: "act_1", decision: "denied", argsDigest: DIGEST },
        }),
      ),
    ).toMatch(/only an approval names the digest/);
  });

  it("closes once nothing is running, withdraws what was waiting, and takes nothing after", () => {
    const waiting = [
      opened(),
      said("go"),
      started("turn_1"),
      called("turn_1", "call_1", "start_run"),
      proposed("act_1", "call_1"),
    ];
    expect(refusal(after(waiting, closed()))).toMatch(/still running; end it first/);
    const state = after([...waiting, finished("turn_1", "waiting")], closed())();
    expect(state.thread).toMatchObject({ status: "closed", closedAt: expect.any(String) });
    expect(state.thread?.actions.act_1?.status).toBe("withdrawn");
    expect(refusal(after([opened(), closed()], said("again")))).toMatch(/is closed/);
    // An approved action that has neither run nor lapsed holds the thread open, so its outcome can
    // still be journaled; once it ran or lapsed, the thread closes.
    const approved = [...waiting, finished("turn_1", "waiting"), decided("act_1", "approved")];
    expect(refusal(after(approved, closed()))).toMatch(/act_1 is approved and has neither run nor lapsed/);
    expect(refusal(after([...approved, callStarted("act_1")], closed()))).toMatch(/neither run nor lapsed/);
    expect(after([...approved, callStarted("act_1"), executed("act_1")], closed())().thread?.status).toBe("closed");
    const lapsed = [...approved, at(EXECUTE_BY, decided("act_1", "expired", daemon))];
    expect(after(lapsed, at(EXECUTE_BY, closed()))().thread?.status).toBe("closed");
    expect(refusal(after([opened(), closed()], closed()))).toMatch(/is closed/);
  });

  it("takes only ISO 8601 instants with an offset as times", () => {
    const base = {
      id: "cev_0",
      seq: 0,
      type: "thread.opened",
      origin: casey,
      payload: { threadId: THREAD, owner: "casey" },
    };
    for (const bad of ["yesterday", "", "2026-12-10T00:00:00", "2026-12-10"])
      expect(CoordinatorEventSchema.safeParse({ ...base, at: bad }).success).toBe(false);
    for (const good of ["2026-12-10T00:00:00.000Z", "2026-12-10T01:00:00+01:00"])
      expect(CoordinatorEventSchema.safeParse({ ...base, at: good }).success).toBe(true);
    const proposal = {
      ...base,
      seq: 4,
      type: "action.proposed",
      origin: daemon,
      at: "2026-12-10T00:00:04.000Z",
      payload: { actionId: "act_1", callId: "call_1", tool: "start_run", effect: "run", argsDigest: DIGEST },
    };
    expect(
      CoordinatorEventSchema.safeParse({ ...proposal, payload: { ...proposal.payload, expiresAt: "whenever" } })
        .success,
    ).toBe(false);
    expect(
      CoordinatorEventSchema.safeParse({ ...proposal, payload: { ...proposal.payload, expiresAt: EXPIRES_AT } })
        .success,
    ).toBe(true);
  });

  it("never appends a redacted event to a thread that was not purged", () => {
    const redacted = {
      type: "thread.redacted",
      origin: daemon,
      payload: { was: "message.user", purgedAt: "2026-12-10T01:00:00.000Z" },
    } as unknown as CoordinatorEventInput;
    expect(refusal(after([opened()], redacted))).toMatch(/only a purge redacts/);
  });
});

describe("a call covered by a draft's approval (#1891)", () => {
  const approvedOpen = [
    opened(),
    said("open the draft"),
    started("turn_1"),
    called("turn_1", "call_1", "open_workflow_draft"),
    proposed("act_1", "call_1", "open_workflow_draft"),
    result("call_1", "waiting"),
    finished("turn_1", "waiting"),
  ];
  const covered = (callId: string, coveredBy: string): CoordinatorEventInput => ({
    type: "tool.result",
    origin: daemon,
    payload: { callId, outcome: "ok", resultDigest: DIGEST, refs: [], coveredBy },
  });

  it("names an executed, ok approval, and keeps it on the call's result", () => {
    const done = [...approvedOpen, decided("act_1", "approved"), callStarted("act_1"), executed("act_1")];
    const state = after(
      done,
      started("turn_2"),
      called("turn_2", "call_2", "edit_workflow_draft"),
      covered("call_2", "act_1"),
    )();
    expect(state.thread!.toolCalls.call_2!.result).toMatchObject({ outcome: "ok", coveredBy: "act_1" });
  });

  it("refuses an approval not yet made, one that is not there, and a call that is an action itself", () => {
    const edit = [started("turn_2"), called("turn_2", "call_2", "edit_workflow_draft")];
    expect(
      refusal(after([...approvedOpen, decided("act_1", "approved")], ...edit, covered("call_2", "act_1"))),
    ).toMatch(/no executed approval/);
    expect(refusal(after(approvedOpen, ...edit, covered("call_2", "act_9")))).toMatch(/no executed approval/);
    const done = [...approvedOpen, decided("act_1", "approved"), callStarted("act_1"), executed("act_1")];
    expect(
      refusal(
        after(
          done,
          started("turn_2"),
          called("turn_2", "call_2", "discard_workflow_draft"),
          proposed("act_2", "call_2", "discard_workflow_draft"),
          covered("call_2", "act_1"),
        ),
      ),
    ).toMatch(/no other approval covers it|cannot be ok/);
  });
});

describe("the memory brief record (#1905)", () => {
  const BRIEF = `sha256:${"b".repeat(64)}`;
  const briefed = (turnId: string, sessionId = "ses_1", origin: CoordinatorOrigin = daemon): CoordinatorEventInput => ({
    type: "memory.briefed",
    origin,
    payload: { turnId, sessionId, hash: BRIEF, entries: [{ id: "mem_1", revision: "r1" }], bytes: 42 },
  });

  it("records the brief's digest, entries and size in the running turn, from the daemon only", () => {
    const thread = after([opened(), said("hi"), started("turn_1")], briefed("turn_1"))().thread!;
    expect(thread.briefs).toEqual([
      expect.objectContaining({ turnId: "turn_1", sessionId: "ses_1", hash: BRIEF, bytes: 42 }),
    ]);
    expect(refusal(after([opened(), said("hi"), started("turn_1")], briefed("turn_1", "ses_1", agent)))).toContain(
      "written by the daemon",
    );
    expect(refusal(after([opened(), said("hi"), started("turn_1")], briefed("turn_1", "ses_2")))).toContain(
      "belongs to session",
    );
    expect(refusal(after([opened(), said("hi")], briefed("turn_1")))).toContain("not the running turn");
    expect(refusal(after([opened(), said("hi"), started("turn_1")], briefed("turn_1"), briefed("turn_1")))).toContain(
      "already briefed",
    );
  });

  it("records a brief withheld at dispatch, once, for the brief that turn recorded", () => {
    const withheld = (
      turnId: string,
      reason: "authority" | "scope" | "turn-ended" = "authority",
      hash = BRIEF,
      origin: CoordinatorOrigin = daemon,
    ): CoordinatorEventInput => ({
      type: "memory.withheld",
      origin,
      payload: { turnId, sessionId: "ses_1", hash, reason },
    });
    const base = [opened(), said("hi"), started("turn_1")];
    const thread = after([...base, briefed("turn_1")], withheld("turn_1", "scope"))().thread!;
    expect(thread.briefs).toEqual([
      expect.objectContaining({
        turnId: "turn_1",
        hash: BRIEF,
        withheld: expect.objectContaining({ reason: "scope" }),
      }),
    ]);
    expect(refusal(after(base, withheld("turn_1")))).toContain("was not briefed");
    expect(
      refusal(after([...base, briefed("turn_1")], withheld("turn_1", "authority", `sha256:${"c".repeat(64)}`))),
    ).toContain("another brief");
    expect(refusal(after([...base, briefed("turn_1")], withheld("turn_1", "authority", BRIEF, agent)))).toContain(
      "written by the daemon",
    );
    expect(refusal(after([...base, briefed("turn_1")], withheld("turn_1"), withheld("turn_1")))).toContain(
      "already withheld",
    );
  });

  it("holds no text: a digest only, and a purge leaves no trace of it", () => {
    // A text handed to the record is not kept: the schema keeps the digest, entries and size only.
    const kept = CoordinatorEventSchema.parse({
      id: "cev_0",
      seq: 0,
      at: "2026-12-10T00:00:00.000Z",
      ...briefed("turn_1"),
      payload: { ...briefed("turn_1").payload, text: "a note" },
    });
    expect(JSON.stringify(kept)).not.toContain("a note");
    const parsed = journal([opened(), said("hi"), started("turn_1"), briefed("turn_1"), finished("turn_1"), closed()]);
    expect(JSON.stringify(parsed)).not.toContain("a note");
    const purged = purgeCoordinatorEvents(parsed, "2026-12-20T00:00:00.000Z")!;
    expect(JSON.stringify(purged)).not.toContain(BRIEF);
    expect(purged[3]).toMatchObject({ type: "thread.redacted", payload: { was: "memory.briefed" } });
    expect(reduceCoordinatorThread(purged).thread?.briefs).toBeUndefined();
  });
});

describe("purging a closed thread", () => {
  const PURGED_AT = "2026-12-20T00:00:00.000Z";

  it("replays to the closed thread with its content gone, at every seq, and keeps only id, owner and shape", () => {
    const events = journal([...conversation, closed()]);
    const before = reduceCoordinatorThread(events).thread!;
    const purged = purgeCoordinatorEvents(events, PURGED_AT)!;
    expect(purged.map((e) => [e.id, e.seq, e.at])).toEqual(events.map((e) => [e.id, e.seq, e.at]));
    expect(purged.every((e) => e.type === "thread.redacted")).toBe(true);
    const text = JSON.stringify(purged);
    for (const gone of [
      "What failed overnight?",
      "Overnight failures",
      "run_1",
      "start_run",
      DIGEST,
      "claude",
      "ses_1",
    ])
      expect(text).not.toContain(gone);
    // Only the opening names a person (the owner); every other event's writer is the purging daemon.
    expect(purged.slice(1).every((e) => e.origin.kind === "daemon")).toBe(true);
    const after = reduceCoordinatorThread(purged);
    expect(after.nextSeq).toBe(events.length);
    expect(after.thread).toEqual(purgedCoordinatorThread(before, PURGED_AT));
    expect(after.thread).toMatchObject({ id: THREAD, owner: "casey", status: "closed", purgedAt: PURGED_AT });
    expect(after.thread?.messages).toEqual([]);
  });

  it("refuses an open thread, does nothing to one already purged, and a purged thread takes no more events", () => {
    const open = journal(conversation);
    expect(refusal(() => purgeCoordinatorEvents(open, PURGED_AT))).toMatch(/is open; close it before purging/);
    const purged = purgeCoordinatorEvents(journal([opened(), closed()]), PURGED_AT)!;
    expect(purgeCoordinatorEvents(purged, PURGED_AT)).toBeUndefined();
    const more = journal([said("hi")], purged.length)[0]!;
    expect(refusal(() => reduceCoordinatorThread([...purged, more]))).toMatch(/is closed/);
  });
});

describe("the shared instant comparator (#1885)", () => {
  it("compares deadlines as instants across offsets, and fails closed on what does not parse", () => {
    expect(coordinatorInstant("2026-12-11T01:00:00.000+01:00")).toBe(coordinatorInstant("2026-12-11T00:00:00.000Z"));
    // Same instant, different text: at the deadline is past it.
    expect(coordinatorDeadlinePassed("2026-12-11T00:00:00.000Z", "2026-12-11T01:00:00.000+01:00")).toBe(true);
    // Earlier instant whose text sorts later is not past.
    expect(coordinatorDeadlinePassed("2026-12-11T00:00:00.000Z", "2026-12-11T00:59:59.999+01:00")).toBe(false);
    expect(coordinatorDeadlinePassed("tomorrow", "2026-12-11T00:00:00.000Z")).toBe(true);
    expect(coordinatorDeadlinePassed("2026-12-11T00:00:00.000Z", "2026-12-11 00:00")).toBe(true);
    expect(Number.isNaN(coordinatorInstant("2026-12-11T00:00:00"))).toBe(true);
  });
});
