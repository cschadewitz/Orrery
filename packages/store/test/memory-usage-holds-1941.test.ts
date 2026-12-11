// Holds a `memory.admitting` gate made (#1941, incubating flag `hooks`), kept beside each memory
// journal with its read counters: by entry, the gate's id and fixed codes only, kept to the live
// entries, dropped on forget, and absent from the file when there are none.
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { FileMemoryUsage, InMemoryMemoryUsage, type MemoryUsageLog } from "../src/index.js";

const dirs: string[] = [];
const temp = async () => {
  const dir = await mkdtemp(join(tmpdir(), "orrery-memory-holds-"));
  dirs.push(dir);
  return dir;
};
afterEach(async () => {
  while (dirs.length) await rm(dirs.pop()!, { recursive: true, force: true });
});

const WS = "ws-1";
const T1 = "2026-12-11T01:00:00.000Z";
const T2 = "2026-12-11T02:00:00.000Z";

describe.each<[string, () => Promise<MemoryUsageLog>]>([
  ["in memory", async () => new InMemoryMemoryUsage()],
  ["on disk", async () => new FileMemoryUsage(await temp())],
])("memory admission holds %s", (_label, make) => {
  it("keeps a hold per live entry, the latest one, until the entry is forgotten", async () => {
    const usage = await make();
    const live = new Set(["a", "b"]);
    expect(await usage.holds(WS)).toEqual({});
    await usage.hold(WS, "a", { at: T1, gate: "review", failed: false }, live);
    await usage.hold(WS, "gone", { at: T1, gate: "review", failed: false }, live);
    await usage.hold(WS, "b", { at: T1, gate: "hooks", failed: true, failure: "HOOK_GATE_THREW" }, live);
    await usage.hold(WS, "a", { at: T2, gate: "second", failed: false }, live);
    expect(await usage.holds(WS)).toEqual({
      a: { at: T2, gate: "second", failed: false },
      b: { at: T1, gate: "hooks", failed: true, failure: "HOOK_GATE_THREW" },
    });
    // Reads and declines keep the holds of live entries.
    await usage.record(WS, ["a"], T2, live);
    await usage.decline(WS, "a", { at: T2, confirmations: 0 }, live);
    expect(Object.keys(await usage.holds(WS)).sort()).toEqual(["a", "b"]);
    await usage.forget(WS, "b");
    expect(Object.keys(await usage.holds(WS))).toEqual(["a"]);
  });
});

describe("FileMemoryUsage holds", () => {
  it("writes no held key until there is a hold, and then ids and codes only", async () => {
    const dir = await temp();
    const usage = new FileMemoryUsage(dir);
    await usage.record(WS, ["mem_1"], T1, new Set(["mem_1"]));
    const file = join(dir, `${WS}.json`);
    expect(JSON.parse(await readFile(file, "utf8"))).not.toHaveProperty("held");
    await usage.hold(WS, "mem_1", { at: T2, gate: "review", failed: false }, new Set(["mem_1"]));
    expect(JSON.parse(await readFile(file, "utf8"))).toEqual({
      version: 1,
      entries: { mem_1: { reads: 1, lastRead: T1 } },
      held: { mem_1: { at: T2, gate: "review", failed: false } },
    });
  });

  it("refuses a file whose holds are not ids and codes", async () => {
    const dir = await temp();
    await writeFile(
      join(dir, `${WS}.json`),
      JSON.stringify({ version: 1, entries: {}, held: { a: { at: T1, gate: "x".repeat(65), failed: false } } }),
    );
    await expect(new FileMemoryUsage(dir).holds(WS)).rejects.toMatchObject({ details: { reason: "usage-unreadable" } });
  });
});
