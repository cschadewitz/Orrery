// `agent.memory.marked` (#1401) is new in 2.16: a client reading events in an older protocol
// never receives it, so its closed event union does not fail on it.
import { describe, expect, it } from "vitest";
import { EVENT_TYPES_SINCE, eventTypeReadable, PROTOCOL_VERSION } from "../src/index.js";

describe("agent.memory.marked", () => {
  it("is withheld from a 2.15 reader and readable from 2.16", () => {
    expect(EVENT_TYPES_SINCE["agent.memory.marked"]).toEqual({ major: 2, minor: 16 });
    expect(eventTypeReadable("agent.memory.marked", { major: 2, minor: 15 })).toBe(false);
    expect(eventTypeReadable("agent.memory.marked")).toBe(false);
    expect(eventTypeReadable("agent.memory.marked", PROTOCOL_VERSION)).toBe(true);
  });
});
