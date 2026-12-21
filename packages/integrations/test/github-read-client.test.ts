/**
 * The read-only GitHub client and its transport (#1852), against the fake GitHub: ids not names,
 * paging with a bound, conditional requests, classified failures with retry guidance, and a token
 * that never leaves the endpoint.
 */
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { startFakeGitHub, type FakeGitHub, type FakeRepository, type FakeUser } from "@orrery/testing/fake-github";
import {
  GitHubReadClient,
  GitHubRequestError,
  GitHubTransport,
  MemoryEtagCache,
  type GitHubReadClientOptions,
} from "@orrery/integrations/github";

const SHA_A = "a".repeat(40);
const SHA_B = "b".repeat(40);

let gh: FakeGitHub;
let owner: FakeUser;
let reviewer: FakeUser;
let repo: FakeRepository;

beforeEach(async () => {
  gh = await startFakeGitHub();
  owner = gh.addUser("octo");
  reviewer = gh.addUser("reviewer", { type: "Bot" });
  repo = gh.addRepository("octo", "widgets");
  gh.addToken("t-source", owner.id, { write: false });
});
afterEach(async () => {
  await gh.close();
});

const client = (options: Partial<GitHubReadClientOptions> = {}) =>
  new GitHubReadClient({ baseUrl: gh.url, token: async () => "t-source", now: () => gh.now(), ...options });

async function failure(promise: Promise<unknown>): Promise<GitHubRequestError> {
  const error = await promise.then(
    () => undefined,
    (e: unknown) => e,
  );
  expect(error).toBeInstanceOf(GitHubRequestError);
  return error as GitHubRequestError;
}

