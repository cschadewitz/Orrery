/**
 * What starting an experiment would do, asked in place of the suite's experiments (#2475).
 *
 * An experiment is real runs with real agents, so everything it is allowed to spend or send is on
 * screen before the button is: how many trials and why that many, what each version runs, the
 * limits and what each does not stop, and which agents judge and what they are sent. All of it is
 * the daemon's own plan (`evals.plan`), and the start sends that plan's revision back. If the suite
 * or anything it uses changed meanwhile, the daemon starts nothing; the plan is made again, and
 * the person is told and asked again.
 *
 * The plan names the experiment it would start, so pressing twice, or again after a lost answer,
 * starts one experiment. A lost answer is said to be one, and never that nothing started: its plan
 * is kept (`sent-starts.ts`), also when the person leaves and comes back, until the experiment is
 * found, the daemon says that there is none, or the window closes.
 */
import { useEffect, useRef, useState, type JSX } from "react";
import type { EvalJudgeView, EvalsPlanResult, ProtocolError } from "@orrery/protocol";
import { useAnnounce } from "../a11y/announce-context.js";
import { useConnectionScope } from "../chrome/use-connection-scope.js";
import { useTransientLayer } from "../layers-context.js";
import { Button, DataTable, MachineText, ObjectId, StateView, Text, counted, textClass } from "../ui/index.js";
import {
  cannotCompare,
  isMissingExperiment,
  limitLines,
  refusalIssues,
  refusalWords,
  suiteTitle,
  namesWorkflows,
  targetWords,
  trialsWords,
} from "./evals-model.js";
import type { EvalAccess } from "./evals-surface.js";
import { ProblemList } from "./problem-list.js";
import { useSentStart, type SentStart } from "./sent-starts.js";
import { useExperiment, usePlan } from "./use-evals.js";

export interface StartReviewProps {
  suiteId: string;
  access: EvalAccess;
  onCancel: () => void;
  onStarted: (experimentId: string) => void;
}

const NOT_STARTED = "Nothing was started";
const AGAIN_REFUSED = "Sending it again was refused";
const UNKNOWN = "It is not known whether this experiment started.";
const CHANGED =
  "The suite, or something it uses, changed after this was shown, so nothing was started. This is what it would run now.";

