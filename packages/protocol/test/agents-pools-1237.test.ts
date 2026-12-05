/**
 * Pools on `agents.list` (#1237, protocol 2.19): two optional fields, additive only. A 2.18
 * daemon's result still parses, and a 2.18 client - the same schemas without the new keys -
 * parses a 2.19 result and drops them, because neither object is strict.
 */
import { describe, expect, it } from "vitest";
import { AgentsListResultSchema, SessionSlotsViewSchema } from "@orrery/protocol";

const OLD = {
  agents: [],
  claims: [],
  sessionSlots: {
    limits: { agents: {}, hosts: {} },
    inUse: { total: 1, agents: { worker: 1 }, hosts: { local: 1 } },
    queued: 0,
  },
  asOf: "2026-12-01T00:00:00.000Z",
};

const NEW = {
  ...OLD,
  sessionSlots: { ...OLD.sessionSlots, inUse: { ...OLD.sessionSlots.inUse, remotes: { "box-a": 1 } } },
  pools: [
    {
      id: "builders",
      name: "Builders",
      members: [
        { id: "box-a", name: "Box A", draining: true, capKnown: false },
        { id: "box-b", draining: false, cap: 2, capKnown: true },
      ],
    },
  ],
};

/** `agents.list` as a 2.18 client declares it: no `pools`, no `inUse.remotes`. */
const ClientSchema218 = AgentsListResultSchema.omit({ pools: true }).extend({
  sessionSlots: SessionSlotsViewSchema.extend({
    inUse: SessionSlotsViewSchema.shape.inUse.omit({ remotes: true }),
  }).optional(),
});

describe("agents.list pools (#1237)", () => {
  it("reads a 2.19 result with the pool fields", () => {
    const parsed = AgentsListResultSchema.parse(NEW);
    expect(parsed.pools).toEqual(NEW.pools);
    expect(parsed.sessionSlots?.inUse.remotes).toEqual({ "box-a": 1 });
  });

  it("reads a 2.18 daemon's result, which has neither, as absent rather than empty", () => {
    const parsed = AgentsListResultSchema.parse(OLD);
    expect(parsed.pools).toBeUndefined();
    expect(parsed.sessionSlots?.inUse.remotes).toBeUndefined();
  });

  it("lets a 2.18 client parse a 2.19 result, dropping what it does not know", () => {
    const parsed = ClientSchema218.parse(NEW);
    expect(parsed).not.toHaveProperty("pools");
    expect(parsed.sessionSlots?.inUse).toEqual(OLD.sessionSlots.inUse);
  });

  it("refuses a member with a cap that is not a positive whole number", () => {
    const bad = { ...NEW, pools: [{ id: "p", members: [{ id: "x", draining: false, cap: 0, capKnown: true }] }] };
    expect(AgentsListResultSchema.safeParse(bad).success).toBe(false);
  });
});
