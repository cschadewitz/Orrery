// #1941 review: a `memory.admitting` hold is a `memory.held` record in the memory journal. It
// holds a proposal for a person: from then on the journal refuses its activation by anyone else.
// A reader from before the record refuses the whole journal rather than misread it (the fence).
import { describe, expect, it } from "vitest";
import { z } from "zod";
import {
  MemoryEntrySchema,
  MemoryEventSchema,
  OrreryError,
  reduceMemory,
  type MemoryEvent,
  type MemoryEventInput,
} from "../src/index.js";

const at = (i: number) => new Date(Date.UTC(2026, 11, 11, 0, 0, i)).toISOString();
const journal = (inputs: readonly unknown[]): MemoryEvent[] =>
  inputs.map((input, i) => MemoryEventSchema.parse({ ...(input as object), id: `mev_${i}`, seq: i, at: at(i) }));

const proposal = MemoryEntrySchema.parse({
  id: "mem_1",
  kind: "convention",
  owner: { kind: "user", principal: "casey" },
  place: { kind: "project", workspace: "ws" },
  text: "Use pnpm.",
  sources: [{ kind: "event", ref: "ev_1" }],
  trust: "inferred",
  validFrom: at(0),
  origin: { kind: "agent", actor: "keeper", runId: "run_1" },
  createdAt: at(0),
  updatedAt: at(0),
});
const added: MemoryEventInput = {
  type: "memory.added",
  origin: { kind: "agent", actor: "keeper" },
  payload: { entry: proposal },
};
const held = {
  type: "memory.held",
  origin: { kind: "system", runId: "run_1" },
  payload: { entryId: "mem_1", gate: "review", failed: false },
};
const activated = (origin: object) => ({ type: "memory.activated", origin, payload: { entryId: "mem_1" } });

const refusal = (fn: () => unknown) => {
  try {
    fn();
  } catch (error) {
    expect(error).toBeInstanceOf(OrreryError);
    expect((error as OrreryError).code).toBe("MEMORY_INVALID");
    return (error as Error).message;
  }
  throw new Error("expected MEMORY_INVALID");
};

describe("memory.held (#1941)", () => {
  it("records the hold on the proposal, by gate id and fixed codes", () => {
    const state = reduceMemory(journal([added, held]));
    expect(state.entries["mem_1"]!.status).toBe("proposed");
    expect(state.held).toEqual({ mem_1: { at: at(1), gate: "review", failed: false } });
  });

  it("refuses a policy's or the system's activation of a held note; a person's admits it", () => {
    for (const origin of [
      { kind: "policy", policy: "admission-v1", runId: "run_2" },
      { kind: "system" },
      { kind: "agent", actor: "keeper" },
    ])
      expect(refusal(() => reduceMemory(journal([added, held, activated(origin)])))).toMatch(
        /held by memory\.admitting gate review; only a person admits it/,
      );
    const state = reduceMemory(journal([added, held, activated({ kind: "person", actor: "casey" })]));
    expect(state.entries["mem_1"]).toMatchObject({ status: "active", trust: "confirmed" });
    expect(state.held).toEqual({});
  });

  it("holds only a proposal, once; a forget drops the hold", () => {
    const active = activated({ kind: "person", actor: "casey" });
    expect(refusal(() => reduceMemory(journal([added, active, held])))).toMatch(/not proposed/);
    expect(refusal(() => reduceMemory(journal([added, held, held])))).toMatch(/already held/);
    const forgotten = reduceMemory(
      journal([
        added,
        held,
        { type: "memory.forgotten", origin: { kind: "person", actor: "casey" }, payload: { entryId: "mem_1" } },
      ]),
    );
    expect(forgotten.held).toEqual({});
  });

  it("carries no text: a reason or anything a gate wrote is not part of the record", () => {
    const parsed = MemoryEventSchema.parse({
      ...held,
      id: "mev_0",
      seq: 0,
      at: at(0),
      payload: { ...held.payload, reason: "the hook said so" },
    });
    expect(parsed.payload).toEqual({ entryId: "mem_1", gate: "review", failed: false });
    expect(
      MemoryEventSchema.safeParse({
        ...held,
        id: "m",
        seq: 0,
        at: at(0),
        payload: { ...held.payload, gate: "g".repeat(65) },
      }).success,
    ).toBe(false);
  });

  it("a reader from before the record (2.134-pre) refuses it rather than skip it", () => {
    // The event schema as it was before #1941: every record but `memory.held`.
    const older = z.discriminatedUnion(
      "type",
      MemoryEventSchema.options.filter((option) => option.shape.type.value !== "memory.held") as never,
    );
    const [, line] = journal([added, held]);
    expect(older.safeParse(journal([added])[0]).success).toBe(true);
    expect(older.safeParse(line).success).toBe(false);
  });
});
