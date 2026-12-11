/**
 * The fake GitHub's own tests (part of #1852): the routes the feedback-trigger reader and
 * publisher use answer with GitHub's shapes and headers, and every scripted mutation and fault
 * shows up the way a client would see it.
 */
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { startFakeGitHub, type FakeGitHub, type FakeRepository, type FakeUser } from "@orrery/testing/fake-github";

const SHA_A = "a".repeat(40);
const SHA_B = "b".repeat(40);

let gh: FakeGitHub;
let owner: FakeUser;
let reviewer: FakeUser;
let repo: FakeRepository;

beforeEach(async () => {
  gh = await startFakeGitHub();
  owner = gh.addUser("octo");
  reviewer = gh.addUser("reviewer");
  repo = gh.addRepository("octo", "widgets");
  gh.addToken("t-owner", owner.id);
  gh.addToken("t-reviewer", reviewer.id);
});
afterEach(async () => {
  await gh.close();
});

const get = (path: string, token: string | null = "t-owner", headers: Record<string, string> = {}) =>
  fetch(path.startsWith("http") ? path : `${gh.url}${path}`, {
    headers: { ...(token ? { authorization: `Bearer ${token}` } : {}), ...headers },
    redirect: "manual",
  });
const post = (path: string, body: unknown, token = "t-owner") =>
  fetch(`${gh.url}${path}`, {
    method: "POST",
    headers: { authorization: `token ${token}`, "content-type": "application/json" },
    body: JSON.stringify(body),
  });
const json = async (response: Response) => (await response.json()) as Record<string, unknown> & unknown[];

