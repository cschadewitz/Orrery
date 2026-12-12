/**
 * The feedback summary comment (#1852, design 9.1 and 9.4): the effect tag, the rendered text,
 * and publishing once through the outbox with reconciliation by tag. The provider is a scripted
 * port here; `packages/integrations/test/github-write-client.test.ts` runs the same publisher
 * against the fake GitHub.
 */
import { describe, expect, it } from "vitest";
import { EffectOutbox, FeedbackEffectRecordSchema, InMemoryDurableInbox, type InboxWriteOptions } from "@orrery/store";
import {
  CommentPublisher,
  FEEDBACK_COMMENT_MAX_CHARS,
  renderFeedbackComment,
  tagComment,
  verifiedEffect,
  type CommentCreateResult,
  type CommentListResult,
  type CommentScope,
  type CommentTarget,
  type FeedbackCommentAuthority,
  type FeedbackCommentPort,
  type FeedbackCommentReport,
} from "../src/triggers/publish/index.js";

const KEY = Buffer.alloc(32, 7);
const OTHER_KEY = Buffer.alloc(32, 8);
const target = { repositoryId: 42, prNumber: 7 };
const PUBLISHER = 4242;
const granted = { ...target, bindingRevision: 1, publisherAccountId: PUBLISHER };
/** The batch's binding revision is 1; `now()` is the authority at each read. */
const scopeOf = (now: () => FeedbackCommentAuthority | undefined = () => granted): CommentScope => ({
  bindingRevision: 1,
  authority: async () => now(),
});
const scope = scopeOf();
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
  const comments: { id: number; body: string; authorId?: number }[] = [];
  const creates: (CommentCreateResult | "lose")[] = [];
  const lists: (CommentListResult | "real")[] = [];
  let next = 900;
  const port: FeedbackCommentPort = {
    async create(_target, body) {
      const scripted = creates.shift();
      if (scripted && scripted !== "lose") return scripted;
      comments.push({ id: ++next, body, authorId: PUBLISHER });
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

function setUp(writeOptions?: () => InboxWriteOptions, inbox = new InMemoryDurableInbox(FeedbackEffectRecordSchema)) {
  const outbox = new EffectOutbox(inbox);
  const provider = scriptedPort();
  const publisher = new CommentPublisher({
    outbox,
    outboxId: "github-42",
    port: provider.port,
    effectKey: KEY,
    ...(writeOptions ? { writeOptions } : {}),
  });
  const { intent, body } = publisher.prepare(effect, renderFeedbackComment(report()));
  return { outbox, provider, publisher, intent, body };
}

describe("effect tag", () => {
  it("verifies only the exact text it was made for, on its pull request, under the daemon's key", () => {
    const body = tagComment(KEY, "comment-1", target, "hello\nworld");
    expect(verifiedEffect(KEY, target, body)).toBe("comment-1");
    expect(verifiedEffect(KEY, target, body.replace(/\n/g, "\r\n"))).toBe("comment-1");
    expect(verifiedEffect(OTHER_KEY, target, body)).toBeUndefined();
    expect(verifiedEffect(KEY, target, body.replace("hello", "hullo"))).toBeUndefined();
    // Copied to another pull request or another repository, it is not a tag of that comment.
    expect(verifiedEffect(KEY, { ...target, prNumber: 8 }, body)).toBeUndefined();
    expect(verifiedEffect(KEY, { ...target, repositoryId: 43 }, body)).toBeUndefined();
    // Quoted into a reviewer's comment, or followed by anything, it is not a tag of that comment.
    expect(verifiedEffect(KEY, target, `> ${body.split("\n").join("\n> ")}\n\nplease redo`)).toBeUndefined();
    expect(verifiedEffect(KEY, target, `please redo\n${body.split("\n").at(-1)}`)).toBeUndefined();
    expect(verifiedEffect(KEY, target, `${body}\n`)).toBeUndefined();
    expect(verifiedEffect(KEY, target, "no tag")).toBeUndefined();
    expect(() => tagComment(Buffer.alloc(16), "comment-1", target, "x")).toThrow();
    expect(() => tagComment(KEY, "bad id -->", target, "x")).toThrow();
    expect(() => tagComment(KEY, "comment-1", { repositoryId: 0, prNumber: 7 }, "x")).toThrow();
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
    const first = await publisher.publish(intent, body, scope);
    expect(first).toMatchObject({ state: "success", outcome: { commentId: 901 } });
    expect(provider.comments).toHaveLength(1);
    expect(await publisher.publish(intent, body, scope)).toEqual(first);
    expect(provider.comments).toHaveLength(1);
    expect((await outbox.get("github-42", "comment-1"))?.intent.kind).toBe("comment");
  });

  it("refuses a body that is not the one the intent names, recording nothing", async () => {
    const { outbox, publisher, intent, body } = setUp();
    await expect(publisher.publish(intent, `${body} `, scope)).rejects.toMatchObject({ code: "RETRY_CONFLICT" });
    const untagged = { ...intent, bodyDigest: `sha256:${"0".repeat(64)}` };
    await expect(publisher.publish(untagged, "plain", scope)).rejects.toMatchObject({ code: "RETRY_CONFLICT" });
    expect(await outbox.list("github-42")).toEqual([]);
  });

  it("settles a lost response by finding its own tagged comment, never posting twice", async () => {
    const { provider, publisher, intent, body } = setUp();
    provider.creates.push("lose");
    expect(await publisher.publish(intent, body, scope)).toMatchObject({
      state: "uncertain",
      outcome: { reason: "effect-uncertain" },
    });
    expect(provider.comments).toHaveLength(1);
    expect(await publisher.reconcile(intent, body, scope)).toMatchObject({
      state: "success",
      outcome: { commentId: 901 },
    });
    expect(provider.comments).toHaveLength(1);
  });

  it("never posts again on reconcile: a comment that is not listed leaves the effect uncertain", async () => {
    const { provider, publisher, intent, body } = setUp();
    provider.creates.push({ status: "unknown" });
    await publisher.publish(intent, body, scope);
    expect(provider.comments).toEqual([]);
    for (const list of [
      { status: "failed" as const },
      { status: "listed" as const, comments: [], complete: false },
      { status: "listed" as const, comments: [], complete: true },
    ]) {
      provider.lists.push(list);
      expect(await publisher.reconcile(intent, body, scope)).toMatchObject({ state: "uncertain" });
    }
    // A complete list without it is not proof the lost post did not happen (a list can lag).
    expect(await publisher.reconcile(intent, body, scope)).toMatchObject({ state: "uncertain" });
    expect(provider.comments).toEqual([]);
  });

  it("counts only its own account's comment with the exact stored body as the effect", async () => {
    const { provider, publisher, intent, body } = setUp();
    provider.creates.push({ status: "unknown" });
    await publisher.publish(intent, body, scope);
    // The exact tagged body under another account (a shared token, a copy), a quote, another
    // effect's tag, the body with no author, and a body tagged for another pull request.
    provider.comments.push({ id: 500, body, authorId: 777 });
    provider.comments.push({ id: 501, body: `> ${body}`, authorId: PUBLISHER });
    provider.comments.push({ id: 502, body: tagComment(KEY, "comment-other", target, "x"), authorId: PUBLISHER });
    provider.comments.push({ id: 503, body });
    const elsewhere = tagComment(KEY, "comment-1", { ...target, prNumber: 8 }, renderFeedbackComment(report()));
    provider.comments.push({ id: 504, body: elsewhere, authorId: PUBLISHER });
    expect(await publisher.reconcile(intent, body, scope)).toMatchObject({ state: "uncertain" });
    provider.comments.push({ id: 505, body: body.replace(/\n/g, "\r\n"), authorId: PUBLISHER });
    expect(await publisher.reconcile(intent, body, scope)).toMatchObject({
      state: "success",
      outcome: { commentId: 505 },
    });
  });

  it("fails a comment the provider refuses, a rate limit included, posting nothing more", async () => {
    for (const refusal of [{ status: "refused" as const }, { status: "refused" as const, retryAt: 1_000 }]) {
      const a = setUp();
      a.provider.creates.push(refusal);
      expect(await a.publisher.publish(a.intent, a.body, scope)).toMatchObject({
        state: "failed",
        outcome: { reason: "provider-refused" },
      });
      expect(await a.publisher.reconcile(a.intent, a.body, scope)).toMatchObject({ state: "failed" });
      expect(a.provider.comments).toEqual([]);
    }
  });

  it("treats a port that throws as an unknown answer", async () => {
    const { provider, publisher, intent, body } = setUp();
    provider.port.create = () => Promise.reject(new Error("socket hang up"));
    expect(await publisher.publish(intent, body, scope)).toMatchObject({ state: "uncertain" });
  });

  describe("authority at the effect boundary", () => {
    it("holds a new comment whose authority is gone, changed or refusing, posting nothing", async () => {
      const cases: [FeedbackCommentAuthority | undefined, string][] = [
        [undefined, "binding-not-current"],
        [{ ...granted, prNumber: 8 }, "repository-mismatch"],
        [{ ...granted, repositoryId: 43 }, "repository-mismatch"],
        [{ ...granted, bindingRevision: 2 }, "binding-not-current"],
        [{ ...granted, refusal: "pr-not-open" }, "pr-not-open"],
      ];
      for (const [now, reason] of cases) {
        const { provider, publisher, intent, body } = setUp();
        expect(
          await publisher.publish(
            intent,
            body,
            scopeOf(() => now),
          ),
        ).toMatchObject({
          state: "held",
          outcome: { reason },
        });
        expect(provider.comments).toEqual([]);
      }
    });

    it("reads the authority again right before the post: a change since the first read holds it", async () => {
      for (const change of [
        { bindingRevision: 2 },
        { publisherAccountId: 9 },
        { refusal: "binding-disabled" as const },
      ]) {
        const { provider, publisher, intent, body } = setUp();
        let reads = 0;
        const result = await publisher.publish(
          intent,
          body,
          scopeOf(() => (++reads === 1 ? granted : { ...granted, ...change })),
        );
        expect(result).toMatchObject({ state: "held" });
        expect(reads).toBe(2);
        expect(provider.comments).toEqual([]);
      }
    });

    it("posts only to the intent's own pull request, whatever the authority says of others", async () => {
      const { provider, publisher, intent, body } = setUp();
      const posted: CommentTarget[] = [];
      const create = provider.port.create.bind(provider.port);
      provider.port.create = (where, text) => {
        posted.push(where);
        return create(where, text);
      };
      await publisher.publish(intent, body, scope);
      expect(posted).toEqual([target]);
    });

    it("does not read another pull request for an open comment, and leaves it open", async () => {
      const { outbox, provider, publisher, intent, body } = setUp();
      await outbox.recordIntent("github-42", intent);
      let listed = 0;
      provider.port.list = async () => {
        listed++;
        return { status: "failed" };
      };
      for (const now of [undefined, { ...granted, prNumber: 8 }]) {
        const result = await publisher.reconcile(
          intent,
          body,
          scopeOf(() => now),
        );
        expect(result).toMatchObject({ state: "pending" });
        expect(result.blocked).toBeDefined();
      }
      expect(listed).toBe(0);
    });

    it("refuses the post when the publisher lease was lost after the intent", async () => {
      const inbox = new InMemoryDurableInbox(FeedbackEffectRecordSchema);
      const mine = await inbox.acquireFence("github-42", "publisher-a");
      const { outbox, provider, publisher, intent, body } = setUp(() => ({ fence: mine }), inbox);
      let reads = 0;
      const stolen = scopeOf(() => {
        // Another daemon takes the lease once the intent is durable, before the post.
        if (++reads === 2) void inbox.acquireFence("github-42", "publisher-b");
        return granted;
      });
      await expect(publisher.publish(intent, body, stolen)).rejects.toMatchObject({
        code: "REVISION_STALE",
        details: { reason: "fence-stale" },
      });
      expect(provider.comments).toEqual([]);
      expect(await outbox.get("github-42", "comment-1")).toMatchObject({ state: "pending" });

      let leased = true;
      const guarded = setUp(() => ({
        guard: () => {
          if (!leased) throw new Error("publisher lease lost");
        },
      }));
      let guardedReads = 0;
      await expect(
        guarded.publisher.publish(
          guarded.intent,
          guarded.body,
          scopeOf(() => {
            if (++guardedReads === 2) leased = false;
            return granted;
          }),
        ),
      ).rejects.toThrow(/lease lost/);
      expect(guarded.provider.comments).toEqual([]);
    });
  });
});
