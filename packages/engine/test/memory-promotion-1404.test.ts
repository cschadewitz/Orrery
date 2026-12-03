/**
 * The promotion ladder in the memory service (#1404): briefs and searches count reads beside the
 * journal (never in it), forget drops a count, and the pass journals each move under the policy's
 * name with its reason, keeps the core within budget, and stops cleanly when its guard says so.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  MEMORY_CORE_BUDGET_TOKENS,
  MEMORY_PROMOTION_DEFAULTS,
  MEMORY_PROMOTION_POLICY,
  MemoryEntrySchema,
  OrcaError,
  type Clock,
} from "@orca/core";
import { memoryStores, type Stores } from "@orca/store";
import { daemonOwnerPeople, MemoryService, type MemoryWrite } from "../src/index.js";

const WORKSPACE = "0b8d5c2e-5a3f-4c4e-9f1a-2d6b7e8c9a01";
const OWNER = "local-owner";
const owner = { principalId: OWNER, credentialId: "cred-owner" };
const place = { workspace: WORKSPACE };
const START = Date.parse("2026-12-03T00:00:00.000Z");

let time = START;
const clock: Clock = { now: () => time, isoNow: () => new Date(time).toISOString() };
const DAY = 86_400_000;

const note = (text: string, extra: Partial<MemoryWrite> = {}): MemoryWrite => ({
  kind: "preference",
  text,
  place: { kind: "project", workspace: WORKSPACE },
  visibility: "shareable",
  ...extra,
});

let services: MemoryService[] = [];
async function setup(): Promise<{ stores: Stores; memory: MemoryService }> {
  const stores = memoryStores(clock);
  await stores.execution.putInputs({
    runId: "run_owner",
    workflowId: "wf",
    workflowVersion: "1",
    vars: {},
    sensitiveNames: [],
    secrets: [],
  });
  await stores.events.append({
    type: "run.created",
    runId: "run_owner",
    payload: {
      workflowId: "wf",
      workflowVersion: "1",
      workspace: { hostId: "local", cwd: "/w" },
      vars: {},
      actor: owner,
    },
  });
  const memory = new MemoryService({
    journal: stores.memory!,
    events: stores.events,
    execution: stores.execution,
    workspace: WORKSPACE,
    people: daemonOwnerPeople(OWNER, [OWNER]),
    clock,
  });
  services.push(memory);
  return { stores, memory };
}

beforeEach(() => {
  vi.stubEnv("ORCA_INCUBATING", "project-memory");
  time = START;
});
afterEach(() => {
  for (const made of services) made.close();
  services = [];
  vi.unstubAllEnvs();
});

describe("read counters", () => {
  it("counts each brief and search that carried a note, without a journal event", async () => {
    const { stores, memory } = await setup();
    const a = await memory.add(owner, note("Use pnpm for installs."));
    const b = await memory.add(owner, note("Keep commits small."));
    const events = (await stores.memory!.read(WORKSPACE)).length;
    await memory.briefForRun("run_owner", place);
    await memory.searchForRun("run_owner", place, { query: "pnpm" });
    const counts = await memory.countsFor(OWNER);
    expect(counts(a.id)).toEqual({ reads: 2, lastRead: clock.isoNow(), confirmations: 0 });
    expect(counts(b.id)).toMatchObject({ reads: 1, confirmations: 0 });
    expect((await stores.memory!.read(WORKSPACE)).length).toBe(events);
  });

  it("counts confirmations from the journal, and drops a forgotten note's reads", async () => {
    const { stores, memory } = await setup();
    const a = await memory.add(owner, note("Use pnpm for installs."));
    await stores.memory!.append(WORKSPACE, {
      type: "memory.confirmed",
      origin: { kind: "system" },
      payload: { entryId: a.id },
    });
    await memory.briefForRun("run_owner", place);
    expect((await memory.countsFor(OWNER))(a.id)).toMatchObject({ reads: 1, confirmations: 1 });
    await memory.forget(owner, a.id);
    expect(await stores.memory!.usage.read(WORKSPACE)).toEqual({});
  });

  it("still briefs when the counters cannot be read or written", async () => {
    const { stores, memory } = await setup();
    await memory.add(owner, note("Use pnpm for installs."));
    vi.spyOn(stores.memory!.usage, "read").mockRejectedValue(new Error("disk gone"));
    vi.spyOn(stores.memory!.usage, "record").mockRejectedValue(new Error("disk gone"));
    expect((await memory.briefForRun("run_owner", place))?.entries).toHaveLength(1);
  });
});

describe("the promotion pass", () => {
  const options = { consolidationRunId: "run_consolidate" };

  it("unpins the least-read notes until the core is within budget, journaled under the policy", async () => {
    const { stores, memory } = await setup();
    const pinned = [];
    for (let i = 0; i < 12; i++) {
      const added = await memory.add(owner, note(`Pinned rule number ${i}: ${"keep this in mind. ".repeat(8)}`));
      await memory.pin(owner, added.id);
      pinned.push(added.id);
    }
    // Read the newest note often: it is kept.
    for (let i = 0; i < 3; i++) await memory.searchForRun("run_owner", place, { query: "number 11" });
    const result = await memory.promote(OWNER, MEMORY_PROMOTION_DEFAULTS, options);
    expect(result.stopped).toBeUndefined();
    expect(result.moved.length).toBeGreaterThan(0);
    expect(result.moved.every((move) => move.kind === "unpin")).toBe(true);
    expect(result.moved.map((move) => move.entryId)).not.toContain(pinned[11]);
    const moves = (await stores.memory!.read(WORKSPACE)).filter(
      (event) => event.type === "memory.level-moved" && event.origin.kind === "policy",
    );
    expect(moves).toHaveLength(result.moved.length);
    for (const event of moves) {
      expect(event.origin).toEqual({ kind: "policy", policy: MEMORY_PROMOTION_POLICY, runId: "run_consolidate" });
      expect(event.type === "memory.level-moved" && event.payload.reason).toMatch(
        new RegExp(
          `^unpinned: the pinned core is over its budget of ${MEMORY_CORE_BUDGET_TOKENS} tokens .*least-read note \\(\\d+ reads?, 0 confirmations\\)$`,
        ),
      );
    }
    const brief = await memory.briefForRun("run_owner", place, { budgetTokens: 8000 });
    expect(brief?.omitted.core).toBe(0);
    // A second pass has nothing left to do.
    expect((await memory.promote(OWNER, MEMORY_PROMOTION_DEFAULTS, options)).moved).toEqual([]);
  });

  it("fades an inferred note nobody confirmed or read, and a person's confirmation brings it back", async () => {
    const { stores, memory } = await setup();
    const entry = MemoryEntrySchema.parse({
      id: "mem_guess",
      kind: "convention",
      owner: { kind: "shared" },
      place: { kind: "project", workspace: WORKSPACE },
      text: "Run the slow tests nightly.",
      sources: [{ kind: "run", ref: "run_owner" }],
      trust: "inferred",
      status: "active",
      visibility: "shareable",
      validFrom: clock.isoNow(),
      origin: { kind: "policy", policy: "admission-v1" },
      createdAt: clock.isoNow(),
      updatedAt: clock.isoNow(),
    });
    await stores.memory!.append(WORKSPACE, { type: "memory.added", origin: entry.origin, payload: { entry } });
    expect((await memory.promote(OWNER, MEMORY_PROMOTION_DEFAULTS, options)).moved).toEqual([]);
    time += 91 * DAY;
    const result = await memory.promote(OWNER, MEMORY_PROMOTION_DEFAULTS, options);
    expect(result.moved).toEqual([expect.objectContaining({ kind: "fade", entryId: "mem_guess" })]);
    const stale = (await stores.memory!.state(WORKSPACE)).entries.mem_guess!;
    expect(stale.status).toBe("stale");
    const event = (await stores.memory!.read(WORKSPACE)).at(-1)!;
    expect(event.type === "memory.marked-stale" && event.payload.reason).toMatch(/^faded: an inferred note/);
    await stores.memory!.append(WORKSPACE, {
      type: "memory.confirmed",
      origin: { kind: "person", actor: OWNER },
      payload: { entryId: "mem_guess" },
    });
    expect((await stores.memory!.state(WORKSPACE)).entries.mem_guess).toMatchObject({
      status: "active",
      trust: "confirmed",
    });
  });

  it("pins a named kind read and confirmed often enough, and only suggests otherwise", async () => {
    const { stores, memory } = await setup();
    const a = await memory.add(owner, note("Use pnpm for installs."));
    for (let i = 0; i < 2; i++)
      await stores.memory!.append(WORKSPACE, {
        type: "memory.confirmed",
        origin: { kind: "system" },
        payload: { entryId: a.id },
      });
    for (let i = 0; i < 5; i++) await memory.briefForRun("run_owner", place);
    const suggested = await memory.promote(OWNER, MEMORY_PROMOTION_DEFAULTS, options);
    expect(suggested.moved).toEqual([]);
    expect(suggested.suggestions).toEqual([expect.objectContaining({ entryId: a.id })]);
    const pinned = await memory.promote(OWNER, { ...MEMORY_PROMOTION_DEFAULTS, pinKinds: ["preference"] }, options);
    expect(pinned.moved).toEqual([expect.objectContaining({ kind: "pin", entryId: a.id, to: "L3" })]);
    expect((await stores.memory!.state(WORKSPACE)).entries[a.id]?.level).toBe("L3");
  });

  it("writes nothing once its guard refuses, and says why", async () => {
    const { stores, memory } = await setup();
    for (let i = 0; i < 12; i++) {
      const added = await memory.add(owner, note(`Pinned rule ${i}: ${"keep this in mind. ".repeat(8)}`));
      await memory.pin(owner, added.id);
    }
    const before = (await stores.memory!.read(WORKSPACE)).length;
    const result = await memory.promote(OWNER, MEMORY_PROMOTION_DEFAULTS, {
      ...options,
      guard: () => {
        throw new OrcaError("NOT_SUPPORTED", "memory consolidation was turned off before the write");
      },
    });
    expect(result).toMatchObject({ moved: [], stopped: "memory consolidation was turned off before the write" });
    expect((await stores.memory!.read(WORKSPACE)).length).toBe(before);
  });
});