export function StartReview({ suiteId, access, onCancel, onStarted }: StartReviewProps): JSX.Element {
  const [attempt, setAttempt] = useState(0);
  const [changed, setChanged] = useState(false);
  const [refused, setRefused] = useState<ProtocolError | undefined>(undefined);
  const { state } = usePlan(suiteId, attempt, access.live);
  const { start: sent, send, found } = useSentStart(suiteId);
  const announce = useAnnounce();
  useTransientLayer(true, { name: "eval-start", close: onCancel });

  const root = useRef<HTMLElement>(null);
  /* Also when a lost answer changes what is asked: the button that was pressed is gone. */
  const unknown = sent?.lost !== undefined;
  useEffect(() => root.current?.focus(), [unknown]);
  const mounted = useRef(true);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);

  const press = async (plan: EvalsPlanResult, binding: string): Promise<void> => {
    setRefused(undefined);
    const outcome = await send(plan, binding);
    if (outcome === undefined || !mounted.current) return;
    if (outcome.kind === "started") {
      announce(`Started ${counted(plan.trials, "trial")} of ${suiteTitle(plan)}.`);
      onStarted(plan.experimentId);
    } else if (outcome.kind === "changed") {
      setChanged(true);
      setAttempt((count) => count + 1);
      announce(CHANGED);
    } else if (outcome.kind === "refused" && outcome.again) {
      announce(`${refusalWords(AGAIN_REFUSED, outcome.error)} ${UNKNOWN}`);
    } else if (outcome.kind === "refused") {
      setRefused(outcome.error);
      announce(refusalWords(NOT_STARTED, outcome.error));
    } else {
      announce(UNKNOWN);
    }
  };

  if (sent?.lost !== undefined) {
    return (
      <section ref={root} className="orrery-evals__review" aria-label="Start an experiment" tabIndex={-1}>
        <UnknownStart
          sent={sent}
          lost={sent.lost}
          access={access}
          onAgain={(binding) => void press(sent.plan, binding)}
          onBack={onCancel}
          onFound={() => {
            found(sent.plan.experimentId);
            announce(`${suiteTitle(sent.plan)} had started.`);
            onStarted(sent.plan.experimentId);
          }}
        />
      </section>
    );
  }
  /* While a start is on its way its own plan stays on screen, whatever the connection does. */
  const plan = sent?.plan ?? (state.phase === "ready" ? state.value : undefined);
  const sending = sent !== undefined;
  return (
    <section ref={root} className="orrery-evals__review" aria-label="Start an experiment" tabIndex={-1}>
      {plan !== undefined ? (
        <>
          <PlanBody plan={plan} notice={changed ? CHANGED : undefined} />
          {refused !== undefined && (
            <>
              <p className={`orrery-evals__refusal ${textClass("label")}`}>{refusalWords(NOT_STARTED, refused)}</p>
              <ProblemList label="Problems" problems={refusalIssues(refused)} />
            </>
          )}
          <div className="orrery-evals__actions">
            <Button
              tone="primary"
              onClick={() => state.phase === "ready" && void press(state.value, state.binding)}
              disabled={sending || access.blocked !== undefined}
              {...(access.blocked === undefined ? {} : { disabledReason: access.blocked })}
            >
              {sending ? "Starting…" : `Start ${counted(plan.trials, "trial")}`}
            </Button>
            <Button tone="ghost" onClick={onCancel}>
              {sending ? "Back" : "Do not start"}
            </Button>
          </div>
        </>
      ) : state.phase === "error" ? (
        <>
          <Text style="title" as="h1">
            This suite cannot start
          </Text>
          <p className={`orrery-evals__refusal ${textClass("label")}`}>{state.error.message}</p>
          <ProblemList label="Problems" problems={refusalIssues(state.error)} />
          <div className="orrery-evals__actions">
            <Button onClick={() => setAttempt((count) => count + 1)}>Check again</Button>
            <Button tone="ghost" onClick={onCancel}>
              Back
            </Button>
          </div>
        </>
      ) : access.live ? (
        <StateView kind="loading" title="Working out what this would run" />
      ) : (
        <StateView
          kind="disconnected"
          title="No daemon is answering"
          body="What this would run is worked out when it answers."
        />
      )}
    </section>
  );
}

/**
 * A start whose answer was lost. It is looked for by the id its plan gave it, and opened if it is
 * there. Until then the one act offered is the same start again, which cannot make a second
 * experiment; no fresh plan is offered beside it, because that could.
 */
function UnknownStart({
  sent,
  lost,
  access,
  onAgain,
  onBack,
  onFound,
}: {
  sent: SentStart;
  lost: ProtocolError;
  access: EvalAccess;
  onAgain: (binding: string) => void;
  onBack: () => void;
  onFound: () => void;
}): JSX.Element {
  const { experimentId, trials } = sent.plan;
  const { state, reload } = useExperiment(experimentId, access.live);
  /* What is drawn here is drawn for this connection, which may not be the one it was first sent on. */
  const binding = useConnectionScope();
  /* Sent again and lost again: what was read before that says nothing now. */
  useEffect(() => reload(), [lost, reload]);
  const there = state.phase === "ready";
  const opened = useRef(onFound);
  opened.current = onFound;
  useEffect(() => {
    if (there) opened.current();
  }, [there]);

  const off = {
    disabled: sent.sending || access.blocked !== undefined,
    ...(access.blocked === undefined ? {} : { disabledReason: access.blocked }),
  };
  return (
    <>
      <PlanBody plan={sent.plan} notice={undefined} />
      <div className={`orrery-evals__notice ${textClass("label")}`}>
        <p className={textClass("label-strong")}>{UNKNOWN}</p>
        <p>{lost.message}</p>
        <p>
          If it started, it is experiment <ObjectId id={experimentId} variant="full" />.
          {state.phase === "error" &&
            (isMissingExperiment(state.error)
              ? " The daemon has no experiment with that id so far."
              : ` It could not be looked for: ${state.error.message}`)}
        </p>
        <p>Sending the same start again is safe: it can only reach this experiment, not start a second one.</p>
        {sent.refused !== undefined && (
          <p className="orrery-evals__refusal">{refusalWords(AGAIN_REFUSED, sent.refused)}</p>
        )}
      </div>
      <div className="orrery-evals__actions">
        <Button tone="primary" onClick={() => onAgain(binding)} {...off}>
          {sent.sending ? "Sending…" : `Send the same ${counted(trials, "trial")} again`}
        </Button>
        <Button onClick={reload} {...off}>
          Look for it again
        </Button>
        <Button tone="ghost" onClick={onBack}>
          Back
        </Button>
      </div>
    </>
  );
}

