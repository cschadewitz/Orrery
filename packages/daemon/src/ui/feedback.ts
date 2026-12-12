/**
 * A person's comments on a view (#1972, protocol 2.143; incubating flag `agent-ui`, ADR 0016):
 * `ui.feedback.list` whenever the daemon keeps views, and `ui.feedback.add` and
 * `ui.feedback.resolve` only on a daemon that may write.
 *
 * A comment lives in its view's journal (`view.feedback.added`, `view.feedback.resolved`, #1966),
 * and its id is the id of the event that recorded it. The view service is that journal's one
 * writer, so the three methods are its own (`UiViewService.feedbackList`, `feedbackAdd`,
 * `feedbackResolve`) and hold what every view method holds: the view is the caller's own, decided
 * from the actor the guard bound to the call, and anyone else's answers as one that does not
 * exist. Reading the comments is `ui.read`, so a proposer reads what the person asked for.
 * Writing and resolving one are the person's own acts: the guard requires `ui.manage`, and the
 * service refuses again any caller without owner authority (`uiCaller`), so a comment is recorded
 * as the person's because the verified call was theirs. The journal refuses a comment from any
 * other author.
 *
 * This module is the method table, the wire shape of a comment, and the one thing the daemon
 * reads from a spec for a comment: which node ids it holds.
 */
import type { z } from "zod";
import type { UiViewFeedback } from "@orrery/core";
import {
  UI_FEEDBACK_ADD_METHOD,
  UI_FEEDBACK_LIST_METHOD,
  UI_FEEDBACK_RESOLVE_METHOD,
  UiFeedbackAddParamsSchema,
  UiFeedbackListParamsSchema,
  UiFeedbackResolveParamsSchema,
  type UiViewFeedbackItem,
} from "@orrery/protocol";
import type { MethodTable } from "../methods.js";
import { uiCaller } from "./caller.js";
import type { UiViewService } from "./view-service.js";

export function uiFeedbackMethods(views: UiViewService): MethodTable {
  const table: MethodTable = {
    [UI_FEEDBACK_LIST_METHOD]: {
      params: UiFeedbackListParamsSchema,
      handle: (p: z.infer<typeof UiFeedbackListParamsSchema>, call) => views.feedbackList(p, call.mutationActor),
    },
  };
  if (!views.writable) return table;
  return {
    ...table,
    [UI_FEEDBACK_ADD_METHOD]: {
      params: UiFeedbackAddParamsSchema,
      handle: (p: z.infer<typeof UiFeedbackAddParamsSchema>, call) => views.feedbackAdd(p, uiCaller(call)),
    },
    [UI_FEEDBACK_RESOLVE_METHOD]: {
      params: UiFeedbackResolveParamsSchema,
      handle: (p: z.infer<typeof UiFeedbackResolveParamsSchema>, call) => views.feedbackResolve(p, uiCaller(call)),
    },
  };
}

/** A comment as the journal folds it, as the wire answers it: the same facts, nothing added. */
export function uiFeedbackItem(item: UiViewFeedback): UiViewFeedbackItem {
  return {
    id: item.id,
    revision: item.revision,
    ...(item.nodeId === undefined ? {} : { nodeId: item.nodeId }),
    text: item.text,
    author: item.author,
    at: item.at,
    ...(item.addressedIn === undefined ? {} : { addressedIn: item.addressedIn }),
    ...(item.resolvedAt === undefined ? {} : { resolvedAt: item.resolvedAt }),
  };
}

/**
 * The node ids of a stored spec: what a comment may be anchored to. Read from the spec's own
 * shape (a `root` node, and nodes under `children`) and not through the validator, so a comment
 * can still be anchored on a revision that a newer build's catalog wrote. The text is the
 * journal's sealed canonical JSON, at most 64 KiB; anything else in it answers no ids.
 */
export function uiSpecNodeIds(spec: string): Set<string> {
  const ids = new Set<string>();
  let parsed: unknown;
  try {
    parsed = JSON.parse(spec);
  } catch {
    return ids;
  }
  const stack: unknown[] = [parsed !== null && typeof parsed === "object" ? (parsed as { root?: unknown }).root : null];
  while (stack.length > 0) {
    const node = stack.pop();
    if (node === null || typeof node !== "object" || Array.isArray(node)) continue;
    const { id, children } = node as { id?: unknown; children?: unknown };
    if (typeof id === "string") ids.add(id);
    if (Array.isArray(children)) for (const child of children) stack.push(child);
  }
  return ids;
}
