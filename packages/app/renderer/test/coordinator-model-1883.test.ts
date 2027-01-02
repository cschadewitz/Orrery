/**
 * The coordinator panel's arithmetic (#1883): what the daemon offers, the conversation's order,
 * the streamed turn folded in and let go, and which ids a tool row can open.
 */
import { describe, expect, it } from "vitest";
import type { CoordinatorThreadView } from "@orrery/protocol";
import {
  coordinatorSupport,
  foldUpdate,
  hostName,
  mergeThreadPage,
  retryOffer,
  sendReason,
  streamSettled,
  toolRefs,
  transcript,
  unavailableReason,
} from "../src/coordinator/coordinator-model.js";

const AT = "2026-12-10T09:00:00.000Z";
const RUN = "run_01M4M8A1WDAQMMX98Q6KJH7X8P";
const STEP = "step_01M4M899NFEG7WR79H3HC6SE2Q";
const GATE = "hi_01M4M9GJ07FBCJC9NNGJQBY7RQ";

const thread = (over: Partial<CoordinatorThreadView> = {}): CoordinatorThreadView => ({
  id: "thr_01M4MA2C7QZ8Y5D3N0K6WXR4TB",
  owner: "casey",
  status: "open",
  openedAt: AT,
  updatedAt: AT,
  messageCount: 0,
  pendingActions: 0,
  lastSeq: 0,
  messages: [],
  turns: [],
  toolCalls: [],
  actions: [],
  ...over,
});

describe("what the daemon offers", () => {
  it("reads only with both reads listed, and says why otherwise", () => {
    expect(coordinatorSupport([]).read).toBe(false);
    expect(coordinatorSupport(["coordinator.threads.list"]).read).toBe(false);
    const reads = coordinatorSupport(["coordinator.threads.list", "coordinator.threads.get"]);
    expect(reads).toEqual({
      read: true,
      open: false,
      send: false,
      cancel: false,
      cancelWatch: false,
      endMandate: false,
    });
    expect(unavailableReason("0.9.0", reads)).toBeUndefined();
    expect(unavailableReason("0.9.0", coordinatorSupport([]))).toMatch(/^orrery-daemon 0\.9\.0 does not list/);
    expect(sendReason(reads)).toMatch(/read-only/);
  });

  it("names the host by the name the app already uses for it", () => {
    expect(hostName({ fleetName: "build box", profileName: "ssh box" })).toBe("build box");
    expect(hostName({ profileName: "ssh box", source: "saved" })).toBe("ssh box");
    expect(hostName({ source: "bundled", url: "http://127.0.0.1:1" })).toBe("This computer");
    expect(hostName({ source: "env", url: "http://10.0.0.2:6722" })).toBe("10.0.0.2:6722");
  });
});

describe("tool refs", () => {
  it("link a run, a gate, and a step through its one run; anything else is text", () => {
    expect(toolRefs([RUN, STEP, GATE, "ai-sdlc", RUN])).toEqual([
      { id: RUN, kind: "run", url: `orrery://run/${RUN}` },
      { id: STEP, kind: "step", url: `orrery://run/${RUN}` },
      { id: GATE, kind: "gate", url: `orrery://gate/${GATE}` },
      { id: "ai-sdlc" },
    ]);
    // Two runs: which one a step belongs to is not knowable from the ids.
    expect(toolRefs([STEP, RUN, "run_01M4M8A1WDAQMMX98Q6KJH7Y00"])[0]).toEqual({ id: STEP, kind: "step" });
  });
});

