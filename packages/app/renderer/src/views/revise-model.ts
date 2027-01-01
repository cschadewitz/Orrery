/**
 * Ask the coordinator to revise (#1974; incubating `agent-ui` with the coordinator): the words of
 * the message the Views surface sends to the thread a view belongs to, and why it cannot be sent.
 * Plain functions, so each has a plain test.
 *
 * The message is the person's own, sent as if they had typed it in the panel's composer: it names
 * the view by title and id, the revision they were looking at, and the view's open comments by id
 * with their text, so the coordinator can read them again (`get_ui_feedback`) and say which it
 * addresses. Every string from the daemon is quoted as JSON, so a title or a comment with a line
 * break or a quote in it stays one quoted value and cannot pass for a line of the message.
 */
import type { UiViewFeedbackItem, UiViewSummary } from "@orrery/protocol";
import { isOpen } from "./feedback-model.js";

/** The most open comments one message names; the rest are counted, not listed. */
export const REVISE_COMMENTS_MAX = 20;

/** The person's message asking the coordinator to revise `view`, as it was on `shown`. */
export function reviseMessage(
  view: Pick<UiViewSummary, "id" | "title" | "currentRevision">,
  shown: number,
  feedback: readonly UiViewFeedbackItem[] | undefined,
): string {
  const lines = [
    `Please revise my view ${JSON.stringify(view.title)} (${view.id}).`,
    shown === view.currentRevision
      ? `I am looking at revision ${shown}, the one I use.`
      : `I am looking at revision ${shown}; I use revision ${view.currentRevision}.`,
  ];
  if (feedback === undefined) {
    lines.push("I could not include its comments from here; read them before you revise it.");
    return lines.join("\n");
  }
  const open = feedback.filter(isOpen);
  if (open.length === 0) {
    lines.push("It has no open comments.");
    return lines.join("\n");
  }
  lines.push("", open.length === 1 ? "Its open comment:" : "Its open comments:");
  for (const item of open.slice(0, REVISE_COMMENTS_MAX)) {
    const where = item.nodeId === undefined ? "the whole view" : item.nodeId;
    const addressed = item.addressedIn === undefined ? "" : ` (revision ${item.addressedIn} says it addresses this)`;
    lines.push(`- ${item.id}, on ${where}, revision ${item.revision}${addressed}: ${JSON.stringify(item.text)}`);
  }
  const more = open.length - REVISE_COMMENTS_MAX;
  if (more > 0) lines.push(`${more} more open ${more === 1 ? "comment is" : "comments are"} not listed here.`);
  return lines.join("\n");
}

/** What the surface knows about whether the message can go, for `reviseBlocked`. */
export interface ReviseFacts {
  /** The coordinator thread the daemon bound the view to; absent for a view no thread proposed. */
  threadId: string | undefined;
  /** The daemon lists `coordinator.send` and this app can send it bound to the view's connection. */
  coordinator: boolean;
  /** Why no write can be sent right now (the connection), as the surface's other controls say it. */
  blocked: string | undefined;
  /** A message is already on its way. */
  sending: boolean;
}

/** Why Ask the coordinator to revise is off, for `Button`'s `disabledReason`; undefined when it is on. */
export function reviseBlocked(facts: ReviseFacts): string | undefined {
  if (!facts.coordinator) return "The coordinator is not available on this daemon.";
  if (facts.threadId === undefined)
    return "No coordinator thread proposed this view. Ask for a revision in a thread of your own.";
  if (facts.blocked !== undefined) return facts.blocked;
  if (facts.sending) return "Your message to the coordinator is on its way.";
  return undefined;
}
