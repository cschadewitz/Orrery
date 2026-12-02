/**
 * The step a prompt template was opened from (#1380), read once per step: the caller's draft of
 * its workflow when there is one, else the published workflow. Nothing when the step cannot be
 * read, so the editor falls back to the documented context.
 */
import { useEffect, useState } from "react";
import type { PromptStep } from "../route-table.js";
import { fromDocument, fromView, stepVariables } from "./step-variables.js";
import type { TemplateVariable } from "./variables.js";

export function useStepVariables(step: PromptStep | undefined): TemplateVariable[] | undefined {
  const [state, setState] = useState<{ key: string; variables: TemplateVariable[] } | undefined>(undefined);
  const key = step ? `${step.workflowId}\u0000${step.nodeId}` : undefined;
  useEffect(() => {
    if (!step || key === undefined) return;
    let live = true;
    void (async () => {
      const drafts = window.orca.workflowDrafts;
      const draft = drafts ? await drafts.call("workflowDrafts.get", { workflowId: step.workflowId }) : undefined;
      if (!live) return;
      if (draft?.ok && draft.result.draft) {
        setState({ key, variables: stepVariables(fromDocument(draft.result.draft.document), step.nodeId) });
        return;
      }
      const published = await window.orca.workflows.get({ id: step.workflowId });
      if (!live) return;
      setState({ key, variables: published.ok ? stepVariables(fromView(published.result.workflow), step.nodeId) : [] });
    })().catch(() => {
      if (live) setState({ key, variables: [] });
    });
    return () => {
      live = false;
    };
    // `key` names the step; `step` is a new object on every route read.
  }, [key]);
  return state && state.key === key ? state.variables : undefined;
}
