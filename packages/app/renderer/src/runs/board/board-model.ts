/**
 * The words on a board card (#340), as plain functions so they are tested without a screen.
 *
 * Every line is a fact the daemon sent or the absence of one said plainly: step counts and
 * never a percentage (a workflow branches and loops, so how much is left is not known), a
 * wait named by what it waits on, a cost only where an agent reported one and always as its
 * estimate, and the per-run host load the daemon does not measure said to be unavailable
 * rather than drawn as zero (rule 12).
 */
import {
  RECOVERY_BLOCKER_TEXT,
  type DisplayStatus,
  type FollowPhase,
  type RecoveryAssessment,
  type RecoveryOption,
  type RecoveryStep,
  type RunOperationsView,
  type RunSummaryView,
  type RunTokensView,
} from "@orrery/protocol";

/**
 * What the words below read from a run: a board card's `RunSummaryView`, or a machine's run
 * row in the Machines surface (#340 over #882), which carries the same facts and no more.
 */
export interface ConsoleRun {
  waitingOn?: string | undefined;
  waitingDetail?: string | undefined;
  outcome?: string | undefined;
  operations?: Partial<Pick<RunOperationsView, "progress" | "owner">> | undefined;
}

/** Statuses that are still going somewhere: the ones the board follows by default. */
export const ACTIVE_STATUSES: ReadonlySet<DisplayStatus> = new Set(["running", "waiting", "blocked", "held", "stale"]);

/** How many runs the board follows at once. Past this, the tree is the way to see them. */
export const BOARD_LIMIT = 24;

/** What the follow state says about the data on a card. */
export const PHASE_WORDS: Record<FollowPhase, string> = {
  loading: "Loading",
  live: "Live",
  resyncing: "Catching up",
  reconnecting: "Reconnecting",
  stale: "Not current",
  terminal: "Finished",
  gone: "Not available",
};

/** "4 steps · 2 done · 1 running · 1 failed", zero buckets left out. */
export function progressText(run: ConsoleRun): string | undefined {
  const p = run.operations?.progress;
  if (!p) return undefined;
  const parts = [`${p.attempts} ${p.attempts === 1 ? "step" : "steps"}`];
  if (p.completed) parts.push(`${p.completed} done`);
  if (p.active) parts.push(`${p.active} running`);
  if (p.waiting) parts.push(`${p.waiting} waiting`);
  if (p.failed) parts.push(`${p.failed} failed`);
  if (p.skipped) parts.push(`${p.skipped} skipped`);
  return parts.join(" · ");
}

const WAITS: Record<string, string> = {
  "agent-slot": "Waiting for an agent slot",
  "human-input": "Waiting for a person",
  dependencies: "Waiting on dependencies",
  plan: "Waiting on the plan",
  "child-run": "Waiting on child runs",
  "agent-turn": "Waiting on the agent",
};

/** Why the run is parked, with the engine's detail when it recorded one. */
export function waitText(run: ConsoleRun): string | undefined {
  if (!run.waitingOn) return undefined;
  const what = WAITS[run.waitingOn] ?? `Waiting on ${run.waitingOn}`;
  return run.waitingDetail ? `${what}: ${run.waitingDetail}` : what;
}

/** Who drives the run, from its lease. */
export function ownerText(run: ConsoleRun): string | undefined {
  const ops = run.operations;
  if (!ops) return undefined;
  if (!ops.owner) return run.outcome ? undefined : "No process holds it";
  return ops.owner.lapsed ? `Lease lapsed on ${ops.owner.host}` : `Held on ${ops.owner.host}`;
}

/** `~$0.42`, or `~0.42 EUR`; an amount that would round to nothing is `<$0.01`, and zero is zero. */
export function costText({ amount, currency }: { amount: number; currency: string }): string {
  const small = amount > 0 && amount < 0.005;
  const value = small ? "0.01" : amount.toFixed(2);
  return `${small ? "<" : "~"}${currency === "USD" ? `$${value}` : `${value} ${currency}`}`;
}

const tokenCount = new Intl.NumberFormat("en-US", { notation: "compact", maximumFractionDigits: 1 });

/** `1.2M tokens in, 34K out`; `at least` when a session's own totals leave work out. */
function tokensText({ input, output, partial }: RunTokensView): string {
  return `${partial > 0 ? "at least " : ""}${tokenCount.format(input)} tokens in, ${tokenCount.format(output)} out`;
}

