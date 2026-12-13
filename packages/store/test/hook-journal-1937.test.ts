/**
 * #1937: the hook journal. The conformance suite on the memory backend, on a file store and on
 * the files beside a SQLite store (the journal has no table: it is JSONL on every durable
 * backend, as the memory journal), then what only the files can show: a refused write changes no
 * byte, an unterminated last line included, and a healthy write cuts that line off.
 */
import { appendFile, mkdtemp, readFile, rm, writeFile, type FileHandle } from "node:fs/promises";
import { DatabaseSync } from "node:sqlite";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { FakeClock } from "@orrery/core";
import {
  fileStores,
  InMemoryHookJournal,
  JsonlHookJournal,
  openHookJournal,
  SQLITE_METADATA_FILE,
  sqliteStores,
  STORE_CONTRACT_VERSIONS,
  type Stores,
} from "@orrery/store";
import {
  deliveryIdOf,
  JOURNAL,
  opening,
  runHookJournalConformance,
  type HookJournalBackend,
} from "./conformance/hook-journal-conformance.js";

const memory: HookJournalBackend = {
  name: "memory",
  durable: false,
  async create(clock) {
    const journal = new InMemoryHookJournal(clock);
    return { journal, reopen: () => journal, dispose: async () => {} };
  },
};

function durable(name: "file" | "sqlite"): HookJournalBackend {
  return {
    name,
    durable: true,
    async create(clock) {
      const dir = await mkdtemp(join(tmpdir(), `orrery-hook-journal-${name}-`));
      const stores: Stores = name === "file" ? fileStores(dir, clock) : sqliteStores(dir, { clock });
      return {
        journal: openHookJournal(dir, clock),
        reopen: () => openHookJournal(dir, clock),
        async dispose() {
          if (name === "sqlite") {
            stores.close?.();
            // Beside the database, never in it: no table, no migration.
            const db = new DatabaseSync(join(dir, SQLITE_METADATA_FILE));
            const tables = db.prepare("select name from sqlite_master where type = 'table'").all() as {
              name: string;
            }[];
            db.close();
            expect(tables.map((t) => t.name).filter((t) => /hook/i.test(t))).toEqual([]);
          }
          await rm(dir, { recursive: true, force: true });
        },
      };
    },
  };
}

runHookJournalConformance(memory);
runHookJournalConformance(durable("file"));
runHookJournalConformance(durable("sqlite"));

