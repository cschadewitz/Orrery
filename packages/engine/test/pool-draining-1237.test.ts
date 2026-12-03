import { describe, expect, it } from "vitest";
import { poolDrainingMembers } from "../src/pool-draining.js";

const pool = (remotes: string[], draining?: string[]) => [
  { id: "builders", remotes, ...(draining ? { draining } : {}) },
];

describe("which pool members take no new step (#1237)", () => {
  it("takes draining from the run's generation or the current one", () => {
    expect(poolDrainingMembers("builders", pool(["a", "b"], ["a"]), undefined)).toEqual(["a"]);
    expect(poolDrainingMembers("builders", pool(["a", "b"]), pool(["a", "b"], ["b"]))).toEqual(["b"]);
    expect(poolDrainingMembers("builders", pool(["a", "b"], ["a"]), pool(["a", "b"], ["b"])).sort()).toEqual([
      "a",
      "b",
    ]);
  });

  it("counts a member the current configuration took out of the pool as draining for an older run", () => {
    expect(poolDrainingMembers("builders", pool(["a", "b"]), pool(["b"]))).toEqual(["a"]);
    // The pool is gone from the current configuration: none of its members takes new work.
    expect(poolDrainingMembers("builders", pool(["a", "b"]), []).sort()).toEqual(["a", "b"]);
    // A member added since is not the run's concern.
    expect(poolDrainingMembers("builders", pool(["a"]), pool(["a", "c"]))).toEqual([]);
  });

  it("compares nothing when the run is on the current generation, or there is one list", () => {
    const same = pool(["a", "b"]);
    expect(poolDrainingMembers("builders", same, same)).toEqual([]);
    expect(poolDrainingMembers("builders", pool(["a", "b"]), undefined)).toEqual([]);
    expect(poolDrainingMembers("builders", undefined, pool(["b"]))).toEqual([]);
  });
});
