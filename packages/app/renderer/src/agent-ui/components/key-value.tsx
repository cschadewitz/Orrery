/**
 * `key-value`: named values of one record, at most twelve pairs. A description list on
 * `KeyValueList`'s own geometry, so a screen reader hears each value as the value of its
 * name. The name is the spec's label for the field, in sans because it is a label a person
 * reads and not an identifier; the value is a typed cell.
 */
import type { JSX } from "react";
import type { UiKeyValueNode } from "@orrery/protocol";
import { DataCellView, textClass } from "../../ui/index.js";
import { Bound } from "../bound.js";
import { VIEW_BUDGET } from "../budget.js";
import { toCell } from "../cells.js";
import type { KindProps } from "../kind.js";

export function KeyValueKind({ node, view }: KindProps<UiKeyValueNode>): JSX.Element {
  return (
    <Bound binding={view.data[node.data]} timeShow={view.timeShow}>
      {(binding) => {
        const record = binding.result.record;
        return (
          <dl className="orrery-kv orrery-agentui__pairs">
            {node.pairs.slice(0, VIEW_BUDGET.pairs).map((pair, index) => (
              <div key={index} className="orrery-kv__item">
                <dt className={`orrery-agentui__pair-name ${textClass("caption")}`}>{pair.label}</dt>
                <dd className={`orrery-agentui__pair-value ${textClass("label")}`}>
                  <DataCellView cell={toCell(record?.fields[pair.field], record?.values[pair.field], view)} />
                </dd>
              </div>
            ))}
          </dl>
        );
      }}
    </Bound>
  );
}
