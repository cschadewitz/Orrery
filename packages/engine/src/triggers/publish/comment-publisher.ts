/**
 * The summary comment of feedback-triggered workflows (#1852, incubating flag `feedback-triggers`;
 * design 9.1 and 9.4): one comment per batch on the pull request, posted once through the effect
 * outbox.
 *
 * - `renderFeedbackComment` writes the text: it mentions the reviewers whose feedback was in the
 *   batch, says whether a commit was pushed, gives the verify results, and lists the items that
 *   were not addressed (and those that need a decision) with the agent's notes, then the
 *   addressed ones. Notes are untrusted text: each becomes one bounded line that cannot mention
 *   anyone or open an HTML comment. The whole body stays under GitHub's comment bound.
 * - `CommentPublisher.prepare` appends the hidden effect tag (`effect-tag.ts`) and makes the
 *   intent, whose `bodyDigest` is over the exact tagged body.
 * - `publish` syncs the intent before the provider is called. A settled intent returns its
 *   outcome and calls nothing. The answer decides the outcome: created is `success` with the
 *   comment's id; a refusal the provider will repeat is `failed` (`provider-refused`); a rate limit
 *   leaves the effect `pending` with the provider's retry time; no answer (a lost response, a
 *   timeout, a server error) is `uncertain`.
 * - `reconcile` settles a pending or uncertain intent by listing the pull request's comments and
 *   looking for one whose tag verifies for this effect: found is `success`, absent from a
 *   complete list is posted again, and an incomplete or failed list stays `uncertain`. Creation
 *   is not idempotent, so nothing is posted again before that read.
 *
 * The provider is reached through `FeedbackCommentPort`; the GitHub adapter is in
 * `@orrery/integrations/github`. The port may only create a comment and list comments.
 */
import { createHash } from "node:crypto";
import {
  OrreryError,
  systemClock,
  type Clock,
  type FeedbackEffectIntent,
  type FeedbackEffectOutcome,
  type FeedbackEventKind,
  type FeedbackReasonCode,
} from "@orrery/core";
import type { FeedbackEffectOutbox, InboxWriteOptions } from "@orrery/store";
import { tagComment, verifiedEffect } from "./effect-tag.js";
import type { PublishResult } from "./git-publisher.js";

export type FeedbackCommentIntent = Extract<FeedbackEffectIntent, { kind: "comment" }>;
type CommentOutcome = Extract<FeedbackEffectOutcome, { kind: "comment" }>;

/** GitHub refuses a comment body over 65,536 characters; the summary stays well under it. */
export const FEEDBACK_COMMENT_MAX_CHARS = 60_000;
/** Each item's note, after it is made one line. */
export const FEEDBACK_NOTE_MAX_CHARS = 500;

export interface CommentTarget {
  repositoryId: number;
  prNumber: number;
}

/**
 * - `created`: the provider answered with the new comment.
 * - `refused`: the provider answered and created nothing. `retryAt` when it asked to be tried
 *   again later (a rate limit), absent when it will refuse again (no access, gone, invalid).
 * - `unknown`: no usable answer; the comment may exist.
 */
export type CommentCreateResult =
  { status: "created"; commentId: number } | { status: "refused"; retryAt?: number } | { status: "unknown" };

export type CommentListResult =
  { status: "listed"; comments: { id: number; body: string }[]; complete: boolean } | { status: "failed" };

/** What the comment publisher may do at the provider: create one comment, and list comments. */
export interface FeedbackCommentPort {
  create(target: CommentTarget, body: string): Promise<CommentCreateResult>;
  list(target: CommentTarget): Promise<CommentListResult>;
}

export interface CommentPublishResult extends PublishResult {
  /** For a `pending` effect the provider rate-limited: not before this (ms since the epoch). */
  retryAt?: number;
}

// ------------------------------------------------------------------ rendering

export type FeedbackItemStatus = "addressed" | "unaddressed" | "needs-decision";

export interface FeedbackCommentReport {
  /**
   * The reviewers whose feedback was in the batch, by id, with the login the provider gave for
   * that id when the batch was observed. Only the login is written, as a mention.
   */
  reviewers: readonly { id: number; login: string }[];
  /** What was published: the commit pushed to the branch, or why nothing was. */
  publication: { pushed: true; commit: string; branch: string } | { pushed: false; reason: FeedbackReasonCode };
  verify: readonly { label: string; passed: boolean }[];
  items: readonly { kind: FeedbackEventKind; nativeId: number; status: FeedbackItemStatus; note?: string }[];
  /** For the footer: which batch and run this was. */
  batchId: string;
  runId: string;
}