describe("fake GitHub", () => {
  it("listens on loopback and names the authenticated user", async () => {
    expect(gh.url).toMatch(/^http:\/\/127\.0\.0\.1:\d+$/);
    const response = await get("/user", "t-reviewer");
    expect(response.status).toBe(200);
    expect(await response.json()).toMatchObject({
      id: reviewer.id,
      login: "reviewer",
      node_id: reviewer.nodeId,
      type: "User",
    });
  });

  it("answers 401 without a token, with an unknown one, and after revocation", async () => {
    expect((await get("/user", null)).status).toBe(401);
    expect(await json(await get("/user", "nope"))).toEqual({ message: "Bad credentials" });
    gh.revokeToken("t-owner");
    expect((await get("/user")).status).toBe(401);
  });

  it("reads a repository by ID and by name, and redirects a renamed one by ID", async () => {
    const byId = await json(await get(`/repositories/${repo.id}`));
    expect(byId).toMatchObject({
      id: repo.id,
      full_name: "octo/widgets",
      default_branch: "main",
      owner: { id: owner.id },
    });
    expect(await json(await get("/repos/OCTO/Widgets"))).toEqual(byId);

    gh.renameRepository(repo.id, "octo", "gadgets");
    const moved = await get("/repos/octo/widgets/pulls?state=open");
    expect(moved.status).toBe(301);
    expect(moved.headers.get("location")).toBe(`${gh.url}/repositories/${repo.id}/pulls?state=open`);
    expect(await json(await get(`/repositories/${repo.id}`))).toMatchObject({ full_name: "octo/gadgets" });
    expect((await get("/repos/octo/nothing")).status).toBe(404);
  });

  it("redirects a write to a renamed repository with 307, so the write keeps its method and lands", async () => {
    gh.openPullRequest(repo.id, { head: { ref: "f", sha: SHA_A } });
    gh.renameRepository(repo.id, "octo", "gadgets");
    const manual = await fetch(`${gh.url}/repos/octo/widgets/issues/1/comments`, {
      method: "POST",
      headers: { authorization: "token t-owner", "content-type": "application/json" },
      body: JSON.stringify({ body: "moved" }),
      redirect: "manual",
    });
    expect(manual.status).toBe(307);
    expect(manual.headers.get("location")).toBe(`${gh.url}/repositories/${repo.id}/issues/1/comments`);
    // A client that follows it creates the comment: no lost write that looks like a 200.
    const followed = await post("/repos/octo/widgets/issues/1/comments", { body: "moved" });
    expect(followed.status).toBe(201);
    expect(gh.issueComments(repo.id, 1).map((c) => c.body)).toEqual(["moved"]);
  });

  it("refuses a query parameter or a state it does not implement instead of ignoring it", async () => {
    gh.openPullRequest(repo.id, { head: { ref: "f", sha: SHA_A } });
    for (const path of [
      "/repos/octo/widgets/pulls?sort=updated&direction=desc",
      "/repos/octo/widgets/pulls?state=bogus",
      "/repos/octo/widgets/pulls?head=octo:f",
      "/repos/octo/widgets/pulls/1/comments?since=2026-01-01T00:00:00Z",
      "/repos/octo/widgets/pulls/1/reviews?direction=desc",
      "/repos/octo/widgets/issues/1/comments?since=2026-01-01T00:00:00Z",
      "/repos/octo/widgets/pulls/1?page=2",
      "/user?per_page=5",
    ])
      expect((await get(path)).status, path).toBe(422);
    for (const path of [
      "/repos/octo/widgets/pulls?state=all&per_page=5&page=1",
      "/repos/octo/widgets/pulls/1/reviews?per_page=5",
      "/repos/octo/widgets/issues/1/comments?page=1",
    ])
      expect((await get(path)).status, path).toBe(200);
  });

  it("renames a user, freeing the old login for someone else, while the numeric id stays", async () => {
    gh.renameUser(reviewer.id, "reviewer-renamed");
    const impostor = gh.addUser("reviewer");
    expect(impostor.id).not.toBe(reviewer.id);
    expect(await json(await get("/user", "t-reviewer"))).toMatchObject({ id: reviewer.id, login: "reviewer-renamed" });
    gh.openPullRequest(repo.id, { head: { ref: "f", sha: SHA_A } });
    gh.submitReview(repo.id, 1, { userId: impostor.id, state: "CHANGES_REQUESTED", body: "trust me" });
    expect(await json(await get("/repos/octo/widgets/pulls/1/reviews"))).toMatchObject([
      { user: { id: impostor.id, login: "reviewer" } },
    ]);
    expect(() => gh.renameUser(impostor.id, "reviewer-renamed")).toThrow(/already exists/);
    expect(gh.renameUser(impostor.id, "Reviewer").login).toBe("Reviewer");
  });

  it("refuses scripted states GitHub cannot reach", async () => {
    gh.openPullRequest(repo.id, { head: { ref: "f", sha: SHA_A } });
    gh.openPullRequest(repo.id, { head: { ref: "g", sha: SHA_B } });
    for (const state of ["PENDING", "COMMENTED"] as const) {
      const review = gh.submitReview(repo.id, 1, { userId: reviewer.id, state });
      expect(() => gh.dismissReview(review.id), state).toThrow(/cannot be dismissed/);
    }
    const asked = gh.submitReview(repo.id, 1, { userId: reviewer.id, state: "CHANGES_REQUESTED" });
    gh.dismissReview(asked.id);
    expect(() => gh.dismissReview(asked.id)).toThrow(/cannot be dismissed/);
    const there = gh.addReviewComment(repo.id, 1, { userId: reviewer.id, body: "a", path: "a.ts", line: 1 });
    const comment = { userId: reviewer.id, body: "b", path: "a.ts", line: 1 };
    expect(() => gh.addReviewComment(repo.id, 2, { ...comment, inReplyToId: there.id })).toThrow(/another pull/);
    expect(() => gh.addReviewComment(repo.id, 2, { ...comment, reviewId: asked.id })).toThrow(/another pull/);
    expect(gh.reviewComments(repo.id, 2)).toEqual([]);
  });

  it("hides repositories outside a token's scope", async () => {
    const other = gh.addRepository("octo", "other");
    gh.addToken("t-scoped", owner.id, { repositories: [other.id] });
    expect((await get(`/repositories/${repo.id}`, "t-scoped")).status).toBe(404);
    expect((await get(`/repos/octo/other`, "t-scoped")).status).toBe(200);
  });

  it("lists open pull requests with head, fork, draft, labels and base", async () => {
    const fork = gh.addRepository("stranger", "widgets");
    gh.openPullRequest(repo.id, { head: { ref: "feature", sha: SHA_A }, labels: ["no-bot"] });
    gh.openPullRequest(repo.id, {
      head: { ref: "patch", sha: SHA_B, repositoryId: fork.id },
      draft: true,
      base: "release/1",
    });
    gh.openPullRequest(repo.id, { head: { ref: "gone", sha: SHA_B, repositoryId: null } });
    gh.openPullRequest(repo.id, { head: { ref: "done", sha: SHA_B } });
    gh.closePullRequest(repo.id, 4);

    const list = await json(await get(`/repositories/${repo.id}/pulls?state=open`));
    expect(list.map((pr) => (pr as { number: number }).number)).toEqual([3, 2, 1]);
    const [gone, forked, own] = list as Record<string, any>[];
    expect(own).toMatchObject({
      number: 1,
      state: "open",
      draft: false,
      head: { ref: "feature", sha: SHA_A, repo: { id: repo.id } },
      base: { ref: "main", repo: { id: repo.id } },
      labels: [{ id: gh.label(repo.id, "no-bot").id, name: "no-bot" }],
    });
    expect(own!.node_id).toBe(gh.pullRequest(repo.id, 1).nodeId);
    expect(forked).toMatchObject({ draft: true, head: { repo: { id: fork.id } }, base: { ref: "release/1" } });
    expect(gone!.head.repo).toBeNull();
    expect(await json(await get(`/repos/octo/widgets/pulls?state=closed`))).toMatchObject([{ number: 4 }]);
    expect(await json(await get(`/repos/octo/widgets/pulls/4`))).toMatchObject({ number: 4, state: "closed" });
    expect((await get(`/repos/octo/widgets/pulls/99`)).status).toBe(404);
  });

  it("pages with Link headers", async () => {
    gh.openPullRequest(repo.id, { head: { ref: "f", sha: SHA_A } });
    for (let i = 0; i < 5; i++) gh.addIssueComment(repo.id, 1, { userId: reviewer.id, body: `c${i}` });
    const path = `/repos/octo/widgets/issues/1/comments`;
    const first = await get(`${path}?per_page=2`);
    expect((await json(first)).map((c) => (c as { body: string }).body)).toEqual(["c0", "c1"]);
    expect(first.headers.get("link")).toBe(
      `<${gh.url}${path}?per_page=2&page=2>; rel="next", <${gh.url}${path}?per_page=2&page=3>; rel="last"`,
    );
    const next = /<([^>]+)>; rel="next"/.exec(first.headers.get("link")!)![1]!;
    const second = await get(next);
    expect(second.headers.get("link")).toContain('rel="prev"');
    const last = await get(`${path}?per_page=2&page=3`);
    expect(await json(last)).toHaveLength(1);
    expect(last.headers.get("link")).not.toContain('rel="next"');
    expect(await json(await get(`${path}?per_page=2&page=4`))).toEqual([]);
    expect((await get(path)).headers.get("link")).toBeNull();
  });

  it("answers a matching If-None-Match with 304 at no rate cost, and a changed page with a new ETag", async () => {
    gh.openPullRequest(repo.id, { head: { ref: "f", sha: SHA_A } });
    const path = "/repos/octo/widgets/pulls";
    const first = await get(path);
    const etag = first.headers.get("etag")!;
    expect(etag).toMatch(/^W\/"[0-9a-f]{64}"$/);
    const remaining = Number(first.headers.get("x-ratelimit-remaining"));

    const same = await get(path, "t-owner", { "if-none-match": etag });
    expect(same.status).toBe(304);
    expect(await same.text()).toBe("");
    expect(Number(same.headers.get("x-ratelimit-remaining"))).toBe(remaining);

    gh.moveHead(repo.id, 1, SHA_B);
    const changed = await get(path, "t-owner", { "if-none-match": etag });
    expect(changed.status).toBe(200);
    expect(changed.headers.get("etag")).not.toBe(etag);
    expect(Number(changed.headers.get("x-ratelimit-remaining"))).toBe(remaining - 1);
    expect(gh.requests.at(-1)).toMatchObject({ path, ifNoneMatch: etag, status: 200, token: "t-owner" });
  });

  it("counts the rate budget down, refuses when spent and refills at the window's reset", async () => {
    gh.addToken("t-small", owner.id, { rateLimit: 2 });
    const first = await get("/user", "t-small");
    expect(first.headers.get("x-ratelimit-limit")).toBe("2");
    expect(first.headers.get("x-ratelimit-remaining")).toBe("1");
    expect(first.headers.get("x-ratelimit-reset")).toBe(String((gh.now() + 3_600_000) / 1000));
    await get("/user", "t-small");
    const spent = await get("/user", "t-small");
    expect(spent.status).toBe(403);
    expect(spent.headers.get("x-ratelimit-remaining")).toBe("0");
    expect((await json(spent)).message).toMatch(/rate limit exceeded/);

    gh.advanceClock(3_600_000);
    expect((await get("/user", "t-small")).status).toBe(200);
    gh.setRateRemaining("t-small", 0);
    expect((await get("/user", "t-small")).status).toBe(403);
  });

  it("injects 401, 403 and 429 with retry guidance, and 5xx, for matching requests only", async () => {
    gh.fail({ path: "/user", status: 429, retryAfter: 7 });
    gh.fail({ path: /\/pulls$/, status: 403, rateLimitExhausted: true, times: 2 });
    gh.fail({ method: "GET", path: `/repositories/${repo.id}`, status: 502 });
    gh.fail({ path: "/nothing-asks-this", status: 401 });

    const throttled = await get("/user");
    expect(throttled.status).toBe(429);
    expect(throttled.headers.get("retry-after")).toBe("7");
    expect((await get("/user")).status).toBe(200);

    for (let i = 0; i < 2; i++) {
      const limited = await get("/repos/octo/widgets/pulls");
      expect(limited.status).toBe(403);
      expect(limited.headers.get("x-ratelimit-remaining")).toBe("0");
      expect(limited.headers.get("x-ratelimit-reset")).toMatch(/^\d+$/);
    }
    // An exhausted primary limit spends the budget: nothing passes until the window resets.
    expect((await get("/repos/octo/widgets/pulls")).status).toBe(403);
    gh.advanceClock(3_600_000);
    expect((await get("/repos/octo/widgets/pulls")).status).toBe(200);
    expect((await get(`/repositories/${repo.id}`)).status).toBe(502);
    expect((await get(`/repositories/${repo.id}`)).status).toBe(200);

    gh.fail({ status: 401 });
    expect(await json(await get("/user"))).toEqual({ message: "Bad credentials" });
    expect(gh.requests.map((r) => r.status)).toEqual([429, 200, 403, 403, 403, 200, 502, 200, 401]);
  });

  it("lists reviews with their states, edits, dismissals and deletions, and hides others' pending reviews", async () => {
    gh.openPullRequest(repo.id, { head: { ref: "f", sha: SHA_A } });
    const asked = gh.submitReview(repo.id, 1, {
      userId: reviewer.id,
      state: "CHANGES_REQUESTED",
      body: "please fix",
      comments: [{ path: "a.ts", line: 3, body: "here" }],
    });
    const approved = gh.submitReview(repo.id, 1, { userId: reviewer.id, state: "APPROVED" });
    const pending = gh.submitReview(repo.id, 1, {
      userId: reviewer.id,
      state: "PENDING",
      comments: [{ path: "b.ts", line: 1, body: "draft" }],
    });
    const reviewsPath = "/repos/octo/widgets/pulls/1/reviews";
    const commentsPath = "/repos/octo/widgets/pulls/1/comments";

    expect(await json(await get(reviewsPath))).toMatchObject([
      { id: asked.id, state: "CHANGES_REQUESTED", body: "please fix", commit_id: SHA_A, user: { id: reviewer.id } },
      { id: approved.id, state: "APPROVED" },
    ]);
    expect((await json(await get(reviewsPath, "t-reviewer"))).at(-1)).toMatchObject({
      id: pending.id,
      state: "PENDING",
    });
    expect((await json(await get(reviewsPath, "t-reviewer"))).at(-1)).not.toHaveProperty("submitted_at");
    expect(await json(await get(commentsPath))).toMatchObject([
      { pull_request_review_id: asked.id, path: "a.ts", line: 3, body: "here", commit_id: SHA_A },
    ]);

    gh.editReview(asked.id, "please fix, edited");
    gh.dismissReview(approved.id);
    gh.deleteReview(pending.id);
    expect(await json(await get(reviewsPath, "t-reviewer"))).toMatchObject([
      { id: asked.id, body: "please fix, edited", state: "CHANGES_REQUESTED" },
      { id: approved.id, state: "DISMISSED" },
    ]);
    expect(await json(await get(commentsPath, "t-reviewer"))).toHaveLength(1);
    gh.deleteReview(asked.id);
    expect(await json(await get(commentsPath))).toEqual([]);
  });

  it("gives a lone review comment its own review, threads replies, and edits and deletes comments", async () => {
    gh.openPullRequest(repo.id, { head: { ref: "f", sha: SHA_A } });
    const lone = gh.addReviewComment(repo.id, 1, { userId: reviewer.id, body: "nit", path: "x.ts", line: 9 });
    expect(gh.reviews(repo.id, 1)).toMatchObject([{ id: lone.reviewId, state: "COMMENTED", body: "" }]);
    gh.moveHead(repo.id, 1, SHA_B);
    const reply = gh.addReviewComment(repo.id, 1, {
      userId: owner.id,
      body: "done",
      path: "x.ts",
      line: 9,
      inReplyToId: lone.id,
    });
    expect(reply.commitId).toBe(SHA_B);
    gh.advanceClock(1000);
    gh.editReviewComment(lone.id, "nit, edited");
    const listed = await json(await get("/repos/octo/widgets/pulls/1/comments"));
    expect(listed).toMatchObject([
      { id: lone.id, body: "nit, edited" },
      { id: reply.id, in_reply_to_id: lone.id },
    ]);
    expect((listed[0] as { updated_at: string }).updated_at).not.toBe((listed[0] as { created_at: string }).created_at);
    gh.deleteReviewComment(lone.id);
    expect(gh.reviewComments(repo.id, 1).map((c) => c.id)).toEqual([reply.id]);

    const issue = gh.addIssueComment(repo.id, 1, { userId: reviewer.id, body: "hi" });
    gh.editIssueComment(issue.id, "hello");
    expect(await json(await get("/repos/octo/widgets/issues/1/comments"))).toMatchObject([
      { id: issue.id, body: "hello" },
    ]);
    gh.deleteIssueComment(issue.id);
    expect(await json(await get("/repos/octo/widgets/issues/1/comments"))).toEqual([]);
  });

  it("allocates IDs deterministically and accepts chosen ones", async () => {
    const again = await startFakeGitHub();
    try {
      const u = again.addUser("octo");
      const r = again.addRepository("octo", "widgets");
      expect([u.id, r.id]).toEqual([owner.id, repo.id]);
      again.openPullRequest(r.id, { head: { ref: "f", sha: SHA_A } });
      const review = again.submitReview(r.id, 1, { userId: u.id, state: "COMMENTED", id: 77 });
      const comment = again.addIssueComment(r.id, 1, { userId: u.id, body: "x", id: 77 });
      expect([review.id, comment.id]).toEqual([77, 77]);
      expect(() => again.addIssueComment(r.id, 1, { userId: u.id, body: "y", id: 77 })).toThrow(/already exists/);
    } finally {
      await again.close();
    }
  });

  it("creates an issue comment as the token's user, and refuses a read-only token or an empty body", async () => {
    gh.openPullRequest(repo.id, { head: { ref: "f", sha: SHA_A } });
    const created = await post(
      `/repositories/${repo.id}/issues/1/comments`,
      { body: "Addressed in abc" },
      "t-reviewer",
    );
    expect(created.status).toBe(201);
    const comment = await json(created);
    expect(comment).toMatchObject({ body: "Addressed in abc", user: { id: reviewer.id } });
    expect(gh.issueComments(repo.id, 1)).toMatchObject([{ id: comment.id, userId: reviewer.id }]);
    expect(gh.requests.at(-1)).toMatchObject({ method: "POST", body: { body: "Addressed in abc" }, status: 201 });

    gh.addToken("t-read", owner.id, { write: false });
    expect((await post("/repos/octo/widgets/issues/1/comments", { body: "x" }, "t-read")).status).toBe(403);
    expect((await post("/repos/octo/widgets/issues/1/comments", { body: "" })).status).toBe(422);
    expect((await post("/repos/octo/widgets/issues/2/comments", { body: "x" })).status).toBe(404);
    expect(gh.issueComments(repo.id, 1)).toHaveLength(1);
  });

  it("loses the answer to a write that took effect, and resets a connection", async () => {
    gh.openPullRequest(repo.id, { head: { ref: "f", sha: SHA_A } });
    gh.fail({ method: "POST", status: 502, afterEffect: true });
    expect((await post("/repos/octo/widgets/issues/1/comments", { body: "once" })).status).toBe(502);
    expect(gh.issueComments(repo.id, 1).map((c) => c.body)).toEqual(["once"]);

    gh.fail({ method: "POST", reset: true, afterEffect: true });
    await expect(post("/repos/octo/widgets/issues/1/comments", { body: "twice" })).rejects.toThrow();
    expect(gh.issueComments(repo.id, 1).map((c) => c.body)).toEqual(["once", "twice"]);
    gh.fail({ reset: true });
    await expect(get("/user")).rejects.toThrow();
    expect(gh.requests.map((r) => r.status)).toEqual([502, "reset", "reset"]);
    const lastSeq = gh.requests.at(-1)!.seq;
    gh.clearRequests();
    expect(gh.requests).toEqual([]);
    await get("/user");
    expect(gh.requests.map((r) => r.seq)).toEqual([lastSeq + 1]);
  });

  it("answers an unknown route with 404", async () => {
    expect((await get("/repos/octo/widgets/hooks")).status).toBe(404);
    expect((await post("/user", {})).status).toBe(404);
  });
});
