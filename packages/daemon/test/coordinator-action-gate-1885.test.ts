/**
 * The coordinator's action gate (#1885; incubating flag `coordinator`, ADR 0014), at the service:
 * decisions, the durable order of the action records, execution-time rechecks, expiry, and what a
 * restart reconciles. The gateway is a stand-in that counts the calls it is asked to make, so "made
 * exactly once" is counted, not inferred. A crash is a durable append that throws before it writes,
 * followed by a new service over the same journal, as after a kill.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { FakeClock, OrreryError, type CoordinatorVia, type MutationActor } from "@orrery/core";
import {
  coordinatorActionKey,
  InMemoryCoordinatorJournal,
  type CoordinatorActionEventInput,
  type CoordinatorDurableAppend,
} from "@orrery/store";
import {
  coordinatorDigest,
  CoordinatorDispatchLapsed,
  CoordinatorGateway,
  CoordinatorService,
  type ExecutedAnswer,
} from "../src/coordinator/index.js";
import { OperatorReadModel } from "../src/operator-read-model.js";
import type { Principal } from "../src/auth/principal.js";

beforeEach(() => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "coordinator");
  vi.stubEnv("ORRERY_INCUBATING", "");
});
afterEach(() => vi.unstubAllEnvs());

const THREAD = "thr_01M4MA2C7QZ8Y5D3N0K6WXR4TB";
const OWNER: MutationActor = { principalId: "laptop", credentialId: "cred_owner" };
const ARGS = { runId: "run-gate", reason: "stop it" };
const DIGEST = coordinatorDigest(ARGS);

/** A journal whose durable append of one key "crashes": it throws before anything is written. */
class CrashingJournal extends InMemoryCoordinatorJournal {
  crashOn: string | undefined;
  override async appendDurable(
    threadId: string,
    input: CoordinatorActionEventInput,
  ): Promise<CoordinatorDurableAppend> {
    if (this.crashOn !== undefined && coordinatorActionKey(input) === this.crashOn)
      throw new Error(`crashed before ${this.crashOn}`);
    return super.appendDurable(threadId, input);
  }
}

interface Gate {
  calls: { approver: MutationActor; tool: string; args: unknown; via: CoordinatorVia }[];
  /** Whether the decider may decide / the approver may act, asked each time. */
  allowed: (actor: MutationActor) => boolean;
  /** What the call answers; by default ok with a receipt. */
  answer?: (via: CoordinatorVia) => ExecutedAnswer;
}

/** The gateway's two action seams, with the execution-time recheck the real one makes. */
function gateway(gate: Gate): CoordinatorGateway {
  return {
    mayDecide: (actor: MutationActor) => gate.allowed(actor),
    execute: async (approver: MutationActor, tool: string, args: unknown, via: CoordinatorVia) => {
      if (!gate.allowed(approver))
        return {
          outcome: "failed",
          made: false,
          refs: [],
          receipt: `coordinator:${via.action}`,
          code: "AUTH_FORBIDDEN",
        };
      gate.calls.push({ approver, tool, args, via });
      return (
        gate.answer?.(via) ?? {
          outcome: "ok",
          made: true,
          refs: ["run-gate"],
          receipt: "op_1",
          resultDigest: coordinatorDigest({ runId: "run-gate" }),
        }
      );
    },
    list: async () => [],
    call: async () => ({ outcome: "denied", code: "NOT_SUPPORTED", refs: [] }),
    holds: () => true,
  } as unknown as CoordinatorGateway;
}

function service(journal: InMemoryCoordinatorJournal, gate: Gate, clock: FakeClock) {
  return new CoordinatorService({
    journal,
    gateway: gateway(gate),
    config: () => ({ maxLiveSessions: 1, idleCloseMinutes: 10 }),
    clock,
    executeWithinMs: 60_000,
  });
}

