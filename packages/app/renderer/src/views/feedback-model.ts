/**
 * Comments on a view (#1972): the words and the arithmetic. Plain functions over the protocol's
 * own shapes, so each has a plain test.
 *
 * - **A comment's text is checked here as the daemon will check it**, after the two things a
 *   client owes it: NFC and a trim. What is sent is what the person saw.
 * - **An anchor is found in the revision on screen.** A comment names the revision it was
 *   written on and, optionally, one node of it by id. Drawing another revision, the comment
 *   sits on the node with the same id when there is one, and on the view as a whole when there
 *   is not, and says that its block is not in this revision. The daemon's anchor is never
 *   rewritten.
 * - **Open, addressed, resolved.** A comment is open until the person resolves it. A revision
 *   may say it addresses one, which marks it and leaves it open. Nothing reopens a comment, so
 *   nothing here offers to.
 */
import {
  UI_LIMITS,
  UI_VIEW_QUOTAS,
  UiFeedbackTextParamSchema,
  uiTextProblem,
  type ProtocolError,
  type UiViewFeedbackItem,
} from "@orrery/protocol";
import { nodeName, type NodeInfo } from "../agent-ui/outline.js";
import { counted } from "../ui/index.js";
import { refusalWith } from "./views-model.js";

/** What a person typed, as it will be sent: line ends made `\n`, NFC, trimmed. */
export const commentText = (typed: string): string => typed.replace(/\r\n?/g, "\n").normalize("NFC").trim();

export type CommentCheck = { ok: true; text: string } | { ok: false; reason: string };

/** A comment a person typed, checked as the daemon will check it, with the reason in words. */
export function checkComment(typed: string): CommentCheck {
  const text = commentText(typed);
  if (text === "") return { ok: false, reason: "Write the comment first." };
  if (text.length > UI_VIEW_QUOTAS.feedbackChars) {
    return {
      ok: false,
      reason: `A comment is ${counted(UI_VIEW_QUOTAS.feedbackChars, "character")} at most. This one is ${text.length}.`,
    };
  }
  const problem = uiTextProblem(text, { multiline: true });
  if (problem === "too-many-lines") {
    return { ok: false, reason: `A comment is ${counted(UI_LIMITS.noteLines, "line")} at most.` };
  }
  if (problem !== undefined || !UiFeedbackTextParamSchema.safeParse(text).success) {
    return {
      ok: false,
      reason: "A comment is plain visible text. This one holds a tab, a control or an invisible character.",
    };
  }
  return { ok: true, text };
}

/** One comment, placed in the revision on screen. */
export interface AnchoredComment {
  readonly item: UiViewFeedbackItem;
  /** The node it sits on in this revision; `undefined` is the view as a whole. */
  readonly node: NodeInfo | undefined;
  /** It named a node, and this revision has none with that id. */
  readonly lost: boolean;
}

/** Each comment on the node of the same id in `outline`, or on the view when there is none. */
export function anchorComments(
  items: readonly UiViewFeedbackItem[],
  outline: readonly NodeInfo[],
): readonly AnchoredComment[] {
  const byId = new Map(outline.map((node) => [node.id, node]));
  return items.map((item) => {
    const node = item.nodeId === undefined ? undefined : byId.get(item.nodeId);
    return { item, node, lost: item.nodeId !== undefined && node === undefined };
  });
}

export const isOpen = (item: UiViewFeedbackItem): boolean => item.resolvedAt === undefined;

/** How many open comments sit on the view as a whole and on each node, in the revision on screen. */
export function openCounts(comments: readonly AnchoredComment[]): { view: number; nodes: ReadonlyMap<string, number> } {
  const nodes = new Map<string, number>();
  let view = 0;
  for (const { item, node } of comments) {
    if (!isOpen(item)) continue;
    if (node === undefined) view += 1;
    else nodes.set(node.id, (nodes.get(node.id) ?? 0) + 1);
  }
  return { view, nodes };
}

/** Where a comment sits, in words: its node by kind and label, or the view. */
export const anchorWords = (comment: Pick<AnchoredComment, "node">): string =>
  comment.node === undefined ? "Whole view" : nodeName(comment.node);

/**
 * What a comment's chip says, or nothing for one that is simply open. A resolved comment is
 * resolved whatever addressed it; an open one a revision named says which revision.
 */
export function commentState(item: UiViewFeedbackItem, shown: number): { label: string; title: string } | undefined {
  if (!isOpen(item)) return { label: "resolved", title: "You resolved this comment" };
  if (item.addressedIn === undefined) return undefined;
  /* The revision that named it says so; the daemon marked it and resolved nothing. */
  const title = `Named as addressed by revision ${item.addressedIn}. It stays open until you resolve it.`;
  return item.addressedIn === shown
    ? { label: "addressed in this revision", title }
    : { label: `addressed in revision ${item.addressedIn}`, title };
}

/** The line over the list: how many are open and how many of those a revision says it addressed. */
export function commentSummary(items: readonly UiViewFeedbackItem[]): string {
  const open = items.filter(isOpen);
  const addressed = open.filter((item) => item.addressedIn !== undefined).length;
  const resolved = items.length - open.length;
  const parts = [counted(open.length, "open comment")];
  if (addressed > 0) parts.push(`${addressed} addressed`);
  if (resolved > 0) parts.push(`${resolved} resolved`);
  return parts.join(" · ");
}

export type CommentAct = "comment" | "resolve";

const ACT_LEADS: Readonly<Record<CommentAct, string>> = {
  comment: "Could not add the comment",
  resolve: "Could not resolve the comment",
};

const REASONS: Readonly<Record<string, string>> = {
  missing: "the view is no longer there",
  "revision-missing": "this daemon no longer holds that revision",
  "node-missing": "that block is not in the revision the daemon holds",
  "feedback-missing": "the comment is no longer there",
  quota: "this view holds as many open comments as this daemon keeps. Resolve one first",
  unchanged: "the comment is already resolved",
};

/** What a refused `ui.feedback.add` or `ui.feedback.resolve` says, in this app's words. */
export function commentRefusal(act: CommentAct, error: ProtocolError): string {
  if (error.code === "PROTOCOL_MESSAGE") return `${ACT_LEADS[act]}: the daemon does not take that text.`;
  return refusalWith(ACT_LEADS[act], REASONS, "commenting on views", error);
}
