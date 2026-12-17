// A watch's records in the coordinator journal (#1895): durable and keyed, so a fire the live feed
// and a replay both deliver lands once.
import { describe, expect, it } from "vitest";
import { FakeClock, type CoordinatorEventInput, type FeatureContext } from "@orrery/core";
import { coordinatorActionKey, InMemoryCoordinatorJournal } from "@orrery/store";

const ON: FeatureContext = { env: { ORRERY_EXPERIMENTAL: "coordinator" } };
const THREAD = "thr_01JF0000000000000000000000";
const DIGEST = `sha256:${"b".repeat(64)}`;
const casey = { kind: "person", principal: "casey" } as const;
const daemon = { kind: "daemon" } as const;

describe("watch records in the journal (#1895)", () => {
  it("keys a watch's set and end by the watch, and a fire by the run-log event it fired for", () => {
    expect(coordinatorActionKey({ type: "watch.set", payload: { watchId: "wch_1" } })).toBe("wch_1/watch.set");
    expect(coordinatorActionKey({ type: "watch.ended", payload: { watchId: "wch_1" } })).toBe("wch_1/watch.ended");
    expect(coordinatorActionKey({ type: "watch.fired", payload: { watchId: "wch_1", fireId: "a", eventSeq: 7 } })).toBe(
      "wch_1/watch.fired/7",
    );
    expect(
      coordinatorActionKey({
        type: "watch.withheld",
        payload: { watchId: "wch_1", fireId: "fire_1", reason: "authority" },
      }),
    ).toBe("wch_1/watch.withheld/fire_1");
    expect(coordinatorActionKey({ type: "action.withdrawn", payload: { actionId: "act_1" } })).toBe(
      "act_1/action.withdrawn",
    );
  });

  it("writes one fire per run-log event, whatever fire id a second writer chose", async () => {
    const clock = new FakeClock(Date.UTC(2026, 11, 10));
    const journal = new InMemoryCoordinatorJournal({ clock, features: ON });
    const plain: CoordinatorEventInput[] = [
      { type: "thread.opened", origin: casey, payload: { threadId: THREAD, owner: "casey" } },
      { type: "turn.started", origin: daemon, payload: { turnId: "turn_1", cause: "message", sessionId: "ses_1" } },
      {
        type: "tool.called",
        origin: { kind: "agent", sessionId: "ses_1" },
        payload: { turnId: "turn_1", callId: "call_w", tool: "watch_run", argsDigest: DIGEST, refs: [] },
      },
    ];
    for (const input of plain) await journal.append(THREAD, input);
    await journal.appendDurable(THREAD, {
      type: "watch.set",
      origin: daemon,
      payload: {
        watchId: "wch_1",
        callId: "call_w",
        turnId: "turn_1",
        runId: "run_a",
        until: ["finished"],
        credentialId: "cred_1",
        after: 3,
        maxFires: 50,
        expiresAt: new Date(clock.now() + 3_600_000).toISOString(),
      },
    });
    const fire = (fireId: string) =>
      journal.appendDurable(THREAD, {
        type: "watch.fired",
        origin: daemon,
        payload: { watchId: "wch_1", fireId, eventSeq: 9, condition: "finished", event: "run.completed" },
      });
    expect((await fire("fire_a")).fresh).toBe(true);
    const again = await fire("fire_b");
    expect(again.fresh).toBe(false);
    expect(again.event.payload).toMatchObject({ fireId: "fire_a" });
    const thread = (await journal.state(THREAD)).thread!;
    expect(thread.watches.wch_1!.fires.map((f) => f.id)).toEqual(["fire_a"]);
  });
});