describe("the conversation", () => {
  it("merges messages and tool calls by time, messages first within an instant", () => {
    const t = thread({
      messages: [
        { seq: 1, at: AT, role: "user", text: "why" },
        { seq: 5, at: "2026-12-10T09:00:09.000Z", role: "agent", text: "because", turnId: "turn_1" },
      ],
      toolCalls: [
        { id: "c1", changedSeq: 3, turnId: "turn_1", tool: "get_run", argsDigest: "d", refs: [RUN], calledAt: AT },
      ],
    });
    expect(transcript(t).map((e) => e.key)).toEqual(["m1", "tc1", "m5"]);
    expect(transcript(t)[1]).toMatchObject({ kind: "tool", state: "running" });
  });

  it("folds a streamed turn in until the journal has its answer", () => {
    let live = foldUpdate(undefined, {
      subscriptionId: "s",
      threadId: thread().id,
      turnId: "turn_2",
      updates: [
        { kind: "text", text: "a" },
        { kind: "tool", callId: "c9", tool: "list_runs" },
      ],
      at: AT,
    });
    live = foldUpdate(live, {
      subscriptionId: "s",
      threadId: thread().id,
      turnId: "turn_2",
      updates: [
        { kind: "text", text: "b" },
        { kind: "tool", callId: "c9", tool: "list_runs" },
      ],
      at: AT,
    });
    expect(live).toMatchObject({ text: "ab", tools: [{ callId: "c9", tool: "list_runs" }] });
    const running = thread({
      turns: [{ id: "turn_2", changedSeq: 2, cause: "message", status: "running", startedAt: AT }],
    });
    expect(transcript(running, live).map((e) => e.key)).toEqual(["tc9", "liveturn_2"]);
    const answered = thread({ messages: [{ seq: 3, at: AT, role: "agent", text: "ab", turnId: "turn_2" }] });
    expect(streamSettled(answered, live)).toBe(true);
    expect(transcript(answered, live).map((e) => e.key)).toEqual(["m3"]);
    // A new turn starts its own stream.
    const next = foldUpdate(live, {
      subscriptionId: "s",
      threadId: thread().id,
      turnId: "turn_3",
      updates: [{ kind: "text", text: "c" }],
      at: AT,
    });
    expect(next).toMatchObject({ turnId: "turn_3", text: "c", tools: [] });
  });
});

