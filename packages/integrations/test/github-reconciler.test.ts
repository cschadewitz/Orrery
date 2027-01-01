/**
 * The intake reconciler (#451, feedback triggers #1852) against the fake GitHub: full enumeration
 * by id into the journal with payloads first, edits, dismissals and deletions, forks and strangers
 * dropped, bounds and failures that never imply deletion, and a checkpoint only after a complete scan.
 */
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { startFakeGitHub, type FakeGitHub, type FakeRepository, type FakeUser } from "@orrery/testing/fake-github";
import {
  InMemoryIntakePayloadStore,
  inMemoryIntakeJournal,
  type IntakeJournal,
  type IntakePayloadStore,
} from "@orrery/store";
import {
  GitHubReadClient,
  reconcileRepository,
  type IntakeRoute,
  type IntakeRouteInput,
  type IntakeRouter,
  type ReconcileBinding,
} from "@orrery/integrations/github";

const SHA_A = "a".repeat(40);
const SHA_B = "b".repeat(40);

let gh: FakeGitHub;
let owner: FakeUser;
let reviewer: FakeUser;
let stranger: FakeUser;
let repo: FakeRepository;
let journal: IntakeJournal;
let payloads: IntakePayloadStore;
let binding: ReconcileBinding;
/** What the synthetic router below knows: the binding's state and Orrery's own comment ids. */
let routing: { state: "enrolling" | "enabled"; ownCommentIds: Set<number> };
let routed: IntakeRouteInput[];

/**
 * A synthetic router with the checks the reconciler must not pre-empt: the binding, Orrery's own
 * comments by id, and the review state (an inline comment's by its review's). Fails closed.
 */
const syntheticRouter: IntakeRouter = (input): IntakeRoute => {
  routed.push(input);
  const { observation } = input;
  if (observation.kind !== "review" && routing.ownCommentIds.has(observation.nativeId))
    return { decision: "suppress", reason: "own-effect" };
  if (routing.state !== "enabled") return { decision: "suppress", reason: "binding-disabled" };
  const state = observation.kind === "review" ? observation.reviewState : input.parentReviewState;
  if (observation.kind !== "issue_comment" && state !== "CHANGES_REQUESTED" && state !== "COMMENTED")
    return { decision: "suppress", reason: "review-state-unsupported" };
  return { decision: "accept" };
};

beforeEach(async () => {
  gh = await startFakeGitHub();
  owner = gh.addUser("octo");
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
  // Enrolled when the repository had no pull request: everything after is new (baselines: github-baseline.test.ts).
  await journal.writeBaseline({
    repositoryId: repo.id,
    bindingId: "b1",
    maxPrNumber: 0,
    prNumbers: [],
    completedAt: new Date(gh.now()).toISOString(),
  });
  routing = { state: "enabled", ownCommentIds: new Set() };
  routed = [];
});
afterEach(async () => {
  await gh.close();
});

const reader = (perPage?: number) =>
  new GitHubReadClient({
    baseUrl: gh.url,
    token: async () => "t-source",
    now: () => gh.now(),
    ...(perPage ? { perPage } : {}),
  });
const scan = (options: Parameters<typeof reconcileRepository>[2] = {}, perPage?: number) =>
  reconcileRepository({ reader: reader(perPage), journal, payloads, route: syntheticRouter }, binding, {
    now: () => new Date(gh.now()),
    ...options,
  });
const current = async () =>
  (await journal.events(repo.id)).map(({ event }) => [event.kind, event.nativeId, event.state, event.reason ?? null]);

