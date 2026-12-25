/**
 * One cell's trials, in the docked panel (#2475): what each did, how it was graded and why, and the
 * way to its run.
 *
 * How a trial stopped and what it was graded are two lines and not one: a trial whose run succeeded
 * can fail its graders, and one that ran out of time fails without being graded at all. A grader
 * that does not decide says so, because its fail beside a passing trial otherwise reads as a
 * mistake. A judge's grade names the agent that gave it.
 */
import type { JSX } from "react";
import type { EvalTrialView } from "@orrery/protocol";
import { runUrl } from "../route-table.js";
import { Button, Duration, MachineText, StateView, Text, textClass } from "../ui/index.js";
import type { CellRef } from "./case-grid.js";
import { VerdictMark } from "./eval-mark.js";
import { trialCostWords, trialEndWords, trialMark, type TrialRef } from "./evals-model.js";
import { useCellTrials } from "./use-evals.js";

export interface TrialsPanelProps {
  experimentId: string;
  cell: CellRef;
  live: boolean;
  onOpen: (url: string) => void;
  /** Absent where there is no second trial of this case to put beside one. A trial that has not
      started has nothing to compare, so it does not offer it. */
  onCompare?: ((trial: TrialRef) => void) | undefined;
}

export function TrialsPanel({ experimentId, cell, live, onOpen, onCompare }: TrialsPanelProps): JSX.Element {
  const { state, reload } = useCellTrials(experimentId, cell.caseId, cell.variantId, live);
  if (state.phase === "loading") {
    return live ? (
      <StateView kind="loading" title="Loading the trials" />
    ) : (
      <StateView kind="disconnected" title="No daemon is answering" body="These trials are read when it answers." />
    );
  }
  if (state.phase === "error") {
    return (
      <StateView
        kind="error"
        title="Could not read the trials"
        body={state.error.message}
        action={{ label: "Try again", onClick: reload }}
      />
    );
  }
  return (
    <div className="orrery-evals__trials">
      <header>
        <Text style="heading" as="h2">
          {cell.caseId}
        </Text>
        <p className={textClass("caption")}>
          Version <MachineText text={cell.variantId} />
        </p>
      </header>
      <ol className="orrery-evals__trial-list">
        {state.value.trials.map((trial) => (
          <li key={trial.trialId} className="orrery-evals__trial">
            <div className="orrery-evals__line">
              <h3 className={textClass("label-strong")}>{`Repeat ${trial.repeat}`}</h3>
              <span className={textClass("label")}>
                <VerdictMark mark={trialMark(trial)} />
              </span>
            </div>
            <TrialFacts trial={trial} />
            <Grades trial={trial} />
            <div className="orrery-evals__actions">
              {trial.runId !== undefined && (
                <Button size="sm" onClick={() => onOpen(runUrl(trial.runId!))}>
                  Open run
                </Button>
              )}
              {trial.runId !== undefined && onCompare !== undefined && (
                <Button
                  size="sm"
                  tone="ghost"
                  onClick={() => onCompare({ variantId: trial.variantId, repeat: trial.repeat })}
                >
                  Compare…
                </Button>
              )}
            </div>
          </li>
        ))}
      </ol>
    </div>
  );
}

/** How it stopped, how long it took, what it cost, and the daemon's reason when there is one. */
export function TrialFacts({ trial }: { trial: EvalTrialView }): JSX.Element {
  const running = trial.status === undefined && trial.startedAt !== undefined;
  return (
    <>
      <p className={`orrery-evals__facts ${textClass("caption")}`}>
        {trialEndWords(trial)}
        {trial.durationMs !== undefined && (
          <>
            {" · "}
            <Duration ms={trial.durationMs} />
          </>
        )}
        {trial.status !== undefined && trial.runId !== undefined && ` · ${trialCostWords(trial.usage)}`}
        {running && trial.runId === undefined && " · its run is not recorded yet"}
      </p>
      {trial.reason !== undefined && <p className={`orrery-evals__reason ${textClass("label")}`}>{trial.reason}</p>}
    </>
  );
}

export type TrialGrade = EvalTrialView["grades"][number];

function Grades({ trial }: { trial: EvalTrialView }): JSX.Element | null {
  if (trial.grades.length === 0) return null;
  return (
    <ul className="orrery-evals__grades" aria-label={`Grades of repeat ${trial.repeat}`}>
      {trial.grades.map((grade) => (
        <li key={grade.graderId}>
          <div className={`orrery-evals__line ${textClass("label")}`}>
            <MachineText text={grade.graderId} />
            <GradeWords grade={grade} />
          </div>
          <GradeReason grade={grade} />
        </li>
      ))}
    </ul>
  );
}

export function GradeWords({ grade }: { grade: TrialGrade }): JSX.Element {
  return (
    <>
      <VerdictMark mark={grade.verdict} />
      <span className={textClass("caption")}>
        {[
          ...(grade.score === undefined ? [] : [`score ${grade.score.toFixed(2)}`]),
          ...(grade.required ? [] : ["does not decide"]),
        ].join(" · ")}
      </span>
    </>
  );
}

export function GradeReason({ grade }: { grade: TrialGrade }): JSX.Element {
  return (
    <>
      <p className={`orrery-evals__reason ${textClass("label")}`}>
        {grade.reason ?? "The reason is not shown: your access does not include reading artifacts."}
      </p>
      {grade.judge !== undefined && (
        <p className={`orrery-evals__facts ${textClass("caption")}`}>
          Judged by <MachineText text={grade.judge.agentId} />
          {grade.judge.model !== undefined && (
            <>
              {" with "}
              <MachineText text={grade.judge.model} />
            </>
          )}
        </p>
      )}
    </>
  );
}
