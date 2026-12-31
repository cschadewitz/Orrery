/**
 * GitHub issues through the tracker contract (#348, #349), against the fake GitHub: the shared
 * conformance suite, then what is GitHub's own (pull requests in the list, labels that carry
 * planning fields, dependencies and parents across repositories, older servers).
 */
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { planTrackerImport, trackerItemKey, unseenMappings, trackerSourceKey, type TrackerItem } from "@orrery/core";
import { startFakeGitHub, type FakeGitHubOptions } from "@orrery/testing/fake-github";
import { trackerConformance, type TrackerHarness } from "@orrery/testing/tracker-conformance";
import { GitHubIssueTracker, GitHubReadClient } from "@orrery/integrations/github";

const SHA = "a".repeat(40);

async function setup(options: FakeGitHubOptions = {}) {
  const gh = await startFakeGitHub(options);
  const owner = gh.addUser("octo");
  const repo = gh.addRepository("octo", "widgets");
  const second = gh.addRepository("octo", "gadgets");
  gh.addToken("t", owner.id, { write: false });
  const tracker = (repositoryId: number, scoped = true) =>
    new GitHubIssueTracker({
      repositoryId,
      client: new GitHubReadClient({
        baseUrl: gh.url,
        token: async () => "t",
        now: () => gh.now(),
        perPage: 3,
        ...(scoped ? { scope: { repositoryId } } : {}),
      }),
    });
  return { gh, owner, repo, second, tracker };
}

async function open(options: FakeGitHubOptions): Promise<TrackerHarness> {
  const { gh, owner, repo, second, tracker } = await setup(options);
  const [adapter, other] = [tracker(repo.id), tracker(second.id)];
  const number = (target: { displayId: string }) => Number(target.displayId.slice(1));
  return {
    adapter,
    other,
    add: async (item, where) => {
      const issue = gh.openIssue(where === "other" ? second.id : repo.id, item);
      const { source } = where === "other" ? other : adapter;
      return { ref: { source, nativeId: String(issue.id) }, displayId: `#${issue.number}` };
    },
    edit: async (target, { open, ...change }) => {
      const state =
        open === undefined
          ? {}
          : open
            ? { state: "open" as const, stateReason: "reopened" }
            : { state: "closed" as const, stateReason: "completed" };
      gh.editIssue(repo.id, number(target), { ...change, ...state });
    },
    block: async (target, blocker) => void gh.setBlockedBy(repo.id, number(target), [Number(blocker.ref.nativeId)]),
    remove: async (target) => gh.deleteIssue(repo.id, number(target)),
    move: async (target) => void gh.transferIssue(repo.id, number(target), second.id),
    revokeAccess: async () => gh.addToken("t", owner.id, { repositories: [] }),
    throttle: async () => {
      gh.fail({ status: 403, retryAfter: 30 });
      return { retryAt: gh.now() + 30_000 };
    },
    tick: () => gh.advanceClock(1_000),
    close: () => gh.close(),
  };
}

// GitHub's docs say `since` leaves out that very time, and its API includes it. Both have to work.
describe.each([false, true])("tracker contract: GitHub issues, `since` exclusive: %s", (sinceExclusive) => {
  const { capabilities } = new GitHubIssueTracker({
    repositoryId: 1,
    client: new GitHubReadClient({ token: async () => "t" }),
  });
  for (const c of trackerConformance(() => open({ sinceExclusive })))
    it.skipIf(!c.applies(capabilities))(c.name, () => c.run());
});

