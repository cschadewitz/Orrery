/**
 * The feedback triggers that ask for a person, for Attention (#1852, incubating flag
 * `feedback-triggers`): bindings that are suspended, and the lanes that are held or uncertain.
 *
 * `triggers.list` says which bindings have any (every page of it); `triggers.get` is read only for
 * a binding whose counts name a held or uncertain lane, and only for those lanes, to say which pull
 * requests they are. Read when the surface opens, on `triggers.changed`, and when the grant or
 * subscription moves. Bound to the grant it was read under (#882), as `use-memory-review.ts` is: a
 * late answer under an old one is dropped, whether it is an answer, a refusal or a rejection.
 *
 * Every read settles. A list the daemon refuses, or a bridge call for it that rejects, is the
 * section's failure, with Try again. A detail that is refused or rejects is that one binding's
 * failure: the other bindings' details are still shown, and the next `triggers.changed` reads all
 * of them again.
 */
import { useCallback, useEffect, useRef, useState } from "react";
import { triggerAttention, type TriggerDetailView, type TriggerSummaryView } from "@orrery/protocol";
import type { OrreryBridge } from "../../../src/bridge.js";
import { useAuthority, useConnection, useSubscriptionGeneration } from "../chrome/use-connection.js";
import { useNotifications } from "../notifications-context.js";
import { triggersSupport } from "../runs/triggers/trigger-model.js";
import { readList, unreachable } from "../runs/triggers/use-triggers.js";

export interface TriggerAttentionItem {
  summary: TriggerSummaryView;
  /** For a binding with held or uncertain lanes: its detail, or why it could not be read. */
  detail?: { ok: true; view: TriggerDetailView } | { ok: false; message: string };
}

export type TriggerAttentionState =
  | { phase: "off" }
  | { phase: "loading" }
  | { phase: "error"; message: string }
  | { phase: "ready"; items: TriggerAttentionItem[]; asOf: string };

const OFF: TriggerAttentionState = { phase: "off" };
const LOADING: TriggerAttentionState = { phase: "loading" };

/** One binding's held and uncertain lanes, or why they could not be read. Never rejects. */
async function attentionDetail(
  bridge: NonNullable<OrreryBridge["triggers"]>,
  bindingId: string,
  binding: string,
): Promise<NonNullable<TriggerAttentionItem["detail"]>> {
  try {
    // With the list's binding: the main process refuses a detail from another daemon or grant.
    const got = await bridge.get({ bindingId, laneStates: ["held", "uncertain"], binding });
    return got.ok
      ? { ok: true, view: got.result.trigger }
      : { ok: false, message: `${got.error.code}: ${got.error.message}` };
  } catch (error) {
    return { ok: false, message: unreachable(error) };
  }
}

const asksForPerson = (summary: TriggerSummaryView): boolean => {
  const { suspended, held, uncertain } = triggerAttention(summary);
  return suspended || held + uncertain > 0;
};

export function useTriggerAttention(): { state: TriggerAttentionState; reload: () => void } {
  const connection = useConnection();
  const generation = useSubscriptionGeneration();
  const authority = useAuthority();
  const stream = useNotifications();
  const bridge = window.orrery.triggers;
  const readable = triggersSupport(connection.methods).read && bridge !== undefined;
  const scope = `${authority ?? "refused"}#${generation}`;
  const current = useRef(scope);
  current.current = scope;

  const [read, setRead] = useState<{ scope: string; state: TriggerAttentionState }>();
  const [attempt, setAttempt] = useState(0);
  const reload = useCallback(() => setAttempt((n) => n + 1), []);

  useEffect(() => {
    if (!readable) return;
    let live = true;
    const settle = (state: TriggerAttentionState): void => {
      if (live && current.current === scope) setRead({ scope, state });
    };
    void (async () => {
      let listed;
      try {
        listed = await readList(bridge);
      } catch (error) {
        return settle({ phase: "error", message: unreachable(error) });
      }
      if (!listed.ok) return settle({ phase: "error", message: `${listed.error.code}: ${listed.error.message}` });
      const { triggers, asOf, binding } = listed.result;
      // Each detail settles on its own (`attentionDetail` never rejects), so one binding's failure
      // is that binding's alone.
      const items = await Promise.all(
        triggers.filter(asksForPerson).map(async (summary): Promise<TriggerAttentionItem> => {
          const { held, uncertain } = triggerAttention(summary);
          if (held + uncertain === 0) return { summary };
          return { summary, detail: await attentionDetail(bridge, summary.bindingId, binding) };
        }),
      );
      settle({ phase: "ready", items, asOf });
    })();
    return () => {
      live = false;
    };
  }, [readable, bridge, attempt, scope]);

  useEffect(() => (readable ? stream.on("triggers.changed", () => reload()) : undefined), [readable, stream, reload]);

  const state = !readable ? OFF : read?.scope === scope ? read.state : LOADING;
  return { state, reload };
}
