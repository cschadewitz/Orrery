/**
 * The coordinator admit field (#1893, protocol 2.87; incubating flag `coordinator`): the
 * `coordinator: { workspaceId, threadId, actionId }` that `runs.admit` takes, recorded on the run.
 * The public operator admission and Request commands take no such field: for them the daemon passes
 * none here, so only a call made under `via` records one.
 *
 * It is a record, never authority: it grants no permission. One thing reads `verified`, which only the
 * daemon records: such a start may name the configuration from before a restart when nothing recorded
 * changed (`acrossRestart`, #2677). Beyond that nothing reads it to decide anything: admission runs under the
 * caller's (for an action, the approver's) own credential, scope and preflight guards exactly as it
 * would without it, so naming a coordinator can never widen what the caller could admit. What this
 * module decides is only whether the statement is honest enough to record:
 *
 * - With the flag off the daemon does not take it (`hello.admitFields` does not list it).
 * - A call this daemon makes for an approved coordinator action (the guard bound `via`) records
 *   exactly that thread and action, under this daemon's workspace, as `verified`: a field that says
 *   anything else is refused, and an absent one is filled in from `via`, so such a run always says so.
 * - Any other caller (a linked daemon's coordinator, through the credential it holds here) states
 *   its own workspace, thread and action. Nothing here can verify that statement (no linked sender
 *   is verified yet), so it is recorded as `caller-reported`, like `origin`, and every surface shows
 *   it as that caller's report, never as a run started through the coordinator. It may not name this
 *   daemon's workspace: only this daemon's coordinator path speaks for this daemon's threads.
 *
 * A caller never states the attribution: the field it sends is a `RunCoordinatorStatement`, which
 * has none, and only this function sets it.
 */
import {
  featureEnabled,
  isHookVia,
  OrreryError,
  type MutationActor,
  type RunCoordinator,
  type RunCoordinatorStatement,
} from "@orrery/core";
import { authForbidden } from "../auth/errors.js";

/** Whether this daemon takes the field now: `coordinator` in `hello.admitFields`. */
export function takesCoordinatorField(): boolean {
  return featureEnabled("coordinator");
}

/**
 * The `coordinator` to record for one admission, from the field the caller sent, the actor the
 * guard bound and this daemon's workspace. Throws when the field may not be taken or does not match.
 */
export function coordinatorToRecord(
  field: RunCoordinatorStatement | undefined,
  actor: MutationActor | undefined,
  workspaceId: string | undefined,
): RunCoordinator | undefined {
  if (!takesCoordinatorField()) {
    if (field) throw new OrreryError("NOT_SUPPORTED", "this daemon does not take the coordinator admit field");
    return undefined;
  }
  const via = actor?.via;
  // A hook never admits a run (#1943): an `orrery` hook calls only reads and its own run's controls.
  if (isHookVia(via)) throw authForbidden();
  if (via) {
    // Without its own workspace id the daemon cannot state the record; it never guesses one.
    if (!workspaceId) throw new OrreryError("NOT_SUPPORTED", "this daemon has no workspace id to record");
    const own: RunCoordinator = {
      workspaceId,
      threadId: via.coordinator,
      actionId: via.action,
      attribution: "verified",
    };
    if (
      field &&
      (field.workspaceId !== own.workspaceId || field.threadId !== own.threadId || field.actionId !== own.actionId)
    )
      throw authForbidden();
    return own;
  }
  if (!field) return undefined;
  if (workspaceId !== undefined && field.workspaceId === workspaceId) throw authForbidden();
  // Only the three stated fields are kept, whatever else an object handed in here carried.
  return {
    workspaceId: field.workspaceId,
    threadId: field.threadId,
    actionId: field.actionId,
    attribution: "caller-reported",
  };
}
