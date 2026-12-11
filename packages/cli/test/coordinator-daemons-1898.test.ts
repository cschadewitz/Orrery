/**
 * `orrery coordinator daemons` (#1898): one line per daemon the coordinator reaches, with freshness,
 * and a linked daemon's problem in this daemon's words, printed inert.
 */
import { describe, expect, it } from "vitest";
import { daemonLine } from "../src/commands/coordinator.js";

describe("coordinator daemons (#1898)", () => {
  it("prints a reachable daemon with its freshness, protocol, expiry and tool count", () => {
    expect(
      daemonLine({
        id: "box",
        name: "Build box",
        link: "dial",
        reachable: true,
        lastHeardAt: "2026-12-11T10:00:00.000Z",
        protocol: { major: 2, minor: 88 },
        credentialExpiresAt: "2027-03-11T10:00:00.000Z",
        tools: ["discover_orrery"],
      }),
    ).toBe(
      "box  dial  reachable  last heard 2026-12-11T10:00:00.000Z  protocol 2.88  credential expires 2027-03-11T10:00:00.000Z  1 tool  Build box",
    );
  });

  it("prints why an unreachable daemon is not reached, with control characters made inert", () => {
    const line = daemonLine({
      id: "box",
      name: "Box\u001b[2J",
      link: "dial",
      reachable: false,
      tools: [],
      problem: { reason: "not-enrolled", message: "Remote box is not enrolled for the coordinator." },
    });
    expect(line).toContain("box  dial  unreachable  never heard  0 tools");
    expect(line).toContain("\n  Remote box is not enrolled for the coordinator.");
    expect(line).not.toContain("\u001b");
  });
});
