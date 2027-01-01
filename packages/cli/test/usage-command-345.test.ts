/** `orrery usage` (#345): the times it takes, and how it says what is not known. */
import { describe, expect, it } from "vitest";
import type { UsageSummaryResult, UsageTotalsView } from "@orrery/protocol";
import { usageLines, usageTime } from "../src/commands/usage.js";

const totals = (more: { turns?: number; tokens?: object; cost?: object } = {}): UsageTotalsView => ({
  turns: more.turns ?? 1,
  tokens: { input: 0, cachedInput: 0, output: 0, reported: 0, partial: 0, carried: 0, unknown: 0, ...more.tokens },
  cost: { actual: [], estimated: [], actualTurns: 0, estimatedTurns: 0, carried: 0, unknown: 0, ...more.cost },
});
const summary = (more: Partial<UsageSummaryResult>): UsageSummaryResult => ({
  asOf: "2026-12-01T00:00:00.000Z",
  total: totals(),
  groups: [],
  sources: [],
  missingRuns: 0,
  ...more,
});

describe("orrery usage", () => {
  it("reads a date as the start of that day here, and an ISO time only with its offset", () => {
    expect(usageTime("from", undefined)).toBeUndefined();
    expect(usageTime("from", "2026-12-01")).toBe(new Date(2026, 11, 1).toISOString());
    expect(usageTime("from", "2026-12-01T09:00:00+02:00")).toBe("2026-12-01T07:00:00.000Z");
    for (const bad of ["2026-02-30", "2026-12-01T09:00:00", "yesterday", true])
      expect(() => usageTime("from", bad), String(bad)).toThrow("--from needs a date");
  });

  it("keeps charged, estimated and unknown apart, and never prints an unknown as zero", () => {
    const claude = totals({
      turns: 2,
      tokens: { input: 12_000, cachedInput: 9000, output: 300, reported: 2, partial: 1 },
      cost: { actual: [{ currency: "USD", amount: 1 }], estimated: [{ currency: "USD", amount: 0.25 }] },
    });
    const other = totals({ tokens: { unknown: 1 }, cost: { unknown: 1 } });
    const lines = usageLines(
      summary({
        total: totals({
          turns: 3,
          tokens: { ...claude.tokens, unknown: 1 },
          cost: { ...claude.cost, unknown: 1 },
        }),
        groups: [{ key: "claude", ...claude }, other],
        sources: [
          {
            agentId: "x",
            tokens: "unavailable",
            cost: "if-sent",
            balance: "unavailable",
            quota: "unavailable",
            resetTime: "unavailable",
          },
        ],
        missingRuns: 1,
      }),
      "agent",
    );
    expect(lines).toEqual([
      "agent       turns   input  of it cached  output  cost",
      "claude          2  12,000         9,000     300  1.0000 USD charged, 0.2500 USD estimated",
      "(not said)      1       -             -       -  not known",
      "total           3  12,000         9,000     300  1.0000 USD charged, 0.2500 USD estimated",
      "Tokens are not known for 1 turn (not in the sums).",
      "Tokens are at least this much: 1 turn left some work out.",
      "Cost is not known for 1 turn (not in the sums).",
      "As set up now, Orrery cannot learn tokens from: x.",
      "1 run may have used more: not recorded yet.",
    ]);
  });

  it("says that a turn's use is in a later one's, which the window or the group may not have", () => {
    const carried = totals({ tokens: { carried: 1 }, cost: { carried: 1 } });
    expect(usageLines(summary({ total: carried }), "step").slice(1)).toEqual([
      "total      1      -             -       -  with a later turn",
      "The use of 1 turn is in a later turn's figure, maybe past this window or in another group.",
    ]);
  });

  it("says when there is nothing", () => {
    expect(usageLines(summary({ total: totals({ turns: 0 }) }))).toEqual(["No agent turns in this window."]);
  });
});
