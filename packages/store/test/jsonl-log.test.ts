/** The on-disk sequencing both JSONL stores append through, and the lock file under it. */
import { mkdir, mkdtemp, readdir, readFile, rm, unlink, writeFile } from "node:fs/promises";
import { hostname, tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { z } from "zod";
import { consoleLogger, isOrreryError, type Logger } from "@orrery/core";
import { JsonlLogDir, withFileLock } from "@orrery/store";

const dirs: string[] = [];
afterEach(async () => {
  for (const d of dirs.splice(0)) await rm(d, { recursive: true, force: true });
});

async function tmp(): Promise<string> {
  const d = await mkdtemp(join(tmpdir(), "orrery-log-"));
  dirs.push(d);
  return d;
}

function capture(): { logger: Logger; lines: string[] } {
  const lines: string[] = [];
  return { logger: consoleLogger("warn", {}, (l) => lines.push(l)), lines };
}

const Row = z.object({ seq: z.number(), n: z.number() });
const row = (n: number) => (seq: number) => ({ seq, n });

describe("JsonlLogDir", () => {
  it("assigns seq from the file, so two instances over one directory extend one log", async () => {
    const d = await tmp();
    const a = new JsonlLogDir(d);
    const b = new JsonlLogDir(d);
    await a.append("k", row(1));
    await b.append("k", row(2));
    await a.append("k", row(3));
    expect((await a.read("k", Row)).map((r) => [r.seq, r.n])).toEqual([
      [0, 1],
      [1, 2],
      [2, 3],
    ]);
    expect(await b.read("k", Row)).toEqual(await a.read("k", Row));
  });

  it("keeps seq unique and gap-free while two instances append concurrently", async () => {
    const d = await tmp();
    const a = new JsonlLogDir(d);
    const b = new JsonlLogDir(d);
    const appends = Array.from({ length: 10 }, (_, i) => [a.append("k", row(i)), b.append("k", row(100 + i))]).flat();
    await Promise.all(appends);
    const seqs = (await a.read("k", Row)).map((r) => r.seq);
    expect(seqs).toEqual(Array.from({ length: 20 }, (_, i) => i));
    // Nothing but the log is left behind: no lock, no scratch files.
    expect(await readdir(d)).toEqual(["k.jsonl"]);
  });

  it("continues after the last record's seq rather than counting lines", async () => {
    const d = await tmp();
    // A log two pre-fix processes numbered 0, 1, 1: the next event must not be a third 1, nor 3.
    await writeFile(join(d, "k.jsonl"), '{"seq":0,"n":1}\n\n{"seq":1,"n":2}\n{"seq":1,"n":3}\n');
    expect((await new JsonlLogDir(d).append("k", row(4))).seq).toBe(2);
  });

  it("truncates a torn tail on the next append and skips it on reads until then", async () => {
    const d = await tmp();
    const { logger, lines } = capture();
    const logs = new JsonlLogDir(d, { logger });
    await logs.append("k", row(1));
    await logs.append("k", row(2));
    // The process died between writing part of the line and finishing it.
    await writeFile(join(d, "k.jsonl"), '{"seq":2,"n', { flag: "a" });

    expect((await new JsonlLogDir(d, { logger }).read("k", Row)).map((r) => r.seq)).toEqual([0, 1]);
    expect(lines.some((l) => l.includes("not JSON"))).toBe(true);

    // A fresh instance has no cache and repairs before it writes; the cached one sees the size change and does the same.
    expect((await new JsonlLogDir(d, { logger }).append("k", row(3))).seq).toBe(2);
    expect(lines.some((l) => l.includes("torn tail"))).toBe(true);
    expect((await logs.append("k", row(4))).seq).toBe(3);
    expect(await readFile(join(d, "k.jsonl"), "utf8")).toBe(
      '{"seq":0,"n":1}\n{"seq":1,"n":2}\n{"seq":2,"n":3}\n{"seq":3,"n":4}\n',
    );
  });

  it("skips a corrupt line in the middle with a warning, but a schema failure still throws", async () => {
    const d = await tmp();
    const { logger, lines } = capture();
    await writeFile(join(d, "k.jsonl"), '{"seq":0,"n":1}\nnot json\n{"seq":1,"n":2}\n');
    const logs = new JsonlLogDir(d, { logger });
    expect((await logs.read("k", Row)).map((r) => r.n)).toEqual([1, 2]);
    expect(lines).toHaveLength(1);
    expect(logs.parseLine("k", "still not json", Row)).toBeUndefined();
    expect(() => logs.parseLine("k", '{"seq":"x"}', Row)).toThrow();
    // Without a logger the corrupt line is still skipped, just silently.
    expect((await new JsonlLogDir(d).read("k", Row)).map((r) => r.n)).toEqual([1, 2]);
    await writeFile(join(d, "bad.jsonl"), '{"seq":0,"n":"x"}\n');
    await expect(logs.read("bad", Row)).rejects.toThrow();
  });

  it("never creates its directory on a read, a scan, a list or a rewrite that adds nothing", async () => {
    const root = await tmp();
    const log = new JsonlLogDir(join(root, "logs"));
    expect(await log.read("k", Row)).toEqual([]);
    expect(await log.readCommitted("k", Row)).toEqual([]);
    expect(await log.lines("k")).toEqual([]);
    await log.scanLines("k", () => true);
    await log.scanLinesBackward("k", () => true);
    expect(await log.keys()).toEqual([]);
    expect(await log.rewrite("k", Row, () => undefined)).toBe(false);
    expect(await log.rewrite("k", Row, (rows) => rows)).toBe(false);
    expect(await readdir(root)).toEqual([]);
    await log.append("k", row(1));
    expect(await log.keys()).toEqual(["k"]);
  });

  it("lists logs only, not lock or scratch files", async () => {
    const d = await tmp();
    const logs = new JsonlLogDir(d);
    await logs.append("b", row(1));
    await logs.append("a", row(1));
    await writeFile(join(d, "a.jsonl.lock"), "{}");
    await writeFile(join(d, "a.jsonl.lock.1.x.tmp"), "{}");
    expect(await logs.keys()).toEqual(["a", "b"]);
    expect(await logs.read("missing", Row)).toEqual([]);
    expect(await logs.lines("missing")).toEqual([]);
  });

  it("waits for a live lock and gives up with STORE_LOCK_TIMEOUT", async () => {
    const d = await tmp();
    const { logger, lines } = capture();
    const logs = new JsonlLogDir(d, { logger, lock: { timeoutMs: 150 } });
    await writeFile(join(d, "k.jsonl.lock"), JSON.stringify({ pid: process.pid, at: Date.now() }));
    await expect(logs.append("k", row(1))).rejects.toSatisfy((e) => isOrreryError(e, "STORE_LOCK_TIMEOUT"));
    // A failed append does not wedge the queue for the key.
    await unlink(join(d, "k.jsonl.lock"));
    expect((await logs.append("k", row(1))).seq).toBe(0);
    expect(lines).toEqual([]);
  });

  it("recovers a proven dead directory owner and refuses legacy or unreadable locks", async () => {
    const d = await tmp();
    const { logger, lines } = capture();
    const logs = new JsonlLogDir(d, { logger, lock: { timeoutMs: 0 } });
    const lock = join(d, "k.jsonl.lock");
    await mkdir(lock);
    await writeFile(
      join(lock, "owner.2147483647.dead-beef.json"),
      JSON.stringify({ pid: 2147483647, at: Date.now(), host: hostname() }),
    );
    expect((await logs.append("k", row(1))).seq).toBe(0);
    await writeFile(lock, JSON.stringify({ pid: 2147483647, at: 0 }));
    await expect(logs.append("k", row(2))).rejects.toSatisfy((e) => isOrreryError(e, "STORE_LOCK_TIMEOUT"));
    await unlink(lock);
    await mkdir(lock);
    await expect(logs.append("k", row(2))).rejects.toSatisfy((e) => isOrreryError(e, "STORE_LOCK_TIMEOUT"));
    expect(lines.filter((l) => l.includes("stale lock"))).toHaveLength(1);
  });
});

describe("JsonlLogDir.rewrite (#1394)", () => {
  const Text = z.object({ seq: z.number(), text: z.string() });
  const text = (value: string) => (seq: number) => ({ seq, text: value });

  it("replaces records at their seq, and a writer whose tail cache describes the old file recovers", async () => {
    const d = await tmp();
    const a = new JsonlLogDir(d);
    const b = new JsonlLogDir(d);
    for (const value of ["one", "the secret", "three"]) await a.append("k", text(value));
    expect(
      await b.rewrite("k", Text, (records) => records.map((r) => (r.text === "the secret" ? { ...r, text: "-" } : r))),
    ).toBe(true);
    // `a` cached the old file's size and inode; its next append must re-read, not trust them.
    await a.append("k", text("four"));
    expect((await b.read("k", Text)).map((r) => [r.seq, r.text])).toEqual([
      [0, "one"],
      [1, "-"],
      [2, "three"],
      [3, "four"],
    ]);
    expect(await readFile(join(d, "k.jsonl"), "utf8")).not.toContain("secret");
    expect(await readdir(d)).toEqual(["k.jsonl"]);
  });

  it("leaves the log byte for byte as it was when the transform declines or breaks the sequence", async () => {
    const d = await tmp();
    const log = new JsonlLogDir(d);
    for (const value of ["one", "two"]) await log.append("k", text(value));
    const before = await readFile(join(d, "k.jsonl"));
    expect(await log.rewrite("k", Text, () => undefined)).toBe(false);
    for (const transform of [
      (records: { seq: number; text: string }[]) => records.slice(1),
      (records: { seq: number; text: string }[]) => records.map((r) => ({ ...r, seq: r.seq + 1 })),
      () => {
        throw new Error("transform failed");
      },
    ])
      await expect(log.rewrite("k", Text, transform)).rejects.toThrow();
    expect(await readFile(join(d, "k.jsonl"))).toEqual(before);
    await log.append("k", text("three"));
    expect((await log.read("k", Text)).map((r) => r.seq)).toEqual([0, 1, 2]);
  });

  it("refuses to change or drop a complete line it cannot decode or parse, and leaves out a torn tail", async () => {
    const d = await tmp();
    const log = new JsonlLogDir(d);
    await writeFile(join(d, "bad.jsonl"), '{"seq":0,"text":"a"}\nnot json\n{"seq":2,"text":"c"}\n');
    const bad = await readFile(join(d, "bad.jsonl"));
    await expect(log.rewrite("bad", Text, (r) => r)).rejects.toSatisfy((e: unknown) => isOrreryError(e, "STORE_WRITE"));
    expect(await readFile(join(d, "bad.jsonl"))).toEqual(bad);
    // Invalid UTF-8 inside a string of a complete, otherwise valid line: decoding would replace
    // it and JSON would still parse, so the rewrite would change a record it never touched.
    await writeFile(
      join(d, "bytes.jsonl"),
      Buffer.concat([
        Buffer.from('{"seq":0,"text":"a"}\n{"seq":1,"text":"b'),
        Buffer.from([0xff, 0xfe]),
        Buffer.from('"}\n'),
      ]),
    );
    const malformed = await readFile(join(d, "bytes.jsonl"));
    await expect(
      log.rewrite("bytes", Text, (r) => r.map((x) => (x.seq === 0 ? { ...x, text: "-" } : x))),
    ).rejects.toSatisfy((e: unknown) => isOrreryError(e, "STORE_WRITE"));
    expect(await readFile(join(d, "bytes.jsonl"))).toEqual(malformed);
    await writeFile(join(d, "torn.jsonl"), '{"seq":0,"text":"a"}\n{"seq":1,"te');
    expect(await log.rewrite("torn", Text, (r) => r)).toBe(true);
    expect(await readFile(join(d, "torn.jsonl"), "utf8")).toBe('{"seq":0,"text":"a"}\n');
  });

  it("is never read from a scratch file an interrupted rewrite left, and replaces it next time", async () => {
    const d = await tmp();
    const log = new JsonlLogDir(d);
    await log.append("k", text("one"));
    // What a crash between writing the scratch file and the rename leaves: the old log, whole.
    await writeFile(join(d, "k.jsonl.rewrite"), '{"seq":0,"te');
    expect((await log.read("k", Text)).map((r) => r.text)).toEqual(["one"]);
    expect(await log.keys()).toEqual(["k"]);
    expect(await log.rewrite("k", Text, (records) => records.map((r) => ({ ...r, text: "-" })))).toBe(true);
    expect((await log.read("k", Text)).map((r) => r.text)).toEqual(["-"]);
    expect(await readdir(d)).toEqual(["k.jsonl"]);
  });

  it("is atomic against appends from another handle", async () => {
    const d = await tmp();
    const a = new JsonlLogDir(d);
    const b = new JsonlLogDir(d);
    await a.append("k", text("x"));
    await Promise.all([
      ...Array.from({ length: 6 }, (_, i) => a.append("k", text(`a${i}`))),
      ...Array.from({ length: 3 }, () => b.rewrite("k", Text, (records) => records.map((r) => ({ ...r, text: "-" })))),
      ...Array.from({ length: 6 }, (_, i) => b.append("k", text(`b${i}`))),
    ]);
    expect((await a.read("k", Text)).map((r) => r.seq)).toEqual(Array.from({ length: 13 }, (_, i) => i));
  });
});

describe("withFileLock", () => {
  it("runs critical sections one at a time and releases on both paths", async () => {
    const d = await tmp();
    const lock = join(d, "x.lock");
    let inside = 0;
    let overlaps = 0;
    const section = async (fail: boolean) =>
      withFileLock(lock, async () => {
        if (inside++ > 0) overlaps++;
        await new Promise((r) => setTimeout(r, 5));
        inside--;
        if (fail) throw new Error("boom");
        return "ok";
      });
    const results = await Promise.allSettled([section(false), section(true), section(false), section(false)]);
    expect(overlaps).toBe(0);
    expect(results.map((r) => r.status)).toEqual(["fulfilled", "rejected", "fulfilled", "fulfilled"]);
    expect(await readdir(d)).toEqual([]);
  });

  it("never steals a live holder by age", async () => {
    const lock = join(await tmp(), "x.lock");
    let entered!: () => void;
    const ready = new Promise<void>((resolve) => {
      entered = resolve;
    });
    let release!: () => void;
    const held = new Promise<void>((resolve) => {
      release = resolve;
    });
    const first = withFileLock(lock, async () => {
      entered();
      await held;
    });
    await ready;
    await expect(withFileLock(lock, async () => undefined, { staleMs: 0, timeoutMs: 0 })).rejects.toMatchObject({
      code: "STORE_LOCK_TIMEOUT",
    });
    release();
    await first;
    await withFileLock(lock, async () => undefined);
  });
});
