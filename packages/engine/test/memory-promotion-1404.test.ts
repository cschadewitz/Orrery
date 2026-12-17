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
  OrreryError,
  type Clock,
} from "@orrery/core";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileStores, MEMORY_JOURNAL_DIR, MEMORY_USAGE_DIR, memoryStores, type Stores } from "@orrery/store";
import { daemonOwnerPeople, MEMORY_SUGGESTIONS_UNKNOWN, MemoryService, type MemoryWrite } from "../src/index.js";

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
const dirs: string[] = [];
async function setup(onDisk = false): Promise<{ stores: Stores; memory: MemoryService; dir?: string }> {
  let dir: string | undefined;
  if (onDisk) {
    dir = await mkdtemp(join(tmpdir(), "orrery-promotion-"));
    dirs.push(dir);
  }
  const stores = dir ? fileStores(dir, clock) : memoryStores(clock);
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
  return { stores, memory, ...(dir ? { dir } : {}) };
}

beforeEach(() => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "project-memory");
  time = START;
});
afterEach(async () => {
  for (const made of services) made.close();
  services = [];
  vi.unstubAllEnvs();
  while (dirs.length) await rm(dirs.pop()!, { recursive: true, force: true });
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
        throw new OrreryError("NOT_SUPPORTED", "memory consolidation was turned off before the write");
      },
    });
    expect(result).toMatchObject({ moved: [], stopped: "memory consolidation was turned off before the write" });
    expect((await stores.memory!.read(WORKSPACE)).length).toBe(before);
  });

  it("keeps each move within its note's audience: private pins never decide a shared change", async () => {
    /** The shared notes' moves and the shared journal, by text: ids differ between the two stores. */
    async function sharedOutcome(withPrivatePins: boolean) {
      time = START;
      const { stores, memory } = await setup();
      const text = new Map<string, string>();
      for (let i = 0; i < 12; i++) {
        // A minute apart, so equal counts break by recency, not by the store's random ids.
        time += 60_000;
        const added = await memory.add(owner, note(`Shared rule ${i}: ${"keep this in mind. ".repeat(8)}`));
        await memory.pin(owner, added.id);
        text.set(added.id, added.text);
      }
      const own: string[] = [];
      if (withPrivatePins)
        for (let i = 0; i < 6; i++) {
          const mine = await memory.add(
            owner,
            note(`My own habit ${i}: ${"a private detail. ".repeat(8)}`, { owner: "user", visibility: "private" }),
          );
          await memory.pin(owner, mine.id);
          own.push(mine.id);
        }
      const result = await memory.promote(OWNER, MEMORY_PROMOTION_DEFAULTS, options);
      expect(result.stopped).toBeUndefined();
      const sharedMoves = (await stores.memory!.read(WORKSPACE))
        .filter((event) => event.origin.kind === "policy" && event.type === "memory.level-moved")
        .filter((event) => event.type === "memory.level-moved" && text.has(event.payload.entryId))
        .map((event) =>
          event.type === "memory.level-moved"
            ? { text: text.get(event.payload.entryId), to: event.payload.to, reason: event.payload.reason }
            : undefined,
        );
      const sharedOut = result.moved
        .filter((move) => text.has(move.entryId))
        .map((move) => ({ ...move, entryId: text.get(move.entryId) }));
      const ownMoved = result.moved.filter((move) => own.includes(move.entryId));
      const state = (await stores.memory!.state(WORKSPACE)).entries;
      return { sharedMoves, sharedOut, ownMoved, ownPinned: own.filter((id) => state[id]?.level === "L3") };
    }
    const without = await sharedOutcome(false);
    const withPins = await sharedOutcome(true);
    expect(without.sharedMoves.length).toBeGreaterThan(0);
    expect(withPins.sharedMoves).toEqual(without.sharedMoves);
    expect(withPins.sharedOut).toEqual(without.sharedOut);
    // The person's own pins over the shared core are their own pass's to move, and it moved them.
    expect(withPins.ownMoved.length).toBeGreaterThan(0);
    expect(withPins.ownMoved.every((move) => move.kind === "unpin")).toBe(true);
  });

  it("moves nothing on counters it cannot read: unknown is not zero", async () => {
    const { stores, memory, dir } = await setup(true);
    // An inferred note read 60 days in, so not unread for 90 days at day 100.
    const guess = MemoryEntrySchema.parse({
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
    await stores.memory!.append(WORKSPACE, { type: "memory.added", origin: guess.origin, payload: { entry: guess } });
    // And a core over its budget, whose most-read note is the newest.
    for (let i = 0; i < 12; i++) {
      const added = await memory.add(owner, note(`Pinned rule ${i}: ${"keep this in mind. ".repeat(8)}`));
      await memory.pin(owner, added.id);
    }
    time += 60 * DAY;
    await memory.searchForRun("run_owner", place, { query: "slow tests nightly" });
    time += 40 * DAY;
    await writeFile(join(dir!, MEMORY_JOURNAL_DIR, MEMORY_USAGE_DIR, `${WORKSPACE}.json`), "{damaged");
    const before = await stores.memory!.read(WORKSPACE);
    const result = await memory.promote(OWNER, MEMORY_PROMOTION_DEFAULTS, options);
    expect(result).toMatchObject({
      moved: [],
      suggestions: [],
      stopped: expect.stringMatching(/read counters .* cannot be read/),
    });
    expect(await stores.memory!.read(WORKSPACE)).toEqual(before);
    // A brief still goes on, ranked without counts.
    expect((await memory.briefForRun("run_owner", place))?.entries.length).toBeGreaterThan(0);
  });
});