/** A thread whose agent asked for `cancel_run`, proposed as `act_1` and answered `waiting`. */
async function proposed(journal: InMemoryCoordinatorJournal, clock: FakeClock, expiresInMs = 24 * 3_600_000) {
  await journal.append(THREAD, {
    type: "thread.opened",
    origin: { kind: "person", principal: "laptop" },
    payload: { threadId: THREAD, owner: "laptop" },
  });
  await journal.append(THREAD, {
    type: "message.user",
    origin: { kind: "person", principal: "laptop" },
    payload: { text: "stop run-gate" },
  });
  await journal.append(THREAD, {
    type: "turn.started",
    origin: { kind: "daemon" },
    payload: { turnId: "turn_1", cause: "message", sessionId: "sess_1" },
  });
  await journal.append(THREAD, {
    type: "tool.called",
    origin: { kind: "agent", sessionId: "sess_1" },
    payload: { turnId: "turn_1", callId: "call_1", tool: "cancel_run", argsDigest: DIGEST },
  });
  await journal.appendDurable(THREAD, {
    type: "action.proposed",
    origin: { kind: "daemon" },
    payload: {
      actionId: "act_1",
      callId: "call_1",
      tool: "cancel_run",
      effect: "mutate",
      argsDigest: DIGEST,
      args: ARGS,
      expiresAt: new Date(clock.now() + expiresInMs).toISOString(),
    },
  });
  await journal.append(THREAD, {
    type: "tool.result",
    origin: { kind: "daemon" },
    payload: { callId: "call_1", outcome: "waiting" },
  });
  await journal.append(THREAD, {
    type: "turn.finished",
    origin: { kind: "daemon" },
    payload: { turnId: "turn_1", outcome: "waiting" },
  });
}

async function refusal(promise: Promise<unknown>): Promise<{ code: string | undefined; reason: unknown }> {
  try {
    await promise;
  } catch (error) {
    const e = error as { code?: string; details?: { reason?: unknown } };
    return { code: e.code, reason: e.details?.reason };
  }
  throw new Error("expected a refusal");
}

const approve = (argsDigest = DIGEST) =>
  ({ threadId: THREAD, actionId: "act_1", decision: "approve", argsDigest }) as const;

