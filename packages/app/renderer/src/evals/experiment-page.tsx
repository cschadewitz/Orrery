/**
 * One experiment (#2475), read from the top: the answer in words, then the versions side by side,
 * then every case against every version. A cell opens its trials in the docked panel, and a trial
 * can be put beside another one, which takes the page's place until the person stops.
 *
 * The answer is the report's own sentence, the one the command line prints too. It says "not clear"
 * more often than a table of pass rates seems to, and says why, which is the reason it stands above
 * the table. While the experiment runs the same page fills in: every number is of trials recorded
 * so far, and there is no estimate of when it will be done, because nobody knows.
 *
 * Cancelling is asked about in the page, the safe answer first and focused. A stopped experiment is
 * continued by the same call that started it, naming the same experiment.
 */
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type JSX } from "react";
import { CHROME_GLYPHS, EVAL_EXPERIMENT_PRESENTATION } from "@orrery/design";
import type { EvalReportView, EvalsExperimentsGetResult } from "@orrery/protocol";
import { useAnnounce } from "../a11y/announce-context.js";
import { useTransientLayer } from "../layers-context.js";
import type { VirtualListHandle } from "../list/index.js";
import { evalsUrl } from "../route-table.js";
import {
  Button,
  DataTable,
  ObjectId,
  StateView,
  Text,
  Time,
  counted,
  textClass,
  type Crumb,
  type DataCell,
} from "../ui/index.js";
import { CaseGrid, type CellRef } from "./case-grid.js";
import { CompareTrials } from "./compare-trials.js";
import { ComparisonMark, ExperimentMark } from "./eval-mark.js";
import {
  COMPARISON_MARK,
  besideTrial,
  costWords,
  experimentMark,
  experimentNotes,
  isMissingExperiment,
  passRateWords,
  progressWords,
  refusalWords,
  suiteTitle,
  namesWorkflows,
  targetWords,
  undecidedCounts,
  type TrialRef,
} from "./evals-model.js";
import type { EvalAccess, EvalsHeader, EvalsPanel } from "./evals-surface.js";
import { TrialsPanel } from "./trials-panel.js";
import { useEvalActs, useExperiment } from "./use-evals.js";

export interface ExperimentPageProps {
  experimentId: string;
  access: EvalAccess;
  onOpen: (url: string) => void;
  onHeader?: ((header: EvalsHeader) => void) | undefined;
  onPanel?: ((panel: EvalsPanel | null, options: { open: boolean }) => void) | undefined;
}

/** How many worse cases are offered by name; the grid has them all. */
const NAMED_CASES = 8;

