/**
 * Baseline without backfill (#451, design 6.2; feedback triggers #1852) against the fake GitHub:
 * what exists at enrollment is journaled as `baseline` from any account and never accepted, the
 * highest pull request number covers closed ones, a pull request at or below it that was not in
 * the baseline is adopted on first full read, an interrupted baseline leaves the binding enrolling
 * and resumes, and feedback arriving during the baseline scan is caught in either order.
 */
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { startFakeGitHub, type FakeGitHub, type FakeRepository, type FakeUser } from "@orrery/testing/fake-github";
import {
  InMemoryIntakePayloadStore,
  inMemoryIntakeJournal,
  jsonlIntakeJournal,
  type IntakeJournal,
  type IntakePayloadStore,
} from "@orrery/store";
import {
  baselineRepository,
  GitHubReadClient,
  reconcileRepository,
  type FeedbackSourceReader,
  type IntakeRouter,
  type ReconcileBinding,
} from "@orrery/integrations/github";

const SHA_A = "a".repeat(40);
const SHA_B = "b".repeat(40);
const SHA_C = "c".repeat(40);

let gh: FakeGitHub;
let reviewer: FakeUser;
let stranger: FakeUser;
let repo: FakeRepository;
let journal: IntakeJournal;
let payloads: IntakePayloadStore;
let binding: ReconcileBinding;

beforeEach(async () => {
  gh = await startFakeGitHub();
  const owner = gh.addUser("octo");
  reviewer = gh.addUser("cal");
  stranger = gh.addUser("stranger");
  repo = gh.addRepository("octo", "widgets");
  gh.addToken("t-source", owner.id, { write: false });
  journal = inMemoryIntakeJournal();
  payloads = new InMemoryIntakePayloadStore();
  binding = {
    bindingId: "b1",
    repositoryId: repo.id,
    repositoryName: "octo/widgets",
    reviewerIds: new Set([reviewer.id]),
  };
});
afterEach(async () => {
  await gh.close();
});

const client = () => new GitHubReadClient({ baseUrl: gh.url, token: async () => "t-source", now: () => gh.now() });
/** The client, with a hook just before each pull request's reviews are listed. */
const hooked = (beforeReviews: (number: number) => void): FeedbackSourceReader => {
  const inner = client();
  return {
    repository: (id, signal) => inner.repository(id, signal),
    latestPullRequestNumber: (id, signal) => inner.latestPullRequestNumber(id, signal),
    openPullRequests: (id, options) => inner.openPullRequests(id, options),
    reviews: (id, number, options) => {
      beforeReviews(number);
      return inner.reviews(id, number, options);
    },
    reviewComments: (id, number, options) => inner.reviewComments(id, number, options),
    issueComments: (id, number, options) => inner.issueComments(id, number, options),
  };
};
const now = () => new Date(gh.now());
/** Accepts a submitted CHANGES_REQUESTED or COMMENTED review, or an inline comment of one; suppresses the rest. */
const route: IntakeRouter = ({ observation, parentReviewState }) => {
  const state = observation.kind === "review" ? observation.reviewState : parentReviewState;
  return state === "CHANGES_REQUESTED" || state === "COMMENTED"
    ? { decision: "accept" }
    : { decision: "suppress", reason: "review-state-unsupported" };
};
const baseline = (options: Parameters<typeof baselineRepository>[2] = {}, reader: FeedbackSourceReader = client()) =>
  baselineRepository({ reader, journal, payloads, route }, binding, { now, ...options });
const scan = (options: Parameters<typeof reconcileRepository>[2] = {}) =>
  reconcileRepository({ reader: client(), journal, payloads, route }, binding, { now, ...options });
const stateOf = async (kind: "review" | "review_comment", nativeId: number) =>
  (await journal.history(repo.id, kind, nativeId)).map((e) => e.state);