/**
 * What the run's agents reported spending (#1820), always as their estimate, and the tokens they
 * reported using (#345). "Not reported" is not zero, and what a sum leaves out (sessions, child runs)
 * is said beside it. "Unavailable": the daemon is older than 2.165, or the run has more reports than
 * it reads.
 */
export function usageText(run: RunSummaryView): string {
  const usage = run.operations?.usage;
  if (!usage) return "unavailable";
  const { tokens } = usage;
  const left = (counted: number) =>
    counted < usage.sessions ? [`${usage.sessions - counted} of ${usage.sessions} sessions not counted`] : [];
  const cost = usage.costs.length ? `${usage.costs.map(costText).join(" + ")} (agent estimate)` : undefined;
  // Said once when it holds for both figures, else beside the one it is about.
  const same = tokens?.counted === usage.counted;
  const parts = [
    ...(cost ? [cost, ...(same ? [] : left(usage.counted))] : []),
    ...(tokens ? [tokensText(tokens), ...left(tokens.counted)] : []),
    ...(cost ? [] : [tokens ? "cost not reported" : "not reported"]),
    ...(usage.childRuns > 0 ? ["child runs not included"] : []),
  ];
  return parts.join(" · ");
}

/**
 * Which runs the board follows: the active roots of what the filter shows, newest first,
 * and any run it was already following that has since finished, so a run that ends stays in
 * view saying so instead of vanishing. At most `BOARD_LIMIT`, finished ones dropped first.
 */
export function boardRuns(visible: readonly RunSummaryView[], following: readonly string[]): string[] {
  const shown = new Map(visible.map((run) => [run.id, run]));
  const active = visible.filter((run) => run.parentRunId === undefined && ACTIVE_STATUSES.has(run.status));
  const ids = active.map((run) => run.id);
  const kept = following.filter((id) => shown.has(id) && !ids.includes(id));
  return [...ids, ...kept].slice(0, BOARD_LIMIT);
}

/** Statuses with nothing to recover: moving, or finished well. The run summary uses the same rule. */
export const RECOVERY_QUIET: ReadonlySet<string> = new Set(["running", "waiting", "succeeded"]);

const OPTION_LABEL: Record<RecoveryOption["kind"], string> = {
  resume: "Resume",
  "checkpoint-attempt": "Checkpoint attempt",
  "new-run": "New run",
};
/** The order a card names options in: continuing the same run first, a fresh run last. */
const OPTION_ORDER: readonly RecoveryOption["kind"][] = ["resume", "checkpoint-attempt", "new-run"];

const nodes = (steps: readonly RecoveryStep[]): string => [...new Set(steps.map((s) => s.nodeId))].join(", ");

/**
 * A card's recovery preview (#357), from the daemon's own assessment and never guessed: the
 * steps that need review before anything repeats them, the first option that is not blocked
 * with exactly which steps it would run again, or, when every way back is blocked, the
 * daemon's sentence for why. The full options, checkpoints and controls are in the run's own
 * recovery section, one click away.
 */
export function recoveryLines(assessment: RecoveryAssessment): string[] {
  const lines: string[] = [];
  if (assessment.uncertain.length)
    lines.push(`Review first: ${nodes(assessment.uncertain)} may have acted outside Orrery`);
  const options = OPTION_ORDER.map((kind) => assessment.options.find((o) => o.kind === kind)).filter(
    (o): o is RecoveryOption => o !== undefined,
  );
  const open = options.find((o) => o.readiness !== "blocked");
  if (!open) {
    const blocker = options.flatMap((o) => o.blockers)[0];
    lines.push(blocker ? `No way back: ${RECOVERY_BLOCKER_TEXT[blocker]}` : "No way back offered");
    return lines;
  }
  const from =
    open.kind === "checkpoint-attempt"
      ? assessment.checkpoints.find((c) => c.stepRunId === open.checkpointStepRunId)?.nodeId
      : undefined;
  lines.push(
    `${OPTION_LABEL[open.kind]}${from ? ` after ${from}` : ""}${open.readiness === "unverified" ? " (unverified)" : ""}`,
  );
  if (open.kind !== "new-run")
    lines.push(open.runsAgain.length ? `Runs again: ${nodes(open.runsAgain)}` : "Runs nothing again");
  return lines;
}
