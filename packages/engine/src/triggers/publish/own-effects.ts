/**
 * Self-trigger suppression for feedback-triggered workflows (#1852, experimental flag
 * `feedback-triggers`; design 9.4): what Orrery itself wrote to one pull request, for the
 * router's `ownEffects` (`../router.ts`).
 *
 * The publisher posts only conversation comments (`issue_comment`), so only those can be Orrery's
 * own; a review or an inline comment never is, whatever its id. A conversation comment on the pull
 * request is Orrery's own when either holds:
 *
 * - its id was recorded from a successful comment effect of this pull request in the outbox; or
 * - it is the comment of a comment effect the outbox holds for this exact repository and pull
 *   request, and not known to have failed (pending, uncertain, succeeded, or stopped by a person
 *   while its outcome was unknown): its author is the
 *   publisher's own verified account, its exact body has the intent's stored digest, and its
 *   tag verifies under the daemon's key for that effect on this pull request. This covers a
 *   comment whose creation answer was lost and is not reconciled yet; it is the same match the
 *   comment publisher's reconciliation makes (`comment-publisher.ts`).
 *
 * People and Orrery may share one account, so the author alone never decides: a person's comment
 * under the shared account matches no stored intent and stays feedback. A valid tag alone does
 * not decide either: a tag quoted into someone's comment, a tagged comment someone edited, or a
 * tagged body copied from another pull request does not match. A match can only ever cause
 * suppression.
 *
 * Reading never writes: the outbox is listed, the comments come from the scan that observed them.
 */
import { createHash } from "node:crypto";
import type { FeedbackEventKind } from "@orrery/core";
import type { FeedbackEffectOutbox } from "@orrery/store";
import type { FeedbackOwnEffects } from "../router.js";
import { effectBodyText, verifiedEffect } from "./effect-tag.js";

export interface FeedbackOwnEffectsInput {
  outbox: FeedbackEffectOutbox;
  outboxId: string;
  effectKey: Uint8Array;
  /** The pull request the observations are on, by the repository's provider id. */
  pr: { repositoryId: number; prNumber: number };
  /**
   * The publisher token's own account, by numeric id, verified from the provider. Without it no
   * comment is matched by its tag, only by a recorded id.
   */
  publisherAccountId?: number;
  /** The pull request's conversation comments as the scan observed them (id, exact body, author). */
  issueComments?: readonly { id: number; body: string; authorId?: number }[];
}

export interface FeedbackOwnEffectSet extends FeedbackOwnEffects {
  /**
   * Orrery's own conversation comments on the pull request. Only `issue_comment` ids: a router
   * that checks this set must check it for that kind only (`owns`).
   */
  readonly commentIds: ReadonlySet<number>;
  /** Whether the observation of `kind` with `nativeId` is one of Orrery's own effects. */
  owns(kind: FeedbackEventKind, nativeId: number): boolean;
  /** Commits Orrery pushed, from successful push effects. For correlation; pushes never trigger. */
  readonly commits: ReadonlySet<string>;
}

const digestOf = (body: string) => `sha256:${createHash("sha256").update(effectBodyText(body), "utf8").digest("hex")}`;

/** Orrery's own comments on one pull request, and its pushed commits there. */
export async function feedbackOwnEffects(input: FeedbackOwnEffectsInput): Promise<FeedbackOwnEffectSet> {
  const { repositoryId, prNumber } = input.pr;
  const commentIds = new Set<number>();
  const commits = new Set<string>();
  /** Comment intents of this pull request a comment may exist for, by effect id: their body digests. */
  const open = new Map<string, string>();
  for (const view of await input.outbox.list(input.outboxId)) {
    const { intent, outcome } = view;
    if (intent.lane.repositoryId !== repositoryId || intent.lane.prNumber !== prNumber) continue;
    if (outcome?.outcome === "success") {
      if (outcome.kind === "comment" && outcome.commentId !== undefined) commentIds.add(outcome.commentId);
      if (outcome.kind === "push" && intent.kind === "push") commits.add(intent.candidate);
    }
    if (
      intent.kind === "comment" &&
      (view.state === "pending" ||
        view.state === "uncertain" ||
        view.state === "success" ||
        outcome?.reason === "settled-by-person")
    )
      open.set(intent.effectId, intent.bodyDigest);
  }
  const account = input.publisherAccountId;
  if (account !== undefined)
    for (const comment of input.issueComments ?? []) {
      if (comment.authorId !== account) continue;
      const effectId = verifiedEffect(input.effectKey, input.pr, comment.body);
      if (effectId !== undefined && open.get(effectId) === digestOf(comment.body)) commentIds.add(comment.id);
    }
  return {
    commentIds,
    owns: (kind, nativeId) => kind === "issue_comment" && commentIds.has(nativeId),
    commits,
  };
}