describe("GitHub issue tracker", () => {
  let s: Awaited<ReturnType<typeof setup>>;
  beforeEach(async () => {
    s = await setup();
  });
  afterEach(() => s.gh.close());

  const all = async (adapter: GitHubIssueTracker) => {
    const items: TrackerItem[] = [];
    let checkpoint = adapter.start();
    for (;;) {
      const page = await adapter.changes(checkpoint);
      items.push(...page.items);
      checkpoint = page.checkpoint;
      if (page.caughtUp) return { items, checkpoint };
    }
  };

  it("leaves pull requests out, and is not stopped by a page of nothing else", async () => {
    const { gh, repo } = s;
    for (let n = 0; n < 8; n++) gh.openPullRequest(repo.id, { head: { ref: `b${n}`, sha: SHA } });
    gh.advanceClock(1_000);
    const issue = gh.openIssue(repo.id, { title: "The only issue" });
    expect(issue.number).toBe(9);
    const { items } = await all(s.tracker(repo.id));
    expect(new Set(items.map((item) => item.displayId))).toEqual(new Set(["#9"]));
    const asIssue = { ref: { source: items[0]!.ref.source, nativeId: "400000" }, displayId: "#1" };
    expect(await s.tracker(repo.id).lookup(asIssue)).toEqual({ state: "not-visible" });
  });

  it("reads a second that fills several pages again, backward, before it goes past it", async () => {
    const { gh, repo } = s;
    for (let n = 1; n <= 8; n++) gh.openIssue(repo.id, { title: `Issue ${n}` });
    gh.advanceClock(2_000);
    gh.openIssue(repo.id, { title: "Later" });
    const adapter = s.tracker(repo.id);
    const read: string[][] = [];
    let page = await adapter.changes(adapter.start());
    for (;;) {
      read.push(page.items.map((item) => item.displayId));
      if (page.caughtUp) break;
      // Between pages 1 and 2 of the shared second, one issue of page 1 is edited: #4 takes a place already read.
      if (read.length === 2) {
        gh.advanceClock(1_000);
        gh.editIssue(repo.id, 1, { title: "Edited" });
      }
      page = await adapter.changes(page.checkpoint);
    }
    expect(read).toEqual([
      ["#1", "#2", "#3"],
      ["#1", "#2", "#3"],
      ["#5", "#6", "#7"],
      ["#8", "#9", "#1"],
      ["#5", "#6", "#7"],
      ["#2", "#3", "#4"],
      ["#9", "#1"],
    ]);
  });

  it("keeps the identity of an issue when the repository is renamed", async () => {
    const { gh, repo } = s;
    gh.openIssue(repo.id, { title: "First" });
    const before = await all(s.tracker(repo.id));
    gh.renameRepository(repo.id, "octo", "sprockets");
    const after = await all(s.tracker(repo.id));
    expect(after.items.map((i) => trackerItemKey(i.ref))).toEqual(before.items.map((i) => trackerItemKey(i.ref)));
    expect(after.items[0]!.url).toContain("sprockets");
  });

  it("reads priority and release group from labels, and says what it left out", async () => {
    const { gh, repo, owner } = s;
    gh.openIssue(repo.id, {
      title: "First",
      labels: ["Priority: High", "priority:low", "priority:someday", "ship-group:planning", "bug"],
      assigneeIds: [owner.id],
      milestone: "Next",
      state: "closed",
      stateReason: "a_new_reason",
    });
    const [item] = (await all(s.tracker(repo.id))).items;
    expect(item).toMatchObject({
      priority: "high",
      releaseGroups: ["planning"],
      assignees: [{ id: String(owner.id), name: "octo" }],
      state: { status: "closed", reason: "other" },
      unread: [],
    });
    expect(item!.labels).toHaveLength(5);
    expect(item!.notes.map((note) => [note.code, note.field, note.native]).sort()).toEqual([
      ["value-unmapped", "priority", "someday"],
      ["value-unmapped", "release-group", "Next"],
      ["value-unmapped", "state", "a_new_reason"],
    ]);
  });

  it("shows what an issue waits for in another repository, or cannot see, instead of dropping it", async () => {
    const { gh, repo, second, owner } = s;
    const blocker = gh.openIssue(second.id, { title: "Elsewhere" });
    const near = gh.openIssue(repo.id, { title: "Near" });
    const issue = gh.openIssue(repo.id, { title: "Waits" });
    gh.setBlockedBy(repo.id, issue.number, [blocker.id, near.id]);
    const target = { ref: { source: s.tracker(repo.id).source, nativeId: String(issue.id) }, displayId: "#2" };
    const seen = await s.tracker(repo.id).lookup(target);
    expect(seen).toMatchObject({ state: "present", item: { notes: [] } });
    const { dependencies } = (seen as { item: TrackerItem }).item;
    expect(dependencies).toContainEqual({
      kind: "unresolved",
      url: "https://github.test/octo/gadgets/issues/1",
      reason: "other-namespace",
    });
    expect(dependencies).toContainEqual({
      kind: "item",
      ref: { source: target.ref.source, nativeId: String(near.id) },
    });

    gh.addToken("t", owner.id, { repositories: [repo.id] });
    const less = (await s.tracker(repo.id).lookup(target)) as { item: TrackerItem };
    expect(less.item.dependencies).toHaveLength(1);
    expect(less.item.notes).toMatchObject([{ code: "list-truncated", field: "dependencies" }]);
  });

  it("names a parent by its identity, and one in another repository by its address", async () => {
    const { gh, repo, second } = s;
    const epic = gh.openIssue(repo.id, { title: "Epic" });
    const far = gh.openIssue(second.id, { title: "Far epic" });
    gh.advanceClock(1_000);
    const child = gh.openIssue(repo.id, { title: "Child" });
    const cousin = gh.openIssue(repo.id, { title: "Cousin" });
    gh.setParent(repo.id, child.number, epic.id);
    gh.setParent(repo.id, cousin.number, far.id);
    const adapter = s.tracker(repo.id);
    // Not read yet, so the parent is asked for by its number.
    const item = async (issue: { id: number; number: number }) =>
      (
        (await adapter.lookup({
          ref: { source: adapter.source, nativeId: String(issue.id) },
          displayId: `#${issue.number}`,
        })) as { item: TrackerItem }
      ).item;
    expect((await item(child)).parent).toEqual({
      kind: "item",
      ref: { source: adapter.source, nativeId: String(epic.id) },
    });
    expect((await item(cousin)).parent).toMatchObject({ kind: "unresolved", reason: "other-namespace" });
    expect((await item(epic)).hasChildren).toBe(true);

    const plan = planTrackerImport(
      [],
      (await all(adapter)).items.map((read) => ({ kind: "item", item: read })),
    );
    const bySlug = Object.fromEntries(plan.changes.map((change) => [change.proposal.slug, change.proposal]));
    expect(bySlug["1-epic"]).toMatchObject({ kind: "epic" });
    expect(bySlug["2-child"]).toMatchObject({ kind: "task", parent: "1-epic", notes: [] });
    expect(bySlug["3-cousin"]!.parent).toBeUndefined();
    expect(bySlug["3-cousin"]!.notes).toMatchObject([{ code: "relation-unresolved", field: "parent" }]);
  });

  it("does not take a server without dependencies and sub-issues for one that has none", async () => {
    const older = await setup({ issueRelations: false });
    try {
      older.gh.openIssue(older.repo.id, { title: "First" });
      const [item] = (await all(older.tracker(older.repo.id))).items;
      expect(item!.unread.sort()).toEqual(["dependencies", "parent"]);
      expect(item!.notes.map((note) => note.code)).toEqual(["field-unsupported", "field-unsupported"]);
      expect(older.gh.requests.every((request) => !request.path.includes("dependencies"))).toBe(true);
    } finally {
      await older.gh.close();
    }
  });

  it("finds a deleted and a transferred issue by a full scan and a lookup, never by absence alone", async () => {
    const { gh, repo, second } = s;
    for (const title of ["Kept", "Deleted", "Transferred"]) gh.openIssue(repo.id, { title });
    const adapter = s.tracker(repo.id);
    const observe = (items: TrackerItem[]) => items.map((item) => ({ kind: "item" as const, item }));
    const first = planTrackerImport([], observe((await all(adapter)).items));
    gh.deleteIssue(repo.id, 2);
    gh.transferIssue(repo.id, 3, second.id);
    const scan = (await all(adapter)).items;
    expect(planTrackerImport(first.mappings, observe(scan)).changes).toEqual([]);
    const missing = unseenMappings(first.mappings, scan, trackerSourceKey(adapter.source));
    expect(missing.map((mapping) => mapping.item.displayId)).toEqual(["#2", "#3"]);
    const lookups = await Promise.all(
      missing.map(async ({ item }) => ({ kind: "lookup" as const, ref: item.ref, lookup: await adapter.lookup(item) })),
    );
    const second_ = planTrackerImport(first.mappings, lookups);
    expect(second_.changes.map((change) => [change.action, change.proposal.source.displayId])).toEqual([
      ["gone", "#2"],
      ["moved", "#3"],
    ]);
    // The token is scoped to this repository, so it was never sent to the new place.
    expect(gh.requests.every((request) => request.path.startsWith(`/repositories/${repo.id}/`))).toBe(true);
  });

  it("classifies failures: try later, refused, or not what the API says", async () => {
    const { gh, repo } = s;
    gh.openIssue(repo.id, { title: "First" });
    const adapter = s.tracker(repo.id);
    gh.fail({ status: 502 });
    await expect(adapter.changes(adapter.start())).rejects.toMatchObject({ kind: "retry-later" });
    gh.fail({ reset: true });
    await expect(adapter.changes(adapter.start())).rejects.toMatchObject({ kind: "retry-later" });
    gh.fail({ status: 403, message: "Resource not accessible" });
    await expect(adapter.changes(adapter.start())).rejects.toMatchObject({ kind: "refused" });
    for (const cursor of ["yesterday", "2026-01-01T00:00:00Z/0", "2026-01-01T00:00:00Z/-1/2", "3"])
      await expect(adapter.changes({ ...adapter.start(), cursor })).rejects.toMatchObject({ kind: "invalid" });
    gh.revokeToken("t");
    await expect(adapter.changes(adapter.start())).rejects.toMatchObject({ kind: "refused" });
    expect(new Set(gh.requests.map((request) => request.method))).toEqual(new Set(["GET"]));
  });
});
