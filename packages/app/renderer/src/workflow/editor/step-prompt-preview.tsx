/**
 * The prompt an agent step sends (#1380): read from a dry run of this draft, never rendered here,
 * so what the inspector shows is exactly the prompt the dry run recorded for the step, with the
 * instruction paragraph and deliverables block the engine appends.
 *
 * A dry run returns its rendered prompts to the caller only (protocol 2.32), so the preview lasts
 * as long as the editor keeps that answer. Steps inside a nested graph run as child runs; their
 * prompts are in the dry run panel.
 */
import type { JSX } from "react";
import type { WorkflowDraftDryRunResult } from "@orrery/protocol";
import { Button, Text, Well, counted } from "../../ui/index.js";

type Prompts = NonNullable<WorkflowDraftDryRunResult["simulatedPrompts"]>;

export interface StepPrompts {
  /** The prompts the root run of the shown dry run sent, in order. */
  prompts: Prompts["prompts"];
  /** Prompts left out by the dry run's bound, anywhere in the tree. */
  omitted: number;
  /** The draft moved on since the dry run. */
  stale: boolean;
}

/** What the inspector needs to show one step's prompt and to ask for one. */
export interface StepPromptSource {
  /** The latest dry run's root prompts, when one is shown and is for the top-level graph. */
  prompts: StepPrompts | undefined;
  busy: boolean;
  /** Runs a dry run of this draft revision, with the fixtures last used (none at first). */
  onPreview: () => void;
  /** Why no dry run can run now (unpublishable draft errors), when one cannot. */
  disabledReason?: string | undefined;
}

/** The root prompts of a dry run answer, as the inspector reads them. */
export function stepPrompts(result: WorkflowDraftDryRunResult | undefined, revision: number): StepPrompts | undefined {
  if (!result?.simulatedPrompts) return undefined;
  return {
    prompts: result.simulatedPrompts.prompts.filter((entry) => entry.runId === result.runId),
    omitted: result.simulatedPrompts.omitted,
    stale: result.run.dryRun?.draftRevision !== revision,
  };
}

export function StepPromptPreview({ nodeId, source }: { nodeId: string; source: StepPromptSource }): JSX.Element {
  const visits = source.prompts?.prompts.filter((entry) => entry.nodeId === nodeId) ?? [];
  const first = visits[0];
  const caption =
    source.prompts === undefined
      ? "Run a dry run to see the exact prompt this step sends, with what the engine appends. No agent is called."
      : first === undefined
        ? source.prompts.omitted > 0
          ? "The dry run's prompts reached their size bound before this step."
          : "The dry run did not reach this step."
        : `From the dry run of this draft${source.prompts.stale ? ", before the latest edits" : ""}. No agent was called.${
            visits.length > 1 ? ` This is the first of ${counted(visits.length, "visit")}.` : ""
          }${first.truncated ? " Cut short at the dry run's size bound." : ""}`;
  return (
    <div className="orrery-inspector__step-prompt">
      <div className="orrery-inspector__group">Prompt this step sends</div>
      <Text style="caption">{caption}</Text>
      {first !== undefined && (
        <Well style="mono-body" label={`Prompt for ${nodeId}`}>
          {first.text}
        </Well>
      )}
      <div className="orrery-wfedit__row">
        <Button
          size="sm"
          onClick={source.onPreview}
          disabled={source.busy || source.disabledReason !== undefined}
          {...(source.disabledReason !== undefined ? { disabledReason: source.disabledReason } : {})}
        >
          {source.prompts === undefined || source.prompts.stale ? "Preview with a dry run" : "Run the dry run again"}
        </Button>
      </div>
    </div>
  );
}
