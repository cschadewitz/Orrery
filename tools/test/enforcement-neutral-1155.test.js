/**
 * The #706 enforcement cases against the neutral call shape (#1155): every case in
 * tools/guard-qualification/cases.json runs on the ACP, Claude Agent SDK and Codex app-server
 * mappings into `PolicyCall` (`neutral-paths.js`), through Orrery's real decision code, or is
 * excluded for that path with a reason. The cases and the world are the #706 suite's own.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { casesFor, loadCatalogue } from "../guard-qualification/check-support-matrix.js";
import { NEUTRAL_PATHS } from "../guard-qualification/neutral-paths.js";
import { SCENARIOS } from "../guard-qualification/scenarios.js";
import { createWorld } from "../guard-qualification/world.js";

const catalogue = loadCatalogue();

describe("every case is run or excluded with a reason on each neutral path", () => {
  for (const path of NEUTRAL_PATHS)
    it(path.id, () => {
      const runs = new Set(casesFor(path, catalogue).filter((id) => !(id in path.excluded)));
      for (const c of catalogue.cases) {
        const reason = path.excluded[c.id];
        expect(runs.has(c.id) || (typeof reason === "string" && reason.trim().length >= 20), c.id).toBe(true);
      }
      // An exclusion names a real case.
      for (const id of Object.keys(path.excluded)) expect(SCENARIOS[id], id).toBeTypeOf("function");
      // The lifecycle cases decide whether a grant, a revocation or an expiry holds: none is left
      // out, except where the path has no grant that can allow at all (an MCP claim, #1021).
      for (const c of catalogue.cases.filter((x) => x.category === "lifecycle"))
        expect(
          runs.has(c.id) || (c.needs.includes("mcp-grant-allows") && !path.capabilities.includes("mcp-grant-allows")),
          `${path.id} runs ${c.id}`,
        ).toBe(true);
    });
});

for (const path of NEUTRAL_PATHS) {
  const runs = casesFor(path, catalogue).filter((id) => !(id in path.excluded));

  describe(`neutral path ${path.id}`, () => {
    let world;
    beforeEach(async () => {
      // As in the #706 suite: only Date is faked, so file I/O and timers behave normally.
      vi.useFakeTimers({ toFake: ["Date"], now: Date.parse("2026-11-23T10:00:00Z") });
      world = await createWorld({ now: () => Date.now(), setNow: (ms) => vi.setSystemTime(ms) }, path);
    });
    afterEach(async () => {
      vi.useRealTimers();
      await world.dispose();
    });

    for (const c of catalogue.cases.filter((x) => runs.includes(x.id)))
      it(`${c.id} ${c.title}`, async () => {
        await SCENARIOS[c.id](world, path);
      });
  });
}
