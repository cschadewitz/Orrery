/**
 * Attention (#2009): what waits on a person, in the daemon's order (the longest waiting first,
 * then failed runs, newest first), read-only. Each item says what it is, which run and step it
 * holds, since when, and where to answer it: in the Orrery app, because the dashboard changes
 * nothing. The count beside the list is the daemon's own (`waiting`), never the rows counted.
 *
 * An item from a source this build does not know says only that something waits in that run.
 * Nothing here shows a question, an option, an answer or a tool call's arguments: the contract
 * carries none of them, only the run's public title.
 */
import type { JSX } from "react";
import { PART_GRANTS } from "../contract.js";
import type { ReadState } from "../controller.js";
import { isAttentionItem, type AttentionData, type AttentionRow } from "../read-packet.js";
import { href } from "../route.js";
import { AsOf, Link, ObjectId, Pager, Part, Pending, ScreenTitle, Time } from "../ui.js";
import { counted } from "../words.js";
import { Restart, type Paging } from "./paging.js";

const SOURCE: Record<"gate" | "permission" | "failure", string> = {
  gate: "A gate or an agent's question",
  permission: "A tool call held for approval",
  failure: "A failed run",
};
const STATE: Record<"pending" | "answered" | "expired", string> = {
  pending: "open",
  answered: "answered",
  expired: "lapsed",
};

/** Where a person acts on an item. The dashboard has no control that changes anything. */
function where(item: AttentionRow): string {
  if (!isAttentionItem(item)) return "Open the Orrery app to see it.";
  if (item.source === "failure") return "Look into it in the Orrery app.";
  if (item.state !== "pending") return "Nothing to answer now.";
  if (item.owner === "unavailable") return "The agent turn that would take the answer has ended.";
  return "Answer it in the Orrery app.";
}

export function AttentionLine({ item }: { item: AttentionRow }): JSX.Element {
  const run = (
    <Link to={href({ screen: "run", runId: item.runId })} className="orrery-dash-row__name orrery-text-label-strong">
      <ObjectId id={item.runId} kind="run" name={isAttentionItem(item) && item.summary ? item.summary : "Run"} />
    </Link>
  );
  const facts: (JSX.Element | string)[] = [];
  if (isAttentionItem(item)) {
    facts.push(`${SOURCE[item.source]}, ${STATE[item.state]}`);
    if (item.nodeId) facts.push(`at ${item.nodeId}`);
    if (item.stepRunId) facts.push(<ObjectId key="step" id={item.stepRunId} kind="step" />);
    if (item.agent)
      facts.push(
        <span key="agent">
          agent <span className="orrery-mono">{item.agent.agentId}</span>
          {item.agent.hostId && (
            <>
              {" on "}
              <span className="orrery-mono">{item.agent.hostId}</span>
            </>
          )}
        </span>,
      );
    if (item.failure) facts.push(`failure ${item.failure.code}`);
  } else facts.push("Something this dashboard does not show in full");
  facts.push(
    <span key="since">
      {isAttentionItem(item) && item.source === "failure" ? "failed " : "waiting since "}
      <Time at={item.openedAt} />
    </span>,
  );
  return (
    <div className="orrery-dash-row">
      <div className="orrery-dash-row__head">{run}</div>
      <p className="orrery-dash-row__facts orrery-text-caption orrery-muted">
        {facts.map((fact, i) => (
          <span key={i}>{fact}</span>
        ))}
      </p>
      <p className="orrery-text-caption">{where(item)}</p>
    </div>
  );
}

export function Attention({ read, paging }: { read: ReadState<AttentionData>; paging: Paging }): JSX.Element {
  const shown = read.shown;
  const part = shown?.data.attention;
  return (
    <>
      <ScreenTitle>Waiting on a person</ScreenTitle>
      <p className="orrery-text-caption orrery-muted">Read only. Answer each in the Orrery app.</p>
      {!shown || !part ? (
        <Pending problem={read.problem} what="what waits" />
      ) : (
        <section className="orrery-dash-section" aria-labelledby="dash-attention">
          <h2 id="dash-attention" className="orrery-text-heading">
            Items
          </h2>
          <Restart when={part.state === "ok" && part.value.restartRequired} paging={paging} />
          <Part part={part} grant={PART_GRANTS.attention.attention}>
            {(page) => (
              <>
                <p className="orrery-text-body">{`${counted(page.waiting, "ask")} waiting`}</p>
                {page.restartRequired ? (
                  <p className="orrery-text-body">The list moved on. Reading the first page again.</p>
                ) : page.items.length === 0 ? (
                  <p className="orrery-text-body">
                    {paging.page === 0 ? "Nothing waits on a person." : "No more items."}
                  </p>
                ) : (
                  <>
                    <ul className="orrery-dash-rows" aria-label={counted(page.items.length, "item")}>
                      {page.items.map((item, i) => (
                        <li key={i}>
                          <AttentionLine item={item} />
                        </li>
                      ))}
                    </ul>
                    <Pager
                      label="Attention pages"
                      page={paging.page}
                      onNewer={paging.newer}
                      onOlder={page.nextCursor && paging.older ? () => paging.older?.(page.nextCursor!) : undefined}
                    />
                  </>
                )}
              </>
            )}
          </Part>
          <AsOf at={shown.asOf} held={shown.held.attention} />
        </section>
      )}
    </>
  );
}
