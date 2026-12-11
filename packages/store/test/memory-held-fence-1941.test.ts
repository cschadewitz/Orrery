/**
 * #1941: a `memory.admitting` hold is a `memory.held` record in the memory journal itself, not
 * kept beside it. The fence: a reader from before the record (its event schema without
 * `memory.held`) refuses the whole journal when it reads one, rather than skip the line, so an
 * older daemon can neither admit a held note nor rewrite the hold away. The refusal writes nothing.
 * A journal with no hold is as an older daemon wrote it.
 */
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { z } from "zod";
import { MemoryEventSchema, type MemoryEventInput } from "@orrery/core";
import { JsonlLogDir, JsonlMemoryJournal, MEMORY_JOURNAL_DIR, MEMORY_USAGE_DIR } from "@orrery/store";

const WS = "ws-1";
const dirs: string[] = [];
afterEach(async () => {
  while (dirs.length) await rm(dirs.pop()!, { recursive: true, force: true });
});

const proposal: MemoryEventInput = {
  type: "memory.added",
  origin: { kind: "agent" },
  payload: {
    entry: {
      id: "mem_1",
      kind: "convention",
      owner: { kind: "user", principal: "casey" },
      place: { kind: "project", workspace: WS },
      text: "Use pnpm.",
      sources: [{ kind: "run", ref: "run_a" }],
      trust: "inferred",
      level: "L1",
      status: "proposed",
      visibility: "private",
      validFrom: "2026-12-01T00:00:00Z",
      supersedes: [],
      copies: [],
      origin: { kind: "agent" },
      createdAt: "2026-12-01T00:00:00Z",
      updatedAt: "2026-12-01T00:00:00Z",
    },
  },
};

/** The event schema a daemon from before #1941 reads the journal with. */
const OlderMemoryEventSchema = z.discriminatedUnion(
  "type",
  MemoryEventSchema.options.filter((option) => option.shape.type.value !== "memory.held") as never,
);

describe("memory.held in the journal (#1941)", () => {
  it("is kept in the journal, nothing beside it; an older reader refuses the journal and writes nothing", async () => {
    const dir = await mkdtemp(join(tmpdir(), "orrery-memory-held-"));
    dirs.push(dir);
    const journal = new JsonlMemoryJournal(dir);
    await journal.append(WS, proposal);
    const file = join(dir, MEMORY_JOURNAL_DIR, `${WS}.jsonl`);
    const older = new JsonlLogDir(join(dir, MEMORY_JOURNAL_DIR));
    // Before any hold an older reader reads it whole.
    expect(await older.read(WS, OlderMemoryEventSchema)).toHaveLength(1);

    await journal.append(WS, {
      type: "memory.held",
      origin: { kind: "system", runId: "run_c" },
      payload: { entryId: "mem_1", gate: "review", failed: false },
    });
    expect((await journal.state(WS)).held).toEqual({
      mem_1: { at: expect.any(String), gate: "review", failed: false },
    });
    // Nothing was written beside the journal.
    await expect(readFile(join(dir, MEMORY_JOURNAL_DIR, MEMORY_USAGE_DIR, `${WS}.json`))).rejects.toThrow();

    const before = await readFile(file);
    await expect(older.read(WS, OlderMemoryEventSchema)).rejects.toThrow();
    expect(await readFile(file)).toEqual(before);
    // The current reader still reads it, and the hold stands.
    expect((await new JsonlMemoryJournal(dir).state(WS)).held["mem_1"]).toMatchObject({ gate: "review" });
  });
});
