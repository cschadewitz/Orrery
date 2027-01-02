/**
 * Reading feedback triggers for the Runs surface's Triggers view (#1852), and pausing or resuming
 * one.
 *
 * - **Read on an event, never on a timer.** `triggers.list` when the view opens, `triggers.get` for
 *   the binding a person selects, both again when the daemon says a trigger changed
 *   (`triggers.changed`), when the subscription or the app's grant moves, and after a pause or
 *   resume answers. Each read says when the daemon answered (`asOf`).
 *   The daemon pages bindings by id; a read follows its pages up to `LIST_PAGES_MAX`, says so when
 *   there are more, and sorts what it has by name.
 * - **What one grant read is never shown under another** (#882, as `use-memory-review.ts` does):
 *   every read and answer is stamped with the grant and subscription it ran under, hidden in the
 *   very render either moves, and a late answer under the old one is dropped. That holds for an
 *   answer, a refusal and a bridge call that rejects alike.
 * - **Every call settles.** A rejected read (the list, or the selected binding's detail) is an
 *   error with a way to try again, never a view stuck on Loading or one showing rows from before. A rejected pause or resume is a write whose
 *   outcome is unknown: the daemon may have committed it. It is said as exactly that beside the
 *   binding, and the list is read again; the call is never retried.
 * - **One pause or resume per binding.** What is in flight and the last outcome are kept per
 *   binding, so an answer about one binding never clears or overwrites another's, and a binding
 *   with a call in flight takes no second one. Each call names the revision the person was shown,
 *   so the daemon refuses it if the binding has moved since.
 * - **Bound to the connection it was shown under.** The list read carries the opaque connection
 *   `binding` it was answered under (every page the same one, or the read is refused), and a pause
 *   or resume sends it back; the main process refuses the act before dispatch if the daemon or the
 *   grant has changed since (`main/triggers-binding.ts`).
 * - **A pause can cancel too.** With `cancel`, the daemon also cancels the runs the binding's lanes
 *   held when it was paused, and the answer names each it did and did not cancel; that act has no way
 *   back, so its control asks first (`confirm-ask.tsx`).
 * - **Stopping an open effect** (`triggers.settleEffect`) goes the same way, with the reason the lane
 *   showed in place of a revision: the daemon refuses it for an effect that has moved on.
 * - **A pause is a plain button.** It is taken back by resume (rule 17), and the daemon keeps the
 *   binding store's rules: an enrolling or suspended binding is refused and the refusal is said
 *   beside the control.
 */
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { TriggerEffectView, TriggerSummaryView, TriggersGetResult } from "@orrery/protocol";
import type { BridgeResult, OrreryBridge, TriggersListBoundResult } from "../../../../src/bridge.js";
import { useAuthority, useConnection, useSubscriptionGeneration } from "../../chrome/use-connection.js";
import { useNotifications } from "../../notifications-context.js";
import { cancelReport, stopReport, triggersSupport } from "./trigger-model.js";

export type TriggersRead<T> =
  { phase: "off" } | { phase: "loading" } | { phase: "error"; message: string } | { phase: "ready"; value: T };

/** The last pause or resume's outcome for one binding. */
export interface TriggerReport {
  message: string;
  failed: boolean;
}

/** `cancel` pauses too; on a binding already paused it only cancels. */
export type TriggerAct = "pause" | "resume" | "cancel";

export interface Triggers {
  /**
   * Every page read, sorted by name; `nextCursor` set when there were more than were read; `binding`
   * the connection every page was read under, which a pause or resume sends back.
   */
  list: TriggersRead<TriggersListBoundResult>;
  /** The selected binding with the first page of its lanes. */
  detail: TriggersRead<TriggersGetResult>;
  /** Whether this daemon takes pause and resume from this app. */
  canManage: boolean;
  /** Whether this daemon offers the feedback a trigger's source saw. */
  canInspect: boolean;
  /** Whether this daemon takes a stop of a push or comment left open. */
  canSettle: boolean;
  /** The bindings with an act in flight. */
  pending: ReadonlySet<string>;
  /** Each binding's last pause or resume outcome, said once beside it. */
  reports: Readonly<Record<string, TriggerReport>>;
  reload: () => void;
  /** Pause, resume, or (`cancel`) pause and cancel the runs the binding holds. */
  setEnabled: (view: Pick<TriggerSummaryView, "bindingId" | "revision">, act: TriggerAct) => void;
  /** Stop an effect left open for `reason`, as its lane showed it. */
  settleEffect: (bindingId: string, effect: Pick<TriggerEffectView, "effectId">, reason: string) => void;
}

