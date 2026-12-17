// Watches on linked daemons in the coordinator journal (#1900, C4.4): a watch names its daemon and
// store together, one active watch per run on each daemon, `watch.link` once per change, and the
// link-only end reasons.
import { describe, expect, it } from "vitest";
import {
  CoordinatorEventSchema,
  OrreryError,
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
const STORE = {
  workspaceId: "6f9619ff-8b86-4d11-b42d-00c04fc964ff",
  instanceId: "7f9619ff-8b86-4d11-b42d-00c04fc964ff",
};

const journal = (inputs: readonly CoordinatorEventInput[]): CoordinatorEvent[] =>
  inputs.map((input, i) =>
    CoordinatorEventSchema.parse({ ...input, id: `cev_${i}`, seq: i, at: new Date(T0 + i * 1000).toISOString() }),
  );
const fold = (...inputs: CoordinatorEventInput[]) => reduceCoordinatorThread(journal(inputs)).thread!;
function refusal(inputs: readonly CoordinatorEventInput[]): string {
  try {
    reduceCoordinatorThread(journal(inputs));
  } catch (error) {
    expect((error as OrreryError).code).toBe("COORDINATOR_INVALID");
    return (error as OrreryError).message;
  }
  throw new Error("expected a refusal");
}

const head: CoordinatorEventInput[] = [
  { type: "thread.opened", origin: casey, payload: { threadId: THREAD, owner: "casey" } },
  { type: "turn.started", origin: daemon, payload: { turnId: "turn_1", cause: "message", sessionId: "ses_1" } },
  {
    type: "tool.called",
    origin: agent,
    payload: { turnId: "turn_1", callId: "call_1", tool: "watch_run", argsDigest: DIGEST, refs: [] },
  },
  {
    type: "tool.called",
    origin: agent,
    payload: { turnId: "turn_1", callId: "call_2", tool: "watch_run", argsDigest: DIGEST, refs: [] },
  },
];
const set = (
  watchId: string,
  callId: string,
  linked: { daemon?: string; target?: typeof STORE } = { daemon: "box", target: STORE },
): CoordinatorEventInput => ({
  type: "watch.set",
  origin: daemon,
  payload: {
    watchId,
    callId,
    turnId: "turn_1",
    runId: "run_a",
    until: ["finished"],
    credentialId: "cred_1",
    after: 4,
    maxFires: 50,
    expiresAt: new Date(T0 + 3_600_000).toISOString(),
    ...linked,
  },
});
const link = (state: "unreachable" | "reachable", lastHeardAt?: string): CoordinatorEventInput => ({
  type: "watch.link",
  origin: daemon,
  payload: { watchId: "wch_1", state, ...(lastHeardAt ? { lastHeardAt } : {}) },
});
const ended = (reason: "unreachable" | "link-changed" | "relay-ended"): CoordinatorEventInput => ({
  type: "watch.ended",
  origin: daemon,
  payload: { watchId: "wch_1", reason },
});

describe("linked watches in the journal (#1900)", () => {
  it("folds the daemon and store, and a run may be watched once on each daemon", () => {
    const thread = fold(...head, set("wch_1", "call_1"), set("wch_2", "call_2", {}));
    expect(thread.watches.wch_1).toMatchObject({ daemon: "box", target: STORE });
    expect(thread.watches.wch_2).not.toHaveProperty("daemon");
    expect(refusal([...head, set("wch_1", "call_1"), set("wch_2", "call_2")])).toContain("already watched");
    expect(refusal([...head, set("wch_1", "call_1", { daemon: "box" })])).toContain("names it and its store");
  });

  it("records reachability once per change, and only for a linked watch", () => {
    const heard = new Date(T0).toISOString();
    const thread = fold(...head, set("wch_1", "call_1"), link("unreachable", heard), link("reachable"));
    expect(thread.watches.wch_1!.link).toMatchObject({ state: "reachable" });
    expect(refusal([...head, set("wch_1", "call_1"), link("unreachable"), link("unreachable")])).toContain(
      "already unreachable",
    );
    expect(refusal([...head, set("wch_1", "call_1"), link("reachable")])).toContain("already reachable");
    expect(refusal([...head, set("wch_1", "call_1", {}), link("unreachable")])).toContain("on this daemon");
  });

  it("ends unreachable only once recorded so, and for its link only when linked", () => {
    expect(refusal([...head, set("wch_1", "call_1"), ended("unreachable")])).toContain("not recorded unreachable");
    expect(
      fold(...head, set("wch_1", "call_1"), link("unreachable"), ended("unreachable")).watches.wch_1,
    ).toMatchObject({
      status: "ended",
      endReason: "unreachable",
    });
    for (const reason of ["link-changed", "relay-ended"] as const) {
      expect(fold(...head, set("wch_1", "call_1"), ended(reason)).watches.wch_1!.endReason).toBe(reason);
      expect(refusal([...head, set("wch_1", "call_1", {}), ended(reason)])).toContain("on this daemon");
    }
  });
});

describe("a person's cancel of a linked watch (#1900 with 2.91)", () => {
  const cancel = (origin: CoordinatorOrigin): CoordinatorEventInput => ({
    type: "watch.ended",
    origin,
    payload: { watchId: "wch_1", reason: "cancelled" },
  });

  it("is the owner's, reachable or not, and no link record follows it", () => {
    expect(fold(...head, set("wch_1", "call_1"), cancel(casey)).watches.wch_1).toMatchObject({
      status: "ended",
      endReason: "cancelled",
      daemon: "box",
    });
    const away = fold(...head, set("wch_1", "call_1"), link("unreachable"), cancel(casey)).watches.wch_1!;
    expect(away).toMatchObject({ status: "ended", endReason: "cancelled", link: { state: "unreachable" } });
    expect(refusal([...head, set("wch_1", "call_1"), cancel(daemon)])).toMatch(/owner/);
    expect(refusal([...head, set("wch_1", "call_1"), cancel(agent)])).toMatch(/owner/);
    expect(refusal([...head, set("wch_1", "call_1"), cancel(casey), link("unreachable")])).toContain("ended");
    expect(
      refusal([...head, set("wch_1", "call_1"), link("unreachable"), cancel(casey), ended("unreachable")]),
    ).toContain("already ended");
  });
});
