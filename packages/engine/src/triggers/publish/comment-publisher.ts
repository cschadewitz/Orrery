/**
 * The summary comment of feedback-triggered workflows (#1852, experimental flag `feedback-triggers`;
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
 * - `publish` checks the current authority (`CommentScope.authority`: the binding and pull
 *   request as they are now) and syncs the intent before the provider is called; right before the
 *   call it reads the authority again and checks the publisher lease (the outbox fence and the
 *   caller's guard). The comment goes only to the intent's own pull request, by provider id: the
 *   destination is the durable intent's, never the caller's. A settled intent returns its outcome
 *   and calls nothing. A new intent refused by its authority is `held`. The answer decides the
 *   outcome: created is `success` with the comment's id; a refusal (a rate limit included) is
 *   `failed` (`provider-refused`); no answer (a lost response, a timeout, a server error) is
 *   `uncertain`.
 * - `reconcile` settles a pending or uncertain intent by listing the pull request's comments: a
 *   comment by the publisher's own verified account, whose exact body has the stored digest and
 *   whose tag verifies for this effect on this pull request, is `success`. Nothing else is: not a
 *   tag alone, not a comment by another account. Creation is not idempotent and a list may lag a
 *   creation, so a comment that is not (yet) listed proves nothing: the effect stays `uncertain`
 *   and is never posted again automatically. A person resolves it.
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
import { effectBodyText, tagComment, verifiedEffect } from "./effect-tag.js";
import type { PublishResult } from "./git-publisher.js";

export type FeedbackCommentIntent = Extract<FeedbackEffectIntent, { kind: "comment" }>;
type CommentOutcome = Extract<FeedbackEffectOutcome, { kind: "comment" }>;

/** GitHub refuses a comment body over 65,536 characters; the summary stays well under it. */
export const FEEDBACK_COMMENT_MAX_CHARS = 60_000;
/** Each item's note, after it is made one line. */
export const FEEDBACK_NOTE_MAX_CHARS = 500;

/** Where the provider is asked to post or list: always the intent's own pull request. */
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

/** `authorId`: the numeric id of the comment's author, absent when the provider gave none. */
export type CommentListResult =
  | { status: "listed"; comments: { id: number; body: string; authorId?: number }[]; complete: boolean }
  | { status: "failed" };

/** What the comment publisher may do at the provider: create one comment, and list comments. */
export interface FeedbackCommentPort {
  create(target: CommentTarget, body: string): Promise<CommentCreateResult>;
  list(target: CommentTarget): Promise<CommentListResult>;
}

/**
 * Where a comment may go, as trusted composition reads it now from the current binding and the
 * pull request. Read before the provider is contacted and again right before the post.
 */
export interface FeedbackCommentAuthority {
  /** The repository and pull request the binding and the provider name now. */
  repositoryId: number;
  prNumber: number;
  /** The binding's revision now. */
  bindingRevision: number;
  /** The publisher token's own account, by numeric id, verified from the provider. */
  publisherAccountId: number;
  /** Why nothing may be posted now (a disabled binding, an ineligible pull request). */
  refusal?: FeedbackReasonCode;
}

export interface CommentScope {
  /** The binding revision the intent was decided under: the sealed batch's. */
  bindingRevision: number;
  /**
   * The current authority for `intent`, or `undefined` when there is none (the binding is gone).
   * A post needs it to name the intent's repository and pull request and `bindingRevision`, with
   * no refusal; a list needs the repository and pull request. Anything else fails closed.
   */
  authority: (intent: FeedbackCommentIntent) => Promise<FeedbackCommentAuthority | undefined>;
}

/** What the current authority allows for one intent. */
type Access =
  | { level: "none"; reason: FeedbackReasonCode }
  | { level: "read"; accountId: number; reason: FeedbackReasonCode }
  | { level: "write"; accountId: number };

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
      : report.publication.reason === "settled-by-person"
        ? // Stopped while its outcome was unknown: neither pushed nor not pushed can be claimed.
          `A push was stopped before Orrery could confirm it (\`${report.publication.reason}\`).`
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