describe("the hook journal's files (#1937)", () => {
  const setup = async () => {
    const dir = await mkdtemp(join(tmpdir(), "orrery-hook-journal-tail-"));
    const clock = new FakeClock(Date.UTC(2026, 11, 10, 21));
    const journal = openHookJournal(dir, clock);
    await journal.open(JOURNAL, opening(1));
    await journal.open(JOURNAL, opening(2));
    const file = journal.file(JOURNAL);
    return { dir, journal, file, dispose: () => rm(dir, { recursive: true, force: true }) };
  };
  /** A complete record another write left without its newline: never acknowledged. */
  const unterminated = (seq: number, n: number) =>
    JSON.stringify({ ...opening(n), type: "hook.delivery.opened", v: 1, seq, at: "2026-12-10T21:00:00.000Z" });

  it("is one more seam at contract version 1", () => {
    expect(STORE_CONTRACT_VERSIONS.hookJournal).toBe(1);
  });

  it("changes no byte when the guard refuses, even over an unterminated complete last line", async () => {
    const { journal, file, dispose } = await setup();
    try {
      await appendFile(file, unterminated(2, 3));
      const before = await readFile(file);
      const guard = () => {
        throw new Error("lease lost");
      };
      // A different key, the tail's own key, and a replay of a committed key: all refused untouched.
      await expect(journal.open(JOURNAL, opening(4), { guard })).rejects.toThrow("lease lost");
      await expect(journal.open(JOURNAL, opening(3), { guard })).rejects.toThrow("lease lost");
      await expect(journal.open(JOURNAL, opening(1), { guard })).rejects.toThrow("lease lost");
      expect(await readFile(file)).toEqual(before);
      // Readers never see the unterminated line.
      expect((await journal.read(JOURNAL)).map((r) => r.seq)).toEqual([0, 1]);
    } finally {
      await dispose();
    }
  });

  it("changes no byte when the change is refused by the fold or as a conflict, over such a line", async () => {
    const { journal, file, dispose } = await setup();
    try {
      await appendFile(file, unterminated(2, 3));
      const before = await readFile(file);
      await expect(journal.start(JOURNAL, deliveryIdOf(9), 1)).rejects.toThrow(
        expect.objectContaining({ code: "REVISION_STALE" }),
      );
      await expect(journal.open(JOURNAL, opening(1, { event: "run.started" }))).rejects.toThrow(
        expect.objectContaining({ code: "RETRY_CONFLICT" }),
      );
      expect(await readFile(file)).toEqual(before);
    } finally {
      await dispose();
    }
  });

  it("cuts an unacknowledged last line off when a write goes ahead, complete or torn", async () => {
    const { journal, file, dispose } = await setup();
    try {
      await appendFile(file, unterminated(2, 3));
      const written = await journal.open(JOURNAL, opening(4));
      expect(written.fresh).toBe(true);
      const records = await journal.read(JOURNAL);
      expect(records.map((r) => [r.seq, r.deliveryId])).toEqual([
        [0, deliveryIdOf(1)],
        [1, deliveryIdOf(2)],
        [2, deliveryIdOf(4)],
      ]);
      await appendFile(file, '{"type":"hook.deliv');
      await journal.start(JOURNAL, deliveryIdOf(4), 1);
      expect((await readFile(file, "utf8")).endsWith("\n")).toBe(true);
      expect((await journal.read(JOURNAL)).map((r) => r.seq)).toEqual([0, 1, 2, 3]);
    } finally {
      await dispose();
    }
  });

  it("refuses a damaged committed record on read and on write, and writes nothing", async () => {
    const { journal, file, dispose } = await setup();
    try {
      const good = await readFile(file, "utf8");
      const lines = good.split("\n");
      await writeFile(file, [lines[0], "{not json", ""].join("\n"));
      const before = await readFile(file);
      await expect(journal.read(JOURNAL)).rejects.toThrow(expect.objectContaining({ code: "STORE_FORMAT" }));
      await expect(journal.open(JOURNAL, opening(5))).rejects.toThrow(
        expect.objectContaining({ code: "STORE_FORMAT" }),
      );
      expect(await readFile(file)).toEqual(before);
      // A gap in the sequence is damage too.
      await writeFile(file, [lines[1], ""].join("\n"));
      await expect(journal.deliveries(JOURNAL)).rejects.toThrow(expect.objectContaining({ code: "STORE_FORMAT" }));
    } finally {
      await dispose();
    }
  });

  it("serializes writers on separate handles, as two processes would be", async () => {
    const { dir, journal, dispose } = await setup();
    try {
      const other = openHookJournal(dir);
      await Promise.all([3, 4, 5, 6].map((n) => (n % 2 ? journal : other).open(JOURNAL, opening(n))));
      expect((await journal.read(JOURNAL)).map((r) => r.seq)).toEqual([0, 1, 2, 3, 4, 5]);
    } finally {
      await dispose();
    }
  });
});

/** Writes only part of each asked range, then stops writing at all once `budget` writes are spent. */
class ShortWriteJournal extends JsonlHookJournal {
  constructor(
    dir: string,
    clock: FakeClock,
    private readonly behaviour: { cut: number; stallAfter: number },
  ) {
    super(dir, clock);
  }
  writes = 0;
  protected override async writeAt(
    handle: FileHandle,
    buffer: Buffer,
    offset: number,
    length: number,
    position: number,
  ): Promise<number> {
    this.writes += 1;
    if (this.writes > this.behaviour.stallAfter) return 0;
    const take = Math.min(length, this.behaviour.cut);
    const { bytesWritten } = await handle.write(buffer, offset, take, position);
    return bytesWritten;
  }
}

