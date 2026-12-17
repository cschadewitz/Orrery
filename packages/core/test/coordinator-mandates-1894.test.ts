// Mandates in the coordinator journal (#1894, protocol 2.88): the grant, the one coverage rule, uses,
// endings, and what a mandate never covers.
import { describe, expect, it } from "vitest";
import {
  COORDINATOR_MANDATE_NEVER_COVERS,
  COORDINATOR_MANDATE_TOOLS,
  CoordinatorEventSchema,
  CoordinatorMandateRequestSchema,
  OrreryError,
  coordinatorMandateCovers,
  reduceCoordinatorThread,
  type CoordinatorEvent,
  type CoordinatorEventInput,
  type CoordinatorMandate,
  type CoordinatorOrigin,
} from "../src/index.js";

const THREAD = "thr_01JF0000000000000000000000";
const casey: CoordinatorOrigin = { kind: "person", principal: "casey" };
const tyler: CoordinatorOrigin = { kind: "person", principal: "tyler" };
const agent: CoordinatorOrigin = { kind: "agent", agentId: "claude", sessionId: "ses_1" };
const daemon: CoordinatorOrigin = { kind: "daemon" };
const DIGEST = `sha256:${"a".repeat(64)}`;

type TimedInput = CoordinatorEventInput & { at?: string };
/** Events one second apart from 2026-12-10T00:00:00Z unless pinned; `action.executed` repeats its start. */
function journal(inputs: readonly TimedInput[]): CoordinatorEvent[] {
  const starts = new Map<string, string>();
  return inputs.map((input, i) => {
    const at = input.at ?? new Date(Date.UTC(2026, 11, 10, 0, 0, i)).toISOString();
    if (input.type === "action.started") starts.set(input.payload.actionId, at);
    const payload =
      input.type === "action.executed"
        ? { ...input.payload, startedAt: starts.get(input.payload.actionId) }
        : input.payload;
    return CoordinatorEventSchema.parse({ ...input, payload, id: `cev_${i}`, seq: i, at });
  });
}
const fold = (...inputs: TimedInput[]) => reduceCoordinatorThread(journal(inputs)).thread!;
function refusal(inputs: readonly TimedInput[]): string {
  try {
    reduceCoordinatorThread(journal(inputs));
  } catch (error) {
    expect(error).toBeInstanceOf(OrreryError);
    expect((error as OrreryError).code).toBe("COORDINATOR_INVALID");
    return (error as OrreryError).message;
  }
  throw new Error("expected a refusal");
}

const REQUEST = {
  summary: "Start ai-sdlc on three items, steer the build when tests fail, cancel a run that fails twice.",
  tools: ["start_workflow", "message_agent", "cancel_run"],
  workflows: ["ai-sdlc"],
  runs: ["run_old"],
  maxActions: 5,
  expiresInMinutes: 24 * 60,
};
const MANDATE_EXPIRES = "2026-12-10T12:00:00.000Z";
const ACTION_EXPIRES = "2026-12-11T00:00:00.000Z";
const EXECUTE_BY = "2026-12-10T00:05:00.000Z";

const call = (callId: string, tool: string): TimedInput => ({
  type: "tool.called",
  origin: agent,
  payload: { turnId: "turn_1", callId, tool, argsDigest: DIGEST, refs: [] },
});
const proposed = (actionId: string, callId: string, tool: string, args: Record<string, unknown>, daemonId?: string) =>
  ({
    type: "action.proposed",
    origin: daemon,
    payload: {
      actionId,
      callId,
      tool,
      effect: "run",
      argsDigest: DIGEST,
      args,
      expiresAt: ACTION_EXPIRES,
      ...(daemonId ? { daemon: daemonId } : {}),
    },
  }) as TimedInput;