describe("the action gate at the service (#1885)", () => {
  it("makes an approved call once, as the approver, after the approval and its start are durable", async () => {
    const clock = new FakeClock(Date.UTC(2026, 11, 11));
    const journal = new CrashingJournal({ clock });
    await proposed(journal, clock);
    const gate: Gate = { calls: [], allowed: () => true };
    const svc = service(journal, gate, clock);
    const decided = await svc.actionsDecide(approve(), OWNER);
    expect(decided.action).toMatchObject({
      status: "executed",
      outcome: "ok",
      receipt: "op_1",
      decidedBy: "laptop",
      idempotencyKey: "coordinator:act_1",
      args: ARGS,
    });
    expect(gate.calls).toEqual([
      { approver: OWNER, tool: "cancel_run", args: ARGS, via: { coordinator: THREAD, action: "act_1" } },
    ]);
    // Flushed, in order, before the next step: the approval, the start, then the outcome.
    expect(journal.flushed).toEqual([
      "act_1/action.proposed",
      "act_1/action.decided/approved",
      "act_1/action.started",
      "act_1/action.executed",
    ]);
    const types = (await journal.read(THREAD)).map((e) => e.type);
    expect(types.slice(-4)).toEqual(["action.decided", "action.started", "action.executed", "tool.result"]);
    const thread = (await journal.state(THREAD)).thread!;
    expect(thread.toolCalls.call_1!.result).toMatchObject({ outcome: "ok", refs: ["run-gate"] });
    // A second decision, and a sweep, make nothing again.
    expect(await refusal(svc.actionsDecide(approve(), OWNER))).toMatchObject({ reason: "not-pending" });
    await svc.sweep();
    expect(gate.calls).toHaveLength(1);
    await svc.shutdown();
  });

  it("two decisions at once make one call", async () => {
    const clock = new FakeClock(Date.UTC(2026, 11, 11));
    const journal = new CrashingJournal({ clock });
    await proposed(journal, clock);
    const gate: Gate = { calls: [], allowed: () => true };
    const svc = service(journal, gate, clock);
    const both = await Promise.allSettled([svc.actionsDecide(approve(), OWNER), svc.actionsDecide(approve(), OWNER)]);
    expect(both.map((r) => r.status).sort()).toEqual(["fulfilled", "rejected"]);
    expect(gate.calls).toHaveLength(1);
    await svc.shutdown();
  });

  it("refuses an approval of other arguments, a decider without the method's permission, and another principal, recording nothing", async () => {
    const clock = new FakeClock(Date.UTC(2026, 11, 11));
    const journal = new CrashingJournal({ clock });
    await proposed(journal, clock);
    const gate: Gate = { calls: [], allowed: (actor) => actor.credentialId === "cred_owner" };
    const svc = service(journal, gate, clock);
    const before = (await journal.read(THREAD)).length;
    expect(await refusal(svc.actionsDecide(approve(coordinatorDigest({ runId: "run-parent" })), OWNER))).toMatchObject({
      code: "COORDINATOR_INVALID",
      reason: "args-changed",
    });
    // The same person through a credential that lacks the method's permission.
    expect(await refusal(svc.actionsDecide(approve(), { principalId: "laptop", credentialId: "cred_viewer" }))).toEqual(
      { code: "AUTH_FORBIDDEN", reason: undefined },
    );
    // Another principal does not see the thread at all.
    expect(
      await refusal(svc.actionsDecide(approve(), { principalId: "desk", credentialId: "cred_owner" })),
    ).toMatchObject({ code: "COORDINATOR_INVALID", reason: "not-found" });
    expect((await journal.read(THREAD)).length).toBe(before);
    expect(gate.calls).toEqual([]);
    await svc.shutdown();
  });

  it("checks the approver's authority again when the call is made, and records a refusal there as failed", async () => {
    const clock = new FakeClock(Date.UTC(2026, 11, 11));
    const journal = new CrashingJournal({ clock });
    await proposed(journal, clock);
    // Allowed at the decision, refused when the call is made (revoked in between).
    let asked = 0;
    const gate: Gate = { calls: [], allowed: () => asked++ === 0 };
    const svc = service(journal, gate, clock);
    const decided = await svc.actionsDecide(approve(), OWNER);
    expect(decided.action).toMatchObject({ status: "executed", outcome: "failed", code: "AUTH_FORBIDDEN" });
    expect(gate.calls).toEqual([]);
    expect((await journal.state(THREAD)).thread!.toolCalls.call_1!.result).toMatchObject({
      outcome: "error",
      code: "AUTH_FORBIDDEN",
    });
    await svc.shutdown();
  });

  it("returns a denial to the agent as the call's result, with the person's note", async () => {
    const clock = new FakeClock(Date.UTC(2026, 11, 11));
    const journal = new CrashingJournal({ clock });
    await proposed(journal, clock);
    const gate: Gate = { calls: [], allowed: () => true };
    const svc = service(journal, gate, clock);
    const denied = await svc.actionsDecide(
      { threadId: THREAD, actionId: "act_1", decision: "deny", note: "not tonight" },
      OWNER,
    );
    expect(denied.action).toMatchObject({ status: "denied", note: "not tonight", decidedBy: "laptop" });
    expect((await journal.state(THREAD)).thread!.toolCalls.call_1!.result).toMatchObject({
      outcome: "denied",
      code: "denied",
    });
    expect(gate.calls).toEqual([]);
    await svc.shutdown();
  });

  it("expires an undecided action into expired, never a yes, compared as instants", async () => {
    const clock = new FakeClock(Date.UTC(2026, 11, 11));
    const journal = new CrashingJournal({ clock });
    await proposed(journal, clock, 60_000);
    const gate: Gate = { calls: [], allowed: () => true };
    const svc = service(journal, gate, clock);
    clock.advance(59_999);
    await svc.sweep();
    expect((await journal.state(THREAD)).thread!.actions.act_1!.status).toBe("proposed");
    clock.advance(1);
    // At the deadline: refused as expired, and recorded so by the refusal itself.
    expect(await refusal(svc.actionsDecide(approve(), OWNER))).toMatchObject({ reason: "expired" });
    const thread = (await journal.state(THREAD)).thread!;
    expect(thread.actions.act_1).toMatchObject({ status: "expired" });
    expect(thread.actions.act_1!.decidedBy).toBeUndefined();
    expect(thread.toolCalls.call_1!.result).toMatchObject({ outcome: "denied", code: "expired" });
    expect(gate.calls).toEqual([]);
    await svc.shutdown();
  });
});

