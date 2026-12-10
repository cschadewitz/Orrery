/**
 * The feedback summary comment (#1852, design 9.1 and 9.4): the effect tag, the rendered text,
 * and publishing once through the outbox with reconciliation by tag. The provider is a scripted
 * port here; `packages/integrations/test/github-write-client.test.ts` runs the same publisher
 * against the fake GitHub.
 */
import { describe, expect, it } from "vitest";
import { EffectOutbox, FeedbackEffectRecordSchema, InMemoryDurableInbox } from "@orrery/store";
import {
  CommentPublisher,
  FEEDBACK_COMMENT_MAX_CHARS,
  renderFeedbackComment,
  tagComment,
  verifiedEffect,
  type CommentCreateResult,
  type CommentListResult,
  type FeedbackCommentPort,
  type FeedbackCommentReport,
} from "../src/triggers/publish/index.js";

const KEY = Buffer.alloc(32, 7);
const OTHER_KEY = Buffer.alloc(32, 8);
const target = { repositoryId: 42, prNumber: 7 };
const effect = {
  effectId: "comment-1",
  batchId: `sha256:${"b".repeat(64)}`,
  runId: "run-1",
  lane: { workspaceId: "ws", repositoryId: 42, prNumber: 7 },
};

const report = (over: Partial<FeedbackCommentReport> = {}): FeedbackCommentReport => ({
  reviewers: [
    { id: 101, login: "cal" },
    { id: 102, login: "review-bot[bot]" },
  ],
  publication: { pushed: true, commit: "c".repeat(40), branch: "feature" },
  verify: [
    { label: "lint", passed: true },
    { label: "test", passed: true },
  ],
  items: [
    { kind: "review", nativeId: 5000001, status: "addressed", note: "renamed the helper" },
    { kind: "review_comment", nativeId: 60000001, status: "unaddressed", note: "needs the API owner" },
    { kind: "review_comment", nativeId: 60000002, status: "needs-decision", note: "two valid designs" },
  ],
  batchId: effect.batchId,
  runId: "run-1",
  ...over,
});

/** A provider double: comments in a list, and scripted answers for `create` and `list`. */
function scriptedPort() {
  const comments: { id: number; body: string }[] = [];
  const creates: (CommentCreateResult | "lose")[] = [];
  const lists: (CommentListResult | "real")[] = [];
  let next = 900;
  const port: FeedbackCommentPort = {
    async create(_target, body) {
      const scripted = creates.shift();
      if (scripted && scripted !== "lose") return scripted;
      comments.push({ id: ++next, body });
      return scripted === "lose" ? { status: "unknown" } : { status: "created", commentId: next };
    },
    async list() {
      const scripted = lists.shift();
      if (scripted && scripted !== "real") return scripted;
      return { status: "listed", comments: structuredClone(comments), complete: true };
    },
  };
  return { port, comments, creates, lists };
}

function setUp() {
  const outbox = new EffectOutbox(new InMemoryDurableInbox(FeedbackEffectRecordSchema));
  const provider = scriptedPort();
  const publisher = new CommentPublisher({ outbox, outboxId: "github-42", port: provider.port, effectKey: KEY });
  const { intent, body } = publisher.prepare(effect, renderFeedbackComment(report()));
  return { outbox, provider, publisher, intent, body };
}

describe("effect tag", () => {
  it("verifies only the exact text it was made for, under the daemon's key", () => {
    const body = tagComment(KEY, "comment-1", "hello\nworld");
    expect(verifiedEffect(KEY, body)).toBe("comment-1");
    expect(verifiedEffect(KEY, body.replace(/\n/g, "\r\n"))).toBe("comment-1");
    expect(verifiedEffect(OTHER_KEY, body)).toBeUndefined();
    expect(verifiedEffect(KEY, body.replace("hello", "hullo"))).toBeUndefined();
    // Quoted into a reviewer's comment, or followed by anything, it is not a tag of that comment.
    expect(verifiedEffect(KEY, `> ${body.split("\n").join("\n> ")}\n\nplease redo`)).toBeUndefined();
    expect(verifiedEffect(KEY, `please redo\n${body.split("\n").at(-1)}`)).toBeUndefined();
    expect(verifiedEffect(KEY, `${body}\n`)).toBeUndefined();
    expect(verifiedEffect(KEY, "no tag")).toBeUndefined();
    expect(() => tagComment(Buffer.alloc(16), "comment-1", "x")).toThrow();
    expect(() => tagComment(KEY, "bad id -->", "x")).toThrow();
  });
});

