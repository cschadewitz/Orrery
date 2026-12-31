/**
 * Two trials of one case, side by side (#2475): the same question put to two versions, or to one
 * version twice.
 *
 * Each side chooses its version and its repeat. Under them, a row for each grader with what it said
 * of either, marked in words where the two differ; then one artifact at a time as each run left it,
 * because what a grade is about is usually easier to see than to read a reason for.
 */
import { useEffect, useId, useRef, useState, type JSX } from "react";
import type { EvalTrialView } from "@orrery/protocol";
import { useArtifactBody, useArtifactsList } from "../artifacts/use-artifacts.js";
import { runUrl } from "../route-table.js";
import { Button, MachineText, Menu, Text, Well, textClass, type MenuItem } from "../ui/index.js";
import { VerdictMark } from "./eval-mark.js";
import { graderRows, trialMark, type TrialRef } from "./evals-model.js";
import { GradeReason, GradeWords, TrialFacts } from "./trials-panel.js";
import { useCellTrials, type Reading } from "./use-evals.js";

export interface CompareTrialsProps {
  experimentId: string;
  caseId: string;
  variants: readonly string[];
  repeats: number;
  sides: readonly [TrialRef, TrialRef];
  live: boolean;
  onChange: (sides: readonly [TrialRef, TrialRef]) => void;
  onOpen: (url: string) => void;
  onClose: () => void;
}

interface Side {
  ref: TrialRef;
  reading: Reading<unknown>;
  trial: EvalTrialView | undefined;
}

export function CompareTrials(props: CompareTrialsProps): JSX.Element {
  const { experimentId, caseId, sides, live, onChange, onClose } = props;
  const left = useSide(experimentId, caseId, sides[0], live);
  const right = useSide(experimentId, caseId, sides[1], live);
  const heading = useRef<HTMLElement>(null);
  useEffect(() => heading.current?.focus(), []);
  const graders = graderRows(left.trial, right.trial);
  const titleId = useId();

  return (
    <section ref={heading} className="orrery-evals__compare" aria-labelledby={titleId} tabIndex={-1}>
      <div className="orrery-evals__title">
        <Text style="title" as="h1" id={titleId}>
          {`Two trials of ${caseId}`}
        </Text>
        <span className="orrery-spacer" />
        <Button onClick={onClose}>Stop comparing</Button>
      </div>
      <div className="orrery-evals__sides">
        <SideHead {...props} name="First trial" side={left} onChoose={(ref) => onChange([ref, sides[1]])} />
        <SideHead {...props} name="Second trial" side={right} onChoose={(ref) => onChange([sides[0], ref])} />
      </div>
      {graders.map((graderId) => {
        const [a, b] = [left, right].map((side) => side.trial?.grades.find((grade) => grade.graderId === graderId));
        const differ = a?.verdict !== b?.verdict;
        return (
          <section key={graderId} aria-label={`Grader ${graderId}`}>
            <h2 className="orrery-evals__line">
              <MachineText text={graderId} />
              <span className={textClass("caption")}>{differ ? "They differ" : "The same answer"}</span>
            </h2>
            <div className="orrery-evals__sides">
              {[a, b].map((grade, at) =>
                grade === undefined ? (
                  <p key={at} className={`orrery-evals__facts ${textClass("caption")}`}>
                    No grade from it here.
                  </p>
                ) : (
                  <div key={at}>
                    <div className={`orrery-evals__line ${textClass("label")}`}>
                      <GradeWords grade={grade} />
                    </div>
                    <GradeReason grade={grade} />
                  </div>
                ),
              )}
            </div>
          </section>
        );
      })}
      {left.trial?.runId !== undefined && right.trial?.runId !== undefined && (
        <Artifacts key={`${left.trial.runId}/${right.trial.runId}`} runs={[left.trial.runId, right.trial.runId]} />
      )}
    </section>
  );
}

