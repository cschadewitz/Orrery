// Watches, wake-up turns and notifications in the coordinator journal (#1895, C3.5): who may set a
// watch and when, what fires it, the turns it may start, what such a turn may never do, the rate
// limits, and that a watch ends with its thread.
import { describe, expect, it } from "vitest";
import {
  COORDINATOR_DAEMON_CLOSING,
  COORDINATOR_NOTIFICATIONS_PER_HOUR,
  COORDINATOR_WAKEUPS_PER_HOUR,
  COORDINATOR_WATCH_TELLS_MAX,
  COORDINATOR_WATCHES_ACTIVE_MAX,
  CoordinatorEventSchema,
  CoordinatorNotifyUserArgsSchema,
  CoordinatorWatchRunArgsSchema,
  OrreryError,
  coordinatorPendingFires,
  reduceCoordinatorThread,
  type CoordinatorEvent,
  type CoordinatorEventInput,
  type CoordinatorOrigin,
} from "../src/index.js";

const THREAD = "thr_01JF0000000000000000000000";
const casey: CoordinatorOrigin = { kind: "person", principal: "casey" };
const agent: CoordinatorOrigin = { kind: "agent", agentId: "claude", sessionId: "ses_1" };
const daemon: CoordinatorOrigin = { kind: "daemon" };
const DIGEST = `sha256:${"a".repeat(64)}`;
const T0 = Date.UTC(2026, 11, 10, 0, 0, 0);