describe("GitHub read client", () => {
  it("resolves the token's account, logins and repository names to ids", async () => {
    const c = client();
    expect(await c.authenticatedUser()).toEqual({ id: owner.id, login: "octo", type: "user" });
    expect(await c.user("reviewer")).toEqual({ id: reviewer.id, login: "reviewer", type: "bot" });
    const byName = await c.repositoryByName("octo", "widgets");
    expect(byName).toMatchObject({ id: repo.id, fullName: "octo/widgets", defaultBranch: "main", fork: false });
    expect(await c.repository(repo.id)).toEqual(byName);
    expect((await failure(c.user("nobody"))).kind).toBe("not-found");
    await expect(c.user("../user")).rejects.toThrow(TypeError);
  });

  it("resolves a label by name in one repository, the name escaped in the path", async () => {
    const label = gh.label(repo.id, "no bot/please");
    const c = client();
    expect(await c.label(repo.id, "no bot/please")).toEqual({ id: label.id, name: "no bot/please" });
    expect(gh.requests.at(-1)?.path).toBe(`/repositories/${repo.id}/labels/no%20bot%2Fplease`);
    expect((await failure(c.label(repo.id, "absent"))).kind).toBe("not-found");
    await expect(c.label(repo.id, "")).rejects.toThrow(TypeError);
  });

  it("follows a renamed repository to its id, and reads it by id from then on", async () => {
    gh.renameRepository(repo.id, "octo", "gadgets");
    const c = client();
    expect(await c.repositoryByName("octo", "widgets")).toMatchObject({ id: repo.id, fullName: "octo/gadgets" });
    gh.clearRequests();
    await c.repository(repo.id);
    expect(gh.requests.map((r) => r.path)).toEqual([`/repositories/${repo.id}`]);
  });

  it("reads open pull requests by repository id, with head repository and labels by id", async () => {
    const fork = gh.addRepository("stranger", "widgets");
    gh.openPullRequest(repo.id, { head: { ref: "feature", sha: SHA_A }, labels: ["no-bot"] });
    gh.openPullRequest(repo.id, { head: { ref: "theirs", sha: SHA_B, repositoryId: fork.id }, draft: true });
    gh.openPullRequest(repo.id, { head: { ref: "gone", sha: SHA_B, repositoryId: null } });
    gh.closePullRequest(repo.id, gh.openPullRequest(repo.id, { head: { ref: "done", sha: SHA_A } }).number);
    const list = await client().openPullRequests(repo.id);
    expect(list.complete).toBe(true);
    expect(list.items.map((pr) => [pr.number, pr.draft, pr.head.repositoryId])).toEqual([
      [3, false, null],
      [2, true, fork.id],
      [1, false, repo.id],
    ]);
    expect(list.items[2]!.labels).toEqual([{ id: gh.label(repo.id, "no-bot").id, name: "no-bot" }]);
    expect(list.items[2]!.base).toEqual({ ref: "main", repositoryId: repo.id });
    expect(await client().pullRequest(repo.id, 1)).toEqual(list.items[2]);
    expect(gh.requests.every((r) => r.method === "GET" && r.path.startsWith(`/repositories/${repo.id}/`))).toBe(true);
  });

  it("reads reviews, inline comments and conversation comments with their ids", async () => {
    gh.addToken("t-reviewer", reviewer.id);
    const pr = gh.openPullRequest(repo.id, { head: { ref: "feature", sha: SHA_A } });
    const review = gh.submitReview(repo.id, pr.number, {
      userId: reviewer.id,
      state: "CHANGES_REQUESTED",
      body: "please fix",
      comments: [{ path: "src/a.ts", line: 3, body: "here" }],
    });
    gh.submitReview(repo.id, pr.number, { userId: reviewer.id, state: "PENDING", body: "draft" });
    const note = gh.addIssueComment(repo.id, pr.number, { userId: owner.id, body: "thanks" });
    const c = client();
    const reviews = await c.reviews(repo.id, pr.number);
    expect(reviews.items).toEqual([
      {
        id: review.id,
        nodeId: review.nodeId,
        author: { id: reviewer.id, login: "reviewer", type: "bot" },
        body: "please fix",
        state: "CHANGES_REQUESTED",
        commitId: SHA_A,
        submittedAt: review.submittedAt,
      },
    ]);
    const comments = await c.reviewComments(repo.id, pr.number);
    expect(comments.items).toMatchObject([{ reviewId: review.id, path: "src/a.ts", line: 3, body: "here" }]);
    const notes = await c.issueComments(repo.id, pr.number);
    expect(notes.items).toMatchObject([{ id: note.id, body: "thanks", author: { id: owner.id } }]);
  });

  it("pages to the end, and says when a list is over its bound", async () => {
    const pr = gh.openPullRequest(repo.id, { head: { ref: "feature", sha: SHA_A } });
    for (let i = 0; i < 7; i++) gh.submitReview(repo.id, pr.number, { userId: reviewer.id, state: "COMMENTED" });
    const c = client({ perPage: 3 });
    const all = await c.reviews(repo.id, pr.number);
    expect(all).toMatchObject({ complete: true, notModified: false });
    expect(all.items.map((r) => r.id)).toEqual(gh.reviews(repo.id, pr.number).map((r) => r.id));
    const some = await c.reviews(repo.id, pr.number, { limit: 5 });
    expect(some.complete).toBe(false);
    expect(some.items).toHaveLength(5);
    const exact = await c.reviews(repo.id, pr.number, { limit: 7 });
    expect(exact).toMatchObject({ complete: true });
  });

  it("asks conditionally, serves an unchanged page from the cache, and sees a page added after a full one", async () => {
    const pr = gh.openPullRequest(repo.id, { head: { ref: "feature", sha: SHA_A } });
    for (let i = 0; i < 4; i++) gh.submitReview(repo.id, pr.number, { userId: reviewer.id, state: "COMMENTED" });
    const c = client({ perPage: 2, etags: new MemoryEtagCache() });
    await c.reviews(repo.id, pr.number);
    gh.clearRequests();
    const again = await c.reviews(repo.id, pr.number);
    expect(again.items).toHaveLength(4);
    // Page 1 has a successor, so it is asked about; page 2 is full and was last, so it is read again.
    expect(gh.requests.map((r) => [r.query.page ?? "1", r.status])).toEqual([
      ["1", 304],
      ["2", 200],
    ]);
    gh.submitReview(repo.id, pr.number, { userId: reviewer.id, state: "APPROVED" });
    const grown = await c.reviews(repo.id, pr.number);
    expect(grown.items.map((r) => r.state).at(-1)).toBe("APPROVED");
    expect(grown.items).toHaveLength(5);

    // A partly filled last page cannot gain a successor without changing, so it is asked about too.
    gh.clearRequests();
    const unchanged = await c.reviews(repo.id, pr.number);
    expect(unchanged.items).toHaveLength(5);
    expect(gh.requests.map((r) => r.status)).toEqual([304, 304, 304]);
    expect(unchanged.notModified).toBe(true);
  });

  it("classifies failures, with the provider's retry guidance and no retry of its own", async () => {
    const c = client();
    gh.fail({ path: "/user", status: 403, retryAfter: 30 });
    const secondary = await failure(c.authenticatedUser());
    expect(secondary).toMatchObject({ kind: "rate-limited", retryable: true, status: 403 });
    expect(secondary.retryAt).toBe(gh.now() + 30_000);

    gh.fail({ path: "/user", status: 403, rateLimitExhausted: true });
    const primary = await failure(c.authenticatedUser());
    expect(primary.kind).toBe("rate-limited");
    expect(primary.retryAt).toBe(c.rate!.resetAt);
    // The budget stays spent until its window resets; the next answered request starts a new one.
    gh.advanceClock(c.rate!.resetAt - gh.now() + 1_000);
    await c.authenticatedUser();

    gh.fail({ path: "/user", status: 429 });
    expect((await failure(c.authenticatedUser())).kind).toBe("rate-limited");
    gh.fail({ path: "/user", status: 502 });
    expect(await failure(c.authenticatedUser())).toMatchObject({ kind: "unavailable", retryable: true });
    gh.fail({ path: "/user", reset: true });
    expect(await failure(c.authenticatedUser())).toMatchObject({ kind: "network", retryable: true });
    gh.fail({ path: "/user", status: 403, message: "Resource not accessible" });
    expect(await failure(c.authenticatedUser())).toMatchObject({ kind: "forbidden", retryable: false });

    gh.revokeToken("t-source");
    const revoked = await failure(c.authenticatedUser());
    expect(revoked).toMatchObject({ kind: "unauthorized", retryable: false });
    expect(revoked.message).not.toContain("t-source");
    expect(gh.requests.filter((r) => r.path === "/user")).toHaveLength(8);
  });

  it("records the rate budget the provider reports", async () => {
    gh.setRateRemaining("t-source", 10);
    const c = client();
    await c.authenticatedUser();
    expect(c.rate).toMatchObject({ limit: 5000, remaining: 9, resource: "core" });
  });

  it("refuses an answer that does not match the API instead of guessing", async () => {
    const respond = (body: unknown) => async () =>
      new Response(JSON.stringify(body), { status: 200, headers: { "content-type": "application/json" } });
    const unsafe = new GitHubReadClient({
      token: async () => "t",
      fetch: respond({ id: 2 ** 60, login: "x", type: "User" }),
    });
    expect((await failure(unsafe.authenticatedUser())).kind).toBe("invalid-response");
    const shortSha = new GitHubReadClient({
      token: async () => "t",
      fetch: respond([{ id: 1, node_id: "R", user: null, body: "", state: "COMMENTED", commit_id: "abc" }]),
    });
    expect((await failure(shortSha.reviews(1, 1))).kind).toBe("invalid-response");
    const notJson = new GitHubReadClient({ token: async () => "t", fetch: async () => new Response("<html>") });
    expect((await failure(notJson.authenticatedUser())).kind).toBe("invalid-response");
    const huge = new GitHubReadClient({
      token: async () => "t",
      maxResponseBytes: 10,
      fetch: respond({ id: 1, login: "someone", type: "User" }),
    });
    expect((await failure(huge.authenticatedUser())).kind).toBe("invalid-response");
  });

  it("counts a streamed answer as it arrives and cancels it at the bound", async () => {
    // A chunked answer with no Content-Length that would never end: the bound must stop it.
    let pulled = 0;
    let cancelled = false;
    const chunk = new TextEncoder().encode("[" + "1,".repeat(511));
    const endless = new ReadableStream<Uint8Array>({
      pull(controller) {
        pulled += chunk.byteLength;
        controller.enqueue(chunk);
      },
      cancel() {
        cancelled = true;
      },
    });
    const streamed = new GitHubReadClient({
      token: async () => "t",
      maxResponseBytes: 4096,
      fetch: async () => new Response(endless, { status: 200, headers: { "content-type": "application/json" } }),
    });
    const error = await failure(streamed.openPullRequests(1));
    expect(error).toMatchObject({ kind: "invalid-response", status: 200 });
    expect(cancelled).toBe(true);
    expect(pulled).toBeLessThanOrEqual(4096 + 2 * chunk.byteLength);

    // A Content-Length that understates the body (as a compressed answer's does) is no bound either.
    const lying = new GitHubReadClient({
      token: async () => "t",
      maxResponseBytes: 64,
      fetch: async () =>
        new Response(JSON.stringify({ id: 1, login: "x".repeat(200), type: "User" }), {
          status: 200,
          headers: { "content-type": "application/json", "content-length": "10" },
        }),
    });
    expect((await failure(lying.authenticatedUser())).kind).toBe("invalid-response");
    const latin1 = new GitHubReadClient({
      token: async () => "t",
      fetch: async () => new Response(new Uint8Array([0xff])),
    });
    expect((await failure(latin1.authenticatedUser())).kind).toBe("invalid-response");
  });

  it("keeps the provider's words out of its errors, with only status and retry guidance", async () => {
    const c = client();
    gh.fail({ path: "/user", status: 403, message: "secret-ish provider text echoing ghp_abc" });
    const forbidden = await failure(c.authenticatedUser());
    expect(forbidden).toMatchObject({ kind: "forbidden", status: 403 });
    expect(forbidden.message).toBe("GitHub GET /user: HTTP 403");
    expect(JSON.stringify(forbidden.details)).not.toContain("provider text");
    gh.fail({ path: "/user", status: 422, message: "Validation failed: field echoed back" });
    expect((await failure(c.authenticatedUser())).message).toBe("GitHub GET /user: HTTP 422");
    gh.fail({ path: "/user", status: 403 });
    const limited = await failure(c.authenticatedUser());
    expect(limited).toMatchObject({ kind: "rate-limited", status: 403 });
    expect(limited.message).not.toContain("secondary");
    expect(limited.retryAt).toBe(gh.now() + 60_000);
  });

  it("never sends the token off the endpoint: not to a paging link, not through a redirect", async () => {
    const sent: string[] = [];
    const hostile =
      (headers: Record<string, string>, status = 200) =>
      async (input: string | URL | Request) => {
        sent.push(input instanceof Request ? input.url : input.toString());
        return new Response(status === 200 ? "[]" : "", { status, headers });
      };
    const viaLink = new GitHubReadClient({
      token: async () => "secret-token",
      fetch: hostile({ link: '<https://evil.example/repositories/1/pulls?page=2>; rel="next"' }),
    });
    expect((await failure(viaLink.openPullRequests(1))).kind).toBe("refused");
    const viaRedirect = new GitHubReadClient({
      token: async () => "secret-token",
      fetch: hostile({ location: "https://evil.example/user" }, 301),
    });
    expect((await failure(viaRedirect.authenticatedUser())).kind).toBe("refused");
    expect(sent.every((url) => url.startsWith("https://api.github.com/"))).toBe(true);
  });

  it("reads the token at each request, so a rotated value is used at once", async () => {
    gh.addToken("t-rotated", owner.id);
    let token = "t-source";
    const c = client({ token: async () => token });
    await c.authenticatedUser();
    token = "t-rotated";
    await c.authenticatedUser();
    expect(gh.requests.map((r) => r.token)).toEqual(["t-source", "t-rotated"]);
  });

  it("reads the token for each request it is about to send, paging links included", async () => {
    const pr = gh.openPullRequest(repo.id, { head: { ref: "feature", sha: SHA_A } });
    for (let i = 0; i < 4; i++) gh.submitReview(repo.id, pr.number, { userId: reviewer.id, state: "COMMENTED" });
    const uses: { endpoint: string; url: string; method: string }[] = [];
    const c = client({
      perPage: 2,
      token: async (use) => {
        uses.push(use);
        return "t-source";
      },
    });
    await c.reviews(repo.id, pr.number);
    expect(uses.map((u) => u.endpoint)).toEqual([gh.url, gh.url]);
    expect(uses.map((u) => new URL(u.url).searchParams.get("page") ?? "1")).toEqual(["1", "2"]);
    expect(uses.every((u) => u.method === "GET" && u.url.startsWith(`${gh.url}/repositories/${repo.id}/`))).toBe(true);
  });

  it("keeps a scoped transport's token inside its repository, links and redirects included", async () => {
    const other = gh.addRepository("octo", "other");
    const read: string[] = [];
    const scoped = client({
      scope: { repositoryId: repo.id },
      token: async (use) => {
        read.push(use.url);
        return "t-source";
      },
    });
    await scoped.authenticatedUser();
    await scoped.repository(repo.id);
    expect((await failure(scoped.repository(other.id))).kind).toBe("refused");
    expect((await failure(scoped.user("reviewer"))).kind).toBe("refused");
    expect(read.map((u) => new URL(u).pathname)).toEqual(["/user", `/repositories/${repo.id}`]);

    const sent: string[] = [];
    const hostile = (headers: Record<string, string>, status: number) => async (input: string | URL | Request) => {
      sent.push(input instanceof Request ? input.url : input.toString());
      return new Response(status === 200 ? "[]" : "", { status, headers });
    };
    const viaLink = new GitHubReadClient({
      token: async () => "secret-token",
      scope: { repositoryId: 1 },
      fetch: hostile({ link: '<https://api.github.com/repositories/2/pulls?page=2>; rel="next"' }, 200),
    });
    expect((await failure(viaLink.openPullRequests(1))).kind).toBe("refused");
    const viaRedirect = new GitHubReadClient({
      token: async () => "secret-token",
      scope: { repositoryId: 1 },
      fetch: hostile({ location: "https://api.github.com/repositories/2" }, 301),
    });
    expect((await failure(viaRedirect.repository(1))).kind).toBe("refused");
    expect(sent.map((u) => new URL(u).pathname)).toEqual(["/repositories/1/pulls", "/repositories/1"]);
    expect(() => new GitHubTransport({ token: async () => "t", scope: { repositoryId: 0 } })).toThrow(TypeError);
  });

  it("accepts only an https endpoint, or http on loopback", () => {
    const token = async () => "t";
    expect(() => new GitHubTransport({ token, baseUrl: "http://github.example" })).toThrow(/https/);
    expect(() => new GitHubTransport({ token, baseUrl: "https://user:pw@github.example" })).toThrow(/credentials/);
    expect(new GitHubTransport({ token, baseUrl: "https://ghe.example/api/v3/" }).baseUrl).toBe(
      "https://ghe.example/api/v3",
    );
    const ghe = new GitHubTransport({ token, baseUrl: "https://ghe.example/api/v3" });
    expect(ghe.onEndpoint(new URL("https://ghe.example/api/v3/user"))).toBe(true);
    expect(ghe.onEndpoint(new URL("https://ghe.example/api/v30/user"))).toBe(false);
    expect(ghe.onEndpoint(new URL("https://ghe.example/user"))).toBe(false);
  });

  it("sends only GET", async () => {
    const pr = gh.openPullRequest(repo.id, { head: { ref: "feature", sha: SHA_A } });
    const c = client();
    await c.authenticatedUser();
    await c.repository(repo.id);
    await c.openPullRequests(repo.id);
    await c.reviews(repo.id, pr.number);
    await c.reviewComments(repo.id, pr.number);
    await c.issueComments(repo.id, pr.number);
    expect(new Set(gh.requests.map((r) => r.method))).toEqual(new Set(["GET"]));
  });
});