/** Pages of `triggers.list` one read follows: 20 of up to 50 bindings, far past a workspace's worth. */
export const LIST_PAGES_MAX = 20;

const OFF = { phase: "off" } as const;
const LOADING = { phase: "loading" } as const;

const failure = (error: { code: string; message: string }) => ({
  phase: "error" as const,
  message: `${error.code}: ${error.message}`,
});

/** What a rejected bridge call says: the app could not get an answer at all. */
export const unreachable = (error: unknown): string =>
  `The app got no answer from the daemon: ${error instanceof Error ? error.message : String(error)}`;

/**
 * Every page of `triggers.list`, up to `LIST_PAGES_MAX`, sorted by name, all under one connection
 * binding: pages answered under different ones are refused as stale, never shown together.
 * Rejects as the bridge does.
 */
export async function readList(
  bridge: NonNullable<OrreryBridge["triggers"]>,
): Promise<BridgeResult<TriggersListBoundResult>> {
  const triggers: TriggerSummaryView[] = [];
  let asOf: string | undefined;
  let binding: string | undefined;
  let cursor: string | undefined;
  for (let page = 0; page < LIST_PAGES_MAX; page++) {
    const result = await bridge.list(cursor === undefined ? {} : { cursor });
    if (!result.ok) return result;
    if (binding !== undefined && result.result.binding !== binding)
      return {
        ok: false,
        error: { code: "CONNECTION_STALE", message: "The connection changed while triggers were read." },
      };
    binding = result.result.binding;
    triggers.push(...result.result.triggers);
    asOf ??= result.result.asOf;
    cursor = result.result.nextCursor;
    if (cursor === undefined) break;
  }
  triggers.sort((a, b) => a.repositoryName.localeCompare(b.repositoryName) || a.bindingId.localeCompare(b.bindingId));
  return {
    ok: true,
    result: { triggers, asOf: asOf!, binding: binding!, ...(cursor !== undefined ? { nextCursor: cursor } : {}) },
  };
}

