/** The daemon-wide limit on command hook processes (#1935, `hooks.limits.maxConcurrent`). */
import { describe, expect, it } from "vitest";
import { hookProcessSlots, hookSlotsForGates } from "../src/hook-runner/index.js";

const GATE = "tool.pre";
const OBSERVE = "run.started";
const never = () => new AbortController().signal;

describe("hookProcessSlots", () => {
  it("grants up to the limit, then queues first-come first-served", async () => {
    const slots = hookProcessSlots(2);
    const a = await slots.acquire(never(), GATE);
    await slots.acquire(never(), GATE);
    const order: string[] = [];
    const third = slots.acquire(never(), GATE).then((release) => (order.push("third"), release));
    const fourth = slots.acquire(never(), GATE).then((release) => (order.push("fourth"), release));
    expect({ running: slots.running, waiting: slots.waiting }).toEqual({ running: 2, waiting: 2 });
    a();
    a();
    const releaseThird = await third;
    expect(order).toEqual(["third"]);
    expect({ running: slots.running, waiting: slots.waiting }).toEqual({ running: 2, waiting: 1 });
    releaseThird();
    await fourth;
    expect(order).toEqual(["third", "fourth"]);
  });

  it("an aborted wait leaves the queue and takes no slot", async () => {
    const slots = hookProcessSlots(1);
    const held = await slots.acquire(never(), GATE);
    const controller = new AbortController();
    const waiting = slots.acquire(controller.signal, GATE);
    controller.abort(new Error("timeout"));
    await expect(waiting).rejects.toThrow("timeout");
    expect(slots.waiting).toBe(0);
    held();
    expect(slots.running).toBe(0);
  });

  it("refuses an already-aborted signal", async () => {
    const controller = new AbortController();
    controller.abort(new Error("gone"));
    await expect(hookProcessSlots(1).acquire(controller.signal, GATE)).rejects.toThrow("gone");
  });

  it("keeps slots for hooks at a gate, however many hooks observe (#2681)", async () => {
    expect([1, 2, 3, 4, 8, 16].map(hookSlotsForGates)).toEqual([0, 1, 1, 1, 2, 4]);
    const slots = hookProcessSlots(16);
    const observers = Array.from({ length: 20 }, () => slots.acquire(never(), OBSERVE));
    expect({ running: slots.running, waiting: slots.waiting }).toEqual({ running: 12, waiting: 8 });
    const gates = await Promise.all(Array.from({ length: 4 }, () => slots.acquire(never(), GATE)));
    expect({ running: slots.running, waiting: slots.waiting }).toEqual({ running: 16, waiting: 8 });
    // A gate's own slot coming free is not one an observer may take.
    gates[0]!();
    expect({ running: slots.running, waiting: slots.waiting }).toEqual({ running: 15, waiting: 8 });
    (await observers[0]!)();
    await observers[12];
    expect({ running: slots.running, waiting: slots.waiting }).toEqual({ running: 15, waiting: 7 });
  });

  it("gives a free slot to a waiting gate hook before an older observer, also with one slot", async () => {
    const slots = hookProcessSlots(1);
    const held = await slots.acquire(never(), OBSERVE);
    const order: string[] = [];
    const observer = slots.acquire(never(), OBSERVE).then((release) => (order.push("observe"), release));
    const gate = slots.acquire(never(), GATE).then((release) => (order.push("gate"), release));
    held();
    (await gate)();
    await observer;
    expect(order).toEqual(["gate", "observe"]);
  });

  it.each([0, -1, 1.5])("refuses a limit of %s", (limit) => {
    expect(() => hookProcessSlots(limit)).toThrow(RangeError);
  });
});
