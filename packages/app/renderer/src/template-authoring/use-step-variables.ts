/**
 * The step a prompt template was opened from (#1380), read once per step and per scope: the
 * caller's draft of its workflow when there is one, else the published workflow. Nothing when the
 * step cannot be read, so the editor falls back to the documented context.
 *
 * A result belongs to the daemon target (its epoch) and the grant on it (its authority) it was read
 * under (#1525 review). A change to either drops what was shown and any read still in flight, and
 * the scope is checked again before the published fallback and before a result is shown. The
 * published workflow stands in only when there is no draft to read (none exists, or this daemon
 * has no draft reads); a draft read that is refused shows nothing, never the published file.
 */
import { useEffect, useState } from "react";
import { useAuthority } from "../chrome/use-connection.js";
import type { PromptStep } from "../route-table.js";
import { fromDocument, fromView, stepVariables } from "./step-variables.js";
import type { TemplateVariable } from "./variables.js";

const epochNow = (): number | undefined => window.orca.daemonConnection?.read().epoch;

function useDaemonEpoch(): number | undefined {
  const [epoch, setEpoch] = useState(epochNow);
  useEffect(() => {
    const off = window.orca.daemonConnection?.subscribe(() => setEpoch(epochNow()));
    setEpoch(epochNow());
    return off;
  }, []);
  return epoch;
}

export function useStepVariables(step: PromptStep | undefined): TemplateVariable[] | undefined {
  const epoch = useDaemonEpoch();
  const authority = useAuthority();
  const [state, setState] = useState<{ scope: string; variables: TemplateVariable[] } | undefined>(undefined);
  const scope = step ? JSON.stringify([step.workflowId, step.nodeId, epoch ?? null, authority ?? null]) : undefined;
  useEffect(() => {
    if (!step || scope === undefined) return;
    let live = true;
    // Still the same step, target and grant as when the read went out.
    const current = () => live && epochNow() === epoch && window.orca.connection.read().authority === authority;
    const show = (variables: TemplateVariable[]) => {
      if (current()) setState({ scope, variables });
    };
    void (async () => {
      const drafts = window.orca.workflowDrafts;
      const draftReads =
        drafts !== undefined && (window.orca.connection.read().methods ?? []).includes("workflowDrafts.get");
      if (draftReads) {
        const draft = await drafts.call("workflowDrafts.get", { workflowId: step.workflowId });
        if (!current()) return;
        // Refused: no draft and no published stand-in.
        if (!draft.ok) return show([]);
        if (draft.result.draft) return show(stepVariables(fromDocument(draft.result.draft.document), step.nodeId));
      }
      const published = await window.orca.workflows.get({ id: step.workflowId });
      if (!current()) return;
      show(published.ok ? stepVariables(fromView(published.result.workflow), step.nodeId) : []);
    })().catch(() => show([]));
    return () => {
      live = false;
    };
    // `scope` names the step, target and grant; `step` is a new object on every route read.
  }, [scope]);
  return state && state.scope === scope ? state.variables : undefined;
}
