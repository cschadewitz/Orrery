/**
 * The GitHub write client and the feedback comment port (#1852), against the fake GitHub: it can
 * only create a comment; a refusal, a rate limit and a lost response are told apart; and the
 * comment publisher settles a lost response by its own account's tagged comment without posting
 * twice.
 */
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { CommentPublisher, renderFeedbackComment, verifiedEffect } from "@orrery/engine";
import { EffectOutbox, FeedbackEffectRecordSchema, InMemoryDurableInbox } from "@orrery/store";
import { startFakeGitHub, type FakeGitHub, type FakeRepository, type FakeUser } from "@orrery/testing/fake-github";
import {
  feedbackCommentPort,
  GitHubCommentWriter,
  GitHubReadClient,
  GitHubTransport,
} from "@orrery/integrations/github";

const KEY = Buffer.alloc(32, 3);
let gh: FakeGitHub;
let bot: FakeUser;
let repo: FakeRepository;
let pr: number;

beforeEach(async () => {
  gh = await startFakeGitHub();
  bot = gh.addUser("orrery-bot");
  repo = gh.addRepository("octo", "widgets");
  pr = gh.openPullRequest(repo.id, { head: { ref: "feature", sha: "a".repeat(40) } }).number;
  gh.addToken("t-publish", bot.id);
  gh.addToken("t-read-only", bot.id, { write: false });
});
afterEach(async () => {
  await gh.close();
});

const transport = (token = "t-publish") =>
  new GitHubTransport({ baseUrl: gh.url, token: async () => token, now: () => gh.now() });
const port = (token = "t-publish") =>
  feedbackCommentPort(
    new GitHubReadClient({ transport: transport(token) }),
    new GitHubCommentWriter({ transport: transport(token) }),
  );
const target = () => ({ repositoryId: repo.id, prNumber: pr });

describe("GitHub write client", () => {
  it("creates a conversation comment by repository id, and nothing else", async () => {
    const writer = new GitHubCommentWriter({ transport: transport() });
    const created = await writer.createIssueComment(repo.id, pr, "hello");
    expect(gh.issueComments(repo.id, pr)).toMatchObject([{ id: created.id, body: "hello", userId: bot.id }]);
    expect(gh.requests.at(-1)).toMatchObject({
      method: "POST",
      path: `/repositories/${repo.id}/issues/${pr}/comments`,
    });
    expect(Object.getOwnPropertyNames(GitHubCommentWriter.prototype).sort()).toEqual([
      "constructor",
      "createIssueComment",
    ]);
    await expect(writer.createIssueComment(repo.id, pr, "")).rejects.toThrow(RangeError);
    await expect(writer.createIssueComment(0, pr, "x")).rejects.toThrow(TypeError);
  });

  it("reports what a failure means for whether the comment exists", async () => {
    expect(await port("t-read-only").create(target(), "x")).toEqual({ status: "refused" });
    expect(await port("t-unknown").create(target(), "x")).toEqual({ status: "refused" });
    gh.fail({ method: "POST", status: 429, retryAfter: 30 });
    const limited = await port().create(target(), "x");
    expect(limited).toEqual({ status: "refused", retryAt: gh.now() + 30_000 });
    gh.fail({ method: "POST", status: 502 });
    expect(await port().create(target(), "x")).toEqual({ status: "unknown" });
    gh.fail({ method: "POST", reset: true });
    expect(await port().create(target(), "x")).toEqual({ status: "unknown" });
    gh.fail({ method: "POST", status: 502, afterEffect: true });
    expect(await port().create(target(), "x")).toEqual({ status: "unknown" });
    // That last one was created all the same: only a read can tell.
    expect(gh.issueComments(repo.id, pr)).toHaveLength(1);
    expect(await port().list(target())).toMatchObject({
      status: "listed",
      complete: true,
      comments: [{ body: "x", authorId: bot.id }],
    });
    gh.fail({ method: "GET", status: 500 });
    expect(await port().list(target())).toEqual({ status: "failed" });
  });
});

describe("comment publisher on the fake GitHub", () => {
  it("settles a lost response by the comment's tag and posts exactly one comment", async () => {
    const outbox = new EffectOutbox(new InMemoryDurableInbox(FeedbackEffectRecordSchema));
    const publisher = new CommentPublisher({ outbox, outboxId: `github-${repo.id}`, port: port(), effectKey: KEY });
    const { intent, body } = publisher.prepare(
      {
        effectId: "comment-1",
        batchId: `sha256:${"b".repeat(64)}`,
        runId: "run-1",
        lane: { workspaceId: "ws", repositoryId: repo.id, prNumber: pr },
      },
      renderFeedbackComment({
        reviewers: [{ id: 7, login: "cal" }],
        publication: { pushed: false, reason: "verify-failed" },
        verify: [{ label: "test", passed: false }],
        items: [{ kind: "review", nativeId: 5, status: "unaddressed", note: "tests fail" }],
        batchId: `sha256:${"b".repeat(64)}`,
        runId: "run-1",
      }),
    );
    const scope = {
      bindingRevision: 1,
      authority: async () => ({ ...target(), bindingRevision: 1, publisherAccountId: bot.id }),
    };
    gh.fail({ method: "POST", status: 502, afterEffect: true });
    expect(await publisher.publish(intent, body, scope)).toMatchObject({ state: "uncertain" });
    const result = await publisher.reconcile(intent, body, scope);
    const comments = gh.issueComments(repo.id, pr);
    expect(comments).toHaveLength(1);
    expect(result).toMatchObject({ state: "success", outcome: { commentId: comments[0]!.id } });
    expect(verifiedEffect(KEY, target(), comments[0]!.body)).toBe("comment-1");
    expect(await publisher.publish(intent, body, scope)).toEqual(result);
    expect(gh.issueComments(repo.id, pr)).toHaveLength(1);
  });
});
