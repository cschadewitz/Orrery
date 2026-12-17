/**
 * `status-counts`: runs per status, from a `groups` binding keyed by run status. Only the
 * eight statuses are drawn: a group whose key is not one of them is left out, not given a
 * colour of its own.
 */
import type { JSX } from "react";
import { RUN_STATUSES, type RunStatus } from "@orrery/design";
import type { UiGroupsData, UiStatusCountsNode } from "@orrery/protocol";
import { StatusCounts } from "../../ui/index.js";
import { Bound } from "../bound.js";
import { VIEW_BUDGET, drawnCap } from "../budget.js";
import { countOf } from "../cells.js";
import type { KindProps } from "../kind.js";

function tally(groups: UiGroupsData | undefined, most: number): Partial<Record<RunStatus, number>> {
  const counts: Partial<Record<RunStatus, number>> = {};
  if (groups === undefined) return counts;
  for (const group of groups.items.slice(0, most)) {
    const status = group[groups.key];
    const count = countOf(groups.fields["count"], group["count"]);
    if (typeof status !== "string" || count === undefined) continue;
    const known = RUN_STATUSES.find((one) => one === status);
    if (known !== undefined) counts[known] = (counts[known] ?? 0) + count;
  }
  return counts;
}

export function StatusCountsKind({ node, view }: KindProps<UiStatusCountsNode>): JSX.Element {
  return (
    <Bound binding={view.data[node.data]} timeShow={view.timeShow}>
      {(binding) => (
        <StatusCounts
          counts={tally(binding.result.groups, drawnCap(node, view.bindings, VIEW_BUDGET.groups))}
          {...(node.label === undefined ? {} : { label: node.label })}
        />
      )}
    </Bound>
  );
}
