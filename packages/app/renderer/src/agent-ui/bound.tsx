/**
 * A block's binding, in whichever state it is in.
 *
 * Every data-bound block goes through this, so each state is said once and the same way
 * ("Say what you cannot show", docs/design/README.md):
 *
 * - **loading**: the shape of what is coming.
 * - **no access**, **not found**, **not available**: a sentence saying which, and why. A run
 *   the person cannot see and one that does not exist read the same, on purpose.
 * - **could not load**: the call failed and there is nothing earlier to show.
 * - **last known**: the call failed, or the daemon is unreachable, and there *is* an earlier
 *   answer. The block is drawn from it, dimmed, under a line that says so and gives its age.
 *   It is never replaced by an empty state: old rows that say they are old are worth more
 *   than a blank.
 * - **empty** is the block's own to say (the spec's `empty` line), through `EmptyBlock`.
 * - **cut short**: the daemon answered with fewer rows than match, or the block draws fewer
 *   than it was sent. `Shown` says how many of how many, under the block.
 *
 * None of these is a live region for the data: a refresh that changes rows announces
 * nothing (rule 11). The state views themselves are `role="status"`, as every state view is.
 */
import type { JSX, ReactNode } from "react";
import { STATUS_PRESENTATION } from "@orrery/design";
import { StateView, Time, counted, countedOf, textClass } from "../ui/index.js";
import type { BindingData, BindingState } from "./view-data.js";

export interface BoundProps {
  /** The binding's state; `undefined` is a binding the data hook has not heard of. */
  binding: BindingState | undefined;
  /** What a time in the last-known line shows. */
  timeShow: "both" | "absolute";
  children: (data: BindingData) => ReactNode;
}

/* Each refusal is a state-view kind of its own in `semantics.json` (#1971), so the state is
   named for what it is ("no access", "not found", "not available") and not as "empty". */
const REFUSALS = {
  forbidden: {
    kind: "no-access",
    title: "No access to this data",
    body: "Your access to this daemon does not include what this block reads.",
  },
  "not-found": {
    kind: "not-found",
    title: "Nothing found",
    body: "What this block reads does not exist, or is not yours to see.",
  },
  unavailable: {
    kind: "unavailable",
    title: "Not available from this daemon",
    body: "This daemon cannot answer what this block asks. It may be older than the view.",
  },
} as const;

export function Bound({ binding, timeShow, children }: BoundProps): JSX.Element {
  if (binding === undefined || binding.state === "loading") {
    return <StateView kind="loading" title="Loading" className="orrery-agentui__state" />;
  }
  if (binding.state === "failed") {
    return (
      <StateView
        kind="error"
        title="Could not load this data"
        body="The daemon did not answer. The view asks again when it can."
        className="orrery-agentui__state"
      />
    );
  }
  if (binding.state !== "ok") {
    const { kind, title, body } = REFUSALS[binding.state];
    return <StateView kind={kind} title={title} body={body} className="orrery-agentui__state" />;
  }
  if (!binding.stale) return <>{children(binding)}</>;
  return (
    <div className="orrery-agentui__known">
      <p className={`orrery-agentui__known-label ${textClass("caption")}`}>
        <span aria-hidden="true">{STATUS_PRESENTATION.stale.glyph}</span>
        <span>Last known, read</span>
        <Time at={binding.asOf} show={timeShow} />
      </p>
      <div className="orrery-agentui__known-body">{children(binding)}</div>
    </div>
  );
}

export interface BoundAllProps {
  /** The block's bindings, in the order their states are said: the first that has no data speaks for the block. */
  bindings: readonly (BindingState | undefined)[];
  timeShow: "both" | "absolute";
  children: (data: readonly BindingData[]) => ReactNode;
}

/**
 * A block drawn from several bindings at once (a graph's nodes and its edges, #1976). It is
 * drawn only when every one answered with data; until then the first that did not says its
 * state for the block, as `Bound` says it. When any answer is a last-known one the block is
 * drawn under one "last known" line, with the age of the oldest of them.
 */
export function BoundAll({ bindings, timeShow, children }: BoundAllProps): JSX.Element {
  const data: BindingData[] = [];
  for (const binding of bindings) {
    if (binding === undefined || binding.state !== "ok") {
      return (
        <Bound binding={binding} timeShow={timeShow}>
          {() => null}
        </Bound>
      );
    }
    data.push(binding);
  }
  const stale = data.filter((one) => one.stale).sort((a, b) => a.asOf.getTime() - b.asOf.getTime())[0];
  return (
    <Bound binding={stale ?? data[0]} timeShow={timeShow}>
      {() => children(data)}
    </Bound>
  );
}

/** A block whose binding answered with no rows: the spec's own line for it. */
export function EmptyBlock({ line }: { line: string | undefined }): JSX.Element {
  return (
    <StateView
      kind="empty"
      title={line ?? "Nothing to show"}
      body="This block has no rows for you right now."
      className="orrery-agentui__state"
    />
  );
}

export interface ShownProps {
  /** Rows the block drew. */
  shown: number;
  /** Rows that match for the person looking, when the daemon counted them. */
  total?: number | undefined;
  /** The daemon said its answer is not all of them. */
  truncated: boolean;
}

/** The line under a block that does not show every row: how many of how many. Else nothing. */
export function Shown({ shown, total, truncated }: ShownProps): JSX.Element | null {
  const known = total !== undefined && total > shown;
  if (!known && !truncated) return null;
  return (
    <p className={`orrery-agentui__shown ${textClass("caption")}`}>
      {known ? `Showing ${countedOf(shown, total, "row")}.` : `Showing the first ${counted(shown, "row")}.`}
    </p>
  );
}
