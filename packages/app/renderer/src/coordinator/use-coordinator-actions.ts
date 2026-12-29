/**
 * The coordinator's pending actions (#1886; incubating flag `coordinator`, protocol 2.85's action
 * gate, #1885): read once for the whole chrome, because three places show them and they must agree
 * — the approval cards in the panel, the coordinator section in Attention, and the waiting badge
 * with the OS notifications it drives.
 *
 * **Read with their arguments.** `coordinator.actions.list({ status: ["proposed"] })` is the one
 * read that returns an action's exact `args`; the thread page omits them. A card is drawn from
 * these, and a decision names the `argsDigest` of the very detail the card drew.
 *
 * **Bound to the connection it was read on.** The list's answer carries the binding the main
 * process read it under (target epoch, grant, daemon identity). Every action keeps it, and Approve
 * and Deny send it back; the main process refuses a decision whose binding is not the connection
 * of the moment before it selects a client (`main/coordinator-actions-binding.ts`), so a digest
 * and an action id that also exist on another daemon never decide that one. Such a refusal
 * (`binding-changed`) reads the list again.
 *
 * **Read for the connection this view is drawn for.** A list read names the binding of this view
 * (`expected`); the main process refuses it unless that is the connection of the moment, and an
 * answer is drawn only when the binding it was read under is the one expected. So a read started
 * after the main process switched, but before this view heard of it, never draws the new
 * connection's actions under the old view.
 *
 * **The panel's fences, kept for action data** (`use-coordinator.ts`):
 *
 * - *Per connection.* What is held belongs to one daemon (target epoch), one grant and one
 *   subscription. When any moves, what the previous one read is hidden in the same render and let
 *   go of, and an answer that arrives afterwards is dropped.
 * - *A refusal clears.* An authentication refusal or `PROTOCOL_METHOD`, on a read or a decision,
 *   drops every action held, not only hides them, and moves a local read generation: a read or a
 *   decision already in flight lands nowhere. Only a read started after the refusal brings them
 *   back: a refused read waits for the next `coordinator.changed` or Try again; a refused decision
 *   (the daemon also refuses one for want of the action's own method permission) starts that read
 *   itself.
 * - *A thread hidden from this caller.* A decision refused as not found reads the list again; the
 *   daemon lists only threads this caller owns, so a hidden thread's actions leave with that read.
 * - *Pushed, not polled.* `coordinator.changed` reads the list again; it carries nothing to show.
 */
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  COORDINATOR_ACTIONS_LIST_MAX,
  coordinatorDecisionRefused,
  type CoordinatorActionDetailView,
  type ProtocolError,
} from "@orrery/protocol";
import { useAuthority, useConnection, useSubscriptionGeneration, useWritability } from "../chrome/use-connection.js";
import { useNotifications } from "../notifications-context.js";
import {
  coordinatorActionsSupport,
  expectedActionsBinding,
  sameActionsBinding,
  type BoundCoordinatorAction,
} from "./actions-model.js";
import { accessLost, liveScope, scopeOf, useTarget } from "./use-coordinator.js";

export type CoordinatorActionsState =
  | { phase: "off" }
  | { phase: "loading" }
  | { phase: "error"; message: string }
  | {
      phase: "ready";
      /**
       * Pending actions, most recently proposed first, as the daemon orders them, each with the
       * connection binding the list was read under.
       */
      actions: readonly BoundCoordinatorAction[];
      /** How many are pending, past the page too. */
      total: number;
    };

export interface ActionReport {
  actionId: string;
  message: string;
  failed: boolean;
}

export interface CoordinatorActions {
  state: CoordinatorActionsState;
  /** Pending actions, or none while nothing is read: what the badge and the alerts count. */
  pending: readonly BoundCoordinatorAction[];
  /** Why no decision can be made here; undefined when one can. */
  cannotDecide: string | undefined;
  /** Actions with a decision in flight: their controls wait. */
  inFlight: ReadonlySet<string>;
  /** What the last decision came to, said once, beside the card or the section. */
  report: ActionReport | undefined;
  /**
   * What this window's decisions came to, by action id, until the thread catches up: the line the
   * panel draws where the card was.
   */
  decided: ReadonlyMap<string, CoordinatorActionDetailView>;
  /**
   * Decide exactly the action the card drew, on the connection it was read on: Approve and Deny
   * both send its binding, and an approval names its `argsDigest`.
   */
  decide: (action: BoundCoordinatorAction, decision: "approve" | "deny", note?: string) => void;
  reload: () => void;
}

const OFF: CoordinatorActionsState = { phase: "off" };
const LOADING: CoordinatorActionsState = { phase: "loading" };
const NONE: readonly BoundCoordinatorAction[] = [];
const NO_IDS: ReadonlySet<string> = new Set();
const NO_DECIDED: ReadonlyMap<string, CoordinatorActionDetailView> = new Map();

