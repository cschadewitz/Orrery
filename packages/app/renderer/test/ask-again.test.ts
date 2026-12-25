/** When a file on screen is asked about again (#2545): `files/ask-again.ts`, on a clock that is moved by hand. */
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { AskAgain, SOON_MS } from "../src/files/ask-again.js";

let asked: number[];
let changed: boolean;
/** How long an answer takes. */
let takes: number;
let busy: number;
let began: number;
let asker: AskAgain;

beforeEach(() => {
  vi.useFakeTimers();
  asked = [];
  changed = false;
  takes = busy = 0;
  began = Date.now();
  asker = new AskAgain(async () => {
    asked.push(Date.now() - began);
    expect(++busy, "questions at once").toBe(1);
    if (takes > 0) await new Promise((resolve) => setTimeout(resolve, takes));
    busy--;
    return changed;
  });
});
afterEach(() => {
  asker.stop();
  vi.useRealTimers();
});
const pass = (ms: number) => vi.advanceTimersByTimeAsync(ms);
const seconds = () => asked.splice(0).map((ms) => ms / 1000);

it("asks after 2 s, then half as often each time up to every 30 s, and from 2 s again after a change", async () => {
  asker.set({ live: true, seen: true });
  await pass(120_000);
  expect(seconds()).toEqual([2, 6, 14, 30, 60, 90, 120]);
  changed = true;
  await pass(36_000);
  expect(seconds()).toEqual([150, 152, 154, 156]);
});

it("asks nothing out of view, and at once when it is in view again", async () => {
  asker.set({ live: true, seen: false });
  asker.soon();
  await pass(100_000);
  expect(asked).toEqual([]);
  asker.set({ live: true, seen: true });
  await pass(2_000);
  expect(asked).toHaveLength(1);
  asker.set({ live: true, seen: false });
  await pass(100_000);
  expect(asked).toHaveLength(1);
  asker.set({ live: true, seen: true });
  await pass(SOON_MS);
  expect(asked).toHaveLength(2);
});

it("asks soon after a tool call, and one that goes on reporting does not put that off", async () => {
  asker.set({ live: true, seen: true });
  await pass(500);
  for (let n = 0; n < 10; n++) {
    asker.soon();
    await pass(SOON_MS / 5);
  }
  expect(seconds()).toEqual([0.75, 1]);
});

it("asks one question at a time, and leaves a slow file most of the time to others", async () => {
  takes = 3_000;
  changed = true;
  asker.set({ live: true, seen: true });
  await pass(2_000);
  asker.soon();
  await pass(40_000);
  // At 2 s for 3 s, then for the tool call as long after as it took, then four times as long.
  expect(seconds()).toEqual([2, 8, 23, 38]);
});

it("asks once more when the run ends, also when nobody sees it then, and never again", async () => {
  asker.set({ live: true, seen: true });
  await pass(1_000);
  asker.set({ live: false, seen: true });
  await pass(100_000);
  expect(seconds()).toEqual([1.25]);

  // The run went on, and ended while the file was out of view.
  asker.set({ live: true, seen: false });
  asker.set({ live: false, seen: false });
  await pass(100_000);
  expect(asked).toEqual([]);
  asker.set({ live: false, seen: true });
  await pass(100_000);
  expect(asked).toHaveLength(1);
});

it("asks once more too when the run ends while a question is under way, because that one may be older", async () => {
  takes = 1_000;
  asker.set({ live: true, seen: true });
  await pass(2_500);
  asker.set({ live: false, seen: true });
  await pass(100_000);
  expect(seconds()).toEqual([2, 4]);
});

it("asks nothing about a file of a run that has ended, nor once it was stopped", async () => {
  asker.set({ live: false, seen: true });
  await pass(100_000);
  expect(asked).toEqual([]);
  takes = 1_000;
  asker.set({ live: true, seen: true });
  await pass(2_500);
  asker.stop();
  await pass(100_000);
  expect(asked).toHaveLength(1);
});

it("goes on after a question that failed, as if nothing had changed", async () => {
  asker = new AskAgain(() => {
    asked.push(Date.now() - began);
    return Promise.reject(new Error("no"));
  });
  asker.set({ live: true, seen: true });
  await pass(14_000);
  expect(seconds()).toEqual([2, 6, 14]);
});
