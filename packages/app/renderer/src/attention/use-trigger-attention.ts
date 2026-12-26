/**
 * The feedback triggers that ask for a person, for Attention (#1852, experimental flag
 * `feedback-triggers`): bindings that are suspended, the lanes that are held or uncertain, and the
 * lanes still publishing with an effect left open (#2152; the lane carries a reason then).
 *
 * `triggers.list` says which bindings may have any (every page of it); `triggers.get` is read only
 * for a binding whose counts name a held, uncertain or publishing lane, and only for those lanes,
 * to say which pull requests they are. The counts do not say whether a publishing lane has an open
 * effect, so a binding whose only such lanes turn out not to have one is not listed. Read when the surface opens, on `triggers.changed`, and when the grant or
 * subscription moves. Bound to the grant it was read under (#882), as `use-memory-review.ts` is: a
 * late answer under an old one is dropped, whether it is an answer, a refusal or a rejection.
 *
 * Every read settles. A list the daemon refuses, or a bridge call for it that rejects, is the
 * section's failure, with Try again. A detail that is refused or rejects is that one binding's
 * failure: the other bindings' details are still shown, and the next `triggers.changed` reads all
 * of them again.
 */
import { useCallback, useEffect, useRef, useState } from "react";
import { TRIGGER_LANES_MAX, triggerAttention, type TriggerDetailView, type TriggerSummaryView } from "@orrery/protocol";
import type { OrreryBridge } from "../../../src/bridge.js";
import { useAuthority, useConnection, useSubscriptionGeneration } from "../chrome/use-connection.js";
import { useNotifications } from "../notifications-context.js";
import { attentionLanes, triggersSupport } from "../runs/triggers/trigger-model.js";
import { readList, unreachable } from "../runs/triggers/use-triggers.js";

export interface TriggerAttentionItem {
  summary: TriggerSummaryView;
  /**
   * For a binding with held, uncertain or publishing lanes: its detail, or why it could not be
   * read. `partial`: not every page of its lanes was read.
   */
  detail?: { ok: true; view: TriggerDetailView; partial?: boolean } | { ok: false; message: string };
}

export type TriggerAttentionState =
  | { phase: "off" }
  | { phase: "loading" }
  | { phase: "error"; message: string }
  | { phase: "ready"; items: TriggerAttentionItem[]; asOf: string };

const OFF: TriggerAttentionState = { phase: "off" };
const LOADING: TriggerAttentionState = { phase: "loading" };

/** Lane pages read for one binding's attention, at most: past it the detail says it is partial. */
export const ATTENTION_LANE_PAGES_MAX = 5;

/**
 * One binding's held, uncertain and publishing lanes, or why they could not be read. Never
 * rejects. Every page is read (up to `ATTENTION_LANE_PAGES_MAX`), because which publishing lanes
 * ask for a person is known only from their detail: one on a later page is never dropped for a
 * first page of ordinary ones. A page that fails fails the detail; pages left unread say so
 * (`partial`).
 */
async function attentionDetail(
  bridge: NonNullable<OrreryBridge["triggers"]>,
  bindingId: string,
  binding: string,
): Promise<NonNullable<TriggerAttentionItem["detail"]>> {
  try {
    let view: TriggerDetailView | undefined;
    let cursor: number | undefined;
    for (let page = 0; page < ATTENTION_LANE_PAGES_MAX; page++) {
      // With the list's binding: the main process refuses a detail from another daemon or grant.
      const got = await bridge.get({
        bindingId,
        laneStates: ["held", "uncertain", "publishing"],
        laneLimit: TRIGGER_LANES_MAX,
        ...(cursor !== undefined ? { laneCursor: cursor } : {}),
        binding,
      });
      if (!got.ok) return { ok: false, message: `${got.error.code}: ${got.error.message}` };
      const read = got.result.trigger;
      view = view ? { ...read, laneViews: [...view.laneViews, ...read.laneViews] } : read;
      cursor = read.nextLaneCursor;
      if (cursor === undefined) return { ok: true, view };
    }
    return { ok: true, view: view!, partial: true };
  } catch (error) {
    return { ok: false, message: unreachable(error) };
  }
}

/** Lanes whose detail is read: held and uncertain ones, and publishing ones that may have an open effect. */
const lanesToRead = (summary: TriggerSummaryView): number => {
  const { held, uncertain } = triggerAttention(summary);
  return held + uncertain + (summary.lanes.publishing ?? 0);
};

const mayAskForPerson = (summary: TriggerSummaryView): boolean =>
  triggerAttention(summary).suspended || lanesToRead(summary) > 0;

/** Whether an item still asks for a person once its detail is read. */
const asksForPerson = (item: TriggerAttentionItem): boolean =>
  item.summary.state === "suspended" ||
  !item.detail?.ok ||
  item.detail.partial === true ||
  attentionLanes(item.detail.view).length > 0;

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
        triggers.filter(mayAskForPerson).map(async (summary): Promise<TriggerAttentionItem> => {
          if (lanesToRead(summary) === 0) return { summary };
          return { summary, detail: await attentionDetail(bridge, summary.bindingId, binding) };
        }),
      );
      settle({ phase: "ready", items: items.filter(asksForPerson), asOf });
    })();
    return () => {
      live = false;
    };
  }, [readable, bridge, attempt, scope]);

  useEffect(() => (readable ? stream.on("triggers.changed", () => reload()) : undefined), [readable, stream, reload]);

  const state = !readable ? OFF : read?.scope === scope ? read.state : LOADING;
  return { state, reload };
}
