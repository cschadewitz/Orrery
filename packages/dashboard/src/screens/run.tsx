/**
 * Run (#2009): one run, from `dashboard.run`. Its status, title and where it came from; its step
 * attempts in the order the daemon scheduled them, each with its status, attempt, agent, host and
 * times; and what it waits on, with where a person answers it (the Orrery app: the dashboard
 * answers nothing).
 *
 * Status and structure only. A step shows no output and no prompt; a failure is its recorded code.
 * A run this session cannot see reads the same as one that is not there. The run's files are a read
 * and a section of their own (`files.tsx`, #2547), only where the daemon lists them.
 */
import type { JSX } from "react";
import { PART_GRANTS } from "../contract.js";
import type { ReadState } from "../controller.js";
import { isAttentionItem, type AttentionRow, type FilesData, type RunData, type RunRow } from "../read-packet.js";
import { AsOf, Link, ObjectId, Pairs, Part, Pending, ScreenTitle, StatusChip, Time, useRunHref } from "../ui.js";
import { counted, elapsed, plain, waitWord } from "../words.js";
import { AttentionLine } from "./attention.js";
import { Files } from "./files.js";

type Step = RunRow["steps"][number];

function StepLine({ step }: { step: Step }): JSX.Element {
  const facts: (JSX.Element | string)[] = [`${step.nodeType}`, `attempt ${step.attempt}`];
  if (step.iteration !== undefined) facts.push(`iteration ${step.iteration}`);
  if (step.agent)
    facts.push(
      <span key="agent">
        agent <span className="orrery-mono">{step.agent.agentId}</span>
        {step.agent.hostId && (
          <>
            {" on "}
            <span className="orrery-mono">{step.agent.hostId}</span>
          </>
        )}
      </span>,
    );
  facts.push(
    <span key="scheduled">
      scheduled <Time at={step.scheduledAt} />
    </span>,
  );
  if (step.startedAt)
    facts.push(
      <span key="started">
        started <Time at={step.startedAt} />
      </span>,
    );
  if (step.finishedAt)
    facts.push(
      <span key="finished">
        finished <Time at={step.finishedAt} />
      </span>,
    );
  if (step.waitingOn) facts.push(`waits on ${waitWord(step.waitingOn)}`);
  if (step.failure) facts.push(`failure ${step.failure.code}`);
  return (
    <div className="orrery-dash-row">
      <div className="orrery-dash-row__head">
        <StatusChip status={step.status} aligned />
        <span className="orrery-dash-row__name orrery-text-label-strong">
          <ObjectId id={step.stepRunId} kind="step" name={step.nodeId} />
        </span>
      </div>
      <p className="orrery-dash-row__facts orrery-text-caption orrery-muted">
        {facts.map((fact, i) => (
          <span key={i}>{fact}</span>
        ))}
      </p>
    </div>
  );
}

function Summary({ run, asOf }: { run: RunRow; asOf: string }): JSX.Element {
  const runHref = useRunHref();
  const rows: [string, JSX.Element | string][] = [
    ["Workflow", <span className="orrery-mono">{plain(run.workflowId)}</span>],
    ["Created", <Time at={run.createdAt} />],
  ];
  if (run.startedAt) rows.push(["Started", <Time at={run.startedAt} />]);
  if (run.finishedAt) rows.push(["Finished", <Time at={run.finishedAt} />]);
  if (run.startedAt)
    rows.push([run.finishedAt ? "Ran for" : "Running for", elapsed(run.startedAt, run.finishedAt ?? asOf)]);
  rows.push(["Last activity", <Time at={run.updatedAt} />]);
  const where = run.currentStep;
  if (where?.waitingOn)
    rows.push([
      "Waits on",
      <>
        {waitWord(where.waitingOn)}
        {where.nodeId && ` at ${where.nodeId}`}
        {where.waitingSince && (
          <>
            {" since "}
            <Time at={where.waitingSince} />
          </>
        )}
      </>,
    ]);
  if (run.failure) rows.push(["Failure", <span className="orrery-mono">{run.failure.code}</span>]);
  if (run.parentRunId)
    rows.push([
      "Started by",
      <Link to={runHref(run.parentRunId)}>
        <ObjectId id={run.parentRunId} kind="run" name="Parent run" />
      </Link>,
    ]);
  if (run.delegatedBy)
    rows.push([
      "Delegated by",
      <>
        {"another daemon's run "}
        <ObjectId id={run.delegatedBy.runId} kind="run" />
        {", workspace "}
        <ObjectId id={run.delegatedBy.workspaceId} />
      </>,
    ]);
  return <Pairs rows={rows} />;
}

