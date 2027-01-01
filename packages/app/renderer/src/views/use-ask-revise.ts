/**
 * Ask the coordinator to revise (#1974): the person's message to the coordinator thread a view
 * belongs to, sent from the Views surface.
 *
 * **Bound to the connection the view was shown under**, as every choice on the surface is. The
 * press carries the binding of the revision on screen; nothing is sent unless that is this
 * window's own scope. The view's open comments are read again at the press, naming that same
 * connection (`expected`), so the message names what the daemon holds now, never a list from
 * another daemon or grant. The message itself goes as `coordinator.send` with the binding, and
 * the main process refuses it (`CONNECTION_STALE`) unless it is still current
 * (`main/ui-binding.ts`). An answer that lands after the connection moved is dropped unsaid.
 *
 * What it came to is said once against the view, and announced through the app's one announcer.
 * A message that went opens the thread in the docked panel, beside the view, where the
 * coordinator's answer arrives.
 */
import { useCallback, useEffect, useRef, useState } from "react";
import type { ProtocolError, UiViewFeedbackItem, UiViewSummary } from "@orrery/protocol";
import { useAnnounce } from "../a11y/announce-context.js";
import { readConnectionScope, useConnectionScope } from "../chrome/use-connection-scope.js";
import { coordinatorUrl } from "../route-table.js";
import { reviseMessage } from "./revise-model.js";
import { CONNECTION_STALE, readOn } from "./use-views.js";

export interface AskRevise {
  /** A message is on its way, for this connection. */
  sending: boolean;
  /** What the last ask about `viewId` came to, until the next one. */
  report: { viewId: string; message: string; failed: boolean } | undefined;
  /**
   * Ask about `view`, on revision `shown`, under `binding` (the read the revision came from).
   * `comments` says whether this daemon lets the person read the view's comments.
   */
  ask: (view: UiViewSummary, shown: number, binding: string, comments: boolean) => Promise<boolean>;
}

const STALE: ProtocolError = {
  code: CONNECTION_STALE,
  message: "The connection changed since this was shown. Nothing was sent; look again and ask if it still applies.",
};

export function useAskRevise(onOpen: (url: string) => void): AskRevise {
  const announce = useAnnounce();
  const scope = useConnectionScope();
  const current = useRef(scope);
  current.current = scope;
  const still = useCallback((at: string): boolean => current.current === at && readConnectionScope() === at, []);
  const [sendingOf, setSendingOf] = useState<string | undefined>(undefined);
  const [reportOf, setReportOf] = useState<
    { scope: string; viewId: string; message: string; failed: boolean } | undefined
  >(undefined);
  const mounted = useRef(true);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);
  const opener = useRef(onOpen);
  opener.current = onOpen;

  const ask = useCallback(
    async (view: UiViewSummary, shown: number, binding: string, comments: boolean): Promise<boolean> => {
      const at = current.current;
      const threadId = view.threadId;
      const ui = window.orrery.ui;
      const send = ui?.coordinator?.send;
      if (threadId === undefined || send === undefined) return false;
      const said = (message: string, failed: boolean): false => {
        setReportOf({ scope: at, viewId: view.id, message, failed });
        announce(message);
        return false;
      };
      /* Shown under another connection than this window is on: nothing is read or sent. */
      if (binding !== at) return said(`Not sent: ${STALE.message}`, true);
      setReportOf(undefined);
      setSendingOf(at);
      const done = (): boolean => {
        if (mounted.current) setSendingOf((before) => (before === at ? undefined : before));
        return mounted.current && still(at);
      };

      let feedback: readonly UiViewFeedbackItem[] | undefined;
      const list = ui?.feedback.list;
      if (comments && list !== undefined) {
        const read = readOn(await list({ viewId: view.id, open: true, expected: binding }), binding);
        if (!mounted.current || !still(at)) {
          done();
          return false;
        }
        if (!read.ok) {
          done();
          return said(`Not sent: could not read the view's comments (${read.error.message}).`, true);
        }
        feedback = read.result.feedback;
      }

      const text = reviseMessage(view, shown, feedback);
      const answer = await send({ threadId, text, binding });
      /* Answered after the daemon or the grant moved: not this screen's to say. */
      if (!done()) return false;
      if (!answer.ok) return said(`Not sent: ${answer.error.message}`, true);
      const message = answer.result.turnId
        ? `Asked the coordinator to revise ${view.title}.`
        : `Asked the coordinator to revise ${view.title}. No coordinator agent is answering yet; the message waits in the thread.`;
      setReportOf({ scope: at, viewId: view.id, message, failed: false });
      announce(message);
      opener.current(coordinatorUrl(threadId));
      return true;
    },
    [announce, still],
  );

  return {
    sending: sendingOf === scope,
    report: reportOf !== undefined && reportOf.scope === scope ? reportOf : undefined,
    ask,
  };
}
