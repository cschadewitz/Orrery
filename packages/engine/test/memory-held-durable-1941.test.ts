/**
 * #1941, review: a `memory.admitting` hold is a durable fact of the note. It is a `memory.held`
 * record in the memory journal itself, so `auto` admission honours it whether or not a gate is
 * wired, and with nothing kept beside the journal (the usage file gone or rewritten by an older
 * daemon). Only a person admits a held note: the journal refuses a policy's activation of one.
 * Synthetic: a proposal written straight to a file-backed journal, no hooks run.
 */
import { mkdtemp, readFile, rm, stat } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  memoryEntries,
  memorySessionPlace,
  MemoryEntrySchema,
  narrowestPlace,
  OrreryError,
  type MemoryEvidence,
} from "@orrery/core";
import { JsonlMemoryJournal, MEMORY_JOURNAL_DIR, MEMORY_USAGE_DIR, memoryStores } from "@orrery/store";
import { daemonOwnerPeople, MemoryService, type MemoryAdmittingGate } from "../src/index.js";

const WORKSPACE = "3c1e9a6b-2f4d-4b8e-9a0c-1d2e3f4a5b6c";
const OWNER = "local-owner";
const owner = { principalId: OWNER, credentialId: "cred-owner" };
const NOTE = "Use pnpm, not npm.";
const CANARY = "held-durable-canary-1941";

const dirs: string[] = [];
const services: MemoryService[] = [];
beforeEach(() => {
  vi.stubEnv("ORRERY_INCUBATING", "hooks");
  vi.stubEnv("ORRERY_EXPERIMENTAL", "project-memory");
});
afterEach(async () => {
  for (const service of services.splice(0)) service.close();
  for (const dir of dirs.splice(0)) await rm(dir, { recursive: true, force: true });
  vi.unstubAllEnvs();
});

/** A service over the file-backed journal in `dir`: a fresh one is a daemon restarted on the same store. */
function service(dir: string) {
  const stores = memoryStores();
  const journal = new JsonlMemoryJournal(dir);
  const memory = new MemoryService({
    journal,
    events: stores.events,
    execution: stores.execution,
    workspace: WORKSPACE,
    people: daemonOwnerPeople(OWNER, [OWNER]),
  });
  services.push(memory);
  return { memory, journal };
}

/** Two actions of the owner that say the note as worded: what `auto` admits. */
const evidence: MemoryEvidence[] = ["ev_1", "ev_2"].map((id) => ({
  id,
  kind: "human.answered",
  origin: "person",
  actor: OWNER,
  at: "2026-12-10T00:00:00.000Z",
  text: NOTE,
}));
const context = { place: memorySessionPlace(WORKSPACE), evidence, owner: { person: OWNER, principal: OWNER } };

/** A store with one proposal `auto` would admit, written as a consolidation writes it. */
async function proposed() {
  const dir = await mkdtemp(join(tmpdir(), "orrery-held-durable-"));
  dirs.push(dir);
  const { journal } = service(dir);
  const entry = MemoryEntrySchema.parse({
    id: "mem_held",
    kind: "convention",
    owner: { kind: "user", principal: OWNER },
    place: narrowestPlace(context.place),
    text: NOTE,
    sources: evidence.map((item) => ({ kind: "event", ref: item.id })),
    trust: "inferred",
    validFrom: "2026-12-10T00:00:00.000Z",
    origin: { kind: "agent", actor: "keeper", runId: "run_c" },
    createdAt: "2026-12-10T00:00:00.000Z",
    updatedAt: "2026-12-10T00:00:00.000Z",
  });
  await journal.appendConsolidation(WORKSPACE, {
    type: "memory.consolidated",
    origin: { kind: "agent", actor: "keeper", runId: "run_c" },
    payload: { key: "req_c", entries: [entry], confirmed: [] },
  });
  return { dir, entryId: entry.id };
}

const holding: MemoryAdmittingGate = async () => ({
  hold: true,
  gate: "review",
  failed: false,
});