/** What a run waits on: its open asks and those of the runs under it. */
export function Waits({ items }: { items: readonly AttentionRow[] }): JSX.Element {
  if (items.length === 0) return <p className="orrery-text-body">Nothing waits on a person.</p>;
  return (
    <ul className="orrery-dash-rows" aria-label={counted(items.length, "item")}>
      {items.map((item, i) => (
        <li key={`${item.runId}:${isAttentionItem(item) ? (item.requestId ?? item.stepRunId ?? "") : ""}:${i}`}>
          <AttentionLine item={item} />
        </li>
      ))}
    </ul>
  );
}

export function Run({
  read,
  files,
}: {
  read: ReadState<RunData>;
  files?: ReadState<FilesData> | undefined;
}): JSX.Element {
  const shown = read.shown;
  if (!shown)
    return (
      <>
        <ScreenTitle>Run</ScreenTitle>
        <Pending problem={read.problem} what="the run" />
      </>
    );
  const { run, attention } = shown.data;
  return (
    <>
      <Part part={run} grant={PART_GRANTS.run.run}>
        {(value) => (
          <>
            <ScreenTitle>
              <ObjectId id={value.runId} kind="run" name={value.title || "Untitled run"} />
            </ScreenTitle>
            <p className="orrery-dash-row__head">
              <StatusChip status={value.status} />
            </p>
          </>
        )}
      </Part>
      {run.state !== "ok" && <ScreenTitle>Run</ScreenTitle>}
      <AsOf at={shown.asOf} held={shown.held.run ?? shown.held.attention} />
      <div className="orrery-dash-grid">
        <section className="orrery-card orrery-dash-card" aria-labelledby="dash-run-summary">
          <h2 id="dash-run-summary" className="orrery-text-heading">
            Summary
          </h2>
          <Part part={run} grant={PART_GRANTS.run.run}>
            {(value) => <Summary run={value} asOf={shown.asOf} />}
          </Part>
        </section>
        <section className="orrery-card orrery-dash-card" aria-labelledby="dash-run-waits">
          <h2 id="dash-run-waits" className="orrery-text-heading">
            Waiting on a person
          </h2>
          <Part part={attention} grant={PART_GRANTS.run.attention}>
            {(value) => (
              <>
                <Waits items={value.items} />
                {value.completeness === "truncated" && (
                  <p className="orrery-text-caption orrery-muted">More waits than fit: the list is partial.</p>
                )}
              </>
            )}
          </Part>
        </section>
      </div>
      <section className="orrery-dash-section" aria-labelledby="dash-run-steps">
        <h2 id="dash-run-steps" className="orrery-text-heading">
          Steps
        </h2>
        <Part part={run} grant={PART_GRANTS.run.run}>
          {(value) =>
            value.steps.length === 0 ? (
              <p className="orrery-text-body">No step has been scheduled.</p>
            ) : (
              <>
                <ol className="orrery-dash-rows" aria-label={counted(value.steps.length, "step attempt")}>
                  {value.steps.map((step) => (
                    <li key={step.stepRunId}>
                      <StepLine step={step} />
                    </li>
                  ))}
                </ol>
                {value.detailCompleteness.steps === "truncated" && (
                  <p className="orrery-text-caption orrery-muted">
                    More attempts than fit: only the latest are listed.
                  </p>
                )}
              </>
            )
          }
        </Part>
      </section>
      {files && <Files read={files} />}
    </>
  );
}