const approved = (actionId: string, origin: CoordinatorOrigin = casey): TimedInput => ({
  type: "action.decided",
  origin,
  payload: { actionId, decision: "approved", executeBy: EXECUTE_BY },
});
const byMandate = (actionId: string, mandateId = "mnd_1", executeBy = EXECUTE_BY): TimedInput => ({
  type: "action.decided",
  origin: daemon,
  payload: { actionId, decision: "approved", mandateId, executeBy },
});
const started = (actionId: string): TimedInput => ({
  type: "action.started",
  origin: daemon,
  payload: { actionId, idempotencyKey: `coordinator:${actionId}` },
});
const executed = (actionId: string, outcome: "ok" | "failed" = "ok"): TimedInput =>
  ({ type: "action.executed", origin: daemon, payload: { actionId, outcome, receipt: actionId } }) as TimedInput;
const granted = (over: Record<string, unknown> = {}): TimedInput =>
  ({
    type: "mandate.granted",
    origin: daemon,
    payload: {
      mandateId: "mnd_1",
      actionId: "act_req",
      approver: "casey",
      credentialId: "cred_casey",
      summary: REQUEST.summary,
      scope: { tools: REQUEST.tools, workflows: REQUEST.workflows, runs: REQUEST.runs },
      maxActions: REQUEST.maxActions,
      expiresAt: MANDATE_EXPIRES,
      ...over,
    },
  }) as TimedInput;
const ended = (
  reason: "revoked" | "stopped" | "expired" | "exhausted",
  origin: CoordinatorOrigin = casey,
): TimedInput => ({
  type: "mandate.ended",
  origin,
  payload: { mandateId: "mnd_1", reason },
});
const used = (actionId: string, runs: string[] = []): TimedInput => ({
  type: "mandate.used",
  origin: daemon,
  payload: { mandateId: "mnd_1", actionId, runs },
});

const opening: TimedInput[] = [
  { type: "thread.opened", origin: casey, payload: { threadId: THREAD, owner: "casey" } },
  { type: "message.user", origin: casey, payload: { text: "Run the three items under one approval." } },
  { type: "turn.started", origin: daemon, payload: { turnId: "turn_1", cause: "message", sessionId: "ses_1" } },
  call("call_req", "request_mandate"),
  proposed("act_req", "call_req", "request_mandate", REQUEST),
  approved("act_req"),
  started("act_req"),
];
/** The request approved and carried out: mandate `mnd_1` is active. */
const granting: TimedInput[] = [...opening, granted(), executed("act_req")];
const startCall = (actionId: string, callId: string, workflowId = "ai-sdlc", daemonId?: string): TimedInput[] => [
  call(callId, "start_workflow"),
  proposed(actionId, callId, "start_workflow", { command: { workflowId } }, daemonId),
];
const runCall = (actionId: string, callId: string, tool: string, runId: string): TimedInput[] => [
  call(callId, tool),
  proposed(actionId, callId, tool, { runId }),
];

