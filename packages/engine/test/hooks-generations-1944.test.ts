/**
 * `Orchestrator.hookGenerations` (#1944): the generations a run this process drives, or a launch it
 * is admitting, was admitted under. `orrery serve`'s `hooks.test` joins their writable roots.
 */
import { rm } from "node:fs/promises";
import { afterEach, describe, expect, it } from "vitest";
import type { GenerationMaterial, HookAdmittingRun, RunContext } from "../src/index.js";
import { harness, type TestHarness } from "./helpers.js";

describe("Orchestrator.hookGenerations (#1944)", () => {
  let h: TestHarness | undefined;
  afterEach(async () => {
    if (h) await rm(h.dir, { recursive: true, force: true });
    h = undefined;
  });

  it("names the generation of every live and admitting run, each once, and none for a run without one", async () => {
    h = await harness({});
    const orchestrator = h.orchestrator;
    expect(orchestrator.hookGenerations()).toEqual([]);

    const older = { snapshot: { id: "older" } } as unknown as GenerationMaterial;
    const admitting = { snapshot: { id: "admitting" } } as unknown as GenerationMaterial;
    // The orchestrator's own bookkeeping, as a run it drives and a launch it is admitting leave it.
    const internals = orchestrator as unknown as {
      live: Map<string, RunContext>;
      admitting: Map<string, HookAdmittingRun>;
      contextGenerations: WeakMap<RunContext, GenerationMaterial>;
    };
    const first = {} as RunContext;
    const second = {} as RunContext;
    const bare = {} as RunContext;
    internals.live.set("run-1", first);
    internals.live.set("run-2", second);
    internals.live.set("run-3", bare);
    internals.contextGenerations.set(first, older);
    internals.contextGenerations.set(second, older);
    internals.admitting.set("run-4", { generation: admitting } as HookAdmittingRun);
    internals.admitting.set("run-5", {} as HookAdmittingRun);

    expect(orchestrator.hookGenerations()).toEqual([admitting, older]);
  });
});
