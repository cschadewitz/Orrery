import { describe, expect, it } from "vitest";
import { OrreryConfigSchema, withDraining, withoutPoolMember, type RemoteConfigPlan } from "../src/index.js";

/** Applies edits to a plain object the way `config.set { edits }` does to the YAML document. */
function apply(document: Record<string, unknown>, plan: RemoteConfigPlan) {
  if (plan.kind !== "edits") throw new Error(plan.kind === "conflict" ? plan.reason : plan.kind);
  const next: Record<string, unknown> = structuredClone(document);
  for (const edit of plan.edits) {
    let parent: any = next;
    for (const key of edit.path.slice(0, -1)) parent = parent[key];
    const last = edit.path[edit.path.length - 1]!;
    if (edit.kind === "set") parent[last] = structuredClone(edit.value);
    else if (edit.kind === "insert") parent[last].splice(edit.index, 0, structuredClone(edit.value));
    else if (typeof last === "number") parent.splice(last, 1);
    else delete parent[last];
  }
  return next;
}

const doc = () => ({
  remotes: [
    { id: "a", destination: "ci@a" },
    { id: "b", destination: "ci@b" },
    { id: "c", destination: "ci@c" },
  ],
  pools: [
    { id: "other", remotes: ["c"] },
    { id: "builders", remotes: ["a", "b", "c"] },
  ],
  agents: [{ id: "worker", type: "orrery-daemon", pool: "builders", workflow: "build" }],
});

const valid = (config: unknown) => OrreryConfigSchema.safeParse(config).success;

describe("draining and removing a pool member (#1237)", () => {
  it("drains a member, then a second, then stops draining each, dropping the key with its last item", () => {
    let config: Record<string, unknown> = doc();
    const first = withDraining(config, "builders", "a", true);
    expect(first).toEqual({ kind: "edits", edits: [{ kind: "set", path: ["pools", 1, "draining"], value: ["a"] }] });
    config = apply(config, first);
    expect(withDraining(config, "builders", "a", true)).toEqual({ kind: "current" });
    const second = withDraining(config, "builders", "b", true);
    expect(second).toEqual({
      kind: "edits",
      edits: [{ kind: "insert", path: ["pools", 1, "draining"], index: 1, value: "b" }],
    });
    config = apply(config, second);
    expect((config.pools as any)[1].draining).toEqual(["a", "b"]);
    expect(valid(config)).toBe(true);

    const stopA = withDraining(config, "builders", "a", false);
    expect(stopA).toEqual({ kind: "edits", edits: [{ kind: "remove", path: ["pools", 1, "draining", 0] }] });
    config = apply(config, stopA);
    const stopB = withDraining(config, "builders", "b", false);
    expect(stopB).toEqual({ kind: "edits", edits: [{ kind: "remove", path: ["pools", 1, "draining"] }] });
    config = apply(config, stopB);
    expect(config).toEqual(doc());
    expect(withDraining(config, "builders", "b", false)).toEqual({ kind: "current" });
  });

  it("removes a draining member from that pool only, keeping its remote and its other pools", () => {
    let config: Record<string, unknown> = apply(doc(), withDraining(doc(), "builders", "c", true));
    const plan = withoutPoolMember(config, "builders", "c");
    expect(plan).toEqual({
      kind: "edits",
      edits: [
        { kind: "remove", path: ["pools", 1, "remotes", 2] },
        { kind: "remove", path: ["pools", 1, "draining"] },
      ],
    });
    config = apply(config, plan);
    expect(config.pools).toEqual([
      { id: "other", remotes: ["c"] },
      { id: "builders", remotes: ["a", "b"] },
    ]);
    expect((config.remotes as unknown[]).length).toBe(3);
    expect(valid(config)).toBe(true);
  });

  it("keeps the other draining members when one leaves", () => {
    let config: Record<string, unknown> = doc();
    config = apply(config, withDraining(config, "builders", "a", true));
    config = apply(config, withDraining(config, "builders", "b", true));
    config = apply(config, withoutPoolMember(config, "builders", "a"));
    expect((config.pools as any)[1]).toEqual({ id: "builders", remotes: ["b", "c"], draining: ["b"] });
    expect(valid(config)).toBe(true);
  });

  it("refuses to remove a member that is not draining, or the last member", () => {
    expect(withoutPoolMember(doc(), "builders", "a")).toEqual({
      kind: "conflict",
      reason: "Drain a first, so the pool sends it no new step while the ones on it finish.",
    });
    const only = apply(doc(), withDraining(doc(), "other", "c", true));
    expect(withoutPoolMember(only, "other", "c")).toMatchObject({
      kind: "conflict",
      reason: expect.stringMatching(/^c is the only member of the pool other/),
    });
  });

  it("refuses what a form cannot edit safely", () => {
    expect(withDraining(doc(), "missing", "a", true)).toEqual({
      kind: "conflict",
      reason: "There is no pool missing.",
    });
    expect(withDraining(doc(), "builders", "z", true)).toMatchObject({ kind: "conflict" });
    expect(withDraining({ pools: [{ id: "p", remotes: ["a"], draining: "a" }] }, "p", "a", true)).toMatchObject({
      kind: "conflict",
    });
    expect(
      withDraining(
        {
          pools: [
            { id: "p", remotes: ["a"] },
            { id: "p", remotes: ["a"] },
          ],
        },
        "p",
        "a",
        true,
      ),
    ).toEqual({ kind: "conflict", reason: "More than one pool has the id p." });
    expect(withDraining(undefined, "p", "a", true)).toEqual({ kind: "conflict", reason: "There is no pool p." });
  });
});