describe("pin suggestions for a person (#1404 part 2)", () => {
  const nobody = { principalId: "a-client", credentialId: "cred-client" };
  async function qualifying() {
    const made = await setup(true);
    const a = await made.memory.add(owner, note("Use pnpm for installs."));
    const confirm = () =>
      made.stores.memory!.append(WORKSPACE, {
        type: "memory.confirmed",
        origin: { kind: "system" },
        payload: { entryId: a.id },
      });
    await confirm();
    await confirm();
    for (let i = 0; i < 5; i++) await made.memory.briefForRun("run_owner", place);
    return { ...made, a, confirm };
  }

  it("offers a person what the promotion would suggest, with why and the counts, writing nothing", async () => {
    const { stores, memory, a } = await qualifying();
    const before = await stores.memory!.read(WORKSPACE);
    const offered = await memory.pinSuggestions(owner, MEMORY_PROMOTION_DEFAULTS);
    expect(offered).toEqual({
      suggestions: [
        {
          entry: expect.objectContaining({ id: a.id, level: "L1" }),
          reason: "read 5 times and confirmed 2 times; pinning a preference is a person's choice",
          counts: expect.objectContaining({ reads: 5, confirmations: 2 }),
        },
      ],
    });
    expect(await stores.memory!.read(WORKSPACE)).toEqual(before);
    // Nobody pins, so nobody is offered any.
    expect(await memory.pinSuggestions(nobody, MEMORY_PROMOTION_DEFAULTS)).toEqual({ suggestions: [] });
    // Once pinned it is no longer a suggestion.
    await memory.pin(owner, a.id);
    expect((await memory.pinSuggestions(owner, MEMORY_PROMOTION_DEFAULTS)).suggestions).toEqual([]);
  });

  it("keeps a declined suggestion quiet, and the policy from pinning it, until later work confirms it again", async () => {
    const { stores, memory, a, confirm } = await qualifying();
    const changes: string[] = [];
    memory.onChange((change) => changes.push(change.at));
    const before = await stores.memory!.read(WORKSPACE);
    await memory.declinePin(owner, a.id);
    expect(changes).toHaveLength(1);
    // Beside the journal, never in it: no entry changes.
    expect(await stores.memory!.read(WORKSPACE)).toEqual(before);
    expect(await stores.memory!.usage.declines(WORKSPACE)).toEqual({
      [a.id]: { at: clock.isoNow(), confirmations: 2 },
    });
    expect((await memory.pinSuggestions(owner, MEMORY_PROMOTION_DEFAULTS)).suggestions).toEqual([]);
    const named = { ...MEMORY_PROMOTION_DEFAULTS, pinKinds: ["preference" as const] };
    expect(await memory.promote(OWNER, named, { consolidationRunId: "run_c" })).toEqual({
      moved: [],
      suggestions: [],
    });
    await confirm();
    expect((await memory.pinSuggestions(owner, MEMORY_PROMOTION_DEFAULTS)).suggestions).toHaveLength(1);
  });

  it("lets only a person decline, and only an unpinned active note", async () => {
    const { memory, a } = await qualifying();
    await expect(memory.declinePin(nobody, a.id)).rejects.toMatchObject({ details: { reason: "not-a-person" } });
    await memory.pin(owner, a.id);
    await expect(memory.declinePin(owner, a.id)).rejects.toMatchObject({ details: { reason: "not-suggested" } });
    await expect(memory.declinePin(owner, "mem_none")).rejects.toMatchObject({ details: { reason: "not-found" } });
  });

  it("offers nothing on counters it cannot read, and says why", async () => {
    const { memory, dir } = await qualifying();
    await writeFile(join(dir!, MEMORY_JOURNAL_DIR, MEMORY_USAGE_DIR, `${WORKSPACE}.json`), "{damaged");
    const offered = await memory.pinSuggestions(owner, MEMORY_PROMOTION_DEFAULTS);
    // A stable sentence for anyone who reads the digest; the detail, with its path, stays here.
    expect(offered).toEqual({
      suggestions: [],
      unknown: MEMORY_SUGGESTIONS_UNKNOWN,
      cause: expect.stringContaining(dir!),
    });
    expect(offered.unknown).not.toContain(dir!);
  });
});
