/**
 * Runs (#2009): the runs this session can see. With no filter, two lists, each read by the daemon
 * under its own status filter: what is active (running, waiting, blocked, held, stale) and then
 * what finished (succeeded, failed, cancelled). With a status from the overview's counts, one list
 * of that status. Each row is the run's status, its title as the link to the run, its workflow,
 * where it is (the agent and host of its latest session, what it waits on), its last activity and
 * how long it has run. Each list pages by the daemon's cursor.
 *
 * Status and structure only: no output, no artifact, no estimate. "Ran for" is the time between
 * two instants the daemon recorded (or the packet's own `asOf` while it runs), never a time left.
 */
import { useContext, type JSX } from "react";
import { STATUS_PRESENTATION, type RunStatus } from "@orrery/design";
import { PART_GRANTS } from "../contract.js";
import type { ReadState } from "../controller.js";
import type { RunRow, RunsData } from "../read-packet.js";
import { href } from "../route.js";
import {
  AsOf,
  Link,
  ObjectId,
  Pager,
  Part,
  Pending,
  ScreenTitle,
  StatusChip,
  Time,
  useRunHref,
  OnDaemon,
} from "../ui.js";
import { counted, elapsed, plain, waitWord } from "../words.js";
import { Restart, type Paging } from "./paging.js";

/** The display statuses of a run that has not finished, and of one that has. */
export const ACTIVE_STATUSES: readonly RunStatus[] = ["running", "waiting", "blocked", "held", "stale"];
export const FINISHED_STATUSES: readonly RunStatus[] = ["succeeded", "failed", "cancelled"];

/** A run as one row: status, title linking to the run, then what places it, wrapping on a phone. */
export function RunLine({ run, asOf }: { run: RunRow; asOf: string }): JSX.Element {
  const runHref = useRunHref();
  const where = run.currentStep;
  const facts: (JSX.Element | string)[] = [];
  facts.push(
    <span key="wf">
      workflow <span className="orrery-mono">{plain(run.workflowId)}</span>
    </span>,
  );
  if (where?.nodeId) facts.push(`at ${where.nodeId}`);
  if (where?.agent)
    facts.push(
      <span key="agent">
        agent <span className="orrery-mono">{where.agent.agentId}</span>
        {where.agent.hostId && (
          <>
            {" on "}
            <span className="orrery-mono">{where.agent.hostId}</span>
          </>
        )}
      </span>,
    );
  if (where?.waitingOn) facts.push(`waits on ${waitWord(where.waitingOn)}`);
  if (run.failure) facts.push(`failure ${run.failure.code}`);
  facts.push(
    <span key="last">
      last activity <Time at={run.updatedAt} />
    </span>,
  );
  if (run.startedAt)
    facts.push(`${run.finishedAt ? "ran for" : "running for"} ${elapsed(run.startedAt, run.finishedAt ?? asOf)}`);
  return (
    <div className="orrery-dash-row">
      <div className="orrery-dash-row__head">
        <StatusChip status={run.status} aligned />
        <Link to={runHref(run.runId)} className="orrery-dash-row__name orrery-text-label-strong">
          <ObjectId id={run.runId} kind="run" name={run.title || "Untitled run"} />
        </Link>
      </div>
      <p className="orrery-dash-row__facts orrery-text-caption orrery-muted">
        {facts.map((fact, i) => (
          <span key={i}>{fact}</span>
        ))}
      </p>
    </div>
  );
}

/** One list of runs, from one `dashboard.runs` read. */
export function RunsList({
  id,
  title,
  read,
  paging,
}: {
  id: string;
  title: string;
  read: ReadState<RunsData>;
  paging: Paging;
}): JSX.Element {
  const shown = read.shown;
  const part = shown?.data.runs;
  return (
    <section className="orrery-dash-section" aria-labelledby={id}>
      <h2 id={id} className="orrery-text-heading">
        {title}
      </h2>
      {!shown || !part ? (
        <Pending problem={read.problem} what="the runs" />
      ) : (
        <>
          <Restart when={part.state === "ok" && part.value.restartRequired} paging={paging} />
          <Part part={part} grant={PART_GRANTS.runs.runs}>
            {(runs) =>
              runs.restartRequired ? (
                <p className="orrery-text-body">The list moved on. Reading the first page again.</p>
              ) : runs.items.length === 0 ? (
                <p className="orrery-text-body">{paging.page === 0 ? "No runs." : "No more runs."}</p>
              ) : (
                <>
                  <ul className="orrery-dash-rows" aria-label={`${title}: ${counted(runs.items.length, "run")}`}>
                    {runs.items.map((run) => (
                      <li key={run.runId}>
                        <RunLine run={run} asOf={shown.asOf} />
                      </li>
                    ))}
                  </ul>
                  <Pager
                    label={`${title} pages`}
                    page={paging.page}
                    onNewer={paging.newer}
                    onOlder={runs.nextCursor && paging.older ? () => paging.older?.(runs.nextCursor!) : undefined}
                  />
                </>
              )
            }
          </Part>
          <AsOf at={shown.asOf} held={shown.held.runs} />
        </>
      )}
    </section>
  );
}

export function Runs({
  status,
  lists,
}: {
  status: RunStatus | undefined;
  lists: readonly { id: string; title: string; read: ReadState<RunsData>; paging: Paging }[];
}): JSX.Element {
  const daemon = useContext(OnDaemon);
  return (
    <>
      <ScreenTitle>{status ? `Runs · ${STATUS_PRESENTATION[status].word}` : "Runs"}</ScreenTitle>
      {status && (
        <p className="orrery-text-label">
          <Link to={href(daemon === undefined ? { screen: "runs" } : { screen: "runs", daemon })}>Every run</Link>
        </p>
      )}
      {lists.map((list) => (
        <RunsList key={list.id} {...list} />
      ))}
    </>
  );
}