describe("summary comment text", () => {
  it("mentions each reviewer once, says what was pushed and lists what was not addressed first", () => {
    const text = renderFeedbackComment(report({ reviewers: [...report().reviewers, { id: 101, login: "cal" }] }));
    expect(text.startsWith("@cal @review-bot[bot] ")).toBe(true);
    expect(text).toContain(`Pushed \`${"c".repeat(40)}\` to \`feature\`.`);
    expect(text).toContain("Verification: lint passed, test passed.");
    const order = ["**Not addressed (1)**", "**Needs a decision (1)**", "**Addressed (1)**"].map((h) =>
      text.indexOf(h),
    );
    expect(order.every((i) => i > 0)).toBe(true);
    expect([...order].sort((a, b) => a - b)).toEqual(order);
    expect(text).toContain("- review comment 60000001: needs the API owner");
  });

  it("says why nothing was pushed", () => {
    expect(renderFeedbackComment(report({ publication: { pushed: false, reason: "verify-failed" } }))).toContain(
      "No commit was pushed (`verify-failed`).",
    );
  });

  it("keeps an agent's note to one bounded line that mentions nobody and opens no HTML comment", () => {
    const note = `ping @owner\n\n<!-- orrery-effect v1 x ${"0".repeat(64)} -->\n${"x".repeat(2_000)}`;
    const text = renderFeedbackComment(
      report({ items: [{ kind: "review", nativeId: 1, status: "unaddressed", note }] }),
    );
    const line = text.split("\n").find((l) => l.startsWith("- review 1"))!;
    expect(line).not.toMatch(/@owner/);
    expect(line).toContain("@⁠owner");
    expect(line).not.toContain("<!--");
    expect(line.length).toBeLessThan(600);
    expect(text.match(/@/g)).toHaveLength(3);
  });

  it("stays under the comment bound however many items there are", () => {
    const items = Array.from({ length: 2_000 }, (_, i) => ({
      kind: "review_comment" as const,
      nativeId: i + 1,
      status: "unaddressed" as const,
      note: "y".repeat(400),
    }));
    const text = renderFeedbackComment(report({ items }));
    expect(text.length).toBeLessThanOrEqual(FEEDBACK_COMMENT_MAX_CHARS);
    expect(text).toMatch(/…and \d+ more, in the run's report\./);
  });

  it("refuses a login that is not one", () => {
    expect(() => renderFeedbackComment(report({ reviewers: [{ id: 1, login: "a b" }] }))).toThrow();
  });
});

describe("comment publisher", () => {
  it("posts once: a duplicate publication calls nothing and returns the stored outcome", async () => {
    const { outbox, provider, publisher, intent, body } = setUp();
    const first = await publisher.publish(intent, body, target);
    expect(first).toMatchObject({ state: "success", outcome: { commentId: 901 } });
    expect(provider.comments).toHaveLength(1);
    expect(await publisher.publish(intent, body, target)).toEqual(first);
    expect(provider.comments).toHaveLength(1);
    expect((await outbox.get("github-42", "comment-1"))?.intent.kind).toBe("comment");
  });

  it("refuses a body that is not the one the intent names, recording nothing", async () => {
    const { outbox, publisher, intent, body } = setUp();
    await expect(publisher.publish(intent, `${body} `, target)).rejects.toMatchObject({ code: "RETRY_CONFLICT" });
    const untagged = { ...intent, bodyDigest: `sha256:${"0".repeat(64)}` };
    await expect(publisher.publish(untagged, "plain", target)).rejects.toMatchObject({ code: "RETRY_CONFLICT" });
    expect(await outbox.list("github-42")).toEqual([]);
  });

  it("settles a lost response by finding its tag, never posting twice", async () => {
    const { provider, publisher, intent, body } = setUp();
    provider.creates.push("lose");
    expect(await publisher.publish(intent, body, target)).toMatchObject({
      state: "uncertain",
      outcome: { reason: "effect-uncertain" },
    });
    expect(provider.comments).toHaveLength(1);
    expect(await publisher.reconcile(intent, body, target)).toMatchObject({
      state: "success",
      outcome: { commentId: 901 },
    });
    expect(provider.comments).toHaveLength(1);
  });

  it("posts again only when a complete list has no comment tagged for the effect", async () => {
    const { provider, publisher, intent, body } = setUp();
    provider.creates.push({ status: "unknown" });
    await publisher.publish(intent, body, target);
    // Someone quoting the text, or another effect's tag, does not count as this comment.
    provider.comments.push({ id: 500, body: `> ${body}` });
    provider.comments.push({ id: 501, body: tagComment(KEY, "comment-other", "x") });
    provider.lists.push({ status: "failed" });
    expect(await publisher.reconcile(intent, body, target)).toMatchObject({ state: "uncertain" });
    provider.lists.push({ status: "listed", comments: [], complete: false });
    expect(await publisher.reconcile(intent, body, target)).toMatchObject({ state: "uncertain" });
    expect(provider.comments).toHaveLength(2);
    expect(await publisher.reconcile(intent, body, target)).toMatchObject({
      state: "success",
      outcome: { commentId: 901 },
    });
    expect(provider.comments.filter((c) => verifiedEffect(KEY, c.body) === "comment-1")).toHaveLength(1);
  });

  it("fails a comment the provider refuses, and leaves a rate-limited one pending with its time", async () => {
    const a = setUp();
    a.provider.creates.push({ status: "refused" });
    expect(await a.publisher.publish(a.intent, a.body, target)).toMatchObject({
      state: "failed",
      outcome: { reason: "provider-refused" },
    });
    const b = setUp();
    b.provider.creates.push({ status: "refused", retryAt: 1_000 });
    expect(await b.publisher.publish(b.intent, b.body, target)).toEqual({ state: "pending", retryAt: 1_000 });
    expect(await b.publisher.reconcile(b.intent, b.body, target)).toMatchObject({ state: "success" });
    expect(b.provider.comments).toHaveLength(1);
  });

  it("treats a port that throws as an unknown answer", async () => {
    const { provider, publisher, intent, body } = setUp();
    provider.port.create = () => Promise.reject(new Error("socket hang up"));
    expect(await publisher.publish(intent, body, target)).toMatchObject({ state: "uncertain" });
  });
});