type TimedInput = CoordinatorEventInput & { at?: string };
/** Events one second apart from T0 unless pinned. */
function journal(inputs: readonly TimedInput[]): CoordinatorEvent[] {
  return inputs.map((input, i) =>
    CoordinatorEventSchema.parse({
      ...input,
      id: `cev_${i}`,
      seq: i,
      at: input.at ?? new Date(T0 + i * 1000).toISOString(),
    }),
  );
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

const opened: TimedInput = { type: "thread.opened", origin: casey, payload: { threadId: THREAD, owner: "casey" } };
const started = (turnId: string, cause: "message" | "watch" = "message", fires?: string[]): TimedInput => ({
  type: "turn.started",
  origin: daemon,
  payload: { turnId, cause, sessionId: "ses_1", ...(fires ? { fires } : {}) },
});
const finished = (turnId: string): TimedInput => ({
  type: "turn.finished",
  origin: daemon,
  payload: { turnId, outcome: "completed" },
});
const called = (turnId: string, callId: string, tool: string): TimedInput => ({
  type: "tool.called",
  origin: agent,
  payload: { turnId, callId, tool, argsDigest: DIGEST, refs: [] },
});
const answered = (callId: string, outcome: "ok" | "denied" | "waiting" = "ok"): TimedInput => ({
  type: "tool.result",
  origin: daemon,
  payload: { callId, outcome, refs: [] },
});
const set = (
  watchId: string,
  callId: string,
  turnId = "turn_1",
  extra: Partial<{
    runId: string;
    until: ("finished" | "needs-attention" | "step-change")[];
    maxFires: number;
    expiresAt: string;
  }> = {},
): TimedInput => ({
  type: "watch.set",
  origin: daemon,
  payload: {
    watchId,
    callId,
    turnId,
    runId: extra.runId ?? "run_a",
    until: extra.until ?? ["finished", "step-change"],
    credentialId: "cred_1",
    after: 4,
    maxFires: extra.maxFires ?? 50,
    expiresAt: extra.expiresAt ?? new Date(T0 + 3_600_000).toISOString(),
  },
});
const fired = (
  watchId: string,
  fireId: string,
  eventSeq: number,
  condition: "finished" | "needs-attention" | "step-change" = "finished",
): TimedInput => ({
  type: "watch.fired",
  origin: daemon,
  payload: { watchId, fireId, eventSeq, condition, event: "run.completed", detail: "success" },
});
const ended = (
  watchId: string,
  reason: "off" | "run-finished" | "authority" | "expired" | "exhausted",
): TimedInput => ({
  type: "watch.ended",
  origin: daemon,
  payload: { watchId, reason },
});
/** A thread with one watch on run_a, set in a person's turn that has ended. */
const watching = [
  opened,
  { type: "message.user", origin: casey, payload: { text: "tell me when run_a is done" } } as TimedInput,
  started("turn_1"),
  called("turn_1", "call_w", "watch_run"),
  set("wch_1", "call_w"),
  answered("call_w"),
  finished("turn_1"),
];

describe("watch_run and notify_user arguments", () => {
  it("names conditions or off, never both, and exact run ids", () => {
    expect(CoordinatorWatchRunArgsSchema.safeParse({ runId: "run_a", until: ["finished"] }).success).toBe(true);
    expect(CoordinatorWatchRunArgsSchema.safeParse({ runId: "run_a", off: true }).success).toBe(true);
    expect(CoordinatorWatchRunArgsSchema.safeParse({ runId: "run_a" }).success).toBe(false);
    expect(CoordinatorWatchRunArgsSchema.safeParse({ runId: "run_a", off: true, until: ["finished"] }).success).toBe(
      false,
    );
    expect(CoordinatorWatchRunArgsSchema.safeParse({ runId: "run_*", until: ["finished"] }).success).toBe(false);
    expect(CoordinatorWatchRunArgsSchema.safeParse({ runId: "run_a", until: ["finished", "finished"] }).success).toBe(
      false,
    );
    expect(
      CoordinatorWatchRunArgsSchema.safeParse({ runId: "run_a", until: ["finished"], expiresInMinutes: 24 * 60 + 1 })
        .success,
    ).toBe(false);
  });

  it("keeps a notification to a one-line title, a bounded body and an id-only link, with nothing to answer", () => {
    expect(
      CoordinatorNotifyUserArgsSchema.safeParse({ title: "Run done", link: { kind: "run", id: "run_a" } }).success,
    ).toBe(true);
    expect(CoordinatorNotifyUserArgsSchema.safeParse({ title: "two\nlines" }).success).toBe(false);
    expect(CoordinatorNotifyUserArgsSchema.safeParse({ title: "x", body: "y".repeat(2001) }).success).toBe(false);
    expect(CoordinatorNotifyUserArgsSchema.safeParse({ title: "x", link: { kind: "step", id: "s_1" } }).success).toBe(
      false,
    );
    expect(
      CoordinatorNotifyUserArgsSchema.safeParse({ title: "x", link: { kind: "step", id: "s_1", runId: "run_a" } })
        .success,
    ).toBe(true);
    // No field carries a choice or an approval.
    expect(CoordinatorNotifyUserArgsSchema.safeParse({ title: "x", actions: ["approve"] }).success).toBe(false);
  });
});

describe("watches in the journal (#1895)", () => {
  it("folds a watch set in a person's turn, owned by the thread's owner", () => {
    const thread = fold(...watching);
    expect(thread.watches.wch_1).toMatchObject({
      runId: "run_a",
      owner: "casey",
      credentialId: "cred_1",
      status: "active",
      cursor: 4,
      fires: [],
    });
  });

  it("sets a watch only for a watch_run call of the running turn a person started, within the limits", () => {
    expect(refusal([opened, started("turn_1"), called("turn_1", "call_x", "get_run"), set("wch_1", "call_x")])).toMatch(
      /was to get_run/,
    );
    expect(refusal([...watching, set("wch_2", "call_w")])).toMatch(/not the running turn/);
    // Not in a watch's own turn.
    expect(
      refusal([
        ...watching,
        fired("wch_1", "fire_1", 5, "step-change"),
        started("turn_2", "watch", ["fire_1"]),
        called("turn_2", "call_v", "watch_run"),
        set("wch_2", "call_v", "turn_2", { runId: "run_b" }),
      ]),
    ).toMatch(/only a turn a person started sets a watch/);
    // One active watch per run, and a bounded lifetime.
    const again = [started("turn_2"), called("turn_2", "call_v", "watch_run")];
    expect(refusal([...watching, ...again, set("wch_2", "call_v", "turn_2")])).toMatch(/already watched/);
    expect(
      refusal([
        ...watching,
        ...again,
        set("wch_2", "call_v", "turn_2", { runId: "run_b", expiresAt: new Date(T0 + 2 * 86_400_000).toISOString() }),
      ]),
    ).toMatch(/lasts at most/);
    const many: TimedInput[] = [opened, started("turn_1")];
    for (let i = 0; i <= COORDINATOR_WATCHES_ACTIVE_MAX; i++)
      many.push(
        called("turn_1", `call_${i}`, "watch_run"),
        set(`wch_${i}`, `call_${i}`, "turn_1", { runId: `run_${i}` }),
      );
    expect(refusal(many)).toMatch(/at most 8 active watches/);
  });

  it("fires for a condition it watches, once per run-log event and in order, until it ends or expires", () => {
    const thread = fold(...watching, fired("wch_1", "fire_1", 5, "step-change"), fired("wch_1", "fire_2", 9));
    expect(thread.watches.wch_1!.cursor).toBe(9);
    expect(coordinatorPendingFires(thread).map((p) => p.fire.id)).toEqual(["fire_1", "fire_2"]);
    expect(refusal([...watching, fired("wch_1", "fire_1", 4)])).toMatch(/past event #4/);
    expect(refusal([...watching, fired("wch_1", "fire_1", 6), fired("wch_1", "fire_2", 6)])).toMatch(/past event #6/);
    expect(refusal([...watching, fired("wch_1", "fire_1", 5, "needs-attention")])).toMatch(/does not watch for/);
    expect(refusal([...watching, ended("wch_1", "off"), fired("wch_1", "fire_1", 5)])).toMatch(/ended/);
    expect(
      refusal([...watching, { ...fired("wch_1", "fire_1", 5), at: new Date(T0 + 3_600_000).toISOString() }]),
    ).toMatch(/expired/);
    expect(refusal([...watching, ended("wch_1", "expired")])).toMatch(/holds until/);
    expect(refusal([...watching, ended("wch_1", "exhausted")])).toMatch(/has fires left/);
  });

  it("starts a watch's turn only for fires no turn answered, of a watch that may still wake it", () => {
    const base = [...watching, fired("wch_1", "fire_1", 5, "step-change")];
    const thread = fold(...base, started("turn_2", "watch", ["fire_1"]));
    expect(thread.turns.turn_2).toMatchObject({ cause: "watch", fires: ["fire_1"] });
    expect(coordinatorPendingFires(thread)).toEqual([]);
    expect(refusal([...base, started("turn_2", "watch")])).toMatch(/names the fires it answers/);
    expect(refusal([...base, started("turn_2", "watch", ["fire_9"])])).toMatch(/no fire fire_9/);
    expect(refusal([...base, started("turn_2", "message", ["fire_1"])])).toMatch(/only a watch's turn answers fires/);
    expect(
      refusal([
        ...base,
        started("turn_2", "watch", ["fire_1"]),
        finished("turn_2"),
        started("turn_3", "watch", ["fire_1"]),
      ]),
    ).toMatch(/was answered by turn turn_2/);
    // A watch that ended on its own still wakes the thread; one whose authority went does not.
    expect(fold(...base, ended("wch_1", "run-finished"), started("turn_2", "watch", ["fire_1"])).runningTurn).toBe(
      "turn_2",
    );
    expect(refusal([...base, ended("wch_1", "authority"), started("turn_2", "watch", ["fire_1"])])).toMatch(
      /ended \(authority\)/,
    );
  });

  it("gives a fire another turn when the one that answered it failed before it did anything (#2676)", () => {
    const end = (turnId: string, outcome: "failed" | "cancelled" | "completed", code?: string): TimedInput => ({
      type: "turn.finished",
      origin: daemon,
      payload: { turnId, outcome, ...(code ? { code } : {}) },
    });
    const interrupted = (turnId: string): TimedInput => ({
      type: "turn.interrupted",
      origin: daemon,
      payload: { turnId, reason: "daemon-restart" },
    });
    const base = [...watching, fired("wch_1", "fire_1", 5), ended("wch_1", "run-finished")];
    const tried = (turnId: string, ...then: TimedInput[]) => [started(turnId, "watch", ["fire_1"]), ...then];
    const waits = (...events: TimedInput[]) => coordinatorPendingFires(fold(...base, ...events)).length === 1;
    // It failed, a restart cut it off, or the daemon closed under it: untold, and still waiting.
    expect(waits(...tried("turn_2", end("turn_2", "failed", "AGENT_TRANSPORT")))).toBe(true);
    expect(waits(...tried("turn_2", interrupted("turn_2")))).toBe(true);
    expect(waits(...tried("turn_2", end("turn_2", "cancelled", COORDINATOR_DAEMON_CLOSING)))).toBe(true);
    // It ended, or the person stopped it: that was its turn.
    expect(waits(...tried("turn_2", end("turn_2", "completed")))).toBe(false);
    expect(waits(...tried("turn_2", end("turn_2", "cancelled", "cancelled")))).toBe(false);
    // What the failed turn read may be read again; a notification it sent is not sent twice.
    const read = called("turn_2", "call_r", "get_run");
    expect(waits(...tried("turn_2", read, answered("call_r"), end("turn_2", "failed")))).toBe(true);
    const notified: TimedInput[] = [
      called("turn_2", "call_n", "notify_user"),
      { type: "user.notified", origin: daemon, payload: { callId: "call_n", turnId: "turn_2", title: "Done" } },
    ];
    expect(waits(...tried("turn_2", ...notified, end("turn_2", "failed")))).toBe(false);
    // Nor is an action it proposed.
    const proposed: TimedInput[] = [
      called("turn_2", "call_c", "cancel_run"),
      {
        type: "action.proposed",
        origin: daemon,
        payload: {
          actionId: "act_1",
          callId: "call_c",
          tool: "cancel_run",
          effect: "run",
          argsDigest: DIGEST,
          args: { runId: "run_a" },
          expiresAt: new Date(T0 + 86_400_000).toISOString(),
        },
      },
    ];
    expect(waits(...tried("turn_2", ...proposed, interrupted("turn_2")))).toBe(false);
    // After the last turn it may have, it is given up, and says so.
    const failures = Array.from({ length: COORDINATOR_WATCH_TELLS_MAX }, (_, i) =>
      tried(`turn_f${i}`, end(`turn_f${i}`, "failed")),
    );
    expect(waits(...failures.slice(1).flat())).toBe(true);
    const lost = fold(...base, ...failures.flat());
    expect(coordinatorPendingFires(lost)).toEqual([]);
    expect(lost.watches.wch_1!.fires[0]).toMatchObject({ untold: true });
    expect(refusal([...base, ...failures.flat(), ...tried("turn_9")])).toMatch(/was answered by turn/);
  });

  it(`starts at most ${COORDINATOR_WAKEUPS_PER_HOUR} watch turns an hour in a thread`, () => {
    const events: TimedInput[] = watching.map((e) =>
      e.type === "watch.set"
        ? set("wch_1", "call_w", "turn_1", { expiresAt: new Date(T0 + 20 * 3_600_000).toISOString() })
        : e,
    );
    for (let i = 0; i <= COORDINATOR_WAKEUPS_PER_HOUR; i++)
      events.push(
        fired("wch_1", `fire_${i}`, 5 + i, "step-change"),
        started(`turn_w${i}`, "watch", [`fire_${i}`]),
        finished(`turn_w${i}`),
      );
    expect(refusal(events)).toMatch(/at most 12 turns an hour/);
    // Later, the window has room again: the same thirteenth turn two hours on is taken.
    const late = new Date(T0 + 2 * 3_600_000).toISOString();
    const n = COORDINATOR_WAKEUPS_PER_HOUR;
    const retimed = events.map((e) =>
      (e.type === "watch.fired" && e.payload.fireId === `fire_${n}`) ||
      (e.type === "turn.started" && e.payload.turnId === `turn_w${n}`)
        ? { ...e, at: late }
        : e,
    );
    expect(reduceCoordinatorThread(journal(retimed)).thread!.turns[`turn_w${n}`]).toMatchObject({ cause: "watch" });
  });

  it("never lets a person approve what a watch's turn asked for, and withdraws it instead of leaving a card", () => {
    const base: TimedInput[] = [
      ...watching,
      fired("wch_1", "fire_1", 5, "step-change"),
      started("turn_2", "watch", ["fire_1"]),
      called("turn_2", "call_c", "cancel_run"),
      {
        type: "action.proposed",
        origin: daemon,
        payload: {
          actionId: "act_1",
          callId: "call_c",
          tool: "cancel_run",
          effect: "run",
          argsDigest: DIGEST,
          args: { runId: "run_a" },
          expiresAt: new Date(T0 + 86_400_000).toISOString(),
        },
      },
    ];
    expect(
      refusal([
        ...base,
        {
          type: "action.decided",
          origin: casey,
          payload: {
            actionId: "act_1",
            decision: "approved",
            argsDigest: DIGEST,
            executeBy: new Date(T0 + 600_000).toISOString(),
          },
        },
      ]),
    ).toMatch(/only a mandate approves it/);
    const thread = fold(
      ...base,
      { type: "action.withdrawn", origin: daemon, payload: { actionId: "act_1", reason: "watch-turn" } },
      answered("call_c", "denied"),
    );
    expect(thread.actions.act_1!.status).toBe("withdrawn");
    // Only an action a watch's turn asked for is withdrawn this way.
    const asked: TimedInput[] = [
      opened,
      started("turn_1"),
      called("turn_1", "call_c", "cancel_run"),
      base[base.length - 1]!,
    ];
    expect(
      refusal([
        ...asked,
        { type: "action.withdrawn", origin: daemon, payload: { actionId: "act_1", reason: "watch-turn" } },
      ]),
    ).toMatch(/not asked for in a watch's turn/);
  });

  it(`journals at most ${COORDINATOR_NOTIFICATIONS_PER_HOUR} notifications an hour, each for a notify_user call of the running turn`, () => {
    const notified = (callId: string, turnId = "turn_1"): TimedInput => ({
      type: "user.notified",
      origin: daemon,
      payload: { callId, turnId, title: "done", link: { kind: "run", id: "run_a" } },
    });
    const events: TimedInput[] = [opened, started("turn_1")];
    for (let i = 0; i < COORDINATOR_NOTIFICATIONS_PER_HOUR; i++)
      events.push(called("turn_1", `call_${i}`, "notify_user"), notified(`call_${i}`), answered(`call_${i}`));
    expect(fold(...events).notifications).toHaveLength(COORDINATOR_NOTIFICATIONS_PER_HOUR);
    expect(refusal([...events, called("turn_1", "call_x", "notify_user"), notified("call_x")])).toMatch(/at most 10/);
    expect(refusal([opened, started("turn_1"), called("turn_1", "call_x", "get_run"), notified("call_x")])).toMatch(
      /was to get_run/,
    );
    expect(
      refusal([
        opened,
        started("turn_1"),
        called("turn_1", "call_x", "notify_user"),
        answered("call_x"),
        notified("call_x"),
      ]),
    ).toMatch(/already answered/);
  });

  it("ends every watch with the thread, and its fires wake nothing", () => {
    const thread = fold(...watching, fired("wch_1", "fire_1", 5), {
      type: "thread.closed",
      origin: casey,
      payload: {},
    });
    expect(thread.watches.wch_1).toMatchObject({ status: "ended", endReason: "thread-closed" });
    expect(coordinatorPendingFires(thread)).toEqual([]);
  });

  it("lets only the owner or the daemon stop a watch, and the daemon alone end it otherwise", () => {
    expect(
      refusal([...watching, { type: "watch.ended", origin: casey, payload: { watchId: "wch_1", reason: "off" } }]),
    ).toMatch(/written by the daemon/);
    const tyler: CoordinatorOrigin = { kind: "person", principal: "tyler" };
    expect(
      refusal([...watching, { type: "watch.ended", origin: tyler, payload: { watchId: "wch_1", reason: "stopped" } }]),
    ).toMatch(/owner/);
    expect(
      fold(...watching, { type: "watch.ended", origin: casey, payload: { watchId: "wch_1", reason: "stopped" } })
        .watches.wch_1!.status,
    ).toBe("ended");
  });
});

describe("a person's cancel from the thread view (2.91)", () => {
  const cancel = (origin: CoordinatorOrigin): TimedInput => ({
    type: "watch.ended",
    origin,
    payload: { watchId: "wch_1", reason: "cancelled" },
  });

  it("is the owner's alone: never the agent's, the daemon's or another person's", () => {
    expect(refusal([...watching, cancel(daemon)])).toMatch(/owner/);
    expect(refusal([...watching, cancel(agent)])).toMatch(/owner/);
    expect(refusal([...watching, cancel({ kind: "person", principal: "tyler" })])).toMatch(/owner/);
    expect(fold(...watching, cancel(casey)).watches.wch_1).toMatchObject({ status: "ended", endReason: "cancelled" });
  });

  it("drops the fires no turn was told of, and refuses a second end", () => {
    const thread = fold(...watching, fired("wch_1", "fire_1", 5), cancel(casey));
    expect(coordinatorPendingFires(thread)).toEqual([]);
    expect(refusal([...watching, cancel(casey), cancel(casey)])).toMatch(/already ended/);
    expect(refusal([...watching, ended("wch_1", "off"), cancel(casey)])).toMatch(/already ended/);
  });
});

describe("withheld fires (#1895, review of #2181)", () => {
  const withheld = (fireId: string, reason: "authority" | "unreadable", turnId?: string): TimedInput => ({
    type: "watch.withheld",
    origin: daemon,
    payload: { watchId: "wch_1", fireId, reason, ...(turnId ? { turnId } : {}) },
  });

  it("keeps a fire no turn answered out of every later turn", () => {
    const thread = fold(...watching, fired("wch_1", "fire_1", 5), withheld("fire_1", "unreadable"));
    expect(thread.watches.wch_1!.fires[0]).toMatchObject({ id: "fire_1", withheld: "unreadable" });
    expect(coordinatorPendingFires(thread)).toEqual([]);
    expect(
      refusal([
        ...watching,
        fired("wch_1", "fire_1", 5),
        withheld("fire_1", "unreadable"),
        started("turn_2", "watch", ["fire_1"]),
      ]),
    ).toMatch(/withheld/);
  });

  it("lets the running watch turn withhold a fire it answers, before it sends it, and nothing else", () => {
    const base = [...watching, fired("wch_1", "fire_1", 5), started("turn_2", "watch", ["fire_1"])];
    expect(fold(...base, withheld("fire_1", "authority", "turn_2")).watches.wch_1!.fires[0]).toMatchObject({
      turnId: "turn_2",
      withheld: "authority",
    });
    // Not as unanswered once a turn answers it, not by another turn, not once that turn ended, not twice.
    expect(refusal([...base, withheld("fire_1", "authority")])).toMatch(/not unanswered/);
    expect(refusal([...base, withheld("fire_1", "authority", "turn_9")])).toMatch(/not turn turn_9's/);
    expect(refusal([...base, finished("turn_2"), withheld("fire_1", "authority", "turn_2")])).toMatch(/not running/);
    expect(
      refusal([...base, withheld("fire_1", "authority", "turn_2"), withheld("fire_1", "authority", "turn_2")]),
    ).toMatch(/already withheld/);
    // Only the daemon writes it.
    expect(
      refusal([...watching, fired("wch_1", "fire_1", 5), { ...withheld("fire_1", "authority"), origin: casey }]),
    ).toBeTruthy();
  });
});
