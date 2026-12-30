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
 * starts one experiment.
 */
import { useEffect, useRef, useState, type JSX } from "react";
import type { EvalJudgeView, EvalsPlanResult, ProtocolError } from "@orrery/protocol";
import { useAnnounce } from "../a11y/announce-context.js";
import { useTransientLayer } from "../layers-context.js";
import { Button, DataTable, MachineText, StateView, Text, counted, textClass } from "../ui/index.js";
import {
  cannotCompare,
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
import { useEvalActs, usePlan } from "./use-evals.js";

export interface StartReviewProps {
  suiteId: string;
  access: EvalAccess;
  onCancel: () => void;
  onStarted: (experimentId: string) => void;
}

const CHANGED =
  "The suite, or something it uses, changed after this was shown, so nothing was started. This is what it would run now.";

export function StartReview({ suiteId, access, onCancel, onStarted }: StartReviewProps): JSX.Element {
  const [attempt, setAttempt] = useState(0);
  const [changed, setChanged] = useState(false);
  const [sending, setSending] = useState(false);
  const [refused, setRefused] = useState<ProtocolError | undefined>(undefined);
  const { state } = usePlan(suiteId, attempt, access.live);
  const { start } = useEvalActs();
  const announce = useAnnounce();
  useTransientLayer(true, { name: "eval-start", close: onCancel });

  const root = useRef<HTMLElement>(null);
  useEffect(() => root.current?.focus(), []);

  const send = async (plan: EvalsPlanResult, binding: string): Promise<void> => {
    setSending(true);
    setRefused(undefined);
    const { experimentId, suiteRevision, trials, planRevision } = plan;
    const answer = await start({ experimentId, suiteId, suiteRevision, trials, planRevision }, binding);
    setSending(false);
    if (answer === undefined) return;
    if (answer.ok) {
      announce(`Started ${counted(trials, "trial")} of ${suiteTitle(plan)}.`);
      onStarted(experimentId);
      return;
    }
    if (answer.error.code === "REVISION_STALE") {
      setChanged(true);
      setAttempt((count) => count + 1);
      announce(CHANGED);
      return;
    }
    setRefused(answer.error);
    announce(refusalWords("Nothing was started", answer.error));
  };

  return (
    <section ref={root} className="orrery-evals__review" aria-label="Start an experiment" tabIndex={-1}>
      {state.phase === "loading" ? (
        access.live ? (
          <StateView kind="loading" title="Working out what this would run" />
        ) : (
          <StateView
            kind="disconnected"
            title="No daemon is answering"
            body="What this would run is worked out when it answers."
          />
        )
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
      ) : (
        <>
          <PlanBody plan={state.value} notice={changed ? CHANGED : undefined} />
          {refused !== undefined && (
            <>
              <p className={`orrery-evals__refusal ${textClass("label")}`}>
                {refusalWords("Nothing was started", refused)}
              </p>
              <ProblemList label="Problems" problems={refusalIssues(refused)} />
            </>
          )}
          <div className="orrery-evals__actions">
            <Button
              tone="primary"
              onClick={() => void send(state.value, state.binding)}
              disabled={sending || access.blocked !== undefined}
              {...(access.blocked === undefined ? {} : { disabledReason: access.blocked })}
            >
              {sending ? "Starting…" : `Start ${counted(state.value.trials, "trial")}`}
            </Button>
            <Button tone="ghost" onClick={onCancel}>
              Do not start
            </Button>
          </div>
        </>
      )}
    </section>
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
      {". It is sent its rubric, the case"}
      {judge.artifacts.map((name) => (
        <span key={name}>
          {", "}
          <MachineText text={name} />
        </span>
      ))}
      {"."}
    </>
  );
}
