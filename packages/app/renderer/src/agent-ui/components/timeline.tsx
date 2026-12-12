/**
 * `timeline` (spec 1.1): runs over time, from a `rows` binding of time buckets
 * (`runs.countByTime`). One bar per bucket the daemon counted, a segment per status, every
 * count printed, and the same buckets as a table on request.
 *
 * A row is a bucket only when its `start` and `end` read as times; a row that does not is not
 * drawn, and no bucket is made up for a gap (rule 12). A status is read from the field of its
 * own name when the answer has one that is a count; nothing else of a row is a status. At
 * most thirty buckets are drawn, whatever the daemon sent.
 */
import type { JSX } from "react";
import { RUN_STATUSES, type RunStatus } from "@orrery/design";
import { readUiCell, type UiRowsData, type UiTimelineNode } from "@orrery/protocol";
import { TimeBars, type TimeBucket } from "../../ui/index.js";
import { Bound, EmptyBlock, Shown } from "../bound.js";
import { VIEW_BUDGET, drawnCap } from "../budget.js";
import { countOf } from "../cells.js";
import type { KindProps } from "../kind.js";

function bucketsOf(data: UiRowsData, most: number): TimeBucket[] {
  const buckets: TimeBucket[] = [];
  data.items.forEach((row, index) => {
    if (buckets.length >= most) return;
    const start = readUiCell(data.fields["start"], row["start"]);
    const end = readUiCell(data.fields["end"], row["end"]);
    if (start?.type !== "time" || end?.type !== "time") return;
    const counts: Partial<Record<RunStatus, number>> = {};
    for (const status of RUN_STATUSES) {
      const count = countOf(data.fields[status], row[status]);
      if (count !== undefined) counts[status] = count;
    }
    buckets.push({
      key: String(index),
      start: new Date(start.value),
      end: new Date(end.value),
      total: countOf(data.fields["total"], row["total"]) ?? Number.NaN,
      counts,
    });
  });
  return buckets;
}

export function TimelineKind({ node, view }: KindProps<UiTimelineNode>): JSX.Element {
  return (
    <Bound binding={view.data[node.data]} timeShow={view.timeShow}>
      {(binding) => {
        const data = binding.result.rows;
        const buckets =
          data === undefined ? [] : bucketsOf(data, drawnCap(node, view.bindings, VIEW_BUDGET.timeBuckets));
        if (data === undefined || buckets.length === 0) return <EmptyBlock line={node.empty} />;
        return (
          <>
            <TimeBars
              buckets={buckets}
              asOf={binding.asOf}
              {...(node.label === undefined ? {} : { label: node.label })}
              {...(node.noun === undefined ? {} : { noun: node.noun })}
            />
            <Shown shown={buckets.length} truncated={data.truncated || data.items.length > buckets.length} />
          </>
        );
      }}
    </Bound>
  );
}