describe("restart reconciliation (#1885, ADR 0014 acceptance requirement 6)", () => {
  it("a crash between the approval and the call: nothing is made after the restart, and the approval lapses", async () => {
    const clock = new FakeClock(Date.UTC(2026, 11, 11));
    const journal = new CrashingJournal({ clock });
    await proposed(journal, clock);
    const gate: Gate = { calls: [], allowed: () => true };
    journal.crashOn = "act_1/action.started";
    const first = service(journal, gate, clock);
    await first.actionsDecide(approve(), OWNER);
    // The approval is durable; the call never started, so it was never made.
    expect(gate.calls).toEqual([]);
    expect((await journal.state(THREAD)).thread!.actions.act_1).toMatchObject({ status: "approved" });
    expect((await journal.state(THREAD)).thread!.actions.act_1!.startedAt).toBeUndefined();

    journal.crashOn = undefined;
    const second = service(journal, gate, clock);
    await second.ready;
    await second.sweep();
    expect(gate.calls).toEqual([]);
    // Not made by itself, and not lapsed before its execution deadline.
    expect((await journal.state(THREAD)).thread!.actions.act_1!.status).toBe("approved");
    clock.advance(60_000);
    await second.sweep();
    const thread = (await journal.state(THREAD)).thread!;
    expect(thread.actions.act_1).toMatchObject({ status: "expired", decidedBy: "laptop" });
    expect(thread.actions.act_1!.lapsedAt).toBeDefined();
    expect(thread.toolCalls.call_1!.result).toMatchObject({ outcome: "denied", code: "lapsed" });
    expect(gate.calls).toEqual([]);
    await first.shutdown();
    await second.shutdown();
  });

  it("a crash between the call and action.executed: recorded unknown under its key, never made again", async () => {
    const clock = new FakeClock(Date.UTC(2026, 11, 11));
    const journal = new CrashingJournal({ clock });
    await proposed(journal, clock);
    const gate: Gate = { calls: [], allowed: () => true };
    journal.crashOn = "act_1/action.executed";
    const first = service(journal, gate, clock);
    await first.actionsDecide(approve(), OWNER);
    expect(gate.calls).toHaveLength(1);
    expect((await journal.state(THREAD)).thread!.actions.act_1).toMatchObject({
      status: "approved",
      idempotencyKey: "coordinator:act_1",
    });

    journal.crashOn = undefined;
    for (let restart = 0; restart < 2; restart++) {
      const again = service(journal, gate, clock);
      await again.ready;
      clock.advance(120_000);
      await again.sweep();
      await again.shutdown();
    }
    const thread = (await journal.state(THREAD)).thread!;
    expect(thread.actions.act_1).toMatchObject({
      status: "executed",
      outcome: "unknown",
      receipt: "coordinator:act_1",
      code: "no-receipt",
    });
    expect(thread.toolCalls.call_1!.result).toMatchObject({ outcome: "error", code: "outcome-unknown" });
    // Made once, before the crash; never again, by either restart.
    expect(gate.calls).toHaveLength(1);
    expect((await journal.read(THREAD)).filter((e) => e.type === "action.executed")).toHaveLength(1);
    await first.shutdown();
  });

  it("a crash after action.executed but before the call's result: the result follows from the record", async () => {
    const clock = new FakeClock(Date.UTC(2026, 11, 11));
    const journal = new CrashingJournal({ clock });
    await proposed(journal, clock);
    const gate: Gate = { calls: [], allowed: () => true };
    const first = service(journal, gate, clock);
    // The tool.result after the execution record is lost.
    const append = journal.append.bind(journal);
    const spy = vi.spyOn(journal, "append").mockImplementation(async (threadId, input) => {
      if (input.type === "tool.result" && input.payload.outcome === "ok") throw new Error("crashed");
      return append(threadId, input);
    });
    await first.actionsDecide(approve(), OWNER);
    spy.mockRestore();
    expect((await journal.state(THREAD)).thread!.toolCalls.call_1!.result!.outcome).toBe("waiting");
    const second = service(journal, gate, clock);
    await second.ready;
    expect((await journal.state(THREAD)).thread!.toolCalls.call_1!.result).toMatchObject({ outcome: "ok" });
    expect(gate.calls).toHaveLength(1);
    await first.shutdown();
    await second.shutdown();
  });

  it("an action proposed before a restart can still be decided after it, once", async () => {
    const clock = new FakeClock(Date.UTC(2026, 11, 11));
    const journal = new CrashingJournal({ clock });
    await proposed(journal, clock);
    const gate: Gate = { calls: [], allowed: () => true };
    const second = service(journal, gate, clock);
    await second.ready;
    expect((await second.actionsList({ threadId: THREAD, limit: 50 }, OWNER)).actions).toEqual([
      expect.objectContaining({ id: "act_1", status: "proposed", args: ARGS, argsDigest: DIGEST, threadId: THREAD }),
    ]);
    // Another principal lists none of it, and cannot name the thread.
    expect((await second.actionsList({ limit: 50 }, { principalId: "desk" })).actions).toEqual([]);
    await expect(second.actionsList({ threadId: THREAD, limit: 50 }, { principalId: "desk" })).rejects.toBeInstanceOf(
      OrreryError,
    );
    await second.actionsDecide(approve(), OWNER);
    expect(gate.calls).toHaveLength(1);
    await second.shutdown();
  });
});