const digestOf = (body: string) => `sha256:${createHash("sha256").update(effectBodyText(body), "utf8").digest("hex")}`;
const sameAuthority = (a: FeedbackCommentAuthority, b: FeedbackCommentAuthority) =>
  a.repositoryId === b.repositoryId &&
  a.prNumber === b.prNumber &&
  a.bindingRevision === b.bindingRevision &&
  a.publisherAccountId === b.publisherAccountId;

export class CommentPublisher {
  private readonly clock: Clock;

  constructor(private readonly o: CommentPublisherOptions) {
    this.clock = o.clock ?? systemClock;
  }

  /** The exact body to post (`text` and its tag, for the lane's pull request) and the intent that names it. */
  prepare(
    effect: Omit<FeedbackCommentIntent, "v" | "kind" | "bodyDigest" | "createdAt">,
    text: string,
  ): { intent: FeedbackCommentIntent; body: string } {
    const body = tagComment(this.o.effectKey, effect.effectId, scopeOf(effect), text);
    return {
      intent: { v: 1, ...effect, kind: "comment", bodyDigest: digestOf(body), createdAt: this.clock.isoNow() },
      body,
    };
  }

  /** Post `body` once for `intent`, on the intent's pull request; see the module comment. */
  async publish(intent: FeedbackCommentIntent, body: string, scope: CommentScope): Promise<PublishResult> {
    this.checkBody(intent, body);
    if (await this.o.outbox.get(this.o.outboxId, intent.effectId)) return this.reconcile(intent, body, scope);
    const first = await scope.authority(intent);
    const access = this.access(intent, scope, first);
    // Nothing was sent: a refusal before the intent is a held effect, visible as such.
    if (access.level !== "write" || !first)
      return this.hold(intent, access.level === "write" ? "binding-not-current" : access.reason);
    const { fresh } = await this.o.outbox.recordIntent(this.o.outboxId, intent, this.write());
    if (!fresh) return this.reconcile(intent, body, scope);
    // The boundary: the authority unchanged, and the lease still held. This call recorded the
    // intent, so nothing was sent under it yet and a refusal here is `held`.
    const now = await scope.authority(intent);
    const still = this.access(intent, scope, now);
    if (still.level !== "write" || !now || !sameAuthority(first, now))
      return this.settle(intent, "held", still.level === "write" ? "binding-not-current" : still.reason);
    await this.leaseHeld(intent);
    return this.create(intent, body);
  }

  /**
   * Settle a pending or uncertain intent by reading the pull request's comments; see the module
   * comment. Never posts. A settled intent is returned; one whose authority does not name its
   * pull request is returned open, with `blocked`, and nothing is read.
   */
  async reconcile(intent: FeedbackCommentIntent, body: string, scope: CommentScope): Promise<PublishResult> {
    return this.reconcileStored(intent.effectId, scope, body);
  }

  /**
   * `reconcile` for the stored intent of `effectId` alone, when the caller no longer has its body
   * (the text would render differently now). The match needs nothing the caller gives: the stored
   * digest, the publisher's verified account and the tag for this effect on the intent's own pull
   * request decide, exactly as in `reconcile`. Never posts.
   */
  async reconcileStored(effectId: string, scope: CommentScope, body?: string): Promise<PublishResult> {
    const view = await this.o.outbox.get(this.o.outboxId, effectId);
    if (!view) throw new OrreryError("INBOX_INVALID", `no intent for effect ${effectId}`, { reason: "effect-unknown" });
    if (view.outcome) return { state: view.state, outcome: view.outcome };
    if (view.intent.kind !== "comment")
      throw new OrreryError("INBOX_INVALID", `effect ${effectId} is not a comment`, { reason: "effect-kind" });
    const stored = view.intent;
    if (body !== undefined) this.checkBody(stored, body);
    const access = this.access(stored, scope, await scope.authority(stored));
    if (access.level === "none")
      return { state: view.state, ...(view.uncertain ? { outcome: view.uncertain } : {}), blocked: access.reason };
    const listed = await this.o.port.list(scopeOf(stored));
    if (listed.status !== "listed") return this.settle(stored, "uncertain", "effect-uncertain");
    const ours = listed.comments
      .filter(
        (comment) =>
          comment.authorId === access.accountId &&
          digestOf(comment.body) === stored.bodyDigest &&
          verifiedEffect(this.o.effectKey, scopeOf(stored), comment.body) === stored.effectId,
      )
      .sort((a, b) => a.id - b.id)[0];
    if (ours) return this.settle(stored, "success", undefined, ours.id);
    // Not listed, complete or not, proves nothing about a post that may have been sent.
    return this.settle(stored, "uncertain", "effect-uncertain");
  }