function SideHead({
  name,
  side,
  variants,
  repeats,
  live,
  onOpen,
  onChoose,
}: CompareTrialsProps & { name: string; side: Side; onChoose: (ref: TrialRef) => void }): JSX.Element {
  return (
    <section aria-label={name}>
      <div className="orrery-evals__line">
        <Choice
          label={`${name}: version`}
          value={side.ref.variantId}
          options={variants}
          onChoose={(variantId) => onChoose({ ...side.ref, variantId })}
        />
        <Choice
          label={`${name}: repeat`}
          value={`Repeat ${side.ref.repeat}`}
          options={Array.from({ length: repeats }, (_, index) => `Repeat ${index + 1}`)}
          onChoose={(_, index) => onChoose({ ...side.ref, repeat: index + 1 })}
        />
      </div>
      {side.trial !== undefined ? (
        <>
          <p className={textClass("label")}>
            <VerdictMark mark={trialMark(side.trial)} />
          </p>
          <TrialFacts trial={side.trial} />
          {side.trial.runId !== undefined && (
            <Button size="sm" onClick={() => onOpen(runUrl(side.trial!.runId!))}>
              Open run
            </Button>
          )}
        </>
      ) : (
        <p className={textClass("label")} role="status">
          {side.reading.phase === "error"
            ? `Could not read this trial: ${side.reading.error.message}`
            : side.reading.phase === "ready"
              ? "The daemon has no such trial."
              : live
                ? "Reading the trial…"
                : "Read when the daemon answers."}
        </p>
      )}
    </section>
  );
}

function useSide(experimentId: string, caseId: string, ref: TrialRef, live: boolean): Side {
  const { state } = useCellTrials(experimentId, caseId, ref.variantId, live);
  return {
    ref,
    reading: state,
    trial: state.phase === "ready" ? state.value.trials.find((trial) => trial.repeat === ref.repeat) : undefined,
  };
}

function Choice({
  label,
  value,
  options,
  onChoose,
}: {
  label: string;
  value: string;
  options: readonly string[];
  onChoose: (option: string, index: number) => void;
}): JSX.Element {
  const items: readonly MenuItem[] = options.map((option) => ({ id: option, label: option }));
  return (
    <Menu
      label={`${label}, ${value}`}
      items={items}
      onChoose={(item) => onChoose(item.id, options.indexOf(item.id))}
      triggerClassName={`orrery-input ${textClass("label")}`}
    >
      {value}
    </Menu>
  );
}

/** One artifact name at a time, as each of the two runs left it. */
function Artifacts({ runs }: { runs: readonly [string, string] }): JSX.Element | null {
  const left = useArtifactsList({ runId: runs[0] });
  const right = useArtifactsList({ runId: runs[1] });
  const names = [...new Set([...left.artifacts, ...right.artifacts].map((artifact) => artifact.name))].sort();
  const [chosen, setChosen] = useState<string | undefined>(undefined);
  const name = chosen !== undefined && names.includes(chosen) ? chosen : names[0];
  if (name === undefined) {
    const error = left.error ?? right.error;
    return (
      <p className={`orrery-evals__facts ${textClass("caption")}`}>
        {left.loading || right.loading
          ? "Reading what the two runs made…"
          : error !== undefined
            ? `Could not read what the runs made: ${error.message}`
            : "Neither run made an artifact."}
      </p>
    );
  }
  const latest = (of: typeof left): number | undefined => {
    const versions = of.artifacts.filter((artifact) => artifact.name === name).map((artifact) => artifact.version);
    return versions.length === 0 ? undefined : Math.max(...versions);
  };
  return (
    <section aria-label="What each run made">
      <div className="orrery-evals__line">
        <Text style="heading" as="h2">
          What each run made
        </Text>
        <Choice label="Artifact" value={name} options={names} onChoose={setChosen} />
      </div>
      <div className="orrery-evals__sides">
        <Body runId={runs[0]} name={name} version={latest(left)} which="First trial" />
        <Body runId={runs[1]} name={name} version={latest(right)} which="Second trial" />
      </div>
    </section>
  );
}

function Body({
  runId,
  name,
  version,
  which,
}: {
  runId: string;
  name: string;
  version: number | undefined;
  which: string;
}): JSX.Element {
  const body = useArtifactBody(runId, name, version);
  if (body.text !== undefined) {
    return (
      <Well label={`${which}: ${name}`} className="orrery-evals__body">
        {body.text}
      </Well>
    );
  }
  return (
    <p className={`orrery-evals__facts ${textClass("caption")}`}>
      {version === undefined
        ? "This run did not make it."
        : body.loading
          ? "Reading it…"
          : body.error !== undefined
            ? `Could not read it: ${body.error.message}`
            : (body.omitted?.detail ?? "Its text is not shown here.")}
    </p>
  );
}