describe("the gateway's action seams (#1885)", () => {
  const target = {
    workspaceId: "a05d4634-3cb0-451c-b0ba-6255ac03bf89",
    instanceId: "030ed95f-f03c-49c0-a3ae-8c932c508311",
  };
  const principal: Principal = {
    id: "laptop",
    kind: "credential",
    credentialId: "cred_owner",
    scope: { runs: "all", workflows: "*" },
    permissions: new Set(["runs.read", "artifacts.read", "workflows.read", "plan.read", "agents.read"]),
  };
  /** A gateway over a discovery and an input list; `act` says whether the person may act now. */
  function real(options: { permissionAsks?: string[]; act?: () => boolean }) {
    const made: { method: string; params: unknown; via: CoordinatorVia }[] = [];
    const reads = new OperatorReadModel({
      target,
      orreryVersion: "test",
      protocol: { major: 2, minor: 85 },
      current: async () => principal,
      allowsRun: async () => true,
      collections: {},
      operations: () => ["operator.discover", "operator.page", "inputs.list"],
    });
    const g = new CoordinatorGateway({
      invoke: async (_actor, method) => {
        if (method === "operator.discover") return reads.discover();
        if (method === "inputs.list")
          return {
            inputs: (options.permissionAsks ?? []).map((id) => ({
              id,
              kind: "permission",
              question: "Run the tests?",
              options: [{ id: "allow", label: "Allow" }],
              context: {},
              runId: "run-gate",
              runName: "gate",
              stepRunId: "s1",
              requestedAt: new Date(0).toISOString(),
              waitingMs: 0,
              artifacts: [],
            })),
            waiting: 0,
            asOf: new Date(0).toISOString(),
          };
        throw new OrreryError("NOT_SUPPORTED", method);
      },
      approvals: () => ({ read: "allow", message: "ask", mutate: "ask", run: "ask" }),
      mayAct: () => options.act?.() ?? true,
      execute: async (_approver, method, params, via) => {
        made.push({ method, params, via });
        return { runId: "run-gate", requestId: "req_1", asOf: new Date().toISOString() };
      },
    });
    return { g, made };
  }
  const answer = {
    decision: {
      lifetime: "durable",
      runId: "run-gate",
      stepRunId: "s1",
      requestId: "req_1",
      optionId: "yes",
      resume: false,
    },
  };
  const via: CoordinatorVia = { coordinator: THREAD, action: "act_9" };

  it("never proposes or makes an answer to a permission ask, read from the daemon's own record", async () => {
    const { g, made } = real({ permissionAsks: ["req_1"] });
    expect(await g.call(OWNER, "respond_to_approval", answer)).toMatchObject({
      outcome: "denied",
      code: "AUTH_FORBIDDEN",
      refs: ["orrery://gate/req_1"],
    });
    expect(await g.execute(OWNER, "respond_to_approval", answer, via, () => true)).toMatchObject({
      outcome: "failed",
      made: false,
      code: "AUTH_FORBIDDEN",
    });
    expect(made).toEqual([]);
  });

  it("gates a change instead of making it, and makes it later only with the daemon's target and key", async () => {
    const { g, made } = real({});
    const cancel = { runId: "run-gate", reason: "stale" };
    expect(await g.call(OWNER, "cancel_run", cancel)).toEqual({
      outcome: "gated",
      tool: "cancel_run",
      effect: "mutate",
      method: "operator.cancel",
    });
    expect(made).toEqual([]);
    const done = await g.execute(OWNER, "cancel_run", cancel, via, () => true);
    expect(done).toMatchObject({ outcome: "ok", made: true, receipt: "run-gate" });
    expect(made).toEqual([{ method: "operator.cancel", params: { ...cancel, target }, via }]);
  });

  it("refuses the call when the approver may no longer act, before reaching the method", async () => {
    let allowed = true;
    const { g, made } = real({ act: () => allowed });
    expect((await g.call(OWNER, "cancel_run", { runId: "run-gate" })).outcome).toBe("gated");
    allowed = false;
    expect(g.mayDecide(OWNER, "cancel_run")).toBe(false);
    expect(await g.execute(OWNER, "cancel_run", { runId: "run-gate" }, via, () => true)).toMatchObject({
      outcome: "failed",
      made: false,
      code: "AUTH_FORBIDDEN",
    });
    expect(made).toEqual([]);
  });
});