export function ExperimentPage({ experimentId, access, onOpen, onHeader, onPanel }: ExperimentPageProps): JSX.Element {
  const { live, blocked } = access;
  const { state, reload } = useExperiment(experimentId, live);
  const { start, cancel } = useEvalActs();
  const announce = useAnnounce();

  const result = state.phase === "ready" ? state.value : undefined;
  const binding = state.phase === "ready" ? state.binding : undefined;
  const experiment = result?.experiment;
  const variants = useMemo(() => result?.report.variants.map((variant) => variant.variantId) ?? [], [result]);

  const [cell, setCell] = useState<CellRef | undefined>(undefined);
  const [comparing, setComparing] = useState<{ caseId: string; sides: readonly [TrialRef, TrialRef] } | undefined>(
    undefined,
  );
  const [asking, setAsking] = useState<string | undefined>(undefined);
  const [busy, setBusy] = useState(false);
  const [refusal, setRefusal] = useState<string | undefined>(undefined);
  const grid = useRef<VirtualListHandle>(null);

  /* Said once, when an experiment being watched ends. */
  const running = experiment?.state === "running";
  const wasRunning = useRef(false);
  useEffect(() => {
    if (experiment === undefined) return;
    if (wasRunning.current && !running) {
      announce(`The experiment on ${suiteTitle(experiment)} ${ENDED[experiment.state]}.`);
    }
    wasRunning.current = running;
  }, [experiment, running, announce]);
  /* It ended while the question was open: there is nothing left to cancel. */
  useEffect(() => {
    if (!running || experiment?.cancelling || binding === undefined) setAsking(undefined);
  }, [running, experiment?.cancelling, binding]);

  // ------------------------------------------------------------ the panel

  const repeats = result?.report.repeats ?? 0;
  const compare = useCallback(
    (caseId: string, trial: TrialRef) => {
      const beside = besideTrial(variants, repeats, trial);
      if (beside !== undefined) setComparing({ caseId, sides: [trial, beside] });
    },
    [variants, repeats],
  );
  const comparable = variants.length > 1 || repeats > 1;
  const openDock = useRef(false);
  const [asked, setAsked] = useState(0);
  const [opened, setOpened] = useState<CellRef | undefined>(undefined);
  const openCell = useCallback((next: CellRef) => {
    openDock.current = true;
    setOpened(next);
    setAsked((count) => count + 1);
  }, []);
  const panel = useMemo<EvalsPanel | null>(
    () =>
      opened === undefined
        ? null
        : {
            label: "Trials",
            body: (
              <TrialsPanel
                key={`${opened.caseId}/${opened.variantId}`}
                experimentId={experimentId}
                cell={opened}
                live={live}
                onOpen={onOpen}
                onCompare={comparable ? (trial) => compare(opened.caseId, trial) : undefined}
              />
            ),
          },
    [opened, experimentId, live, onOpen, comparable, compare],
  );
  const reportPanel = useRef(onPanel);
  reportPanel.current = onPanel;
  useEffect(() => {
    reportPanel.current?.(panel, { open: openDock.current });
    openDock.current = false;
  }, [panel, asked]);

  // ------------------------------------------------------------- the acts

  const confirmCancel = useCallback(
    async (under: string) => {
      setAsking(undefined);
      setBusy(true);
      setRefusal(undefined);
      const answer = await cancel(experimentId, under);
      setBusy(false);
      if (answer === undefined) return;
      const words = answer.ok
        ? "The experiment is being cancelled."
        : refusalWords("It was not cancelled", answer.error);
      if (!answer.ok) setRefusal(words);
      announce(words);
      reload();
    },
    [cancel, experimentId, announce, reload],
  );
  const goOn = useCallback(async () => {
    if (experiment === undefined || binding === undefined) return;
    setBusy(true);
    setRefusal(undefined);
    const { suiteId, suiteRevision, counts } = experiment;
    /* An experiment that exists is known by its suite's revision and its trials. The plan it was
       started from is not kept and is not compared, so its place is filled by that revision. */
    const answer = await start(
      { experimentId, suiteId, suiteRevision, trials: counts.planned, planRevision: suiteRevision },
      binding,
    );
    setBusy(false);
    if (answer === undefined) return;
    const words = answer.ok ? "The experiment goes on." : refusalWords("It was not continued", answer.error);
    if (!answer.ok) setRefusal(words);
    announce(words);
    reload();
  }, [experiment, binding, experimentId, start, announce, reload]);

  const cancelRef = useRef<HTMLButtonElement>(null);
  const keep = useCallback(() => {
    setAsking(undefined);
    queueMicrotask(() => cancelRef.current?.focus());
  }, []);

  // ----------------------------------------------------------- the header

  const actions = useMemo(() => {
    if (experiment === undefined || !running) return null;
    const off = {
      disabled: busy || blocked !== undefined,
      ...(blocked === undefined ? {} : { disabledReason: blocked }),
    };
    return (
      <div className="orrery-evals__actions">
        {access.start && experiment.held === "stopped" && (
          <Button size="sm" tone="primary" onClick={() => void goOn()} {...off}>
            Continue
          </Button>
        )}
        {access.cancel && !experiment.cancelling && (
          <Button ref={cancelRef} size="sm" onClick={() => setAsking(binding)} {...off}>
            Cancel experiment…
          </Button>
        )}
      </div>
    );
  }, [experiment, running, busy, blocked, access.start, access.cancel, goOn, binding]);
  const crumbs = useMemo<readonly Crumb[]>(
    () =>
      experiment === undefined
        ? []
        : [
            { type: "suite", id: experiment.suiteId, label: suiteTitle(experiment) },
            { type: "experiment", id: experimentId, label: experimentId, current: true },
          ],
    [experiment, experimentId],
  );
  const reportHeader = useRef(onHeader);
  reportHeader.current = onHeader;
  useEffect(() => reportHeader.current?.({ crumbs, actions }), [crumbs, actions]);

  // ------------------------------------------------------------- the page

  if (result === undefined) {
    if (state.phase === "error" && isMissingExperiment(state.error)) {
      return (
        <div className="orrery-evals__missing">
          <StateView
            kind="not-found"
            title="No experiment here matches"
            body="It may be in another workspace, or its files may have been removed."
            action={{ label: "All experiments", onClick: () => onOpen(evalsUrl()) }}
          />
          <ObjectId id={experimentId} variant="full" />
        </div>
      );
    }
    if (state.phase === "error") {
      return (
        <StateView
          kind="error"
          title="Could not read this experiment"
          body={state.error.message}
          action={{ label: "Try again", onClick: reload }}
        />
      );
    }
    return live ? (
      <StateView kind="loading" title="Loading the experiment" />
    ) : (
      <StateView
        kind="disconnected"
        title="No daemon is answering"
        body="This experiment is kept by the daemon. It is read when it answers."
      />
    );
  }

  if (comparing !== undefined) {
    return (
      <CompareTrials
        experimentId={experimentId}
        caseId={comparing.caseId}
        variants={variants}
        repeats={repeats}
        sides={comparing.sides}
        live={live}
        onChange={(sides) => setComparing({ ...comparing, sides })}
        onOpen={onOpen}
        onClose={() => {
          setComparing(undefined);
          queueMicrotask(() => grid.current?.focus());
        }}
      />
    );
  }

  const { report } = result;
  const goTo = (caseId: string, variantId: string): void => {
    const next = { caseId, variantId };
    setCell(next);
    grid.current?.reveal(report.cases.findIndex((one) => one.caseId === caseId));
    openCell(next);
  };
  return (
    <div className="orrery-evals__page">
      {asking !== undefined && <CancelBar result={result} onKeep={keep} onConfirm={() => void confirmCancel(asking)} />}
      <Summary result={result} live={live} refusal={refusal} />
      <Verdicts report={report} onCase={goTo} />
      <Versions result={result} />
      <h2 className={`orrery-eyebrow ${textClass("eyebrow")}`}>{counted(report.cases.length, "case")}</h2>
      <CaseGrid
        ref={grid}
        cases={report.cases}
        variants={variants}
        selected={cell}
        onSelect={setCell}
        onOpen={openCell}
      />
    </div>
  );
}

