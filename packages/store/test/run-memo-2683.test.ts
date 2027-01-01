/** What is kept of a run's log between two lists (#2683), and what makes it be read again. */
import { appendFile, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { OrreryEventInput } from "@orrery/core";
import { InMemoryEventStore, JsonlEventStore, RunMemo, type EventStore } from "../src/index.js";

const dirs: string[] = [];
afterEach(async () => {
  for (const dir of dirs.splice(0)) await rm(dir, { recursive: true, force: true });
});
const started = (runId: string): OrreryEventInput => ({ runId, type: "run.started", payload: {} });
const jsonl = async () => {
  const dir = await mkdtemp(join(tmpdir(), "run-memo-"));
  dirs.push(dir);
  return { dir, store: new JsonlEventStore(dir) };
};

describe.each([
  ["in memory", async () => new InMemoryEventStore() as EventStore],
  ["on disk", async () => (await jsonl()).store as EventStore],
])("a memo over a store %s", (_name, open) => {
  it("reads a run's log once until it changes", async () => {
    const store = await open();
    const memo = new RunMemo<number>(() => store);
    const read = vi.fn(async () => (await store.read("run_a")).length);
    // No log: nothing to keep an answer by.
    expect(await memo.get("run_a", read)).toBe(0);
    expect(await memo.get("run_a", read)).toBe(0);
    expect(read).toHaveBeenCalledTimes(2);
    await store.append(started("run_a"));
    expect(await Promise.all([memo.get("run_a", read), memo.get("run_a", read)])).toEqual([1, 1]);
    expect(await memo.get("run_a", read)).toBe(1);
    expect(read).toHaveBeenCalledTimes(3);
    await store.append(started("run_a"));
    expect(await memo.get("run_a", read)).toBe(2);
    expect(read).toHaveBeenCalledTimes(4);
  });
});

it("sees what another process wrote, and a log that was replaced by one of the same length", async () => {
  const { dir, store } = await jsonl();
  await store.append(started("run_a"));
  const file = join(dir, "runs", "run_a.jsonl");
  const first = await store.revision("run_a");
  const line = await readFile(file, "utf8");
  await appendFile(file, line.replace('"seq":0', '"seq":1'));
  const second = await store.revision("run_a");
  await rm(file);
  await writeFile(file, line + line.replace('"seq":0', '"seq":2'));
  expect(new Set([first, second, await store.revision("run_a")]).size).toBe(3);
});

it("keeps no failure, holds no more than its bound, and asks a store that cannot tell each time", async () => {
  const store = new InMemoryEventStore();
  for (const id of ["run_a", "run_b"]) await store.append(started(id));
  const memo = new RunMemo<string>(() => store, 1);
  const read = vi.fn(async () => "read");
  await expect(memo.get("run_a", () => Promise.reject(new Error("unreadable")))).rejects.toThrow("unreadable");
  await memo.get("run_a", read);
  await memo.get("run_b", read);
  await memo.get("run_a", read);
  expect(read).toHaveBeenCalledTimes(3);
  const blind = new RunMemo<string>(() => ({}));
  await blind.get("run_a", read);
  await blind.get("run_a", read);
  expect(read).toHaveBeenCalledTimes(5);
});
