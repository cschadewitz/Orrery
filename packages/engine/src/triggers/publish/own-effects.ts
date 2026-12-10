/**
 * Self-trigger suppression for feedback-triggered workflows (#1852, incubating flag
 * `feedback-triggers`; design 9.4): what Orrery itself wrote to a pull request, for the router's
 * `ownEffects` (`../router.ts`).
 *
 * Account identity cannot tell Orrery's output from feedback when people and agents share one
 * account, so nothing here looks at an author. A comment is Orrery's own when either holds:
 *
 * - its id was recorded from a successful comment effect in the outbox; or
 * - it is a conversation comment whose last line is an effect tag that verifies under the
 *   daemon's key for exactly the text above it (`effect-tag.ts`). This covers a comment whose
 *   creation answer was lost and is not reconciled yet.
 *
 * Only conversation comments are checked for a tag, because that is the only kind the publisher
 * posts; a review comment is never Orrery's. A tag quoted into someone's comment, or a tagged
 * comment someone edited, does not verify, so that comment stays feedback. A valid tag can only
 * ever cause suppression.
 *
 * Reading never writes: the outbox is listed, the comments come from the scan that observed them.
 */
import type { FeedbackEffectOutbox } from "@orrery/store";
import type { FeedbackOwnEffects } from "../router.js";
import { verifiedEffect } from "./effect-tag.js";

export interface FeedbackOwnEffectsInput {
  outbox: FeedbackEffectOutbox;
  outboxId: string;
  effectKey: Uint8Array;
  /** The pull request's conversation comments as the scan observed them (id and exact body). */
  issueComments?: readonly { id: number; body: string }[];
}

export interface FeedbackOwnEffectSet extends FeedbackOwnEffects {
  /** Commits Orrery pushed, from successful push effects. For correlation; pushes never trigger. */
  readonly commits: ReadonlySet<string>;
}

/** Orrery's own comments and commits on the outbox's repository. */
export async function feedbackOwnEffects(input: FeedbackOwnEffectsInput): Promise<FeedbackOwnEffectSet> {
  const commentIds = new Set<number>();
  const commits = new Set<string>();
  for (const view of await input.outbox.list(input.outboxId)) {
    const outcome = view.outcome;
    if (outcome?.outcome !== "success") continue;
    if (outcome.kind === "comment" && outcome.commentId !== undefined) commentIds.add(outcome.commentId);
    if (outcome.kind === "push" && view.intent.kind === "push") commits.add(view.intent.candidate);
  }
  for (const comment of input.issueComments ?? [])
    if (verifiedEffect(input.effectKey, comment.body) !== undefined) commentIds.add(comment.id);
  return { commentIds, commits };
}