const ENDED: Readonly<Record<EvalReportView["state"], string>> = {
  running: "is running",
  completed: "has completed",
  cancelled: "was cancelled",
  "cost-limit": "stopped at its cost limit",
  failed: "failed",
};

const capital = (words: string): string => words.charAt(0).toUpperCase() + words.slice(1);

/** Where it stands: its state, why it is not moving, and the facts that bound what it can say. */
function Summary({
  result: { experiment, report },
  live,
  refusal,
}: {
  result: EvalsExperimentsGetResult;
  live: boolean;
  refusal: string | undefined;
}): JSX.Element {
  const mark = experimentMark(experiment);
  const spent = costWords({ costs: report.spent, of: 1, known: 1 });
  const judging = costWords(report.judging, "judgement");
  const notKnown = report.variants.reduce((sum, variant) => sum + variant.cost.of - variant.cost.known, 0);
  return (
    <header className="orrery-evals__summary">
      <Text style="title" as="h1">
        {suiteTitle(experiment)}
      </Text>
      <p className={textClass("label")}>
        <ExperimentMark mark={mark}>
          {capital(experiment.cancelling ? "being cancelled" : EVAL_EXPERIMENT_PRESENTATION[mark].word)}
        </ExperimentMark>
        {" · "}
        {progressWords(experiment.counts)}
        {" · started "}
        <Time at={new Date(experiment.createdAt)} show={live ? "both" : "absolute"} />
      </p>
      {experimentNotes(experiment).map((note) => (
        <p key={note} className={`orrery-evals__prose ${textClass("label")}`}>
          {note}
        </p>
      ))}
      {!live && <p className={textClass("caption")}>The daemon is not answering. This is what it last said.</p>}
      {refusal !== undefined && <p className={`orrery-evals__refusal ${textClass("label")}`}>{refusal}</p>}
      <p className={`orrery-evals__facts ${textClass("caption")}`}>
        {[
          targetWords(experiment.target),
          `${counted(report.repeats, "repeat")} of each case`,
          report.workspace === "isolated" ? "a checkout for each trial" : "one workspace shared by all trials",
          report.spent.length === 0
            ? "agents reported no spending"
            : `agents reported spending ${spent}${notKnown > 0 ? `, not known for ${counted(notKnown, "trial")}` : ""}`,
          ...(judging === undefined ? [] : [`judges' own cost: ${judging}`]),
        ].join(" · ")}
      </p>
    </header>
  );
}

