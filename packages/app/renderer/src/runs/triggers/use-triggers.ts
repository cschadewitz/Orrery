/**
 * Reading feedback triggers for the Runs surface's Triggers view (#1852), and pausing or resuming
 * one.
 *
 * - **Read on an event, never on a timer.** `triggers.list` when the view opens, `triggers.get` for
 *   the binding a person selects, both again when the daemon says a trigger changed
 *   (`triggers.changed`), when the subscription or the app's grant moves, and after a pause or
 *   resume answers. Each read says when the daemon answered (`asOf`).
 * - **What one grant read is never shown under another** (#882, as `use-memory-review.ts` does):
 *   every read and answer is stamped with the grant and subscription it ran under, hidden in the
 *   very render either moves, and a late answer under the old one is dropped.
 * - **A pause is a plain button.** It is taken back by resume (rule 17), and the daemon keeps the
 *   binding store's rules: an enrolling binding, or one suspended over its profile, is refused and
 *   the refusal is said beside the control.
 */
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { TriggersGetResult, TriggersListResult } from "@orrery/protocol";
import { useAuthority, useConnection, useSubscriptionGeneration } from "../../chrome/use-connection.js";
import { useNotifications } from "../../notifications-context.js";
import { triggersSupport } from "./trigger-model.js";

export type TriggersRead<T> =
  { phase: "off" } | { phase: "loading" } | { phase: "error"; message: string } | { phase: "ready"; value: T };

export interface Triggers {
  list: TriggersRead<TriggersListResult>;
  detail: TriggersRead<TriggersGetResult>;
  /** Whether this daemon takes pause and resume from this app. */
  canManage: boolean;
  /** A pause or resume in flight, by binding. */
  pending: string | undefined;
  /** The last pause or resume's outcome, said once beside the binding it was about. */
  report: { bindingId: string; message: string; failed: boolean } | undefined;
  reload: () => void;
  setEnabled: (bindingId: string, enabled: boolean) => void;
}

const OFF = { phase: "off" } as const;
const LOADING = { phase: "loading" } as const;

const failure = (error: { code: string; message: string }) => ({
  phase: "error" as const,
  message: `${error.code}: ${error.message}`,
});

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
  const [list, setList] = useState<{ scope: string; read: TriggersRead<TriggersListResult> }>();
  const [detail, setDetail] = useState<{ scope: string; id: string; read: TriggersRead<TriggersGetResult> }>();
  const [pendingOf, setPendingOf] = useState<{ scope: string; id: string }>();
  const [reportOf, setReportOf] = useState<{ scope: string; report: NonNullable<Triggers["report"]> }>();
  const reload = useCallback(() => setAttempt((n) => n + 1), []);

  useEffect(() => {
    if (!readable) return;
    let live = true;
    void bridge.list().then((result) => {
      if (!live || current.current !== scope) return;
      setList({ scope, read: result.ok ? { phase: "ready", value: result.result } : failure(result.error) });
    });
    return () => {
      live = false;
    };
  }, [readable, bridge, attempt, scope]);

  useEffect(() => {
    if (!readable || selected === undefined) return;
    let live = true;
    void bridge.get({ bindingId: selected }).then((result) => {
      if (!live || current.current !== scope) return;
      setDetail({
        scope,
        id: selected,
        read: result.ok ? { phase: "ready", value: result.result } : failure(result.error),
      });
    });
    return () => {
      live = false;
    };
  }, [readable, bridge, attempt, scope, selected]);

  useEffect(() => (readable ? stream.on("triggers.changed", () => reload()) : undefined), [readable, stream, reload]);

  const setEnabled = useCallback(
    (bindingId: string, enabled: boolean) => {
      if (!bridge || !support.manage) return;
      const started = current.current;
      setPendingOf({ scope: started, id: bindingId });
      void bridge.setEnabled({ bindingId, enabled }).then((result) => {
        // Answered under a grant or subscription that has since moved: not this one's to say.
        if (current.current !== started) return;
        setPendingOf(undefined);
        setReportOf({
          scope: started,
          report: result.ok
            ? { bindingId, message: enabled ? "Resumed." : "Paused. Running work is left alone.", failed: false }
            : { bindingId, message: `Nothing changed: ${result.error.message}`, failed: true },
        });
        reload();
      });
    },
    [bridge, support.manage, reload],
  );

  const listRead = !readable ? OFF : list?.scope === scope ? list.read : LOADING;
  const detailRead =
    !readable || selected === undefined
      ? OFF
      : detail?.scope === scope && detail.id === selected
        ? detail.read
        : LOADING;
  const pending = pendingOf?.scope === scope ? pendingOf.id : undefined;
  const report = reportOf?.scope === scope ? reportOf.report : undefined;
  const canManage = support.manage && bridge !== undefined;
  return useMemo(
    () => ({ list: listRead, detail: detailRead, canManage, pending, report, reload, setEnabled }),
    [listRead, detailRead, canManage, pending, report, reload, setEnabled],
  );
}
