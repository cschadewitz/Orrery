/** The fake tracker meets the tracker contract in full (#348), so it is a fair reference for others. */
import { describe, it } from "vitest";
import { FakeTracker } from "@orrery/testing/fake-tracker";
import { trackerConformance, type TrackerHarness } from "@orrery/testing/tracker-conformance";

async function open(): Promise<TrackerHarness> {
  const adapter = new FakeTracker();
  const other = new FakeTracker({ source: { namespace: "project:2" } });
  return {
    adapter,
    other,
    add: async (item, where) => (where === "other" ? other : adapter).add(item),
    edit: async ({ ref }, { open, ...change }) => {
      const state = open === undefined ? {} : { state: open ? { status: "open" as const } : closed };
      adapter.edit(ref, { ...change, ...state });
    },
    block: async (target, blocker) => void adapter.edit(target.ref, { dependencies: [blocker.ref] }),
    remove: async ({ ref }) => adapter.remove(ref),
    move: async ({ ref }) => adapter.move(ref, "https://tracker.test/elsewhere/1"),
    revokeAccess: async () => adapter.all().forEach((item) => adapter.hide(item.ref)),
    throttle: async () => {
      const retryAt = Date.UTC(2026, 0, 2);
      adapter.failNext("read", "retry-later", { retryAt });
      return { retryAt };
    },
    tick: () => adapter.advanceClock(1_000),
    loseNextAnswer: () => adapter.failNext("write", "uncertain", { afterEffect: true }),
    close: async () => {},
  };
}
const closed = { status: "closed" as const, reason: "completed" as const };

describe("tracker contract: the fake tracker", () => {
  const { capabilities } = new FakeTracker();
  for (const c of trackerConformance(open)) it.skipIf(!c.applies(capabilities))(c.name, () => c.run());
});