/** The answer. Each sentence is the report's, word for word; the mark repeats its verdict. */
function Verdicts({
  report,
  onCase,
}: {
  report: EvalReportView;
  onCase: (caseId: string, variantId: string) => void;
}): JSX.Element {
  return (
    <section className="orrery-evals__verdicts" aria-label="Result">
      {report.comparisons.length === 0 && (
        <p className={textClass("body-strong")}>There is one version, so there is nothing to compare it with.</p>
      )}
      {report.comparisons.map((comparison) => (
        <div key={comparison.variantId}>
          <p className={textClass("body-strong")}>
            <ComparisonMark mark={COMPARISON_MARK[comparison.verdict]}>{comparison.text}</ComparisonMark>
          </p>
          {comparison.worseCases.length > 0 && (
            <p className={`orrery-evals__worse ${textClass("caption")}`}>
              <span>{`${comparison.variantId} passed less often on:`}</span>
              {comparison.worseCases.slice(0, NAMED_CASES).map((caseId) => (
                <Button key={caseId} size="sm" tone="ghost" onClick={() => onCase(caseId, comparison.variantId)}>
                  {caseId}
                </Button>
              ))}
              {comparison.worseCases.length > NAMED_CASES && (
                <span>{`and ${comparison.worseCases.length - NAMED_CASES} more in the grid`}</span>
              )}
            </p>
          )}
        </div>
      ))}
    </section>
  );
}

const cellOf = (text: string | undefined): DataCell => (text === undefined ? { as: "none" } : { as: "text", text });

function Versions({ result: { experiment, report } }: { result: EvalsExperimentsGetResult }): JSX.Element {
  return (
    <section aria-label="Versions">
      <h2 className={`orrery-eyebrow ${textClass("eyebrow")}`}>Versions</h2>
      <DataTable
        label="Versions side by side"
        className="orrery-evals__table"
        columns={[
          { key: "version", label: "Version" },
          ...(namesWorkflows(experiment.target) ? [{ key: "runs", label: "Runs" }] : []),
          { key: "passed", label: "Passed", numeric: true },
          { key: "failed", label: "Failed", numeric: true },
          { key: "rate", label: "Pass rate (95% interval)", numeric: true },
          { key: "undecided", label: "No pass or fail" },
          { key: "time", label: "Median time", numeric: true },
          { key: "cost", label: "Reported cost", numeric: true },
        ]}
        rows={report.variants.map((variant) => {
          const pin = experiment.variants.find((one) => one.variantId === variant.variantId);
          const undecided = undecidedCounts(variant.counts);
          return {
            key: variant.variantId,
            cells: {
              version: { as: "machine", text: `${variant.variantId}${variant.baseline ? " (baseline)" : ""}` },
              runs:
                pin === undefined
                  ? { as: "none" }
                  : { as: "machine", text: `${pin.workflow.id} v${pin.workflow.version}` },
              passed: { as: "text", text: String(variant.counts.passed) },
              failed: { as: "text", text: String(variant.counts.failed) },
              rate: cellOf(passRateWords(variant)),
              undecided: cellOf(undecided.length === 0 ? undefined : undecided.join(" · ")),
              time:
                variant.medianDurationMs === undefined
                  ? { as: "none" }
                  : { as: "duration", ms: variant.medianDurationMs },
              cost: cellOf(costWords(variant.cost)),
            },
          };
        })}
      />
    </section>
  );
}

/** The question, with what cancelling does. Keep first and focused; `Esc` keeps too. */
function CancelBar({
  result: { experiment },
  onKeep,
  onConfirm,
}: {
  result: EvalsExperimentsGetResult;
  onKeep: () => void;
  onConfirm: () => void;
}): JSX.Element {
  useTransientLayer(true, { name: "eval-cancel", close: onKeep });
  const keep = useRef<HTMLButtonElement>(null);
  useLayoutEffect(() => keep.current?.focus(), []);
  return (
    <div className="orrery-evals__ask" role="group" aria-label="Cancel this experiment?">
      <p className={textClass("label")}>
        {`Cancelling stops the trials that are running and starts none of the ${counted(experiment.counts.unfinished, "trial")} not finished. Results already recorded are kept. It cannot be continued afterwards.`}
      </p>
      <div className="orrery-evals__actions">
        <Button ref={keep} onClick={onKeep}>
          Keep running
        </Button>
        <Button tone="danger" onClick={onConfirm}>
          <span aria-hidden="true">{CHROME_GLYPHS.danger}</span> Cancel experiment
        </Button>
      </div>
    </div>
  );
}
