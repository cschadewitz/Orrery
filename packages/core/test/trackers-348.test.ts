/** The tracker contract's own logic (#348): identity, ownership and the import plan. */
import { describe, expect, it } from "vitest";
import {
  DEFAULT_TRACKER_OWNERSHIP,
  TRACKER_FIELDS,
  TrackerItemSchema,
  DependencyRefSchema,
  PlanKeySchema,
  decideField,
  planTrackerImport,
  trackerItemKey,
  type TrackerItem,
  type TrackerObservation,
} from "@orrery/core";

const source = { provider: "fake", instance: "memory", namespace: "project:1" };
const ref = (nativeId: string) => ({ source, nativeId });
const at = (second: number) => new Date(Date.UTC(2026, 0, 1, 0, 0, second)).toISOString();

function item(id: string, change: Partial<TrackerItem> = {}): TrackerItem {
  return TrackerItemSchema.parse({
    ref: ref(id),
    displayId: `#${id}`,
    url: `https://tracker.test/${id}`,
    title: `Item ${id}`,
    body: "",
    state: { status: "open" },
    labels: [],
    dependencies: [],
    hasChildren: false,
    assignees: [],
    releaseGroups: [],
    unread: [],
    notes: [],
    createdAt: at(0),
    updatedAt: at(0),
    revision: "1",
    ...change,
  });
}
const read = (...items: TrackerItem[]): TrackerObservation[] => items.map((i) => ({ kind: "item", item: i }));

describe("tracker identity", () => {
  it("cannot be made to collide by what a part holds", () => {
    const refs = [
      { source: { provider: "a", instance: "b:c", namespace: "d" }, nativeId: "e" },
      { source: { provider: "a", instance: "b", namespace: "c:d" }, nativeId: "e" },
      { source: { provider: "a", instance: "b", namespace: "c" }, nativeId: "d:e" },
      { source: { provider: "a", instance: "b%3Ac", namespace: "d" }, nativeId: "e" },
      { source: { provider: "x", instance: "b:c", namespace: "d" }, nativeId: "e" },
    ];
    expect(new Set(refs.map(trackerItemKey)).size).toBe(refs.length);
  });
});

describe("tracker field ownership", () => {
  it("leaves every field to people unless a source says otherwise", () => {
    expect(Object.keys(DEFAULT_TRACKER_OWNERSHIP).sort()).toEqual([...TRACKER_FIELDS].sort());
    expect(new Set(Object.values(DEFAULT_TRACKER_OWNERSHIP))).toEqual(new Set(["human"]));
  });

  it("decides by owner and by who changed the field", () => {
    const decide = (owner: "human" | "orrery" | "reconciled", tracker: string, orrery: string) =>
      decideField(owner, { agreed: "old", tracker, orrery });
    expect(decide("human", "old", "ours")).toEqual({ action: "take" });
    expect(decide("orrery", "old", "ours")).toEqual({ action: "write", replaces: false });
    expect(decide("orrery", "theirs", "ours")).toEqual({ action: "write", replaces: true });
    expect(decide("reconciled", "theirs", "old")).toEqual({ action: "take" });
    expect(decide("reconciled", "old", "ours")).toEqual({ action: "write", replaces: false });
    expect(decide("reconciled", "theirs", "ours")).toEqual({ action: "conflict" });
    expect(decide("reconciled", "same", "same")).toEqual({ action: "none" });
    expect(decideField("reconciled", { agreed: [], tracker: ["a", "b"], orrery: ["b", "a"] })).toEqual({
      action: "none",
    });
  });
});