describe("baselineRepository", () => {
  it("baselines what exists from any account, without text, and accepts only what comes after", async () => {
    const open = gh.openPullRequest(repo.id, { head: { ref: "open", sha: SHA_A } });
    const mine = gh.submitReview(repo.id, open.number, { userId: reviewer.id, state: "COMMENTED", body: "old" });
    const theirs = gh.submitReview(repo.id, open.number, { userId: stranger.id, state: "APPROVED" });
    const closed = gh.openPullRequest(repo.id, { head: { ref: "closed", sha: SHA_B } });
    gh.closePullRequest(repo.id, closed.number);

    const taken = await baseline();
    expect(taken).toMatchObject({
      status: "complete",
      // The closed pull request is above every open one: the number covers it all the same.
      baseline: { maxPrNumber: closed.number, prNumbers: [open.number], adopted: [] },
      counts: { baselined: 2, observed: 0 },
    });
    const events = (await journal.events(repo.id)).map((e) => e.event);
    expect(events.map((e) => [e.nativeId, e.state, e.payloadRef])).toEqual([
      [mine.id, "baseline", undefined],
      [theirs.id, "baseline", undefined],
    ]);
    // Taken once: asked again, it reads nothing.
    gh.clearRequests();
    expect(await baseline()).toMatchObject({ status: "complete", counts: { scanned: 0 } });
    expect(gh.requests).toEqual([]);

    gh.editReview(mine.id, "old, edited");
    const fresh = gh.submitReview(repo.id, open.number, { userId: reviewer.id, state: "COMMENTED", body: "new" });
    const newer = gh.openPullRequest(repo.id, { head: { ref: "newer", sha: SHA_C } });
    const onNewer = gh.submitReview(repo.id, newer.number, { userId: reviewer.id, state: "COMMENTED", body: "n" });
    const outcome = await scan();
    expect(outcome).toMatchObject({ status: "complete", counts: { observed: 2, baselined: 1, adopted: 0 } });
    expect(await stateOf("review", mine.id)).toEqual(["baseline", "baseline"]);
    expect(await stateOf("review", fresh.id)).toEqual(["accepted"]);
    expect(await stateOf("review", onNewer.id)).toEqual(["accepted"]);
  });

  it("adopts a pull request at or below the number that was not in the baseline on its first full read", async () => {
    const open = gh.openPullRequest(repo.id, { head: { ref: "open", sha: SHA_A } });
    const closed = gh.openPullRequest(repo.id, { head: { ref: "closed", sha: SHA_B } });
    const before = gh.submitReview(repo.id, closed.number, { userId: reviewer.id, state: "COMMENTED", body: "x" });
    gh.closePullRequest(repo.id, closed.number);
    await baseline();
    expect(await scan()).toMatchObject({ status: "complete", counts: { scanned: 1, adopted: 0 } });

    gh.reopenPullRequest(repo.id, closed.number);
    const outcome = await scan();
    expect(outcome).toMatchObject({ status: "complete", counts: { baselined: 1, observed: 0, adopted: 1 } });
    expect(await stateOf("review", before.id)).toEqual(["baseline"]);
    expect(await journal.baseline(repo.id, "b1")).toMatchObject({ prNumbers: [open.number], adopted: [closed.number] });

    const after = gh.submitReview(repo.id, closed.number, { userId: reviewer.id, state: "COMMENTED", body: "y" });
    expect(await scan()).toMatchObject({ status: "complete", counts: { observed: 1, adopted: 0 } });
    expect(await stateOf("review", after.id)).toEqual(["accepted"]);
  });

  it("does not adopt a pull request it could not read in full, and baselines it again next time", async () => {
    gh.openPullRequest(repo.id, { head: { ref: "open", sha: SHA_A } });
    const closed = gh.openPullRequest(repo.id, { head: { ref: "closed", sha: SHA_B } });
    gh.closePullRequest(repo.id, closed.number);
    await baseline();
    gh.reopenPullRequest(repo.id, closed.number);
    const reviews = [1, 2, 3].map((i) =>
      gh.submitReview(repo.id, closed.number, { userId: reviewer.id, state: "COMMENTED", body: `r${i}` }),
    );
    const outcome = await scan({ limits: { maxReviews: 2 } });
    expect(outcome).toMatchObject({ status: "partial", saturated: { prNumbers: [closed.number] } });
    expect(await journal.baseline(repo.id, "b1")).toMatchObject({ adopted: [] });
    expect(await scan()).toMatchObject({ status: "complete", counts: { baselined: 1, unchanged: 2, adopted: 1 } });
    for (const review of reviews) expect(await stateOf("review", review.id)).toEqual(["baseline"]);
  });

  it("leaves the binding enrolling until a baseline completes, and resumes an interrupted one", async () => {
    const older = gh.openPullRequest(repo.id, { head: { ref: "older", sha: SHA_A } });
    const newer = gh.openPullRequest(repo.id, { head: { ref: "newer", sha: SHA_B } });
    gh.submitReview(repo.id, older.number, { userId: reviewer.id, state: "COMMENTED", body: "o" });
    gh.submitReview(repo.id, newer.number, { userId: reviewer.id, state: "COMMENTED", body: "n" });

    expect(await scan()).toMatchObject({ status: "enrolling" });
    expect(gh.requests).toEqual([]);

    gh.fail({ path: new RegExp(`/pulls/${older.number}/reviews$`), status: 503 });
    const failed = await baseline();
    expect(failed).toMatchObject({ status: "partial", counts: { scanned: 1, baselined: 1 } });
    expect(await journal.baseline(repo.id, "b1")).toBeUndefined();
    expect(await baseline({ limits: { maxPullRequests: 1 } })).toMatchObject({
      status: "partial",
      saturated: { pullRequests: true },
    });
    expect(await journal.baseline(repo.id, "b1")).toBeUndefined();
    expect(await scan()).toMatchObject({ status: "enrolling" });

    const resumed = await baseline();
    expect(resumed).toMatchObject({
      status: "complete",
      baseline: { prNumbers: [older.number, newer.number] },
      counts: { baselined: 1, unchanged: 1 },
    });
    expect((await journal.events(repo.id)).every((e) => e.event.state === "baseline")).toBe(true);
  });

  it("catches feedback that arrives during the baseline scan in either order", async () => {
    const older = gh.openPullRequest(repo.id, { head: { ref: "older", sha: SHA_A } });
    const newer = gh.openPullRequest(repo.id, { head: { ref: "newer", sha: SHA_B } });
    let during: { inScan: number; afterScan: number } | undefined;
    // Newest first: by the time the older one's reviews are read, the newer one's were read.
    const reader = hooked((number) => {
      if (number !== older.number || during) return;
      during = {
        inScan: gh.submitReview(repo.id, older.number, { userId: reviewer.id, state: "COMMENTED", body: "a" }).id,
        afterScan: gh.submitReview(repo.id, newer.number, { userId: reviewer.id, state: "COMMENTED", body: "b" }).id,
      };
    });
    expect(await baseline({}, reader)).toMatchObject({ status: "complete", counts: { baselined: 1 } });
    expect(await stateOf("review", during!.inScan)).toEqual(["baseline"]);
    expect(await stateOf("review", during!.afterScan)).toEqual([]);

    expect(await scan()).toMatchObject({ status: "complete", counts: { observed: 1, unchanged: 1 } });
    expect(await stateOf("review", during!.inScan)).toEqual(["baseline"]);
    expect(await stateOf("review", during!.afterScan)).toEqual(["accepted"]);
  });

  it("keeps baseline membership local to each binding on a shared journal, across an edit and a restart", async () => {
    // Two bindings of one repository in one store (two workspaces): one journal, one log.
    const dir = await mkdtemp(join(tmpdir(), "orrery-intake-two-bindings-"));
    try {
      let shared = jsonlIntakeJournal(dir);
      const b1 = binding;
      const b2: ReconcileBinding = { ...binding, bindingId: "b2" };
      const deps = () => ({ reader: client(), journal: shared, payloads, route });
      const pr = gh.openPullRequest(repo.id, { head: { ref: "feature", sha: SHA_A } });
      // b1 is enrolled before the review exists; b2 after it.
      expect(await baselineRepository(deps(), b1, { now })).toMatchObject({ status: "complete" });
      const review = gh.submitReview(repo.id, pr.number, { userId: reviewer.id, state: "COMMENTED", body: "v1" });
      expect(await baselineRepository(deps(), b2, { now })).toMatchObject({
        status: "complete",
        counts: { baselined: 1 },
      });
      // b2's baseline observation came first; b1 still records it as new, for itself.
      expect(await reconcileRepository(deps(), b1, { now })).toMatchObject({ counts: { observed: 1 } });
      expect(await reconcileRepository(deps(), b2, { now })).toMatchObject({ counts: { observed: 0, unchanged: 1 } });
      const states = async (bindingId: string) =>
        (await shared.history(repo.id, "review", review.id, bindingId)).map((e) => e.state);
      expect(await states("b1")).toEqual(["accepted"]);
      expect(await states("b2")).toEqual(["baseline"]);

      // An edit, seen by b2 first: it stays baseline for b2 and is a new observation for b1.
      gh.editReview(review.id, "v2");
      await reconcileRepository(deps(), b2, { now });
      await reconcileRepository(deps(), b1, { now });
      // A restart: fresh handles on the same store; nothing changes on a rescan.
      shared = jsonlIntakeJournal(dir);
      expect(await reconcileRepository(deps(), b1, { now })).toMatchObject({ counts: { observed: 0, unchanged: 1 } });
      expect(await reconcileRepository(deps(), b2, { now })).toMatchObject({ counts: { observed: 0, unchanged: 1 } });
      expect(await states("b1")).toEqual(["accepted", "accepted"]);
      expect(await states("b2")).toEqual(["baseline", "baseline"]);
      // Each binding's events are its own: distinct ids, only b1's admission-ready.
      const events = (await shared.events(repo.id)).map((e) => e.event);
      expect(new Set(events.map((e) => e.eventId)).size).toBe(4);
      expect(events.filter((e) => e.state === "accepted").every((e) => e.source.bindingId === "b1")).toBe(true);

      // A deletion tombstones each binding's own history, and only that.
      gh.deleteReview(review.id);
      await reconcileRepository(deps(), b1, { now });
      expect(await states("b1")).toEqual(["accepted", "accepted", "tombstoned"]);
      expect(await states("b2")).toEqual(["baseline", "baseline"]);
    } finally {
      await rm(dir, { recursive: true, force: true });
    }
  });
});