  /**
   * Record `intent` as refused before anything is sent: the intent and a `held` outcome. An intent
   * already settled is returned; one already recorded and not settled may have been posted, so it
   * is refused (`REVISION_STALE`).
   */
  async hold(intent: FeedbackCommentIntent, reason: FeedbackReasonCode): Promise<PublishResult> {
    const { fresh } = await this.o.outbox.recordIntent(this.o.outboxId, intent, this.write());
    if (!fresh) {
      const view = await this.o.outbox.get(this.o.outboxId, intent.effectId);
      if (view?.outcome) return { state: view.state, outcome: view.outcome };
      throw new OrreryError("REVISION_STALE", `effect ${intent.effectId} may have been sent; reconcile it`, {
        reason: "effect-unsettled",
      });
    }
    return this.settle(intent, "held", reason);
  }

  private access(
    intent: FeedbackCommentIntent,
    scope: CommentScope,
    now: FeedbackCommentAuthority | undefined,
  ): Access {
    if (!now) return { level: "none", reason: "binding-not-current" };
    if (now.repositoryId !== intent.lane.repositoryId || now.prNumber !== intent.lane.prNumber)
      return { level: "none", reason: "repository-mismatch" };
    const accountId = now.publisherAccountId;
    if (!Number.isSafeInteger(accountId) || accountId < 1)
      return { level: "none", reason: "publisher-secret-unavailable" };
    if (now.refusal) return { level: "read", accountId, reason: now.refusal };
    if (now.bindingRevision !== scope.bindingRevision)
      return { level: "read", accountId, reason: "binding-not-current" };
    return { level: "write", accountId };
  }

  /** The publisher lease at the boundary: the fence (the intent replayed under the outbox's lock), then the guard. */
  private async leaseHeld(intent: FeedbackCommentIntent): Promise<void> {
    const options = this.write();
    await this.o.outbox.recordIntent(this.o.outboxId, intent, options);
    await options.guard?.();
  }

  private async create(intent: FeedbackCommentIntent, body: string): Promise<PublishResult> {
    let answer: CommentCreateResult;
    try {
      answer = await this.o.port.create(scopeOf(intent), body);
    } catch {
      answer = { status: "unknown" };
    }
    if (answer.status === "created") return this.settle(intent, "success", undefined, answer.commentId);
    if (answer.status === "unknown") return this.settle(intent, "uncertain", "effect-uncertain");
    // The provider created nothing. Left open, a later list could not tell this from a lost
    // answer, so it is settled now, a rate limit included: this batch gets no summary comment.
    return this.settle(intent, "failed", "provider-refused");
  }

  private checkBody(intent: FeedbackEffectIntent, body: string): void {
    if (intent.kind !== "comment" || digestOf(body) !== intent.bodyDigest)
      throw new OrreryError("RETRY_CONFLICT", `the body is not the one effect ${intent.effectId} names`, {
        reason: "body-digest",
      });
    if (verifiedEffect(this.o.effectKey, scopeOf(intent), body) !== intent.effectId)
      throw new OrreryError("RETRY_CONFLICT", `the body is not tagged for effect ${intent.effectId}`, {
        reason: "effect-tag",
      });
  }

  private async settle(
    intent: FeedbackCommentIntent,
    outcome: CommentOutcome["outcome"],
    reason?: FeedbackReasonCode,
    commentId?: number,
  ): Promise<PublishResult> {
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

/** The pull request an intent is for: its lane's, by provider id. */
function scopeOf(effect: Pick<FeedbackCommentIntent, "lane">): CommentTarget {
  return { repositoryId: effect.lane.repositoryId, prNumber: effect.lane.prNumber };
}