describe("reconcileRepository", () => {
  it("journals every review and inline comment from an enrolled reviewer, payload first, then checkpoints", async () => {
    const pr = gh.openPullRequest(repo.id, { head: { ref: "feature", sha: SHA_A } });
    const review = gh.submitReview(repo.id, pr.number, {
      userId: reviewer.id,
      state: "CHANGES_REQUESTED",
      body: "please fix",
      comments: [{ path: "src/a.ts", line: 3, body: "here" }],
    });
    const outcome = await scan();
    expect(outcome.status).toBe("complete");
    if (outcome.status !== "complete") return;
    expect(outcome.checkpoint).toMatchObject({ generation: 1, prs: [{ number: pr.number, headSha: SHA_A }] });
    expect(outcome.counts).toMatchObject({ scanned: 1, observed: 2, unchanged: 0 });
    const events = (await journal.events(repo.id)).map((e) => e.event);
    expect(events).toMatchObject([
      { kind: "review", nativeId: review.id, reviewState: "CHANGES_REQUESTED", state: "accepted", headSha: SHA_A },
      { kind: "review_comment", reviewId: review.id, state: "accepted", actor: { id: reviewer.id } },
    ]);
    expect(await payloads.get(events[0]!)).toEqual({
      kind: "review",
      nativeId: review.id,
      state: "CHANGES_REQUESTED",
      body: "please fix",
    });
    // Records carry no prose.
    expect(JSON.stringify(events)).not.toContain("please fix");

    // Nothing moved since: complete, on the checkpoint it already has.
    const again = await scan();
    expect(again).toMatchObject({
      status: "complete",
      counts: { observed: 0, unchanged: 2 },
      checkpoint: { generation: 1 },
    });
  });

  it("drops strangers, pending reviews and fork pull requests, counting each", async () => {
    const fork = gh.addRepository("stranger", "widgets");
    const pr = gh.openPullRequest(repo.id, { head: { ref: "feature", sha: SHA_A } });
    gh.openPullRequest(repo.id, { head: { ref: "theirs", sha: SHA_B, repositoryId: fork.id } });
    gh.submitReview(repo.id, pr.number, { userId: stranger.id, state: "CHANGES_REQUESTED", body: "do my bidding" });
    gh.submitReview(repo.id, pr.number, { userId: owner.id, state: "PENDING", body: "draft" });
    const outcome = await scan();
    expect(outcome).toMatchObject({
      status: "complete",
      counts: { forks: 1, scanned: 1, dropped: 1, skipped: 1, observed: 0 },
    });
    expect(await journal.events(repo.id)).toEqual([]);
  });

  it("records an edit as a new observation and a dismissal as a suppressed one", async () => {
    const pr = gh.openPullRequest(repo.id, { head: { ref: "feature", sha: SHA_A } });
    const review = gh.submitReview(repo.id, pr.number, { userId: reviewer.id, state: "CHANGES_REQUESTED", body: "v1" });
    await scan();
    gh.editReview(review.id, "v2");
    await scan();
    gh.dismissReview(review.id);
    await scan();
    expect(await current()).toEqual([
      ["review", review.id, "accepted", null],
      ["review", review.id, "accepted", null],
      ["review", review.id, "suppressed", "review-dismissed"],
    ]);
    const history = await journal.history(repo.id, "review", review.id);
    expect(new Set(history.map((e) => e.contentDigest)).size).toBe(3);
    expect(history[2]).not.toHaveProperty("payloadRef");
  });

  it("tombstones an event gone from a list read in full, and nothing for a closed pull request", async () => {
    const one = gh.openPullRequest(repo.id, { head: { ref: "one", sha: SHA_A } });
    const two = gh.openPullRequest(repo.id, { head: { ref: "two", sha: SHA_B } });
    const deleted = gh.submitReview(repo.id, one.number, {
      userId: reviewer.id,
      state: "CHANGES_REQUESTED",
      comments: [{ path: "a", line: 1, body: "x" }],
    });
    const kept = gh.submitReview(repo.id, two.number, { userId: reviewer.id, state: "COMMENTED", body: "y" });
    await scan();
    gh.deleteReview(deleted.id);
    gh.closePullRequest(repo.id, two.number);
    const outcome = await scan();
    expect(outcome).toMatchObject({ status: "complete", counts: { tombstoned: 2 } });
    const states = await current();
    expect(states.filter(([, , state]) => state === "tombstoned").map(([kind]) => kind)).toEqual([
      "review",
      "review_comment",
    ]);
    expect((await journal.history(repo.id, "review", kept.id)).map((e) => e.state)).toEqual(["accepted"]);
  });

  it("infers nothing from a list over its bound, and writes no checkpoint", async () => {
    const pr = gh.openPullRequest(repo.id, { head: { ref: "feature", sha: SHA_A } });
    const reviews = [1, 2, 3].map((i) =>
      gh.submitReview(repo.id, pr.number, { userId: reviewer.id, state: "COMMENTED", body: `r${i}` }),
    );
    await scan();
    gh.deleteReview(reviews[0]!.id);
    for (let i = 0; i < 3; i++) gh.submitReview(repo.id, pr.number, { userId: reviewer.id, state: "COMMENTED" });
    const outcome = await scan({ limits: { maxReviews: 3 } }, 2);
    expect(outcome).toMatchObject({ status: "partial", saturated: { pullRequests: false, prNumbers: [pr.number] } });
    expect(outcome.counts.tombstoned).toBe(0);
    expect((await journal.checkpoint(repo.id))?.generation).toBe(1);

    gh.openPullRequest(repo.id, { head: { ref: "second", sha: SHA_B } });
    const many = await scan({ limits: { maxPullRequests: 1 } });
    expect(many).toMatchObject({ status: "partial", saturated: { pullRequests: true } });
  });

  it("keeps what it journaled when a request fails, infers no deletion, and returns the retry guidance", async () => {
    const one = gh.openPullRequest(repo.id, { head: { ref: "one", sha: SHA_A } });
    const two = gh.openPullRequest(repo.id, { head: { ref: "two", sha: SHA_B } });
    gh.submitReview(repo.id, one.number, { userId: reviewer.id, state: "COMMENTED", body: "a" });
    gh.submitReview(repo.id, two.number, { userId: reviewer.id, state: "COMMENTED", body: "b" });
    await scan();
    for (const r of gh.reviews(repo.id, one.number)) gh.deleteReview(r.id);
    gh.fail({ path: new RegExp(`/pulls/${one.number}/reviews$`), status: 429, retryAfter: 120 });
    const outcome = await scan();
    expect(outcome.status).toBe("partial");
    if (outcome.status !== "partial") return;
    expect(outcome.error?.kind).toBe("rate-limited");
    expect(outcome.error?.retryAt).toBe(gh.now() + 120_000);
    expect(outcome.counts.tombstoned).toBe(0);
    expect((await journal.checkpoint(repo.id))?.generation).toBe(1);
    // Newest first: pull request two was scanned before one failed, so its work stands.
    expect(outcome.counts.scanned).toBe(1);
  });

  it("stops with repository-mismatch when the repository by id no longer has the enrolled name", async () => {
    gh.openPullRequest(repo.id, { head: { ref: "feature", sha: SHA_A } });
    gh.renameRepository(repo.id, "octo", "gadgets");
    const outcome = await scan();
    expect(outcome).toMatchObject({ status: "mismatch", reason: "repository-mismatch" });
    expect(gh.requests.map((r) => r.path)).toEqual([`/repositories/${repo.id}`]);
    expect(await journal.state(repo.id)).toMatchObject({ observations: 0, generation: 0 });
  });

  it("journals an item over the payload bound as suppressed, without its text", async () => {
    const pr = gh.openPullRequest(repo.id, { head: { ref: "feature", sha: SHA_A } });
    gh.submitReview(repo.id, pr.number, { userId: reviewer.id, state: "COMMENTED", body: "é".repeat(40_000) });
    const outcome = await scan();
    expect(outcome).toMatchObject({ status: "complete", counts: { tooLarge: 1 } });
    expect(await current()).toEqual([["review", expect.any(Number), "suppressed", "batch-too-large"]]);
  });

  it("reads conversation comments only when asked, and never tombstones them otherwise", async () => {
    const pr = gh.openPullRequest(repo.id, { head: { ref: "feature", sha: SHA_A } });
    const note = gh.addIssueComment(repo.id, pr.number, { userId: reviewer.id, body: "fyi" });
    await scan({ issueComments: true });
    expect(await current()).toEqual([["issue_comment", note.id, "accepted", null]]);
    gh.clearRequests();
    await scan();
    expect(gh.requests.some((r) => r.path.includes("/issues/"))).toBe(false);
    expect((await journal.history(repo.id, "issue_comment", note.id)).map((e) => e.state)).toEqual(["accepted"]);
  });

  it("routes before the append: on a first enrollment nothing is journaled as accepted", async () => {
    routing.state = "enrolling";
    const pr = gh.openPullRequest(repo.id, { head: { ref: "feature", sha: SHA_A } });
    gh.submitReview(repo.id, pr.number, {
      userId: reviewer.id,
      state: "CHANGES_REQUESTED",
      body: "fix",
      comments: [{ path: "a.ts", line: 1, body: "here" }],
    });
    const outcome = await scan();
    expect(outcome).toMatchObject({ status: "complete", counts: { observed: 2, suppressed: 2 } });
    const events = (await journal.events(repo.id)).map((e) => e.event);
    expect(events.map((e) => [e.state, e.reason])).toEqual([
      ["suppressed", "binding-disabled"],
      ["suppressed", "binding-disabled"],
    ]);
    // A consumer of the journal (the batcher) finds nothing admission-ready, and no payload exists.
    expect((await journal.pending(repo.id, "batcher")).filter((e) => e.event.state === "accepted")).toEqual([]);
    expect(events.every((e) => e.payloadRef === undefined)).toBe(true);
    // The verdict is part of the record: the same content again changes nothing once enabled.
    routing.state = "enabled";
    expect(await scan()).toMatchObject({ counts: { observed: 0, unchanged: 2 } });
  });

  it("never accepts an inline comment of a dismissed, pending or unread review", async () => {
    const pr = gh.openPullRequest(repo.id, { head: { ref: "feature", sha: SHA_A } });
    const review = gh.submitReview(repo.id, pr.number, {
      userId: reviewer.id,
      state: "CHANGES_REQUESTED",
      body: "fix",
      comments: [{ path: "a.ts", line: 1, body: "here" }],
    });
    gh.dismissReview(review.id);
    gh.submitReview(repo.id, pr.number, {
      userId: owner.id,
      state: "PENDING",
      comments: [{ path: "b.ts", line: 2, body: "draft note" }],
    });
    const outcome = await scan();
    expect(outcome).toMatchObject({ status: "complete", counts: { skipped: 2 } });
    expect(await current()).toEqual([
      ["review", review.id, "suppressed", "review-dismissed"],
      ["review_comment", expect.any(Number), "suppressed", "review-dismissed"],
    ]);
    // A dismissal is decided before the router, which never saw these two.
    expect(routed).toEqual([]);
  });

  it("suppresses Orrery's own comment as the router says, whoever posted it", async () => {
    const pr = gh.openPullRequest(repo.id, { head: { ref: "feature", sha: SHA_A } });
    const own = gh.addIssueComment(repo.id, pr.number, { userId: reviewer.id, body: "summary <!-- tag -->" });
    const theirs = gh.addIssueComment(repo.id, pr.number, { userId: reviewer.id, body: "real feedback" });
    routing.ownCommentIds.add(own.id);
    await scan({ issueComments: true });
    expect(await current()).toEqual([
      ["issue_comment", own.id, "suppressed", "own-effect"],
      ["issue_comment", theirs.id, "accepted", null],
    ]);
    // The router saw the text only to recognise a tag; the journal holds none of it.
    expect(routed.map((r) => r.body)).toEqual(["summary <!-- tag -->", "real feedback"]);
    expect(JSON.stringify(await journal.events(repo.id))).not.toContain("summary");
  });

  it("does not journal what the router drops", async () => {
    const pr = gh.openPullRequest(repo.id, { head: { ref: "feature", sha: SHA_A } });
    gh.submitReview(repo.id, pr.number, { userId: reviewer.id, state: "COMMENTED", body: "x" });
    const outcome = await reconcileRepository(
      { reader: reader(), journal, payloads, route: () => ({ decision: "drop", reason: "actor-not-enrolled" }) },
      binding,
    );
    expect(outcome).toMatchObject({ status: "complete", counts: { dropped: 1, observed: 0 } });
    expect(await journal.events(repo.id)).toEqual([]);
  });

  it("refuses the checkpoint of a scan that another scan overtook", async () => {
    const pr = gh.openPullRequest(repo.id, { head: { ref: "feature", sha: SHA_A } });
    gh.submitReview(repo.id, pr.number, { userId: reviewer.id, state: "COMMENTED", body: "a" });
    // The older scan stops after reading its lists; a newer scan runs to completion meanwhile.
    let release!: () => void;
    const paused = new Promise<void>((resolve) => (release = resolve));
    let reached!: () => void;
    const atPause = new Promise<void>((resolve) => (reached = resolve));
    const slow = reader();
    const slowReader = Object.assign(Object.create(slow) as GitHubReadClient, {
      reviewComments: async (...args: Parameters<GitHubReadClient["reviewComments"]>) => {
        const list = await slow.reviewComments(...args);
        reached();
        await paused;
        return list;
      },
    });
    const older = reconcileRepository({ reader: slowReader, journal, payloads, route: syntheticRouter }, binding, {
      now: () => new Date(gh.now()),
    });
    await atPause;
    gh.moveHead(repo.id, pr.number, SHA_B);
    const newer = await scan();
    expect(newer).toMatchObject({ status: "complete", checkpoint: { generation: 1, prs: [{ headSha: SHA_B }] } });
    release();
    // Same generation, other content: the journal's compare-and-swap refuses it.
    await expect(older).rejects.toMatchObject({ code: "RETRY_CONFLICT", details: { reason: "key-conflict" } });
    expect(await journal.checkpoint(repo.id)).toMatchObject({ generation: 1, prs: [{ headSha: SHA_B }] });
  });

  it("writes under the caller's fence and is refused once another holder took it", async () => {
    const pr = gh.openPullRequest(repo.id, { head: { ref: "feature", sha: SHA_A } });
    gh.submitReview(repo.id, pr.number, { userId: reviewer.id, state: "COMMENTED", body: "a" });
    const mine = await journal.acquireFence(repo.id, "daemon-a");
    expect((await scan({ fence: mine })).status).toBe("complete");
    await journal.acquireFence(repo.id, "daemon-b");
    gh.submitReview(repo.id, pr.number, { userId: reviewer.id, state: "COMMENTED", body: "b" });
    await expect(scan({ fence: mine })).rejects.toMatchObject({ code: "REVISION_STALE" });
    expect(await journal.state(repo.id)).toMatchObject({ observations: 1, generation: 1 });
  });
});
