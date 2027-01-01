/**
 * Runs whose gate was answered and which still wait for a person: after the app or its daemon
 * restarts, a run goes on only when someone resumes it (docs/live-input-continuity.md), so the
 * daemon keeps the answer and says so (#2598). The card is gone with the ask, so this row stands
 * in its place until the run moves.
 */
import { useLayoutEffect, useRef, type JSX } from "react";
import type { ProtocolError } from "@orrery/protocol";
import { Button, ObjectId, Text } from "../ui/index.js";

/** A run the daemon will not take further until it is resumed, with the step whose ask was answered. */
export interface AnsweredRun {
  runId: string;
  stepRunId: string;
  requestId: string;
  runName: string;
}

/** Whether a refused `inputs.answer` recorded the answer all the same, and only the run's progress is missing. */
export function answerRecorded(response: { ok: boolean; error?: ProtocolError }, requestId: string): boolean {
  const details = response.ok ? undefined : response.error?.details;
  return details?.["answerRecorded"] === true && details["requestId"] === requestId;
}

export interface AnsweredRunRowProps {
  run: AnsweredRun;
  pending: boolean;
  /** Why nothing can be written now, when it cannot. */
  cannotWrite?: string | undefined;
  /** What the last resume was refused with, where nothing else on the surface says it. */
  outcome?: string | undefined;
  onResume: () => void;
}
export function AnsweredRunRow({ run, pending, cannotWrite, outcome, onResume }: AnsweredRunRowProps): JSX.Element {
  const row = useRef<HTMLDivElement>(null);
  // The row goes once the run moves. If its button held focus, the region it stood in takes it.
  useLayoutEffect(() => {
    const element = row.current;
    const region = element?.parentElement?.closest<HTMLElement>("[tabindex]");
    return () => {
      if (element?.contains(document.activeElement)) region?.focus();
    };
  }, []);
  const disabledReason = cannotWrite ?? (pending ? "The run is being resumed." : undefined);
  return (
    <div ref={row} className="orrery-attn__answered" role="group" aria-label={`Answered, ${run.runName}`}>
      <ObjectId id={run.runId} kind="run" name={run.runName} />
      <Text style="caption">Your answer is saved. The run goes on when you resume it.</Text>
      <Button
        tone="primary"
        size="sm"
        onClick={onResume}
        disabled={disabledReason !== undefined}
        {...(disabledReason === undefined ? {} : { disabledReason })}
      >
        Resume run
      </Button>
      {outcome !== undefined && <Text style="caption">{outcome}</Text>}
    </div>
  );
}
