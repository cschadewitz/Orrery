/**
 * A pinned row's words follow its pin (#2281 review): `record-receipts.js` rewrites the old pin
 * values, the run and an "unpinned" tuple when it moves a pin, and the checker refuses a tuple or
 * an unverified line that still names another build, or a tuple that misses a pinned version.
 */
import { describe, expect, it } from "vitest";
import { REPO_ROOT, loadMatrix, pinWordingProblems } from "../guard-qualification/check-support-matrix.js";
import { attestedRunId } from "../guard-qualification/attestation.js";
import { recordReceipts } from "../guard-qualification/record-receipts.js";

const oldBuild = "0".repeat(40);
const newBuild = "1".repeat(40);
const row = () => ({
  id: "claude-sdk",
  driver: "claude-agent-sdk",
  tier: "none",
  tuple: `Claude Code 2.1.337 driven through the Claude Agent SDK 0.3.337, linux-x64; pinned to the signed installed receipt r.json from guard-receipts.yml run 111 at build ${oldBuild} (main)`,
  pin: { agentVersion: "2.1.337", sdkVersion: "0.3.337", host: "linux-x64", build: oldBuild, artifacts: {} },
  routes: ["claude-sdk-hook"],
  receipts: [],
  unverified: [`The receipt is from build ${oldBuild} (guard-receipts.yml run 111)`, "Something else"],
});
const receipt = {
  kind: "installed",
  driver: "claude-agent-sdk",
  agent: "claude-sdk",
  route: "claude-sdk-hook",
  agentVersion: "2.1.340",
  sdkVersion: "0.3.340",
  host: "linux-x64",
  build: newBuild,
  inputs: { sdk: { integrity: "sha512-x" }, runtime: { sha256: "a".repeat(64) }, bridge: { sha256: "b".repeat(64) } },
};

describe("a pinned row's words follow its pin (#2281)", () => {
  it("names each pinned version and the exact build, and no other build", () => {
    const stale = { ...row(), pin: { ...row().pin, agentVersion: "2.1.340", sdkVersion: "0.3.340", build: newBuild } };
    expect(pinWordingProblems(stale)).toEqual([
      "tuple does not name the pinned agentVersion 2.1.340",
      "tuple does not name the pinned sdkVersion 0.3.340",
      `tuple does not name the pinned build ${newBuild}`,
      `tuple names build ${oldBuild}, not the pinned ${newBuild}`,
      `unverified[0] names build ${oldBuild}, not the pinned ${newBuild}`,
    ]);
    expect(pinWordingProblems(row())).toEqual([]);
  });

  it("refuses a pinned row that says it is not pinned", () => {
    const r = { ...row(), tuple: `Claude Code 2.1.337 through SDK 0.3.337 at ${oldBuild}; not pinned here` };
    expect(pinWordingProblems(r)).toEqual(["tuple says the row is not pinned, but it is"]);
  });

  it("checks nothing on an unpinned row", () => {
    expect(
      pinWordingProblems({ ...row(), pin: null, tuple: "x; not pinned here until a trusted receipt exists" }),
    ).toEqual([]);
  });

  it("recording a receipt rewrites the old versions, build and run", () => {
    const matrix = { agents: [row()] };
    const next = recordReceipts(
      matrix,
      [{ file: "tools/guard-qualification/receipts/r.json", receipt }],
      () => ({}),
      () => "222",
    );
    const [r] = next.agents;
    expect(r.tuple).toBe(
      `Claude Code 2.1.340 driven through the Claude Agent SDK 0.3.340, linux-x64; pinned to the signed installed receipt r.json from guard-receipts.yml run 222 at build ${newBuild} (main)`,
    );
    expect(r.unverified).toEqual([
      `The receipt is from build ${newBuild} (guard-receipts.yml run 222)`,
      "Something else",
    ]);
    expect(pinWordingProblems(r)).toEqual([]);
  });

  it("recording the first receipt names it in a tuple that said it was not pinned", () => {
    const first = {
      ...row(),
      pin: null,
      unverified: ["Something else"],
      tuple: "Claude Code 2.1.340 through SDK 0.3.340, linux-x64; not pinned here until a trusted receipt exists",
    };
    const [r] = recordReceipts(
      { agents: [first] },
      [{ file: "x/r.json", receipt }],
      () => ({}),
      () => "333",
    ).agents;
    expect(r.tuple).toBe(
      `Claude Code 2.1.340 through SDK 0.3.340, linux-x64; pinned to the signed installed receipt r.json from guard-receipts.yml run 333 at build ${newBuild}`,
    );
    expect(pinWordingProblems(r)).toEqual([]);
  });

  it("names only a run that signed the row's receipts, when that is known", () => {
    expect(pinWordingProblems(row(), ["111"])).toEqual([]);
    expect(pinWordingProblems(row(), ["999"])).toEqual([
      "tuple names run 111, not the run that signed its receipts (999)",
      "unverified[0] names run 111, not the run that signed its receipts (999)",
    ]);
  });

  it("reads the signing run from a receipt's Sigstore bundle", () => {
    expect(attestedRunId(REPO_ROOT, "tools/guard-qualification/receipts/claude-sdk-claude-sdk-hook.json")).toMatch(
      /^\d+$/,
    );
    expect(attestedRunId(REPO_ROOT, "tools/guard-qualification/receipts/no-such.json")).toBeUndefined();
  });

  it("holds on the committed matrix, with the runs its receipts were signed by", () => {
    for (const a of loadMatrix().agents) {
      const runs = (a.receipts ?? []).map((f) => attestedRunId(REPO_ROOT, f)).filter(Boolean);
      expect(pinWordingProblems(a, runs), a.id).toEqual([]);
    }
  });
});