describe("mandates in the coordinator journal (#1894)", () => {
  it("grants a mandate while an approved request is carried out, and a covered call is decided by it", () => {
    const thread = fold(...granting, ...startCall("act_1", "call_1"), byMandate("act_1"));
    expect(thread.mandates.mnd_1).toMatchObject({
      status: "active",
      approver: "casey",
      credentialId: "cred_casey",
      maxActions: 5,
      actions: ["act_1"],
    });
    // Decided by the mandate, as its approver's earlier approval.
    expect(thread.actions.act_1).toMatchObject({ status: "approved", mandateId: "mnd_1", decidedBy: "casey" });
  });

  it("never grants wider than the request, nor outside its carrying-out, nor for another principal", () => {
    expect(refusal([...opening, granted({ maxActions: 6 })])).toMatch(/wider than the request/);
    expect(
      refusal([...opening, granted({ scope: { tools: ["resume_run"], workflows: [], runs: ["run_old"] } })]),
    ).toMatch(/wider than the request/);
    expect(
      refusal([...opening, granted({ scope: { tools: ["start_workflow"], workflows: ["other"], runs: [] } })]),
    ).toMatch(/wider than the request/);
    expect(refusal([...opening, granted({ expiresAt: "2026-12-11T00:00:30.000Z" })])).toMatch(/wider than the request/);
    expect(refusal([...opening, granted({ summary: "Something else." })])).toMatch(/wider than the request/);
    // Narrower is fine.
    expect(fold(...opening, granted({ maxActions: 2 })).mandates.mnd_1?.maxActions).toBe(2);
    // Only an approved request whose call started.
    expect(refusal(opening.slice(0, -1).concat(granted()))).toMatch(/not an approved request being carried out/);
    expect(refusal([...opening.slice(0, -2), granted()])).toMatch(/not an approved request being carried out/);
    // Only the request's approver, who is the owner; only by the daemon.
    expect(refusal([...opening, granted({ approver: "tyler" })])).toMatch(/request's approver/);
    expect(refusal([...opening, { ...granted(), origin: casey }])).toMatch(/written by the daemon/);
    // Only a mandate request grants one, and only once.
    expect(
      refusal([
        ...granting,
        ...startCall("act_1", "call_1"),
        approved("act_1"),
        started("act_1"),
        granted({ mandateId: "mnd_2", actionId: "act_1" }),
      ]),
    ).toMatch(/is no mandate request/);
    expect(refusal([...opening, granted(), granted({ mandateId: "mnd_2" })])).toMatch(/already granted a mandate/);
  });

  it("gives an uncovered, excluded, expired, over-count or ended call no mandate decision", () => {
    // A workflow the mandate does not name.
    expect(refusal([...granting, ...startCall("act_1", "call_1", "deploy"), byMandate("act_1")])).toMatch(/\(target\)/);
    // A tool it does not list, and tools a mandate never covers.
    expect(refusal([...granting, ...runCall("act_1", "call_1", "resume_run", "run_old"), byMandate("act_1")])).toMatch(
      /\(tool\)/,
    );
    // The one never-covered list (ask-always tools and the mandate request) is refused by name.
    for (const tool of COORDINATOR_MANDATE_NEVER_COVERS)
      expect(refusal([...granting, ...runCall("act_1", "call_1", tool, "run_old"), byMandate("act_1")])).toMatch(
        new RegExp(`a mandate never covers ${tool}`),
      );
    // A linked daemon: the mandate names none.
    expect(
      refusal([...granting, ...startCall("act_1", "call_1", "ai-sdlc", "build-host"), byMandate("act_1")]),
    ).toMatch(/\(daemon\)/);
    // Expired at the decision's own time.
    const late = { ...byMandate("act_1"), at: MANDATE_EXPIRES };
    expect(refusal([...granting, ...startCall("act_1", "call_1"), late])).toMatch(/\(expired\)/);
    // Revoked: the next call is not covered.
    expect(refusal([...granting, ended("revoked"), ...startCall("act_1", "call_1"), byMandate("act_1")])).toMatch(
      /\(ended\)/,
    );
    // A covered call must start before the mandate expires.
    expect(
      refusal([...granting, ...startCall("act_1", "call_1"), byMandate("act_1", "mnd_1", "2026-12-10T12:00:01.000Z")]),
    ).toMatch(/before mandate mnd_1 expires/);
    // Over count: two uses of a two-action mandate, then nothing.
    const two = [...opening, granted({ maxActions: 2 }), executed("act_req")];
    const uses = [
      ...startCall("act_1", "call_1"),
      byMandate("act_1"),
      ...startCall("act_2", "call_2"),
      byMandate("act_2"),
    ];
    expect(fold(...two, ...uses).mandates.mnd_1?.actions).toEqual(["act_1", "act_2"]);
    expect(refusal([...two, ...uses, ...startCall("act_3", "call_3"), byMandate("act_3")])).toMatch(/\(exhausted\)/);
    // A person's card still decides any of them.
    expect(fold(...two, ...uses, ...startCall("act_3", "call_3"), approved("act_3")).actions.act_3?.status).toBe(
      "approved",
    );
  });

  it("records the runs a covered admission started, which its run tools may then act on", () => {
    const admitted = [
      ...granting,
      ...startCall("act_1", "call_1"),
      byMandate("act_1"),
      started("act_1"),
      executed("act_1"),
    ];
    // Not covered before the use records the run.
    expect(refusal([...admitted, ...runCall("act_2", "call_2", "cancel_run", "run_new"), byMandate("act_2")])).toMatch(
      /\(target\)/,
    );
    const thread = fold(
      ...admitted,
      used("act_1", ["run_new"]),
      ...runCall("act_2", "call_2", "cancel_run", "run_new"),
      byMandate("act_2"),
    );
    expect(thread.mandates.mnd_1).toMatchObject({
      startedRuns: ["run_new"],
      actions: ["act_1", "act_2"],
      recorded: ["act_1"],
    });
    // A named run is covered too.
    expect(
      fold(...granting, ...runCall("act_1", "call_1", "message_agent", "run_old"), byMandate("act_1")).actions.act_1
        ?.mandateId,
    ).toBe("mnd_1");
    // A use is recorded once, only for an action the mandate decided and that ran; only an ok admission starts a run.
    expect(refusal([...admitted, used("act_1"), used("act_1")])).toMatch(/already recorded/);
    expect(refusal([...granting, ...startCall("act_1", "call_1"), byMandate("act_1"), used("act_1")])).toMatch(
      /has not been executed/,
    );
    expect(
      refusal([
        ...granting,
        ...startCall("act_1", "call_1"),
        byMandate("act_1"),
        started("act_1"),
        executed("act_1", "failed"),
        used("act_1", ["run_x"]),
      ]),
    ).toMatch(/started no run/);
    expect(
      refusal([
        ...granting,
        ...startCall("act_1", "call_1"),
        approved("act_1"),
        started("act_1"),
        executed("act_1"),
        used("act_1"),
      ]),
    ).toMatch(/not decided by mandate/);
  });

  it("ends a mandate by its owner's revocation or stop, by the daemon's record of an expiry or last use, or by the thread's close", () => {
    expect(fold(...granting, ended("revoked")).mandates.mnd_1).toMatchObject({ status: "ended", endReason: "revoked" });
    expect(fold(...granting, ended("stopped")).mandates.mnd_1?.endReason).toBe("stopped");
    expect(refusal([...granting, ended("revoked", tyler)])).toMatch(/only the thread's owner/);
    expect(refusal([...granting, ended("revoked", daemon)])).toMatch(/only the thread's owner/);
    expect(refusal([...granting, ended("revoked"), ended("revoked")])).toMatch(/already ended/);
    expect(refusal([...granting, ended("expired", daemon)])).toMatch(/holds until/);
    expect(fold(...granting, { ...ended("expired", daemon), at: MANDATE_EXPIRES }).mandates.mnd_1?.endReason).toBe(
      "expired",
    );
    expect(refusal([...granting, ended("exhausted", daemon)])).toMatch(/has uses left/);
    expect(refusal([...granting, ended("expired", casey)])).toMatch(/written by the daemon/);
    const closed = fold(
      ...granting,
      { type: "turn.finished", origin: daemon, payload: { turnId: "turn_1", outcome: "completed" } },
      {
        type: "thread.closed",
        origin: casey,
        payload: {},
      },
    );
    expect(closed.mandates.mnd_1).toMatchObject({ status: "ended", endReason: "thread-closed" });
  });
});

describe("coordinatorMandateCovers (#1894)", () => {
  const mandate: CoordinatorMandate = {
    id: "mnd_1",
    actionId: "act_req",
    approver: "casey",
    credentialId: "cred_casey",
    summary: "s",
    scope: { tools: ["start_workflow", "cancel_run"], workflows: ["ai-sdlc"], runs: [] },
    maxActions: 1,
    grantedAt: "2026-12-10T00:00:00.000Z",
    expiresAt: MANDATE_EXPIRES,
    status: "active",
    actions: [],
    startedRuns: ["run_new"],
  };
  const now = "2026-12-10T01:00:00.000Z";
  it("covers only a listed tool on a named target, here, while active, unexpired and with a use left", () => {
    expect(
      coordinatorMandateCovers(mandate, { tool: "start_workflow", args: { command: { workflowId: "ai-sdlc" } } }, now),
    ).toBeUndefined();
    expect(coordinatorMandateCovers(mandate, { tool: "cancel_run", args: { runId: "run_new" } }, now)).toBeUndefined();
    expect(coordinatorMandateCovers(mandate, { tool: "cancel_run", args: { runId: "run_other" } }, now)).toBe("target");
    expect(coordinatorMandateCovers(mandate, { tool: "start_workflow", args: { command: {} } }, now)).toBe(
      "unreadable",
    );
    expect(coordinatorMandateCovers(mandate, { tool: "start_workflow" }, now)).toBe("unreadable");
    expect(coordinatorMandateCovers(mandate, { tool: "resume_run", args: { runId: "run_new" } }, now)).toBe("tool");
    expect(
      coordinatorMandateCovers(mandate, { tool: "cancel_run", args: { runId: "run_new" }, daemon: "x" }, now),
    ).toBe("daemon");
    expect(coordinatorMandateCovers(mandate, { tool: "cancel_run", args: { runId: "run_new" } }, MANDATE_EXPIRES)).toBe(
      "expired",
    );
    expect(
      coordinatorMandateCovers(
        { ...mandate, actions: ["act_1"] },
        { tool: "cancel_run", args: { runId: "run_new" } },
        now,
      ),
    ).toBe("exhausted");
    expect(
      coordinatorMandateCovers(
        { ...mandate, status: "ended" },
        { tool: "cancel_run", args: { runId: "run_new" } },
        now,
      ),
    ).toBe("ended");
    // A time nobody can read never covers anything.
    expect(coordinatorMandateCovers(mandate, { tool: "cancel_run", args: { runId: "run_new" } }, "soon")).toBe(
      "expired",
    );
    // Even a mandate that somehow lists an excluded tool covers nothing for it.
    const odd = { ...mandate, scope: { ...mandate.scope, tools: ["respond_to_approval"] as never } };
    expect(coordinatorMandateCovers(odd, { tool: "respond_to_approval", args: { runId: "run_new" } }, now)).toBe(
      "tool",
    );
  });

  it("can name only the coverable tools, exact targets that fit them, and nothing it never covers", () => {
    for (const tool of COORDINATOR_MANDATE_NEVER_COVERS) expect(COORDINATOR_MANDATE_TOOLS).not.toContain(tool);
    const ok = CoordinatorMandateRequestSchema.safeParse(REQUEST);
    expect(ok.success).toBe(true);
    const bad = (over: Record<string, unknown>) =>
      CoordinatorMandateRequestSchema.safeParse({ ...REQUEST, ...over }).success;
    expect(bad({ tools: ["respond_to_approval"] })).toBe(false);
    expect(bad({ tools: ["publish_workflow_draft"] })).toBe(false);
    expect(bad({ workflows: ["ai-*"] })).toBe(false);
    expect(bad({ workflows: [] })).toBe(false);
    expect(bad({ tools: ["cancel_run"], workflows: [], runs: [] })).toBe(false);
    expect(bad({ tools: ["cancel_run"], workflows: ["ai-sdlc"], runs: ["run_1"] })).toBe(false);
    expect(bad({ tools: ["start_workflow", "start_workflow"] })).toBe(false);
    expect(bad({ maxActions: 0 })).toBe(false);
    expect(bad({ expiresInMinutes: 7 * 24 * 60 + 1 })).toBe(false);
    expect(bad({ standing: true })).toBe(false);
  });
});