/** `active` is whether the view is showing: nothing is read while it is not. */
export function useTriggers(active: boolean, selected: string | undefined): Triggers {
  const connection = useConnection();
  const generation = useSubscriptionGeneration();
  const authority = useAuthority();
  const stream = useNotifications();
  const bridge = window.orrery.triggers;
  const support = triggersSupport(connection.methods);
  const readable = active && support.read && bridge !== undefined;
  const scope = `${authority ?? "refused"}#${generation}`;
  const current = useRef(scope);
  current.current = scope;

  const [attempt, setAttempt] = useState(0);
  const [list, setList] = useState<{ scope: string; read: TriggersRead<TriggersListBoundResult> }>();
  const [detail, setDetail] = useState<{ scope: string; id: string; read: TriggersRead<TriggersGetResult> }>();
  // By binding: the scope each call started under. Read through `current` so a moved scope hides them.
  const [pendingOf, setPendingOf] = useState<Readonly<Record<string, string>>>({});
  const [reportsOf, setReportsOf] = useState<Readonly<Record<string, { scope: string; report: TriggerReport }>>>({});
  // The same in-flight calls, synchronously, so a second click before the render is refused too.
  const inFlight = useRef(new Map<string, string>());
  // The connection binding of the list shown under the current scope: a pause or resume carries it,
  // and the main process refuses the act unless it is still the current connection's.
  const shownBinding = useRef<string | undefined>(undefined);
  shownBinding.current = list?.scope === scope && list.read.phase === "ready" ? list.read.value.binding : undefined;
  const reload = useCallback(() => setAttempt((n) => n + 1), []);

  useEffect(() => {
    if (!readable) return;
    let live = true;
    const settle = (read: TriggersRead<TriggersListBoundResult>) => {
      if (!live || current.current !== scope) return;
      setList({ scope, read });
    };
    readList(bridge).then(
      (result) => settle(result.ok ? { phase: "ready", value: result.result } : failure(result.error)),
      (error: unknown) => settle({ phase: "error", message: unreachable(error) }),
    );
    return () => {
      live = false;
    };
  }, [readable, bridge, attempt, scope]);

  // The detail is read under the binding of the list it is shown beside, and only once there is one.
  const listBinding = list?.scope === scope && list.read.phase === "ready" ? list.read.value.binding : undefined;
  useEffect(() => {
    if (!readable || selected === undefined || listBinding === undefined) return;
    let live = true;
    const settle = (read: TriggersRead<TriggersGetResult>) => {
      if (!live || current.current !== scope) return;
      setDetail({ scope, id: selected, read });
    };
    bridge.get({ bindingId: selected, binding: listBinding }).then(
      (result) => settle(result.ok ? { phase: "ready", value: result.result } : failure(result.error)),
      (error: unknown) => settle({ phase: "error", message: unreachable(error) }),
    );
    return () => {
      live = false;
    };
  }, [readable, bridge, attempt, scope, selected, listBinding]);

  useEffect(() => (readable ? stream.on("triggers.changed", () => reload()) : undefined), [readable, stream, reload]);

  /** One act on a binding, under the connection it was shown on: sent once, its outcome said beside it. */
  const act = useCallback(
    (
      bindingId: string,
      name: string,
      send: (
        bridge: NonNullable<OrreryBridge["triggers"]>,
        binding: string,
      ) => Promise<{ ok: true; report: TriggerReport } | { ok: false; error: { message: string } }>,
    ) => {
      if (!bridge) return;
      const binding = shownBinding.current;
      // Nothing shown under this connection: there is no row the person reviewed here.
      if (binding === undefined) return;
      const started = current.current;
      if (inFlight.current.get(bindingId) === started) return;
      inFlight.current.set(bindingId, started);
      setPendingOf((pending) => ({ ...pending, [bindingId]: started }));
      const settle = (report: TriggerReport) => {
        if (inFlight.current.get(bindingId) === started) inFlight.current.delete(bindingId);
        // Answered under a grant or subscription that has since moved: not this one's to say.
        if (current.current !== started) return;
        setPendingOf(({ [bindingId]: mine, ...others }) =>
          mine === started ? others : { ...others, ...(mine ? { [bindingId]: mine } : {}) },
        );
        setReportsOf((reports) => ({ ...reports, [bindingId]: { scope: started, report } }));
        reload();
      };
      send(bridge, binding).then(
        (answer) =>
          settle(answer.ok ? answer.report : { message: `Nothing changed: ${answer.error.message}`, failed: true }),
        (error: unknown) =>
          settle({
            message: `Could not confirm whether the ${name} took effect. ${unreachable(error)}. What is shown is read again; check it before trying again.`,
            failed: true,
          }),
      );
    },
    [bridge, reload],
  );

  const setEnabled = useCallback(
    ({ bindingId, revision }: Pick<TriggerSummaryView, "bindingId" | "revision">, name: TriggerAct) => {
      if (!support.manage) return;
      act(bindingId, name, async (bridge, binding) => {
        const params = { bindingId, revision, enabled: name === "resume", binding };
        const result = await bridge.setEnabled(name === "cancel" ? { ...params, cancel: true } : params);
        if (!result.ok) return result;
        return {
          ok: true,
          report:
            name === "cancel"
              ? cancelReport(result.result)
              : { message: name === "resume" ? "Resumed." : "Paused. Running work is left alone.", failed: false },
        };
      });
    },
    [act, support.manage],
  );

  const settleEffect = useCallback(
    (bindingId: string, { effectId }: Pick<TriggerEffectView, "effectId">, reason: string) => {
      if (!support.settle) return;
      act(bindingId, "stop", async (bridge, binding) => {
        const result = await bridge.settleEffect({ bindingId, effectId, reason, binding });
        return result.ok ? { ok: true, report: { message: stopReport(result.result), failed: false } } : result;
      });
    },
    [act, support.settle],
  );

  const listRead = !readable ? OFF : list?.scope === scope ? list.read : LOADING;
  const detailRead =
    !readable || selected === undefined
      ? OFF
      : detail?.scope === scope && detail.id === selected
        ? detail.read
        : LOADING;
  const pending = useMemo(
    () => new Set(Object.entries(pendingOf).flatMap(([id, at]) => (at === scope ? [id] : []))),
    [pendingOf, scope],
  );
  const reports = useMemo(
    () =>
      Object.fromEntries(
        Object.entries(reportsOf).flatMap(([id, { scope: at, report }]) => (at === scope ? [[id, report]] : [])),
      ) as Record<string, TriggerReport>,
    [reportsOf, scope],
  );
  const canManage = support.manage && bridge !== undefined;
  const canInspect = support.inspect && bridge !== undefined;
  const canSettle = support.settle && bridge !== undefined;
  return useMemo(
    () => ({
      list: listRead,
      detail: detailRead,
      canManage,
      canInspect,
      canSettle,
      pending,
      reports,
      reload,
      setEnabled,
      settleEffect,
    }),
    [listRead, detailRead, canManage, canInspect, canSettle, pending, reports, reload, setEnabled, settleEffect],
  );
}