function PlanBody({ plan, notice }: { plan: EvalsPlanResult; notice: string | undefined }): JSX.Element {
  const no = cannotCompare(plan);
  return (
    <>
      <Text style="title" as="h1">
        {`Start an experiment on ${suiteTitle(plan)}`}
      </Text>
      {notice !== undefined && <p className={`orrery-evals__notice ${textClass("label")}`}>{notice}</p>}
      <p className={textClass("body-strong")}>{trialsWords({ ...plan, variants: plan.variants.length })}</p>
      <p className={`orrery-evals__prose ${textClass("body")}`}>
        Each trial is a real run with real agents. It takes their time and spends what they spend.
      </p>
      {no !== undefined && <p className={`orrery-evals__notice ${textClass("label")}`}>{no}</p>}

      <h2 className={`orrery-eyebrow ${textClass("eyebrow")}`}>Versions</h2>
      <p className={textClass("caption")}>{targetWords(plan.target)}</p>
      <DataTable
        label="Versions"
        className="orrery-evals__table"
        columns={[
          { key: "version", label: "Version" },
          ...(namesWorkflows(plan.target) ? [{ key: "runs", label: "Runs" }] : []),
          { key: "about", label: "About" },
        ]}
        rows={plan.variants.map((variant) => ({
          key: variant.variantId,
          cells: {
            version: { as: "machine", text: variant.variantId },
            runs: { as: "machine", text: `${variant.workflow.id} v${variant.workflow.version}` },
            about: variant.description === undefined ? { as: "none" } : { as: "text", text: variant.description },
          },
        }))}
      />

      <h2 className={`orrery-eyebrow ${textClass("eyebrow")}`}>Limits</h2>
      <dl className="orrery-evals__limits">
        {limitLines(plan.limits, plan.workspace).map((line) => (
          <div key={line.name}>
            <dt className={textClass("caption")}>{line.name}</dt>
            <dd className={textClass("label")}>{line.value}</dd>
          </div>
        ))}
      </dl>

      {plan.judges.length > 0 && (
        <>
          <h2 className={`orrery-eyebrow ${textClass("eyebrow")}`}>Judges</h2>
          <p className={`orrery-evals__prose ${textClass("label")}`}>
            Starting sends what each trial makes to these agents, and their models, to be graded. That spends too.
          </p>
          <ul className="orrery-evals__judges">
            {plan.judges.map((judge) => (
              <li key={`${judge.caseId ?? ""}/${judge.graderId}`} className={textClass("label")}>
                <Judge judge={judge} />
              </li>
            ))}
          </ul>
        </>
      )}

      {plan.warnings.length > 0 && (
        <>
          <h2 className={`orrery-eyebrow ${textClass("eyebrow")}`}>Worth a look</h2>
          <ProblemList label="Warnings" problems={plan.warnings} />
        </>
      )}
    </>
  );
}

function Judge({ judge }: { judge: EvalJudgeView }): JSX.Element {
  return (
    <>
      <MachineText text={judge.agentId} />
      {judge.model !== undefined && (
        <>
          {" with "}
          <MachineText text={judge.model} />
        </>
      )}
      {" grades "}
      <MachineText text={judge.graderId} />
      {judge.caseId === undefined ? " on every case" : " on case "}
      {judge.caseId !== undefined && <MachineText text={judge.caseId} />}
      {". It is sent its rubric, the case's description, its inputs and its expected result"}
      {judge.artifacts.map((name, at) => (
        <span key={name}>
          {at === 0 ? ", and from each trial " : ", "}
          <MachineText text={name} />
        </span>
      ))}
      {"."}
    </>
  );
}
