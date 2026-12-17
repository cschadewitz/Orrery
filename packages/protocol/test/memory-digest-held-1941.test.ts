// #1941: `memory.digest`'s optional `held`. A client from before it (the 2.134-pre result schema,
// which is today's without `held`) decodes a digest that carries it and ignores the addition; a
// newer client decodes a digest from a daemon that never sends it.
import { describe, expect, it } from "vitest";
import { MemoryDigestResultSchema } from "@orrery/protocol";

const view = {
  id: "mem_1",
  kind: "convention",
  owner: { kind: "user", principal: "casey" },
  place: { kind: "project", workspace: "ws" },
  text: "Use pnpm.",
  sources: [{ kind: "event", ref: "ev_1" }],
  trust: "inferred",
  level: "L1",
  status: "proposed",
  visibility: "private",
  validFrom: "2026-12-10T00:00:00.000Z",
  supersedes: [],
  copies: [],
  origin: { kind: "agent", actor: "keeper" },
  createdAt: "2026-12-10T00:00:00.000Z",
  updatedAt: "2026-12-10T00:00:00.000Z",
};
/** A 2.134 digest as a daemon with a hold sends it. */
const sent = {
  since: "2026-12-04T00:00:00.000Z",
  until: "2026-12-11T00:00:00.000Z",
  admitted: [],
  waiting: [view],
  held: [{ entryId: "mem_1", at: "2026-12-10T00:00:01.000Z", gate: "review", failed: false }],
  asOf: "2026-12-11T00:00:00.000Z",
};
/** The result schema an older client decodes with: everything before `held`. */
const OlderDigestResultSchema = MemoryDigestResultSchema.omit({ held: true });

describe("memory.digest held (#1941)", () => {
  it("the fixture is a digest this protocol takes", () => {
    expect(MemoryDigestResultSchema.parse(sent).held).toEqual(sent.held);
  });

  it("an older client decodes a digest with held and ignores it", () => {
    const decoded = OlderDigestResultSchema.parse(sent);
    expect(decoded).not.toHaveProperty("held");
    const { held: _held, ...rest } = sent;
    expect(decoded).toEqual(OlderDigestResultSchema.parse(rest));
    expect(decoded.waiting.map((entry) => entry.id)).toEqual(["mem_1"]);
  });

  it("a newer client decodes an older daemon's digest, which has no held", () => {
    const { held: _held, ...older } = sent;
    expect(MemoryDigestResultSchema.parse(older).held).toBeUndefined();
  });
});