describe("the approval deadline at dispatch, and a malformed receipt (#1885, review)", () => {
  const target = {
    workspaceId: "a05d4634-3cb0-451c-b0ba-6255ac03bf89",
    instanceId: "030ed95f-f03c-49c0-a3ae-8c932c508311",
  };
  const principal: Principal = {
    id: "laptop",
    kind: "credential",
    credentialId: "cred_owner",
    scope: { runs: "all", workflows: "*" },
    permissions: new Set(["runs.read", "artifacts.read", "workflows.read", "plan.read", "agents.read"]),
  };

  /**
   * The real gateway over a synthetic daemon. `discoverDelay` runs inside `operator.discover` (a slow
   * discovery); `dispatchDelay` runs inside the guarded dispatch, before it asks `due` the way the
   * daemon's table does, immediately before the handler. `handler` counts the effects and answers.
   */
  function synthetic(options: {
    discoverDelay?: () => Promise<void>;
    dispatchDelay?: () => Promise<void>;
    answer?: unknown;
  }) {
    const handled: { method: string; params: unknown; via: CoordinatorVia }[] = [];
    const reads = new OperatorReadModel({
      target,
      orreryVersion: "test",
      protocol: { major: 2, minor: 85 },
      current: async () => principal,
      allowsRun: async () => true,
      collections: {},
      operations: () => ["operator.discover", "operator.page", "inputs.list"],
    });
    const g = new CoordinatorGateway({
      invoke: async (_actor, method) => {
        if (method === "operator.discover") {
          await options.discoverDelay?.();
          return reads.discover();
        }
        throw new OrreryError("NOT_SUPPORTED", method);
      },
      approvals: () => ({ read: "allow", message: "ask", mutate: "ask", run: "ask" }),
      mayAct: () => true,
      execute: async (_approver, method, params, via, due) => {
        await options.dispatchDelay?.();
        if (!due()) throw new CoordinatorDispatchLapsed();
        handled.push({ method, params, via });
        return options.answer ?? { runId: "run-gate", operationId: "op_7", asOf: new Date().toISOString() };
      },
    });
    return { g, handled };
  }

  function over(journal: InMemoryCoordinatorJournal, g: CoordinatorGateway, clock: FakeClock) {
    return new CoordinatorService({
      journal,
      gateway: g,
      config: () => ({ maxLiveSessions: 1, idleCloseMinutes: 10 }),
      clock,
      executeWithinMs: 60_000,
    });
  }

  it("refuses an approval whose executeBy passes during a slow discovery, recording that no effect was attempted", async () => {
    const clock = new FakeClock(Date.UTC(2026, 11, 11));
    const journal = new CrashingJournal({ clock });
    await proposed(journal, clock);
    let slow = false;
    const { g, handled } = synthetic({
      // The approval is checked in time; the discovery the call waits on then takes past executeBy.
      discoverDelay: async () => {
        if (slow) clock.advance(60_000);
      },
    });
    const svc = over(journal, g, clock);
    slow = true;
    const decided = await svc.actionsDecide(approve(), OWNER);
    expect(handled).toEqual([]);
    expect(decided.action).toMatchObject({
      status: "executed",
      outcome: "failed",
      code: "lapsed",
      attempted: false,
      idempotencyKey: "coordinator:act_1",
    });
    expect((await journal.state(THREAD)).thread!.toolCalls.call_1!.result).toMatchObject({
      outcome: "error",
      code: "lapsed",
      refs: [],
    });
    await svc.sweep();
    expect(handled).toEqual([]);
    await svc.shutdown();
  });

  it("refuses inside the guarded dispatch when executeBy passes after the gateway's own checks", async () => {
    const clock = new FakeClock(Date.UTC(2026, 11, 11));
    const journal = new CrashingJournal({ clock });
    await proposed(journal, clock);
    const { g, handled } = synthetic({ dispatchDelay: async () => clock.advance(60_000) });
    const svc = over(journal, g, clock);
    const decided = await svc.actionsDecide(approve(), OWNER);
    expect(handled).toEqual([]);
    expect(decided.action).toMatchObject({ status: "executed", outcome: "failed", code: "lapsed", attempted: false });
    await svc.shutdown();
  });

  it("makes the call when it is dispatched just before executeBy, as an instant", async () => {
    const clock = new FakeClock(Date.UTC(2026, 11, 11));
    const journal = new CrashingJournal({ clock });
    await proposed(journal, clock);
    const { g, handled } = synthetic({ dispatchDelay: async () => clock.advance(59_999) });
    const svc = over(journal, g, clock);
    const decided = await svc.actionsDecide(approve(), OWNER);
    expect(handled).toHaveLength(1);
    expect(decided.action).toMatchObject({ status: "executed", outcome: "ok", receipt: "op_7", attempted: true });
    await svc.shutdown();
  });

  it("records a malformed receipt as an unconfirmed outcome, never ok, and never makes the call again", async () => {
    const clock = new FakeClock(Date.UTC(2026, 11, 11));
    const journal = new CrashingJournal({ clock });
    await proposed(journal, clock);
    const { g, handled } = synthetic({ answer: { runId: 42, operationId: "op_forged" } });
    const svc = over(journal, g, clock);
    const decided = await svc.actionsDecide(approve(), OWNER);
    expect(handled).toHaveLength(1);
    expect(decided.action).toMatchObject({
      status: "executed",
      outcome: "unknown",
      code: "receipt-malformed",
      attempted: true,
      // The key it was made under, not an identifier read out of an answer nobody could verify.
      receipt: "coordinator:act_1",
    });
    const call = (await journal.state(THREAD)).thread!.toolCalls.call_1!.result!;
    expect(call).toMatchObject({ outcome: "error", code: "outcome-unknown", refs: [] });
    expect(call.resultDigest).toBeUndefined();
    // Neither a second decision, a sweep nor a restart makes it again.
    expect(await refusal(svc.actionsDecide(approve(), OWNER))).toMatchObject({ reason: "not-pending" });
    await svc.sweep();
    const again = over(journal, g, clock);
    await again.ready;
    clock.advance(120_000);
    await again.sweep();
    expect(handled).toHaveLength(1);
    expect((await journal.read(THREAD)).filter((e) => e.type === "action.executed")).toHaveLength(1);
    await svc.shutdown();
    await again.shutdown();
  });

  it("the gateway answers a malformed receipt unknown and a lapsed dispatch not made", async () => {
    const malformed = synthetic({ answer: "not a receipt" });
    expect(
      await malformed.g.execute(
        OWNER,
        "cancel_run",
        { runId: "run-gate" },
        { coordinator: THREAD, action: "act_9" },
        () => true,
      ),
    ).toEqual({
      outcome: "unknown",
      made: true,
      refs: [],
      receipt: "coordinator:act_9",
      code: "receipt-malformed",
      message: expect.any(String),
    });
    const lapsed = synthetic({});
    expect(
      await lapsed.g.execute(
        OWNER,
        "cancel_run",
        { runId: "run-gate" },
        { coordinator: THREAD, action: "act_9" },
        () => false,
      ),
    ).toMatchObject({ outcome: "failed", made: false, code: "lapsed" });
    expect(lapsed.handled).toEqual([]);
  });

  it("the journal refuses an unattempted call recorded as anything but failed", async () => {
    const clock = new FakeClock(Date.UTC(2026, 11, 11));
    const journal = new CrashingJournal({ clock });
    await proposed(journal, clock);
    await journal.appendDurable(THREAD, {
      type: "action.decided",
      origin: { kind: "person", principal: "laptop" },
      payload: {
        actionId: "act_1",
        decision: "approved",
        argsDigest: DIGEST,
        executeBy: new Date(clock.now() + 60_000).toISOString(),
      },
    });
    const started = await journal.appendDurable(THREAD, {
      type: "action.started",
      origin: { kind: "daemon" },
      payload: { actionId: "act_1", idempotencyKey: "coordinator:act_1" },
    });
    await expect(
      journal.appendDurable(THREAD, {
        type: "action.executed",
        origin: { kind: "daemon" },
        payload: { actionId: "act_1", startedAt: started.event.at, outcome: "ok", attempted: false },
      }),
    ).rejects.toBeInstanceOf(OrreryError);
  });
});