describe("a short write to the hook journal (#1937)", () => {
  const clock = () => new FakeClock(Date.UTC(2026, 11, 10, 21));

  it("never acknowledges a record whose line was only partly written", async () => {
    const dir = await mkdtemp(join(tmpdir(), "orrery-hook-journal-short-"));
    try {
      const c = clock();
      await openHookJournal(dir, c).open(JOURNAL, opening(1));
      const short = new ShortWriteJournal(dir, c, { cut: 7, stallAfter: 1 });
      await expect(short.open(JOURNAL, opening(2))).rejects.toThrow(/not acknowledged/);
      expect(short.writes).toBe(2);
      // The partial bytes are on disk, but never readable as a record.
      const bytes = await readFile(short.file(JOURNAL), "utf8");
      expect(bytes.endsWith("\n")).toBe(false);
      const fresh = openHookJournal(dir, c);
      expect((await fresh.read(JOURNAL)).map((r) => r.deliveryId)).toEqual([deliveryIdOf(1)]);
      // The next write cuts the torn tail and goes ahead.
      const again = await fresh.open(JOURNAL, opening(2));
      expect(again.fresh).toBe(true);
      expect((await fresh.read(JOURNAL)).map((r) => [r.seq, r.deliveryId])).toEqual([
        [0, deliveryIdOf(1)],
        [1, deliveryIdOf(2)],
      ]);
    } finally {
      await rm(dir, { recursive: true, force: true });
    }
  });

  it("finishes a line written in several short pieces before acknowledging it", async () => {
    const dir = await mkdtemp(join(tmpdir(), "orrery-hook-journal-pieces-"));
    try {
      const short = new ShortWriteJournal(dir, clock(), { cut: 5, stallAfter: Number.POSITIVE_INFINITY });
      const written = await short.open(JOURNAL, opening(1));
      expect(written.fresh).toBe(true);
      expect(short.writes).toBeGreaterThan(1);
      expect((await readFile(short.file(JOURNAL), "utf8")).endsWith("\n")).toBe(true);
      expect((await openHookJournal(dir, clock()).read(JOURNAL)).map((r) => r.deliveryId)).toEqual([deliveryIdOf(1)]);
    } finally {
      await rm(dir, { recursive: true, force: true });
    }
  });
});

/** Records directory syncs; can fail the store directory's sync a set number of times. */
class SyncRecordingJournal extends JsonlHookJournal {
  readonly synced: string[] = [];
  constructor(
    private readonly storeDir: string,
    clock: FakeClock,
    private failParentSyncs = 0,
  ) {
    super(storeDir, clock);
  }
  protected override async syncDir(path: string): Promise<void> {
    if (path === this.storeDir && this.failParentSyncs > 0) {
      this.failParentSyncs -= 1;
      throw new Error("injected directory sync failure");
    }
    this.synced.push(path);
    await super.syncDir(path);
  }
}

describe("the hook journal directory on first use (#1937)", () => {
  const clock = () => new FakeClock(Date.UTC(2026, 11, 10, 21));
  const refuse = () => {
    throw new Error("lease lost");
  };

  it("syncs the store directory's entry on acknowledgement after an earlier refused first call created it", async () => {
    const dir = await mkdtemp(join(tmpdir(), "orrery-hook-journal-first-"));
    try {
      const c = clock();
      const refused = new SyncRecordingJournal(dir, c);
      await expect(refused.open(JOURNAL, opening(1), { guard: refuse })).rejects.toThrow("lease lost");
      // The directory now exists, but nothing was acknowledged and nothing synced it.
      expect(refused.synced).toEqual([]);

      const first = new SyncRecordingJournal(dir, c);
      expect((await first.open(JOURNAL, opening(1))).fresh).toBe(true);
      expect(first.synced).toContain(dir);

      // An idempotent replay in a new instance acknowledges too, so it covers the entry as well.
      const replay = new SyncRecordingJournal(dir, c);
      expect((await replay.open(JOURNAL, opening(1))).fresh).toBe(false);
      expect(replay.synced).toContain(dir);
    } finally {
      await rm(dir, { recursive: true, force: true });
    }
  });

  it("does not acknowledge when the store directory's sync fails, and retries it on the next call", async () => {
    const dir = await mkdtemp(join(tmpdir(), "orrery-hook-journal-dirsync-"));
    try {
      const journal = new SyncRecordingJournal(dir, clock(), 1);
      await expect(journal.open(JOURNAL, opening(1))).rejects.toThrow("injected directory sync failure");
      expect(journal.synced).not.toContain(dir);
      // The record's line is written but was never acknowledged; the replay now acknowledges it durably.
      expect((await journal.open(JOURNAL, opening(1))).fresh).toBe(false);
      expect(journal.synced).toContain(dir);
    } finally {
      await rm(dir, { recursive: true, force: true });
    }
  });
});
