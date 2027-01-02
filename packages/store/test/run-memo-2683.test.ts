/** What is kept of a run's log between two lists (#2683), and what makes it be read again. */
import { appendFile, mkdtemp, readFile, rename, rm, stat, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { parseWorkflow, type OrreryEventInput } from "@orrery/core";
import {
  FileExecutionStore,
  InMemoryEventStore,
  InMemoryWorkflowVersionStore,
  JsonlEventStore,
  ProtectedEventStore,
  RunMemo,
  ofEachRun,
  type EventStore,
} from "../src/index.js";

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
/** Waits until a file written in `dir` now gets a later time than `file` has: a clock step is some ms on some kernels. */
const nextClockStep = async (dir: string, file: string) => {
  const last = (await stat(file, { bigint: true })).ctimeNs;
  const probe = join(dir, "clock");
  await vi.waitFor(
    async () => {
      await writeFile(probe, "now");
      expect((await stat(probe, { bigint: true })).mtimeNs > last).toBe(true);
    },
    { interval: 1, timeout: 5_000 },
  );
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
  // Put in its place by a rename, as the store's own rewrite does: another file, whatever the clock says.
  await writeFile(`${file}.rewrite`, line + line.replace('"seq":0', '"seq":2'));
  await rename(`${file}.rewrite`, file);
  const third = await store.revision("run_a");
  // Removed and made again, which only something other than Orrery does. The new file often gets the old
  // one's inode, so only its times tell, and those are no finer than the file system's clock.
  await nextClockStep(dir, file);
  await rm(file);
  await writeFile(file, line + line.replace('"seq":0', '"seq":3'));
  expect(new Set([first, second, third, await store.revision("run_a")]).size).toBe(4);
});

const created = (runId: string, over = {}): OrreryEventInput => ({
  runId,
  type: "run.created",
  payload: {
    workflowId: "wf",
    workflowVersion: "1",
    vars: {},
    workspace: { hostId: "local", cwd: "/w" },
    ...over,
  },
});

it("gives no kept answer for a run whose private records are gone or damaged", async () => {
  const { dir, store: log } = await jsonl();
  const execution = new FileExecutionStore(dir);
  const store = new ProtectedEventStore(log, execution);
  const inputs = { workflowId: "wf", workflowVersion: "1", sensitiveNames: ["token"], secrets: ["synthetic-7187"] };
  for (const runId of ["run_a", "run_b"]) await execution.putInputs({ ...inputs, runId, vars: {} });
  // The last event of one names a private payload; the other has only its inputs.
  await store.append(created("run_a"));
  await store.append({ runId: "run_a", type: "vars.set", payload: { vars: { echoed: "synthetic-7187" } } });
  await log.append(created("run_b", { executionInputsStored: true }));
  const ref = (await log.read("run_a")).at(-1)!.executionPayloadRef!;
  const memo = new RunMemo<number>(() => store);
  const get = (runId: string) => memo.get(runId, async () => (await store.read(runId)).length);
  const logReads = vi.spyOn(log, "readRange");
  for (const [runId, file, length] of [
    ["run_a", `${ref}.payload.json`, 2],
    ["run_b", "run_b.inputs.json", 1],
  ] as const) {
    expect(await get(runId)).toBe(length);
    logReads.mockClear();
    expect(await get(runId)).toBe(length);
    // The kept answer cost no look into the log.
    expect(logReads).not.toHaveBeenCalled();
    const path = join(dir, "private-execution", file);
    const sealed = await readFile(path);
    await writeFile(path, sealed.subarray(1));
    await expect(get(runId)).rejects.toMatchObject({ code: "RUN_STATE" });
    await rm(path);
    await expect(get(runId)).rejects.toMatchObject({ code: "RUN_STATE" });
    // Put back, it is the run it was.
    await writeFile(path, sealed, { mode: 0o600 });
    expect(await get(runId)).toBe(length);
  }
});

it("gives no kept answer for a run that turns out to be a legacy sensitive one", async () => {
  const { dir, store: log } = await jsonl();
  const workflows = new InMemoryWorkflowVersionStore();
  const store = new ProtectedEventStore(log, new FileExecutionStore(dir), workflows);
  await log.append(created("run_parent", { workflowId: "secret" }));
  await log.append(created("run_a", { parentRunId: "run_parent" }));
  const memo = new RunMemo<number>(() => store);
  const get = () => memo.get("run_a", async () => (await store.read("run_a")).length);
  expect(await get()).toBe(1);
  const definition = parseWorkflow(
    "id: secret\nname: Secret\ninputSchema:\n  fields:\n    token: { type: string, sensitive: true }\n" +
      "start: end\nnodes: { end: { type: end } }\nedges: []",
  );
  await workflows.put({ ...definition, version: "1" });
  await expect(get()).rejects.toThrow("legacy sensitive execution");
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

describe("a look at each run", () => {
  const ids = Array.from({ length: 40 }, (_, i) => `run-${i}`);
  it("answers in the order of the runs, with at most sixteen looked at at once", async () => {
    let now = 0;
    let most = 0;
    const answers = await ofEachRun(ids, async (id) => {
      most = Math.max(most, ++now);
      await new Promise((done) => setTimeout(done, id.endsWith("0") ? 5 : 0));
      now--;
      return id;
    });
    expect(answers).toEqual(ids);
    expect(most).toBe(16);
  });
  it("fails with the first run that cannot be read, not the quickest to fail, and begins no more", async () => {
    const begun: string[] = [];
    const looked = ofEachRun(ids, async (id) => {
      begun.push(id);
      if (id === "run-3") await new Promise((done) => setTimeout(done, 5));
      if (id === "run-3" || id === "run-9") throw new Error(id);
    });
    await expect(looked).rejects.toThrow("run-3");
    expect(begun).toEqual(ids.slice(0, 16));
  });
});
