/** The daemon-wide limit on command hook processes (#1935, `hooks.limits.maxConcurrent`). */
import { describe, expect, it } from "vitest";
import { hookProcessSlots } from "../src/hook-runner/index.js";

const never = () => new AbortController().signal;

describe("hookProcessSlots", () => {
  it("grants up to the limit, then queues first-come first-served", async () => {
    const slots = hookProcessSlots(2);
    const a = await slots.acquire(never());
    await slots.acquire(never());
    const order: string[] = [];
    const third = slots.acquire(never()).then((release) => (order.push("third"), release));
    const fourth = slots.acquire(never()).then((release) => (order.push("fourth"), release));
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
    const held = await slots.acquire(never());
    const controller = new AbortController();
    const waiting = slots.acquire(controller.signal);
    controller.abort(new Error("timeout"));
    await expect(waiting).rejects.toThrow("timeout");
    expect(slots.waiting).toBe(0);
    held();
    expect(slots.running).toBe(0);
  });

  it("refuses an already-aborted signal", async () => {
    const controller = new AbortController();
    controller.abort(new Error("gone"));
    await expect(hookProcessSlots(1).acquire(controller.signal)).rejects.toThrow("gone");
  });

  it.each([0, -1, 1.5])("refuses a limit of %s", (limit) => {
    expect(() => hookProcessSlots(limit)).toThrow(RangeError);
  });
});
