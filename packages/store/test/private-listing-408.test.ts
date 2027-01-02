/** #408: readers of the public log, and writers that look for a record to authenticate, take no list of every record. */
import { appendFile, mkdtemp, readFile, readdir, rm, writeFile } from "node:fs/promises";
import { randomBytes } from "node:crypto";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { FileExecutionStore, InMemoryEventStore, ProtectedEventStore } from "@orrery/store";

const listed = vi.hoisted(() => ({ count: 0 }));
vi.mock("node:fs/promises", async (original) => {
  const fs = await original<typeof import("node:fs/promises")>();
  const counted = (...args: Parameters<typeof fs.readdir>) => {
    if (String(args[0]).endsWith("private-execution")) listed.count++;
    return fs.readdir(...args);
  };
  return { ...fs, readdir: counted };
});

let root: string;
let store: FileExecutionStore;
const path = (name: string) => join(root, "private-execution", name);
const overlays = async () => (await readdir(path(""))).filter((name) => name.includes(".sensitivity."));
/** How many lists of every record `work` took. */
const lists = async (work: () => Promise<unknown>) => {
  const before = listed.count;
  await work();
  return listed.count - before;
};
const payload = (ref: string) =>
  store.putPayload(ref, { type: "vars.set", runId: "run", payload: { vars: { secret: "synthetic" } } });
const check = () => store.checkPayload("run", "sealed", "vars.set");
const refused = { code: "RUN_STATE" };

beforeEach(async () => {
  root = await mkdtemp(join(tmpdir(), "orrery-408-"));
  store = new FileExecutionStore(root);
  await store.putInputs({
    runId: "run",
    workflowId: "private",
    workflowVersion: "1",
    vars: { secret: "synthetic" },
    sensitiveNames: ["secret"],
    secrets: ["synthetic"],
  });
  await store.addSensitivity("run", { sensitiveNames: ["next"], secrets: ["next-synthetic"] });
  await payload("sealed");
});
afterEach(() => rm(root, { recursive: true, force: true }));

it("checks a payload, its inputs and its sealed overlays without a list of every record", async () => {
  expect(await lists(check)).toBe(0);
  expect(await lists(async () => expect(await store.hasInputs("run")).toBe(true))).toBe(0);
  expect(await store.hasInputs("another")).toBe(false);
  await expect(store.checkPayload("another", "sealed", "vars.set")).rejects.toMatchObject(refused);
  await expect(store.checkPayload("run", "sealed", "run.started")).rejects.toMatchObject(refused);
  await expect(store.checkPayload("run", "missing", "vars.set")).rejects.toMatchObject(refused);
});

it.each(["payload", "inputs", "overlay", "key"] as const)("refuses a %s that is changed or gone", async (kind) => {
  const name = { payload: "sealed.payload.json", inputs: "run.inputs.json", key: ".execution-key" };
  const file = path(kind === "overlay" ? (await overlays())[0]! : name[kind]);
  const bytes = await readFile(file);
  const changed = Buffer.from(bytes);
  changed[changed.length >> 1]! ^= 1;
  await writeFile(file, changed);
  await expect(check()).rejects.toMatchObject(refused);
  await writeFile(file, bytes);
  await check();
  await rm(file);
  await expect(check()).rejects.toMatchObject(refused);
});

it("leaves an overlay that no payload names to those who read or write the run's secrets", async () => {
  const [sealed] = await overlays();
  await store.addSensitivity("run", { sensitiveNames: [], secrets: ["late-synthetic"] });
  const late = (await overlays()).find((name) => name !== sealed)!;
  await writeFile(path(late), "not a record");
  await check();
  await expect(store.getInputs("run")).rejects.toMatchObject(refused);
  await expect(store.getPayload("run", "sealed", "vars.set")).rejects.toMatchObject(refused);
  await expect(payload("next")).rejects.toMatchObject(refused);
});

it("still vouches for which overlays there are in an observation", async () => {
  const observed = await store.observe(check, { maxRecords: 32 });
  await observed.verifyUnchanged();
  await store.addSensitivity("run", { sensitiveNames: [], secrets: [] });
  await expect(observed.verifyUnchanged()).rejects.toMatchObject(refused);
});

it("reads a run's public log without a list of every record", async () => {
  const events = new ProtectedEventStore(new InMemoryEventStore(), store);
  await events.append({ type: "vars.set", runId: "run", payload: { vars: { secret: "synthetic" } } });
  expect(await lists(() => events.read("run"))).toBe(0);
  expect(await lists(() => events.readRange("run", { limit: 1 }))).toBe(0);
  await rm(path((await overlays())[0]!));
  await expect(events.read("run")).rejects.toMatchObject(refused);
});

it("authenticates the record it wrote last before it writes, and another where that one is gone", async () => {
  const write = (id: string) => store.putGeneration(id, { id });
  await write("one");
  expect(await lists(() => write("two"))).toBe(0);
  // One that does not vouch for the key is no reason to trust the key, nor to refuse it.
  await appendFile(path("two.generation.json"), "no longer a record");
  expect(await lists(() => write("three"))).toBe(1);
  await rm(path("three.generation.json"));
  expect(await lists(() => write("four"))).toBe(1);

  const key = await readFile(path(".execution-key"));
  await writeFile(path(".execution-key"), randomBytes(32));
  await expect(write("five")).rejects.toMatchObject(refused);
  await rm(path("four.generation.json"));
  await expect(write("five")).rejects.toMatchObject(refused);
  await writeFile(path(".execution-key"), key);
  await write("five");
});