describe("a turn that did not finish (#2674)", () => {
  const LATER = "2026-12-10T09:00:05.000Z";
  type Turn = CoordinatorThreadView["turns"][number];
  const turn = (over: Partial<Turn> = {}): Turn => ({
    id: "turn_1",
    changedSeq: 4,
    cause: "message",
    status: "failed",
    startedAt: AT,
    endedAt: LATER,
    code: "no-coordinator-slot",
    ...over,
  });
  const asked = { seq: 1, at: AT, role: "user" as const, text: "why" };
  const said = (over: Partial<Turn>) => {
    const entry = transcript(thread({ turns: [turn(over)] })).at(0);
    return entry?.kind === "failed-turn" ? entry.text : undefined;
  };

  it("is a row where it ended, after what it managed to say", () => {
    const t = thread({
      messages: [asked, { seq: 3, at: LATER, role: "agent", text: "I was", turnId: "turn_1" }],
      turns: [turn()],
    });
    expect(transcript(t).map((e) => e.key)).toEqual(["m1", "m3", "fturn_1"]);
  });

  it("says why in words, and names a code it does not know", () => {
    expect(said({})).toMatch(/busy in another thread/);
    expect(said({ code: "AGENT_TRANSPORT" })).toMatch(/agent stopped or could not be reached/);
    expect(said({ status: "interrupted", code: "daemon-restart" })).toMatch(/daemon stopped/);
    expect(said({ status: "cancelled", code: "daemon-closing" })).toMatch(/daemon stopped/);
    expect(said({ code: "STORE_IO" })).toMatch(/the daemon reported STORE_IO/);
    expect(said({ code: "constructor" })).toMatch(/the daemon reported constructor/);
    expect(said({ cause: "watch" })).toMatch(/did not finish a turn it started by itself/);
  });

  it("is not a turn that ended, still runs, or a person stopped", () => {
    for (const over of [
      { status: "completed" },
      { status: "running" },
      { status: "cancelled", code: "cancelled" },
      { status: "cancelled", code: "fires-withheld" },
    ] as Partial<Turn>[])
      expect(said(over)).toBeUndefined();
  });

  it("offers the person's last message again only while nothing came after it", () => {
    const failed = { messages: [asked], turns: [turn()] };
    expect(retryOffer(thread(failed))).toEqual({ turnId: "turn_1", text: "why" });
    // A watch's own turn is the daemon's to start again, and takes nothing from the person's.
    const woke = turn({ id: "turn_2", cause: "watch", startedAt: LATER });
    expect(retryOffer(thread({ ...failed, turns: [turn(), woke] }))?.turnId).toBe("turn_1");
    expect(retryOffer(thread({ messages: [asked], turns: [woke] }))).toBeUndefined();
    expect(retryOffer(thread({ ...failed, status: "closed" }))).toBeUndefined();
    expect(retryOffer(thread({ ...failed, runningTurn: "turn_3" }))).toBeUndefined();
    const answered = turn({ id: "turn_3", changedSeq: 8, status: "completed", startedAt: LATER });
    expect(retryOffer(thread({ ...failed, turns: [turn(), answered] }))).toBeUndefined();
    const since = { ...asked, seq: 9, at: LATER, text: "and now?" };
    expect(retryOffer(thread({ ...failed, messages: [asked, since] }))).toBeUndefined();
  });

  it("knows the turn's message by the journal's order, not the clock", () => {
    // Saved with no turn of its own, at the same instant or after the clock was set back.
    for (const at of [AT, "2026-12-09T09:00:00.000Z"])
      expect(
        retryOffer(thread({ messages: [asked, { ...asked, seq: 5, at, text: "another" }], turns: [turn()] })),
      ).toBeUndefined();
    // Two turns of one instant, in either order of the list: the later one in the journal counts.
    const second = { ...asked, seq: 6, text: "again" };
    const turns = [turn({ id: "turn_2", changedSeq: 8 }), turn()];
    for (const held of [turns, [...turns].reverse()]) {
      expect(retryOffer(thread({ messages: [asked, second], turns: held }))).toEqual({
        turnId: "turn_2",
        text: "again",
      });
      // Its own message is not among those read: an earlier one is not offered in its place.
      expect(retryOffer(thread({ messages: [asked], turns: held }))).toBeUndefined();
    }
    expect(retryOffer(thread({ messages: [], turns: [turn()] }))).toBeUndefined();
  });
});

describe("paging a thread", () => {
  it("keeps each message once and upserts turns and calls by id", () => {
    const first = thread({
      lastSeq: 3,
      messages: [{ seq: 1, at: AT, role: "user", text: "why" }],
      turns: [{ id: "turn_1", changedSeq: 2, cause: "message", status: "running", startedAt: AT }],
      toolCalls: [
        { id: "c1", changedSeq: 3, turnId: "turn_1", tool: "get_run", argsDigest: "d", refs: [], calledAt: AT },
      ],
    });
    const next = thread({
      lastSeq: 5,
      runningTurn: undefined,
      messages: [{ seq: 4, at: AT, role: "agent", text: "because", turnId: "turn_1" }],
      turns: [{ id: "turn_1", changedSeq: 5, cause: "message", status: "completed", startedAt: AT }],
      toolCalls: [],
    });
    const merged = mergeThreadPage(first, next);
    expect(merged.lastSeq).toBe(5);
    expect(merged.messages.map((m) => m.seq)).toEqual([1, 4]);
    expect(merged.turns).toEqual([next.turns[0]]);
    expect(merged.toolCalls).toEqual(first.toolCalls);
    expect(mergeThreadPage(merged, next).messages).toHaveLength(2);
    // Another thread's page replaces, never merges.
    expect(mergeThreadPage(first, { ...next, id: "thr_01M4MA2C7QZ8Y5D3N0K6WXR9ZZ" }).messages).toHaveLength(1);
  });
});
