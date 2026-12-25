/**
 * Every case against every version (#2475): what a comparison's sentence rests on.
 *
 * It is a `VirtualList` in its `grid` role, so two hundred cases draw only the rows on screen. A
 * row is two lines, exactly: how many of its trials passed, then every other count with its word.
 * A cell wears a verdict's mark only when all of its trials share that verdict (`cellMark`).
 *
 * **One tab stop, walked in two directions.** `↑`/`↓` and `J`/`K` are the list's own keys, between
 * cases; `←`/`→` move between versions; `Enter` opens the cell's trials. The list names the
 * selected cell, not its row, in `aria-activedescendant`, and a cell's name is its case, its
 * version and every count in words, so nothing here is only a colour or a position.
 *
 * Ten versions are wider than most windows. The grid then scrolls sideways as a whole, header and
 * rows together, in the box around the list.
 */
import { useEffect, useId, useRef, type CSSProperties, type JSX, type Ref } from "react";
import type { EvalCountsView, EvalReportView } from "@orrery/protocol";
import { useKeyboard } from "../keyboard-context.js";
import { VirtualList, type VirtualListHandle } from "../list/index.js";
import { textClass } from "../ui/index.js";
import { VerdictMark } from "./eval-mark.js";
import { cellMark, cellWords, otherCounts, passedWords } from "./evals-model.js";

export interface CellRef {
  caseId: string;
  variantId: string;
}

export interface CaseGridProps {
  cases: EvalReportView["cases"];
  /** The versions in the report's order: the columns. */
  variants: readonly string[];
  selected: CellRef | undefined;
  onSelect: (cell: CellRef) => void;
  /** Look at the cell's trials. */
  onOpen: (cell: CellRef) => void;
  ref?: Ref<VirtualListHandle>;
}

const NONE: EvalCountsView = {
  planned: 0,
  passed: 0,
  failed: 0,
  ungraded: 0,
  needsPerson: 0,
  notRun: 0,
  unfinished: 0,
};

export function CaseGrid({ cases, variants, selected, onSelect, onOpen, ref }: CaseGridProps): JSX.Element {
  const id = useId();
  const row = cases.findIndex((one) => one.caseId === selected?.caseId);
  const column = Math.max(0, variants.indexOf(selected?.variantId ?? ""));
  const cellId = (caseId: string, variantId: string): string => `${id}-${caseId}.${variantId}`;

  const keyboard = useKeyboard();
  const act = useRef({ move: (_: number): void => undefined, open: (): void => undefined });
  act.current = {
    move: (by) => {
      const variantId = variants[column + by];
      const one = cases[row === -1 ? 0 : row];
      if (one === undefined || variantId === undefined) return;
      onSelect({ caseId: one.caseId, variantId });
      document.getElementById(cellId(one.caseId, variantId))?.scrollIntoView?.({ block: "nearest", inline: "nearest" });
    },
    open: () => {
      if (row !== -1) onOpen({ caseId: cases[row]!.caseId, variantId: variants[column]! });
    },
  };
  useEffect(() => {
    const off = [
      keyboard.register({ scope: "list", key: "ArrowRight", label: "Next version", action: () => act.current.move(1) }),
      keyboard.register({
        scope: "list",
        key: "ArrowLeft",
        label: "Previous version",
        action: () => act.current.move(-1),
      }),
      keyboard.register({
        scope: "list",
        key: "Enter",
        label: "Show the trials of the cell",
        action: () => act.current.open(),
      }),
    ];
    return () => off.forEach((dispose) => dispose());
  }, [keyboard]);

  return (
    <div
      className="orrery-evals__grid"
      style={{ "--evals-versions": variants.length, "--evals-cases": cases.length } as CSSProperties}
    >
      <div className="orrery-evals__grid-inner">
        <VirtualList
          {...(ref === undefined ? {} : { ref })}
          items={cases}
          label="Cases by version"
          role="grid"
          noun="case"
          variant="two-line"
          rowId={(one) => `${id}-${one.caseId}`}
          rowClassName={(_, __, isSelected) => `orrery-evals__case${isSelected ? " orrery-evals__case--selected" : ""}`}
          selectedIndex={row === -1 ? undefined : row}
          {...(row === -1 ? {} : { activeDescendant: cellId(cases[row]!.caseId, variants[column]!) })}
          onSelect={(index) => {
            const one = cases[index];
            /* A click on a cell has already chosen its version; this is the arrows. */
            if (one !== undefined && one.caseId !== selected?.caseId) {
              onSelect({ caseId: one.caseId, variantId: variants[column]! });
            }
          }}
          header={
            /* Each cell says its version itself, so the head is for the eye. */
            <div className="orrery-evals__case-cells" aria-hidden="true">
              <span className="orrery-evals__case-name">Case</span>
              {variants.map((variantId) => (
                <span key={variantId} className="orrery-evals__cell-head" title={variantId}>
                  {variantId}
                </span>
              ))}
            </div>
          }
          renderRow={(one, _, isSelected) => (
            <div className="orrery-evals__case-cells" role="presentation">
              <span className={`orrery-evals__case-name ${textClass("mono-body")}`} role="rowheader" title={one.caseId}>
                {one.caseId}
              </span>
              {variants.map((variantId, at) => {
                const counts = one.variants.find((variant) => variant.variantId === variantId)?.counts ?? NONE;
                const mark = cellMark(counts);
                const chosen = isSelected && at === column;
                const others = otherCounts(counts).join(" · ");
                return (
                  <div
                    key={variantId}
                    id={cellId(one.caseId, variantId)}
                    role="gridcell"
                    aria-selected={chosen}
                    aria-label={cellWords(one.caseId, variantId, counts)}
                    className={`orrery-evals__cell${chosen ? " orrery-evals__cell--selected" : ""}`}
                    onClick={(event) => {
                      event.stopPropagation();
                      const cell = { caseId: one.caseId, variantId };
                      onSelect(cell);
                      onOpen(cell);
                    }}
                  >
                    <span className={textClass("label")}>
                      {mark === undefined ? (
                        passedWords(counts)
                      ) : (
                        <VerdictMark mark={mark}>{passedWords(counts)}</VerdictMark>
                      )}
                    </span>
                    <span className={`orrery-evals__cell-others ${textClass("caption")}`} title={others}>
                      {others}
                    </span>
                  </div>
                );
              })}
            </div>
          )}
        />
      </div>
    </div>
  );
}
