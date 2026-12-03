// The read counters beside each memory journal (#1404): counted per entry, kept to the live
// entries, dropped on forget, and never in the journal. One file per journal, replaced whole.
import { mkdtemp, readdir, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import {
  FileMemoryUsage,
  InMemoryMemoryJournal,
  InMemoryMemoryUsage,
  JsonlMemoryJournal,
  MEMORY_JOURNAL_DIR,
  MEMORY_USAGE_DIR,
  type MemoryUsageLog,
} from "../src/index.js";

const dirs: string[] = [];
const temp = async () => {
  const dir = await mkdtemp(join(tmpdir(), "orca-memory-usage-"));
  dirs.push(dir);
  return dir;
};
afterEach(async () => {
  while (dirs.length) await rm(dirs.pop()!, { recursive: true, force: true });
});

const WS = "ws-1";
const T1 = "2026-12-03T01:00:00.000Z";
const T2 = "2026-12-03T02:00:00.000Z";

describe.each<[string, () => Promise<MemoryUsageLog>]>([
  ["in memory", async () => new InMemoryMemoryUsage()],
  ["on disk", async () => new FileMemoryUsage(await temp())],
])("memory usage %s", (_label, make) => {
  it("counts one read per entry per call, keeps the last time, and only live entries", async () => {
    const usage = await make();
    expect(await usage.read(WS)).toEqual({});
    await usage.record(WS, ["a", "b", "a", "gone"], T1, new Set(["a", "b"]));
    await usage.record(WS, ["a"], T2, new Set(["a", "b"]));
    expect(await usage.read(WS)).toEqual({ a: { reads: 2, lastRead: T2 }, b: { reads: 1, lastRead: T1 } });
    // An entry no longer live is dropped at the next write: at most one count per held entry.
    await usage.record(WS, ["a"], T2, new Set(["a"]));
    expect(Object.keys(await usage.read(WS))).toEqual(["a"]);
  });

  it("drops a forgotten entry's count", async () => {
    const usage = await make();
    await usage.record(WS, ["a", "b"], T1, new Set(["a", "b"]));
    await usage.forget(WS, "a");
    await usage.forget(WS, "never");
    expect(await usage.read(WS)).toEqual({ b: { reads: 1, lastRead: T1 } });
  });

  it("keeps journals apart and refuses an id that is a path", async () => {
    const usage = await make();
    await usage.record(WS, ["a"], T1, new Set(["a"]));
    expect(await usage.read("ws-2")).toEqual({});
    await expect(usage.read("../x")).rejects.toMatchObject({ code: "MEMORY_INVALID" });
  });
});

describe("FileMemoryUsage", () => {
  it("holds ids, counts and times only", async () => {
    const dir = await temp();
    const usage = new FileMemoryUsage(dir);
    await usage.record(WS, ["mem_1"], T1, new Set(["mem_1"]));
    expect(JSON.parse(await readFile(join(dir, `${WS}.json`), "utf8"))).toEqual({
      version: 1,
      entries: { mem_1: { reads: 1, lastRead: T1 } },
    });
    expect((await readdir(dir)).filter((f) => f.endsWith(".tmp"))).toEqual([]);
  });

  it.each([
    ["damaged JSON", "{not json"],
    ["the wrong shape", JSON.stringify({ version: 1, entries: { mem_1: { reads: -1, lastRead: T1 } } })],
  ])("refuses a file with %s as unknown, never zero, and leaves it as it is", async (_label, body) => {
    const dir = await temp();
    const usage = new FileMemoryUsage(dir);
    const file = join(dir, `${WS}.json`);
    await writeFile(file, body);
    await expect(usage.read(WS)).rejects.toMatchObject({
      code: "MEMORY_INVALID",
      details: { reason: "usage-unreadable" },
    });
    await expect(usage.record(WS, ["mem_1"], T2, new Set(["mem_1"]))).rejects.toMatchObject({
      details: { reason: "usage-unreadable" },
    });
    await expect(usage.forget(WS, "mem_1")).rejects.toMatchObject({ details: { reason: "usage-unreadable" } });
    expect(await readFile(file, "utf8")).toBe(body);
    // Removing it starts the counts again.
    await rm(file);
    expect(await usage.read(WS)).toEqual({});
  });

  it("keeps up with concurrent writers: no count is lost", async () => {
    const usage = new FileMemoryUsage(await temp());
    const live = new Set(["a"]);
    await Promise.all(Array.from({ length: 10 }, () => usage.record(WS, ["a"], T1, live)));
    expect((await usage.read(WS)).a?.reads).toBe(10);
  });
});

describe("a journal's usage", () => {
  it("lives beside the JSONL journal, in its own directory, and is never a journal", async () => {
    const dir = await temp();
    const journal = new JsonlMemoryJournal(dir);
    await journal.usage.record(WS, ["a"], T1, new Set(["a"]));
    expect(await readdir(join(dir, MEMORY_JOURNAL_DIR, MEMORY_USAGE_DIR))).toContain(`${WS}.json`);
    expect(await journal.list()).toEqual([]);
    expect(await journal.read(WS)).toEqual([]);
    expect(new InMemoryMemoryJournal().usage).toBeInstanceOf(InMemoryMemoryUsage);
  });
});
