/**
 * `hooks.test` in `orrery serve` (#1944): a test is outside any run, so the writable roots its launch
 * check refuses a program inside are the widest set any delivery there checks: the active
 * generation's, every generation a live or admitting run was admitted under, and every open
 * session's directories, each generation once. `Orchestrator.hookGenerations` is tested in
 * packages/engine/test/hooks-generations-1944.test.ts.
 */
import { describe, expect, it } from "vitest";
import type { HookRefusedRoot } from "@orrery/core";
import { unionWritableRoots } from "../src/hook-dispatch-serve.js";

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