describe("tracker import plan", () => {
  it("adds each item once, however often and in whatever order pages come", () => {
    const [old, edited] = [item("1"), item("1", { title: "Edited", updatedAt: at(5), revision: "2" })];
    const plans = [
      planTrackerImport([], read(old, edited, old)),
      planTrackerImport([], read(edited, old, edited, edited)),
    ];
    for (const plan of plans) {
      expect(plan.mappings).toHaveLength(1);
      expect(plan.changes).toMatchObject([{ action: "add", proposal: { title: "Edited" } }]);
    }
    const again = planTrackerImport(plans[0]!.mappings, read(old, edited));
    expect(again).toEqual({ mappings: plans[0]!.mappings, changes: [] });
  });

  it("keeps the slug when the title changes, and never gives one out twice", () => {
    const first = planTrackerImport([], read(item("1", { title: "Same" })), { takenSlugs: ["1-same"] });
    expect(first.mappings[0]!.slug).toBe("1-same-2");
    const renamed = planTrackerImport(first.mappings, read(item("1", { title: "Other", updatedAt: at(1) })));
    expect(renamed.changes).toMatchObject([{ action: "update", fields: ["title"], proposal: { slug: "1-same-2" } }]);
    const long = planTrackerImport([], read(item("1", { title: "x".repeat(200) })), { takenSlugs: [] });
    const clash = planTrackerImport([], read(item("1", { title: "x".repeat(200) })), {
      takenSlugs: long.mappings.map((m) => m.slug),
    });
    expect(PlanKeySchema.parse(clash.mappings[0]!.slug)).not.toBe(long.mappings[0]!.slug);
  });

  it("maps state and structure to the plan's own words", () => {
    const status = (state: TrackerItem["state"]) =>
      planTrackerImport([], read(item("1", { state }))).changes[0]!.proposal.status;
    expect(status({ status: "open" })).toBe("pending");
    expect(status({ status: "closed" })).toBe("done");
    expect(status({ status: "closed", reason: "completed" })).toBe("done");
    expect(status({ status: "closed", reason: "not-planned" })).toBe("cancelled");
    expect(status({ status: "closed", reason: "duplicate" })).toBe("cancelled");
  });

  it("shows a dependency that is not imported as external, and binds it once it is", () => {
    const waits = item("2", {
      dependencies: [
        { kind: "item", ref: ref("1") },
        { kind: "unresolved", url: "https://tracker.test/a/b-c/1", reason: "other-namespace" },
        { kind: "unresolved", url: "https://tracker.test/a-b/c/1", reason: "other-namespace" },
      ],
    });
    const first = planTrackerImport([], read(waits));
    const { proposal } = first.changes[0]!;
    expect(proposal.dependsOn).toHaveLength(3);
    for (const dependency of proposal.dependsOn) {
      expect(dependency).toMatch(/^external:/);
      expect(() => DependencyRefSchema.parse(dependency)).not.toThrow();
    }
    expect(proposal.notes.map((note) => note.code)).toEqual(Array(3).fill("relation-unresolved"));
    // The blocker arrives in a later page: the item that waits for it changes too.
    const second = planTrackerImport(first.mappings, read(item("1")));
    expect(second.changes.map((change) => [change.action, change.proposal.slug, change.fields])).toEqual([
      ["update", "2-item-2", ["dependencies"]],
      ["add", "1-item-1", []],
    ]);
    expect(second.changes[0]!.proposal.dependsOn).toContain("1-item-1");
  });

  it("keeps what it knew about a field a later read could not read", () => {
    const known = item("1", { priority: "high", dependencies: [{ kind: "item", ref: ref("9") }] });
    const first = planTrackerImport([], read(known));
    const blind = item("1", { unread: ["priority", "dependencies"], updatedAt: at(1), revision: "2" });
    const second = planTrackerImport(first.mappings, read(blind));
    expect(second.changes).toEqual([]);
    // And still knows it the time after.
    const third = planTrackerImport(second.mappings, read({ ...blind, title: "New", updatedAt: at(2) }));
    expect(third.changes).toMatchObject([{ action: "update", fields: ["title"], proposal: { priority: "high" } }]);
  });

  it("reports an item that left without removing it, and one that came back", () => {
    const { mappings } = planTrackerImport([], read(item("1")));
    const look = (lookup: Extract<TrackerObservation, { kind: "lookup" }>["lookup"]): TrackerObservation[] => [
      { kind: "lookup", ref: ref("1"), lookup },
    ];
    const moved = planTrackerImport(mappings, look({ state: "moved", url: "https://tracker.test/new" }));
    expect(moved.changes).toMatchObject([{ action: "moved", movedTo: "https://tracker.test/new" }]);
    expect(
      planTrackerImport(moved.mappings, look({ state: "moved", url: "https://tracker.test/new" })).changes,
    ).toEqual([]);
    const hidden = planTrackerImport(mappings, look({ state: "not-visible" }));
    expect(hidden.changes).toMatchObject([{ action: "not-visible", proposal: { status: "pending" } }]);
    expect(hidden.mappings).toHaveLength(1);
    const back = planTrackerImport(hidden.mappings, look({ state: "present", item: item("1") }));
    expect(back.changes).toMatchObject([{ action: "returned", fields: [] }]);
    expect(planTrackerImport([], look({ state: "gone" }))).toEqual({ mappings: [], changes: [] });
  });
});
