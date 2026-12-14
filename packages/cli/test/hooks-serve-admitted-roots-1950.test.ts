/**
 * Observe dispatch under `orrery serve` validates a command hook's program against the writable
 * roots of the generation its run was ADMITTED under (#1950). That generation travels with the event
 * the dispatcher scoped, so delayed or concurrent scope work for other events can never evict it
 * between scope resolution and root validation; when it is not known, it is re-resolved, and if that
 * fails the check refuses rather than falling back to current roots only.
 */
import { describe, expect, it } from "vitest";
import { AdmittedGenerations } from "../src/hook-dispatch-serve.js";

const tick = () => new Promise<void>((resolve) => setTimeout(resolve, 1));

describe("the admitted generation of an observe delivery (#1950)", () => {
  it("survives delayed and concurrent scope work for thousands of other events", async () => {
    const generations = new AdmittedGenerations<string>();
    const older = { name: "run.finished", runId: "run-old" };
    generations.remember(older, "gen-1");

    // While this delivery awaits trust and path lookups, other deliveries scope their own events,
    // for other runs and for the same run under a newer generation.
    await Promise.all(
      Array.from({ length: 5000 }, async (_, i) => {
        await tick();
        generations.remember({ name: "run.finished", runId: i % 2 ? `run-${i}` : "run-old" }, `gen-${i + 2}`);
      }),
    );

    let resolved = 0;
    const admitted = await generations.admitted(older, async () => {
      resolved += 1;
      return "current";
    });
    expect(admitted).toBe("gen-1");
    expect(resolved).toBe(0);
  });

  it("re-resolves an event it did not scope", async () => {
    const generations = new AdmittedGenerations<string>();
    await expect(generations.admitted({ runId: "r" }, async () => "gen-r")).resolves.toBe("gen-r");
  });

  it("refuses when the run's generation is unavailable, never using current roots alone", async () => {
    const generations = new AdmittedGenerations<string>();
    await expect(generations.admitted({ runId: "gone" }, async () => undefined)).rejects.toThrow(
      /admitted generation is unavailable/,
    );
  });
});
