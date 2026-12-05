/**
 * The step a prompt template was opened from (#1380), read once per step and per scope: the
 * caller's draft of its workflow when there is one, else the published workflow. Nothing when the
 * step cannot be read, so the editor falls back to the documented context.
 *
 * A result belongs to the daemon target (its epoch) and the grant on it (its authority) it was read
 * under (#1525 review). A change to either drops what was shown and any read still in flight, and
 * the scope is checked again before the published fallback and before a result is shown. The
 * published workflow stands in only when there is no draft to read (none exists, or this live,
 * granted daemon offers no draft reads); a draft read that is refused shows nothing, never the
 * published file. While the connection is down, refused or in its handshake, nothing is read.
 */
import { useEffect, useState } from "react";
import type { PromptStep } from "../route-table.js";
import { fromDocument, fromView, stepVariables } from "./step-variables.js";
import type { TemplateVariable } from "./variables.js";

const epochNow = (): number | undefined => window.orrery.daemonConnection?.read().epoch;

/**
 * The grant reads may go out under: a live connection with a granted authority. Absent while the
 * connection is down, refused or still in its handshake, so nothing is read or shown then.
 */
function liveGrant(): number | undefined {
  const connection = window.orrery.connection.read();
  return connection.state === "live" ? connection.authority : undefined;
}

function useLiveGrant(): number | undefined {
  const [grant, setGrant] = useState(liveGrant);
  useEffect(() => {
    const off = window.orrery.connection.subscribe(() => setGrant(liveGrant()));
    setGrant(liveGrant());
    return off;
  }, []);
  return grant;
}

function useDaemonEpoch(): number | undefined {
  const [epoch, setEpoch] = useState(epochNow);
  useEffect(() => {
    const off = window.orrery.daemonConnection?.subscribe(() => setEpoch(epochNow()));
    setEpoch(epochNow());
    return off;
  }, []);
  return epoch;
}

export function useStepVariables(step: PromptStep | undefined): TemplateVariable[] | undefined {
  const epoch = useDaemonEpoch();
  const authority = useLiveGrant();
  const [state, setState] = useState<{ scope: string; variables: TemplateVariable[] } | undefined>(undefined);
  const scope = step ? JSON.stringify([step.workflowId, step.nodeId, epoch ?? null, authority ?? null]) : undefined;
  useEffect(() => {
    // Nothing is read, and nothing shown, until the connection is live and granted.
    if (!step || scope === undefined || authority === undefined) return;
    let live = true;
    // Still the same step, target and grant as when the read went out.
    const current = () => live && epochNow() === epoch && liveGrant() === authority;
    const show = (variables: TemplateVariable[]) => {
      if (current()) setState({ scope, variables });
    };
    void (async () => {
      // Checked once more before the first read goes out, on either path.
      if (!current()) return;
      const drafts = window.orrery.workflowDrafts;
      // A live daemon says what it offers; with no list, support is unknown, so nothing is read.
      const methods = window.orrery.connection.read().methods;
      if (methods === undefined) return;
      const draftReads = drafts !== undefined && methods.includes("workflowDrafts.get");
      if (draftReads) {
        const draft = await drafts.call("workflowDrafts.get", { workflowId: step.workflowId });
        if (!current()) return;
        // Refused: no draft and no published stand-in.
        if (!draft.ok) return show([]);
        if (draft.result.draft) return show(stepVariables(fromDocument(draft.result.draft.document), step.nodeId));
      }
      const published = await window.orrery.workflows.get({ id: step.workflowId });
      if (!current()) return;
      show(published.ok ? stepVariables(fromView(published.result.workflow), step.nodeId) : []);
    })().catch(() => show([]));
    return () => {
      live = false;
    };
    // `scope` names the step, target and grant; `step` is a new object on every route read.
  }, [scope]);
  return authority !== undefined && state && state.scope === scope ? state.variables : undefined;
}
