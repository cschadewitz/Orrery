/**
 * The view primitives at `#preview`: what an agent-designed view is drawn with (#1969).
 *
 * Each primitive in its four states (nothing, one row, full, and text that does not fit),
 * at both densities, inside the frame a view is always shown in. `preview.tsx` mounts this
 * once per theme, so every state is on screen in both. The data is fixed: a gallery whose
 * numbers move cannot be compared against a screenshot.
 */
import type { JSX } from "react";
import { RUN_STATUSES, type Density, type RunStatus } from "@orrery/design";
import {
  BarList,
  DataTable,
  Note,
  ObjectId,
  Stat,
  StatusCounts,
  Text,
  ViewFrame,
  ViewGrid,
  ViewSection,
  ViewStack,
  type BarListRow,
  type DataTableColumn,
  type DataTableRow,
} from "../ui/index.js";

const DENSITIES: readonly Density[] = ["comfortable", "compact"];

/* Fixed instants, as the rest of the gallery's are. */
const READ_AT = new Date("2026-12-10T14:02:31.000Z");
const STARTED_AT = new Date("2026-12-10T13:41:07.000Z");

const EVERY_STATUS: Readonly<Record<RunStatus, number>> = {
  running: 12,
  waiting: 3,
  succeeded: 148,
  failed: 4,
  cancelled: 2,
  blocked: 1,
  held: 5,
  stale: 1,
};

const WORKFLOWS: readonly BarListRow[] = [
  { key: "feature", label: "feature", machine: true, value: 9 },
  { key: "bugfix", label: "bugfix", machine: true, value: 4 },
  { key: "long", label: "nightly-dependency-refresh-and-security-audit", machine: true, value: 2 },
  { key: "review", label: "Review requests from the platform team", value: 1 },
];

const COLUMNS: readonly DataTableColumn[] = [
  { key: "run", label: "Run" },
  { key: "status", label: "Status" },
  { key: "workflow", label: "Workflow" },
  { key: "started", label: "Started" },
  { key: "elapsed", label: "Elapsed", numeric: true },
  { key: "steps", label: "Steps", numeric: true },
];

const RUN_NAMES = ["Database schema", "Export invoices as CSV", "Rate-limit the login endpoint", "Nightly build"];
const TAILS = ["7X8PXX", "5M579G", "BNH42Q", "KJH7X8", "Q6KJH7", "MMX98Q", "RZSBHN", "ER1YQS"];

/** A table row for each status, in the design system's order, then the same again to `count`. */
function rows(count: number): DataTableRow[] {
  return Array.from({ length: count }, (_, index) => {
    const status = RUN_STATUSES[index % RUN_STATUSES.length]!;
    const tail = TAILS[index % TAILS.length]!;
    return {
      key: `row-${index}`,
      cells: {
        run: {
          as: "object",
          id: `run_01M4M8A1WDAQMMX98Q${String(index).padStart(2, "0")}${tail}`,
          name: RUN_NAMES[index % RUN_NAMES.length]!,
          onOpen: noop,
        },
        status: { as: "status", status },
        workflow: {
          as: "machine",
          text: index % 5 === 2 ? "nightly-dependency-refresh-and-security-audit-of-every-package" : "feature",
        },
        started: status === "held" ? { as: "none" } : { as: "time", at: STARTED_AT, show: "absolute" },
        elapsed: status === "held" ? { as: "none" } : { as: "duration", ms: 252_000 + index * 61_000 },
        steps: { as: "count", value: (index % 7) + 1, noun: "step" },
      },
    };
  });
}

export function ViewPrimitives(): JSX.Element {
  return (
    <div className="preview__stack preview__stack--fill">
      {DENSITIES.map((density) => (
        <div
          key={density}
          className="orrery-surface preview__density"
          {...(density === "compact" ? { "data-density": "compact" } : {})}
        >
          <Text style="eyebrow">{density}</Text>
          <div className="preview__pane preview__view">
            <ViewFrame
              title="Active work"
              id={<ObjectId id="view_01M4M8A1WDAQMMX98Q6KJH7X8P" variant="header" />}
              author="the coordinator"
              revision={2}
              dataAsOf={READ_AT}
              notice="Draft from the coordinator, not kept."
            >
              <ViewStack>
                <ViewGrid columns={3}>
                  <Stat label="Waiting on you" value={3} noun="input" />
                  <Stat label="Agent sessions in use" value={2} of={8} noun="session" />
                  <Stat label="Entries the daemon did not count" value={null} noun="entry" many="entries" />
                </ViewGrid>
                <ViewGrid columns={2}>
                  <StatusCounts label="Runs started in the last 7 days" counts={EVERY_STATUS} />
                  <StatusCounts label="Runs started in the last hour" counts={{ running: 1 }} />
                  <StatusCounts label="Runs started today for the billing workflow" counts={{}} />
                </ViewGrid>
                <ViewSection title="Active runs by workflow">
                  <Note
                    author="the coordinator"
                    text="Root runs only. Open one to see the step that failed. See https://example.invalid for nothing: a URL in a note is characters."
                  />
                  <BarList label="Active runs by workflow" rows={WORKFLOWS} noun="run" />
                  <BarList label="One workflow" rows={WORKFLOWS.slice(0, 1)} noun="run" />
                  <BarList label="No workflows" rows={[]} noun="run" empty="No workflow has an active run." />
                </ViewSection>
                <ViewSection title="In flight">
                  <DataTable label="Active runs" columns={COLUMNS} rows={rows(100)} />
                  <DataTable label="One run" columns={COLUMNS} rows={rows(1)} />
                  <DataTable label="No runs" columns={COLUMNS} rows={[]} empty="Nothing is running." />
                </ViewSection>
              </ViewStack>
            </ViewFrame>
          </div>
        </div>
      ))}
    </div>
  );
}

const noop = (): void => {};