const LOGIN = /^[A-Za-z0-9](?:[A-Za-z0-9-]{0,38})(?:\[bot\])?$/;
const KIND_WORDS: Record<FeedbackEventKind, string> = {
  review: "review",
  review_comment: "review comment",
  issue_comment: "comment",
};

/** One line of untrusted text: no line breaks, no mentions, no HTML comment, no markup run-ins. */
function noteLine(note: string | undefined): string {
  if (note === undefined) return "";
  let line = note
    .replace(/\s+/g, " ")
    .trim()
    // A word joiner after `@` keeps the text readable and makes it no mention.
    .replace(/@/g, "@⁠")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;");
  if (line.length > FEEDBACK_NOTE_MAX_CHARS) line = `${line.slice(0, FEEDBACK_NOTE_MAX_CHARS - 1)}…`;
  return line === "" ? "" : `: ${line}`;
}

/** The summary comment's text, without its tag. */
export function renderFeedbackComment(report: FeedbackCommentReport): string {
  const mentions = [...new Map(report.reviewers.map((r) => [r.id, r.login])).values()].map((login) => {
    if (!LOGIN.test(login))
      throw new OrreryError("CONFIG_INVALID", "a reviewer login is not a GitHub login", { reason: "reviewer-login" });
    return `@${login}`;
  });
  const head: string[] = [];
  head.push(`${mentions.join(" ")} Orrery worked on the review feedback on this pull request.`.trim());
  head.push(
    report.publication.pushed
      ? `Pushed \`${report.publication.commit}\` to \`${report.publication.branch.replace(/`/g, "")}\`.`
      : `No commit was pushed (\`${report.publication.reason}\`).`,
  );
  if (report.verify.length > 0)
    head.push(
      `Verification: ${report.verify
        .map((v) => `${v.label.replace(/[`\s]+/g, " ").trim()} ${v.passed ? "passed" : "failed"}`)
        .join(", ")}.`,
    );
  const footer = `_Orrery batch \`${report.batchId}\`, run \`${report.runId}\`._`;

  const groups: [string, FeedbackItemStatus][] = [
    ["Not addressed", "unaddressed"],
    ["Needs a decision", "needs-decision"],
    ["Addressed", "addressed"],
  ];
  const lines: string[] = [];
  let size = head.join("\n\n").length + footer.length + 200;
  let left = report.items.length;
  for (const [title, status] of groups) {
    const items = report.items.filter((item) => item.status === status);
    if (items.length === 0) continue;
    const heading = `**${title} (${items.length})**`;
    if (size + heading.length > FEEDBACK_COMMENT_MAX_CHARS) break;
    lines.push("", heading);
    size += heading.length + 2;
    for (const item of items) {
      const line = `- ${KIND_WORDS[item.kind]} ${item.nativeId}${noteLine(item.note)}`;
      if (size + line.length + 1 > FEEDBACK_COMMENT_MAX_CHARS) break;
      lines.push(line);
      size += line.length + 1;
      left--;
    }
  }
  if (left > 0) lines.push("", `…and ${left} more, in the run's report.`);
  return [head.join("\n\n"), ...lines, "", footer].join("\n");
}

// ------------------------------------------------------------------ publishing

export interface CommentPublisherOptions {
  outbox: FeedbackEffectOutbox;
  outboxId: string;
  port: FeedbackCommentPort;
  /** The daemon's effect key (at least 32 bytes). */
  effectKey: Uint8Array;
  writeOptions?: () => InboxWriteOptions;
  clock?: Clock;
}

const digestOf = (body: string) => `sha256:${createHash("sha256").update(body, "utf8").digest("hex")}`;

export class CommentPublisher {
  private readonly clock: Clock;

  constructor(private readonly o: CommentPublisherOptions) {
    this.clock = o.clock ?? systemClock;
  }

  /** The exact body to post (`text` and its tag) and the intent that names it. */
  prepare(
    effect: Omit<FeedbackCommentIntent, "v" | "kind" | "bodyDigest" | "createdAt">,
    text: string,
  ): { intent: FeedbackCommentIntent; body: string } {
    const body = tagComment(this.o.effectKey, effect.effectId, text);
    return {
      intent: { v: 1, ...effect, kind: "comment", bodyDigest: digestOf(body), createdAt: this.clock.isoNow() },
      body,
    };
  }

  /** Post `body` once for `intent`; see the module comment for the outcomes. */
  async publish(intent: FeedbackCommentIntent, body: string, target: CommentTarget): Promise<CommentPublishResult> {
    this.checkBody(intent, body);
    if (await this.o.outbox.get(this.o.outboxId, intent.effectId)) return this.reconcile(intent, body, target);
    const { fresh } = await this.o.outbox.recordIntent(this.o.outboxId, intent, this.write());
    if (!fresh) return this.reconcile(intent, body, target);
    return this.create(intent, body, target);
  }

  /**
   * Settle a pending or uncertain intent by reading the pull request's comments; post `body`
   * again only when a complete list has no comment tagged for it. A settled intent is returned.
   */
  async reconcile(intent: FeedbackCommentIntent, body: string, target: CommentTarget): Promise<CommentPublishResult> {
    const view = await this.o.outbox.get(this.o.outboxId, intent.effectId);
    if (!view)
      throw new OrreryError("INBOX_INVALID", `no intent for effect ${intent.effectId}`, { reason: "effect-unknown" });
    if (view.outcome) return { state: view.state, outcome: view.outcome };
    if (view.intent.kind !== "comment")
      throw new OrreryError("INBOX_INVALID", `effect ${intent.effectId} is not a comment`, { reason: "effect-kind" });
    this.checkBody(view.intent, body);
    const listed = await this.o.port.list(target);
    if (listed.status !== "listed") return this.settle(intent, "uncertain", "effect-uncertain");
    const ours = listed.comments
      .filter((comment) => verifiedEffect(this.o.effectKey, comment.body) === intent.effectId)
      .sort((a, b) => a.id - b.id)[0];
    if (ours) return this.settle(intent, "success", undefined, ours.id);
    if (!listed.complete) return this.settle(intent, "uncertain", "effect-uncertain");
    return this.create(view.intent, body, target);
  }

  private async create(
    intent: FeedbackCommentIntent,
    body: string,
    target: CommentTarget,
  ): Promise<CommentPublishResult> {
    let answer: CommentCreateResult;
    try {
      answer = await this.o.port.create(target, body);
    } catch {
      answer = { status: "unknown" };
    }
    if (answer.status === "created") return this.settle(intent, "success", undefined, answer.commentId);
    if (answer.status === "unknown") return this.settle(intent, "uncertain", "effect-uncertain");
    if (answer.retryAt === undefined) return this.settle(intent, "failed", "provider-refused");
    // Not created, and the provider asked to wait: the intent stays as it is, to be reconciled.
    const view = await this.o.outbox.get(this.o.outboxId, intent.effectId);
    return {
      state: view?.state ?? "pending",
      ...(view?.uncertain ? { outcome: view.uncertain } : {}),
      retryAt: answer.retryAt,
    };
  }

  private checkBody(intent: FeedbackEffectIntent, body: string): void {
    if (intent.kind !== "comment" || digestOf(body) !== intent.bodyDigest)
      throw new OrreryError("RETRY_CONFLICT", `the body is not the one effect ${intent.effectId} names`, {
        reason: "body-digest",
      });
    if (verifiedEffect(this.o.effectKey, body) !== intent.effectId)
      throw new OrreryError("RETRY_CONFLICT", `the body is not tagged for effect ${intent.effectId}`, {
        reason: "effect-tag",
      });
  }

  private async settle(
    intent: FeedbackCommentIntent,
    outcome: CommentOutcome["outcome"],
    reason?: FeedbackReasonCode,
    commentId?: number,
  ): Promise<CommentPublishResult> {
    const record: CommentOutcome = {
      v: 1,
      kind: "comment",
      effectId: intent.effectId,
      outcome,
      ...(reason === undefined ? {} : { reason }),
      ...(commentId === undefined ? {} : { commentId }),
      at: this.clock.isoNow(),
    };
    const stored = await this.o.outbox.recordOutcome(this.o.outboxId, record, this.write());
    return {
      state: stored.outcome.outcome === "uncertain" ? "uncertain" : stored.outcome.outcome,
      outcome: stored.outcome,
    };
  }

  private write(): InboxWriteOptions {
    return this.o.writeOptions?.() ?? {};
  }
}
