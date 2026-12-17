/**
 * `bar-list`: labelled rows with one quiet bar each and the count printed, from a `groups`
 * binding. At most twenty rows. A label is mono when its field is Orrery's own string and
 * sans when it is a name; a value that is not a whole count draws an empty track and a dash.
 */
import type { JSX } from "react";
import type { UiBarListNode } from "@orrery/protocol";
import { BarList, type BarListRow } from "../../ui/index.js";
import { Bound, EmptyBlock, Shown } from "../bound.js";
import { VIEW_BUDGET, drawnCap } from "../budget.js";
import { countOf, wordsOf } from "../cells.js";
import type { KindProps } from "../kind.js";

export function BarListKind({ node, view }: KindProps<UiBarListNode>): JSX.Element {
  return (
    <Bound binding={view.data[node.data]} timeShow={view.timeShow}>
      {(binding) => {
        const groups = binding.result.groups;
        if (groups === undefined || groups.items.length === 0) return <EmptyBlock line={node.empty} />;
        const rows: BarListRow[] = groups.items
          .slice(0, drawnCap(node, view.bindings, VIEW_BUDGET.groups))
          .map((group, index) => {
            const words = wordsOf(groups.fields[node.label.field], group[node.label.field]);
            return {
              key: String(index),
              label: words?.text ?? "–",
              machine: words?.machine ?? false,
              value: countOf(groups.fields[node.value.field], group[node.value.field]) ?? Number.NaN,
            };
          });
        return (
          <>
            <BarList rows={rows} {...(node.noun === undefined ? {} : { noun: node.noun })} />
            <Shown shown={rows.length} truncated={groups.truncated || groups.items.length > rows.length} />
          </>
        );
      }}
    </Bound>
  );
}
