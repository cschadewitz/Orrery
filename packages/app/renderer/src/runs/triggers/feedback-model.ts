/**
 * What the Triggers view says about the feedback a trigger's source saw (#454, experimental flag
 * `feedback-triggers`), and how it reads it, in a plain module with a plain test.
 *
 * `intake.list` answers in journal order, oldest first, so the newest feedback is at the end: a
 * read follows the pages to it, up to `FEEDBACK_PAGES_MAX`, and keeps the newest
 * `FEEDBACK_SHOWN_MAX`. What it left out on either side is counted or said, never dropped silently.
 */
import type { IntakeEventView } from "@orrery/protocol";
import { INTAKE_PAGE_MAX } from "@orrery/protocol";
import type { BridgeResult, OrreryBridge } from "../../../../src/bridge.js";
import { reasonText } from "./trigger-model.js";

/** Pages of `intake.list` one read follows: 10,000 observations of one repository. */
export const FEEDBACK_PAGES_MAX = 50;
/** The newest observations shown. */
export const FEEDBACK_SHOWN_MAX = 50;

export interface FeedbackLog {
  /** Newest first. */
  events: IntakeEventView[];
  /** Read, and older than the ones shown. */
  older: number;
  /** The daemon has newer observations than the pages followed. */
  more: boolean;
  asOf: string;
}

/** The newest observations of one binding. Rejects as the bridge does. */
export async function readFeedback(
  bridge: Pick<NonNullable<OrreryBridge["triggers"]>, "intakeList">,
  { bindingId, binding }: { bindingId: string; binding: string },
  live: () => boolean = () => true,
): Promise<BridgeResult<FeedbackLog>> {
  let newest: IntakeEventView[] = [];
  let total = 0;
  let after: number | undefined;
  let asOf = "";
  for (let page = 0; page < FEEDBACK_PAGES_MAX && live(); page++) {
    const result = await bridge.intakeList({
      bindingId,
      binding,
      limit: INTAKE_PAGE_MAX,
      ...(after === undefined ? {} : { after }),
    });
    if (!result.ok) return result;
    total += result.result.events.length;
    newest = [...newest, ...result.result.events].slice(-FEEDBACK_SHOWN_MAX);
    asOf = result.result.asOf;
    after = result.result.next;
    if (after === undefined) break;
  }
  const events = newest.reverse();
  return { ok: true, result: { events, older: total - events.length, more: after !== undefined, asOf } };
}

const KIND_WORDS: Readonly<Record<IntakeEventView["kind"], string>> = {
  review: "Review",
  review_comment: "Review comment",
  issue_comment: "Comment",
};

const REVIEW_WORDS: Readonly<Record<NonNullable<IntakeEventView["reviewState"]>, string>> = {
  CHANGES_REQUESTED: "changes requested",
  COMMENTED: "commented",
  APPROVED: "approved",
  DISMISSED: "dismissed",
  PENDING: "pending",
};

const STATE_WORDS: Readonly<Record<IntakeEventView["state"], string>> = {
  baseline: "There before enrollment",
  accepted: "Accepted",
  suppressed: "Not acted on",
  superseded: "Replaced by a later one",
  tombstoned: "Deleted on GitHub",
};

/** What it is and who wrote it. */
export function feedbackTitle(event: IntakeEventView): string {
  return `${KIND_WORDS[event.kind]} by ${event.actor.login}`;
}

/** Where it is and what the reviewer decided. */
export function feedbackPlace(event: IntakeEventView): string {
  const place = `Pull request #${event.prNumber}`;
  return event.reviewState ? `${place} · ${REVIEW_WORDS[event.reviewState]}` : place;
}

/** What the router did with it, with its reason when it gave one. */
export function feedbackStateText(event: Pick<IntakeEventView, "state" | "reason">): string {
  return event.reason ? `${STATE_WORDS[event.state]}: ${reasonText(event.reason)}` : STATE_WORDS[event.state];
}