const say = (error: ProtocolError): string => `${error.code}: ${error.message}`;

export function useCoordinatorActions(): CoordinatorActions {
  const connection = useConnection();
  const writability = useWritability();
  const generation = useSubscriptionGeneration();
  const authority = useAuthority();
  const stream = useNotifications();
  const { epoch, identity } = useTarget();
  const workspaceId = identity?.workspaceId;
  const instanceId = identity?.instanceId;
  /**
   * The connection this view is drawn for. A read names it, and the main process refuses the read
   * unless it is the connection of the moment; the answer is drawn only if it was read under it.
   * The identity is part of it: its first arrival enriches an epoch without moving the scope.
   */
  const expected = useMemo(
    () =>
      expectedActionsBinding(
        epoch,
        authority,
        workspaceId !== undefined && instanceId !== undefined ? { workspaceId, instanceId } : undefined,
      ),
    [epoch, authority, workspaceId, instanceId],
  );
  const bridge = window.orrery.coordinator;
  const support = useMemo(() => coordinatorActionsSupport(connection.methods), [connection.methods]);
  const readable = support.read && bridge?.actionsList !== undefined;

  const scope = scopeOf(epoch, authority, generation);
  /** The scope while actions may be read here at all. */
  const access = readable ? scope : undefined;
  const current = useRef(access);
  current.current = access;
  /** Moves on a refusal: what started before it lands nowhere. */
  const reads = useRef(0);

  const [readOf, setReadOf] = useState<{ scope: string; state: CoordinatorActionsState } | undefined>(undefined);
  const [attempt, setAttempt] = useState(0);
  const [flightOf, setFlightOf] = useState<{ scope: string; ids: ReadonlySet<string> } | undefined>(undefined);
  const [reportOf, setReportOf] = useState<{ scope: string; report: ActionReport } | undefined>(undefined);
  const [decidedOf, setDecidedOf] = useState<
    { scope: string; byId: ReadonlyMap<string, CoordinatorActionDetailView> } | undefined
  >(undefined);
  const flying = useRef<{ scope: string | undefined; ids: Set<string> }>({ scope: undefined, ids: new Set() });

  type Ticket = { scope: string; reads: number };
  const admits = useCallback(
    (t: Ticket): boolean => current.current === t.scope && liveScope() === t.scope && reads.current === t.reads,
    [],
  );

  // Access moved or went: what the last one read is let go of, not kept out of sight.
  useEffect(() => {
    setReadOf(undefined);
    setFlightOf(undefined);
    setReportOf(undefined);
    setDecidedOf(undefined);
    flying.current = { scope: access, ids: new Set() };
  }, [access]);

  /** A refusal that says access is gone: drop every action held under `at`. */
  const refused = useCallback((at: string, error: ProtocolError, rereading = false) => {
    reads.current++;
    flying.current = { scope: at, ids: new Set() };
    setFlightOf(undefined);
    setDecidedOf(undefined);
    setReadOf({ scope: at, state: rereading ? LOADING : { phase: "error", message: say(error) } });
  }, []);

  const reload = useCallback(() => setAttempt((n) => n + 1), []);

  useEffect(() => {
    if (access === undefined || !bridge?.actionsList) return;
    let live = true;
    const at: Ticket = { scope: access, reads: reads.current };
    const list = { status: ["proposed" as const], limit: COORDINATOR_ACTIONS_LIST_MAX };
    // With no grant there is nothing to bind to: the main process refuses, and that is said.
    void bridge.actionsList(expected ? { ...list, expected } : list).then((answer) => {
      if (!live || !admits(at)) return;
      if (!answer.ok && accessLost(answer.error)) return refused(access, answer.error);
      /* Read on another connection than this view's: the main process has moved and this view has
         not been told yet. Nothing of it is drawn here; the connection update that follows moves
         the scope (or the identity) and reads again. Refused by the main process for the same
         reason, or answered under a binding that is not the one asked for, the same holds. */
      if (
        expected !== undefined &&
        (answer.ok
          ? !sameActionsBinding(answer.result.binding, expected)
          : answer.error.details?.["reason"] === "binding-changed")
      )
        return setReadOf({ scope: access, state: LOADING });
      setReadOf({
        scope: access,
        state: answer.ok
          ? {
              phase: "ready",
              // Every card keeps the binding its list was read under; a decision sends it back.
              actions: answer.result.actions
                .filter((a) => a.status === "proposed")
                .map((a) => ({ ...a, binding: answer.result.binding })),
              total: answer.result.total,
            }
          : { phase: "error", message: say(answer.error) },
      });
    });
    return () => {
      live = false;
    };
  }, [access, expected, bridge, attempt, admits, refused]);

  useEffect(() => {
    if (access === undefined) return;
    const bound = access;
    return stream.on("coordinator.changed", () => {
      if (current.current === bound && liveScope() === bound) reload();
    });
  }, [access, stream, reload]);

  const decide = useCallback(
    (action: BoundCoordinatorAction, decision: "approve" | "deny", note?: string) => {
      const started = current.current;
      if (started === undefined || !bridge?.actionsDecide || !support.decide) return;
      if (flying.current.scope !== started) flying.current = { scope: started, ids: new Set() };
      const ids = flying.current.ids;
      if (ids.has(action.id)) return;
      ids.add(action.id);
      setFlightOf({ scope: started, ids: new Set(ids) });
      const at: Ticket = { scope: started, reads: reads.current };
      const words = note?.trim() ? { note: note.trim() } : {};
      // The connection the card was read on: the main process refuses the decision, Approve or
      // Deny, before it picks a daemon, when the target or the grant has moved since.
      const binding = action.binding;
      const params =
        decision === "approve"
          ? // The digest of the detail the card drew: the daemon refuses any other.
            {
              threadId: action.threadId,
              actionId: action.id,
              decision,
              argsDigest: action.argsDigest,
              ...words,
              binding,
            }
          : { threadId: action.threadId, actionId: action.id, decision, ...words, binding };
      void bridge.actionsDecide(params).then((answer) => {
        ids.delete(action.id);
        if (!admits(at)) return;
        setFlightOf({ scope: started, ids: new Set(ids) });
        if (!answer.ok) {
          if (accessLost(answer.error)) {
            /* Everything held goes, as for a refused read. A decision can be refused for want of
               the action's own method permission while the rest of the access stands, so a fresh
               read, started after the refusal, is what brings back whatever is still this
               caller's. */
            refused(started, answer.error, true);
            setReportOf({
              scope: started,
              report: { actionId: action.id, failed: true, message: `Not decided: ${answer.error.message}.` },
            });
            reload();
            return;
          }
          const reason = answer.error.details?.["reason"];
          setReportOf({
            scope: started,
            report: {
              actionId: action.id,
              failed: true,
              message:
                reason === "binding-changed"
                  ? "Not decided: this card was read from another daemon or under another grant. Read it again."
                  : reason === "args-changed"
                    ? "Not approved: the action changed since this card was drawn. Read it again."
                    : reason === "expired"
                      ? "Not decided: it expired first. Expired actions never run."
                      : reason === "not-pending"
                        ? "Already decided."
                        : coordinatorDecisionRefused(answer.error)
                          ? `Not decided: ${answer.error.message}.`
                          : `Not known whether this was decided, or started. Check it in its thread before you do it another way. ${answer.error.message}`,
            },
          });
          // Decided elsewhere, expired, changed, its thread hidden now, or decided by this very call
          // whose answer was lost (#2445): what is listed moves.
          reload();
          return;
        }
        const after = answer.result.action;
        setDecidedOf((was) => {
          const byId = new Map(was?.scope === started ? was.byId : []);
          byId.set(after.id, after);
          return { scope: started, byId };
        });
        // Out of the pending list at once, by the daemon's own answer, before the re-read.
        setReadOf((was) =>
          was?.scope === started && was.state.phase === "ready"
            ? {
                scope: started,
                state: {
                  ...was.state,
                  actions: was.state.actions.filter((a) => a.id !== after.id),
                  total: Math.max(0, was.state.total - 1),
                },
              }
            : was,
        );
        setReportOf({
          scope: started,
          report: {
            actionId: action.id,
            failed: false,
            message: decision === "approve" ? "Approved. The coordinator carries it out as you." : "Denied.",
          },
        });
        reload();
      });
    },
    [bridge, support.decide, admits, refused, reload],
  );

  const state = access === undefined ? OFF : readOf !== undefined && readOf.scope === access ? readOf.state : LOADING;
  const pending = state.phase === "ready" ? state.actions : NONE;
  const inFlight = flightOf !== undefined && flightOf.scope === access ? flightOf.ids : NO_IDS;
  const report = reportOf !== undefined && reportOf.scope === access ? reportOf.report : undefined;
  const decided = decidedOf !== undefined && decidedOf.scope === access ? decidedOf.byId : NO_DECIDED;
  const cannotDecide = !(support.decide && bridge?.actionsDecide !== undefined)
    ? "This daemon lists coordinator actions but does not take decisions here (read-only)."
    : writability.can
      ? undefined
      : writability.reason;

  return useMemo(
    () => ({ state, pending, cannotDecide, inFlight, report, decided, decide, reload }),
    [state, pending, cannotDecide, inFlight, report, decided, decide, reload],
  );
}
