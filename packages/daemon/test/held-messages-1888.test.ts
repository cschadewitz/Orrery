/**
 * How a `message_agent` that waited for an ACP step's next prompt came out (#1888), read from the
 * run's log: `sent` only on its own `sent` record; `dropped` only on its `dropped` record;
 * `unconfirmed` for anything ambiguous (its `unconfirmed` record, the step or run moving on with no
 * outcome record, a route that held the words itself); nothing while it still waits.
 */
import { describe, expect, it } from "vitest";
import type { OrreryEvent } from "@orrery/core";
import { heldForNextPrompt, readHeldMessage, resolveHeldMessage } from "../src/coordinator/held-messages.js";

const via = (action: string) => ({ principalId: "casey", via: { coordinator: "thr_1", action } });
let seq = 0;
const ev = (type: string, payload: Record<string, unknown>) =>
  ({ type, seq: ++seq, payload }) as unknown as OrreryEvent;
const steer = (guidance: string | undefined, action = "act_1", stepRunId = "step_1") =>
  ev("agent.session.controlled", {
    stepRunId,
    sessionId: "sess_1",
    control: "steer",
    record: "x",
    ...(guidance ? { guidance } : {}),
    actor: via(action),
    route: "coordinator",
  });

describe("resolveHeldMessage (#1888)", () => {
  it("is sent only on the message's own sent record", () => {
    const events = [steer("held"), steer("sent", "act_2"), steer("sent")];
    expect(resolveHeldMessage(events, "step_1", "act_1")).toEqual({ outcome: "sent", eventSeq: events[2]!.seq });
  });

  it("is dropped on its dropped record", () => {
    const events = [steer("held"), steer("dropped")];
    expect(resolveHeldMessage(events, "step_1", "act_1")?.outcome).toBe("dropped");
  });

  it("is unconfirmed on its unconfirmed record (a prompt interrupted after it may have reached the agent)", () => {
    expect(resolveHeldMessage([steer("held"), steer("unconfirmed")], "step_1", "act_1")?.outcome).toBe("unconfirmed");
  });

  it("is unconfirmed, never sent or dropped, when the step or run moved on with no outcome record", () => {
    // A step waiting on a turn or a person still holds its session: not moved on.
    expect(
      resolveHeldMessage([steer("held"), ev("step.waiting", { stepRunId: "step_1" })], "step_1", "act_1"),
    ).toBeUndefined();
    for (const type of ["step.completed", "step.failed", "step.started", "step.cancelled"]) {
      const events = [steer("held"), ev(type, { stepRunId: "step_1" })];
      expect(resolveHeldMessage(events, "step_1", "act_1")).toEqual({
        outcome: "unconfirmed",
        eventSeq: events[1]!.seq,
      });
    }
    expect(resolveHeldMessage([steer("held"), ev("run.cancelled", {})], "step_1", "act_1")?.outcome).toBe(
      "unconfirmed",
    );
    // A record after the step moved on does not change it: the first answer stands.
    expect(
      resolveHeldMessage(
        [steer("held"), ev("step.completed", { stepRunId: "step_1" }), steer("sent")],
        "step_1",
        "act_1",
      )?.outcome,
    ).toBe("unconfirmed");
  });

  it("still waits while another step moves or nothing is said", () => {
    expect(resolveHeldMessage([steer("held"), ev("step.completed", { stepRunId: "step_2" })], "step_1", "act_1")).toBe(
      undefined,
    );
    expect(resolveHeldMessage([], "step_1", "act_1")).toBeUndefined();
    // Another action's or another step's records say nothing of this one.
    expect(resolveHeldMessage([steer("held", "act_2"), steer("dropped", "act_2")], "step_1", "act_1")).toBeUndefined();
    expect(resolveHeldMessage([steer("held", "act_1", "step_2")], "step_1", "act_1")).toBeUndefined();
  });

  it("is unconfirmed when the route held the words itself", () => {
    expect(resolveHeldMessage([steer(undefined)], "step_1", "act_1")?.outcome).toBe("unconfirmed");
  });

  it("reads the log in pages, and a log too long to read is unconfirmed, never guessed", async () => {
    const filler = Array.from({ length: 1200 }, () => ev("agent.update", { stepRunId: "step_1" }));
    const log = [steer("held"), ...filler, steer("sent")];
    const source = {
      eventsRange: async (_run: string, range?: { after?: number; limit?: number }) =>
        log.filter((e) => e.seq > (range?.after ?? 0)).slice(0, range?.limit ?? 500),
    };
    expect((await readHeldMessage(source, "run_1", "step_1", "act_1"))?.outcome).toBe("sent");
    const endless = { eventsRange: async () => Array.from({ length: 500 }, () => ev("agent.update", {})) };
    expect(await readHeldMessage(endless, "run_1", "step_1", "act_1")).toEqual({ outcome: "unconfirmed" });
  });
});

describe("heldForNextPrompt (#1888)", () => {
  it("is true only for a message_agent answered next-prompt", () => {
    expect(heldForNextPrompt("message_agent", { delivery: { outcome: "next-prompt" } })).toBe(true);
    expect(heldForNextPrompt("message_agent", { delivery: { outcome: "steered" } })).toBe(false);
    expect(heldForNextPrompt("set_session_control", { delivery: { outcome: "next-prompt" } })).toBe(false);
    expect(heldForNextPrompt("message_agent", undefined)).toBe(false);
  });
});
