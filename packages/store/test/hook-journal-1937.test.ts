/**
 * #1937: the hook journal. The conformance suite on the memory backend, on a file store and on
 * the files beside a SQLite store (the journal has no table: it is JSONL on every durable
 * backend, as the memory journal), then what only the files can show: a refused write changes no
 * byte, an unterminated last line included, and a healthy write cuts that line off.
 */
import { appendFile, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { DatabaseSync } from "node:sqlite";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { FakeClock } from "@orrery/core";
import {
  fileStores,
  InMemoryHookJournal,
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
