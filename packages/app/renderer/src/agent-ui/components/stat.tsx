/**
 * `stat`: one count with its noun, optionally out of a second count. Both numbers come only
 * from bindings: a count field of a record, or `$count`, how many rows a binding matches for
 * the person looking. A value that is not a whole count is "no value", never a number
 * (rule 12).
 */
import type { JSX } from "react";
import { UI_COUNT_FIELD, type UiStatNode, type UiValueRef } from "@orrery/protocol";
import { Stat } from "../../ui/index.js";
import { Bound } from "../bound.js";
import { countOf } from "../cells.js";
import type { KindProps } from "../kind.js";
import type { BindingData, BindingState } from "../view-data.js";

/** The count a reference names in a binding that has data: `null` when it names none. */
function read(ref: UiValueRef, binding: BindingData): number | null {
  const { rows, record } = binding.result;
  if (ref.field === UI_COUNT_FIELD) return rows?.total ?? null;
  return countOf(record?.fields[ref.field], record?.values[ref.field]) ?? null;
}

export function StatKind({ node, view }: KindProps<UiStatNode>): JSX.Element {
  const total: BindingState | undefined = node.of === undefined ? undefined : view.data[node.of.data];
  return (
    <Bound binding={view.data[node.value.data]} timeShow={view.timeShow}>
      {(binding) => (
        <Stat
          label={node.label}
          value={read(node.value, binding)}
          {...(node.noun === undefined ? {} : { noun: node.noun })}
          {...(node.of === undefined ? {} : { of: total?.state === "ok" ? read(node.of, total) : null })}
        />
      )}
    </Bound>
  );
}