describe("a memory.admitting hold is durable (#1941 review)", () => {
  it("a held note stays proposed under auto when no gate is wired", async () => {
    const { dir, entryId } = await proposed();
    const first = service(dir).memory;
    const held = await first.admit([entryId], context, { consolidationRunId: "run_1", method: "auto", gate: holding });
    expect(held).toMatchObject({ admitted: [], held: [{ entryId, gate: "review", failed: false }] });

    // The gate is no longer wired (the hooks flag off, serve not passing it, a replay): still held.
    const again = await first.admit([entryId], context, { consolidationRunId: "run_2", method: "auto" });
    expect(again.admitted).toEqual([]);
    expect(again.waiting).toEqual([{ entryId, reason: "held by memory.admitting gate review; a person decides" }]);
    const state = await new JsonlMemoryJournal(dir).state(WORKSPACE);
    expect(state.entries[entryId]).toMatchObject({ status: "proposed" });
  });

  it("stays proposed when nothing beside the journal can be recovered, after a restart", async () => {
    const { dir, entryId } = await proposed();
    await service(dir).memory.admit([entryId], context, { consolidationRunId: "run_1", method: "auto", gate: holding });
    // Everything kept beside the journal is gone: the usage directory, as an older daemon's
    // rewrite or a lost file would leave it. Then a fresh daemon on the store, with no gate.
    await rm(join(dir, MEMORY_JOURNAL_DIR, MEMORY_USAGE_DIR), { recursive: true, force: true });
    await expect(stat(join(dir, MEMORY_JOURNAL_DIR, MEMORY_USAGE_DIR))).rejects.toThrow();
    const restarted = service(dir).memory;
    const result = await restarted.admit([entryId], context, { consolidationRunId: "run_3", method: "auto" });
    expect(result.admitted).toEqual([]);
    expect(result.held).toEqual([{ entryId, gate: "review", failed: false }]);
    expect(memoryEntries(await new JsonlMemoryJournal(dir).state(WORKSPACE))).toMatchObject([
      { id: entryId, status: "proposed" },
    ]);
    // The digest still says so, from the journal alone.
    expect((await restarted.digest(owner)).held).toEqual([
      { entryId, at: expect.any(String), gate: "review", failed: false },
    ]);
    // The record holds the gate's id and fixed codes only.
    const raw = await readFile(join(dir, MEMORY_JOURNAL_DIR, `${WORKSPACE}.jsonl`), "utf8");
    const record = raw
      .trim()
      .split("\n")
      .map((line) => JSON.parse(line) as { type: string; payload: unknown })
      .find((event) => event.type === "memory.held");
    expect(record?.payload).toEqual({ entryId, gate: "review", failed: false });
  });

  it("a person can still admit it; a policy cannot, even writing to the journal directly", async () => {
    const { dir, entryId } = await proposed();
    const { memory, journal } = service(dir);
    await memory.admit([entryId], context, {
      consolidationRunId: "run_1",
      method: "auto",
      gate: async () => ({ hold: true, gate: "hooks", failed: true, failure: "HOOK_GATE_THREW" }),
    });
    const policy = journal.append(WORKSPACE, {
      type: "memory.activated",
      origin: { kind: "policy", policy: "admission-v1", runId: "run_4" },
      payload: { entryId },
    });
    await expect(policy).rejects.toBeInstanceOf(OrreryError);
    await expect(policy).rejects.toThrow(/held by memory\.admitting gate hooks; only a person admits it/);
    const accepted = await memory.accept(owner, entryId);
    expect(accepted).toMatchObject({ id: entryId, status: "active", trust: "confirmed" });
    expect((await memory.digest(owner)).held).toBeUndefined();
  });

  it("a hold that cannot be written stops admission: nothing after it is admitted unheld", async () => {
    const { dir, entryId } = await proposed();
    const { memory, journal } = service(dir);
    const append = journal.append.bind(journal);
    journal.append = async (id, input, options) => {
      if (input.type === "memory.held") throw new Error(CANARY);
      return append(id, input, options);
    };
    const result = await memory.admit([entryId], context, {
      consolidationRunId: "run_1",
      method: "auto",
      gate: holding,
    });
    expect(result.admitted).toEqual([]);
    expect(result.stopped).toMatch(/could not be recorded; admission stopped/);
    expect(JSON.stringify(result)).not.toContain(CANARY);
    expect((await journal.state(WORKSPACE)).entries[entryId]).toMatchObject({ status: "proposed" });
  });
});
