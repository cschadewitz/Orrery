/**
 * `hooks.test` in `orrery serve` (#1944): a test is outside any run, so the writable roots its launch
 * check refuses a program inside are a snapshot of the roots the daemon tracks: the active
 * generation's, every generation a live or admitting run was admitted under, and every open
 * session's directories, each generation once. `Orchestrator.hookGenerations` is tested in
 * packages/engine/test/hooks-generations-1944.test.ts.
 *
 * A recorded event's check adds the roots of the generation its run was admitted under, as that
 * run's delivery would, even when the run is finished and its generation is not the daemon's now;
 * a run whose generation cannot be resolved is no event. A fixture keeps the daemon's snapshot.
 */
import { describe, expect, it } from "vitest";
import type { HookRefusedRoot } from "@orrery/core";
import type { GenerationMaterial, HookRunScope } from "@orrery/engine";
import { hookTestSource, unionWritableRoots, type HookTestSourceParts } from "../src/hook-dispatch-serve.js";

const rootsOf = (name: string): HookRefusedRoot[] => [{ source: "workspace.root", path: `/ws/${name}` }];

describe("the writable roots of a hook test (#1944)", () => {
  it("joins every generation's roots once and every open session's directories", () => {
    const roots = unionWritableRoots(["current", "older", "current", "older", "admitting"], rootsOf, [
      "/sessions/a",
      "/sessions/b",
    ]);
    expect(roots).toEqual([
      { source: "workspace.root", path: "/ws/current" },
      { source: "workspace.root", path: "/ws/older" },
      { source: "workspace.root", path: "/ws/admitting" },
      { source: "sessions[0]", path: "/sessions/a" },
      { source: "sessions[1]", path: "/sessions/b" },
    ]);
  });
});

describe("the recorded event's roots (#1944)", () => {
  const generation = (id: string) => ({ snapshot: { id } }) as unknown as GenerationMaterial;
  const current = generation("gen-current");
  const previous = generation("gen-previous");
  const rootsFor = (g: GenerationMaterial) => [
    { source: "workspace.root", path: `/ws/${(g.snapshot as { id: string }).id}` },
  ];
  /** The daemon's snapshot (the active generation only: no run is live) plus an admitted one's. */
  const roots: HookTestSourceParts["roots"] = async (admitted) =>
    unionWritableRoots([current, ...(admitted ? [admitted] : [])], rootsFor, []);
  const finished = { name: "run.finished", runId: "run-old" };
  const parts = (scope: (runId: string) => Promise<HookRunScope | undefined>): HookTestSourceParts => ({
    slots: {} as HookTestSourceParts["slots"],
    daemon: {} as HookTestSourceParts["daemon"],
    roots,
    replay: async () => [{ cursor: { seq: 7, index: 0 }, event: finished }],
    scope,
    step: async () => undefined,
  });
  const scopeOf = (g: GenerationMaterial) =>
    ({
      generation: g,
      run: { id: "run-old" },
      redaction: { redactSecrets: <T>(v: T) => v },
    }) as unknown as HookRunScope;

  it("adds a finished run's previous generation to its own test's roots, never to a fixture's", async () => {
    const source = hookTestSource(parts(async () => scopeOf(previous)));
    const input = await source.recorded!("run-old", 7, 0);
    expect(input?.event).toBe(finished);
    expect(await input!.roots!()).toEqual([
      { source: "workspace.root", path: "/ws/gen-current" },
      { source: "workspace.root", path: "/ws/gen-previous" },
    ]);
    // The fixture path: the daemon's snapshot only.
    expect(await source.roots!()).toEqual([{ source: "workspace.root", path: "/ws/gen-current" }]);
  });

  it("is no event when the run's admitted generation cannot be resolved, or the cursor has none", async () => {
    const unresolved = hookTestSource(parts(async () => undefined));
    expect(await unresolved.recorded!("run-old", 7, 0)).toBeUndefined();
    const source = hookTestSource(parts(async () => scopeOf(previous)));
    expect(await source.recorded!("run-old", 8, 0)).toBeUndefined();
    expect(await source.recorded!("run-old", 7, 1)).toBeUndefined();
  });
});
