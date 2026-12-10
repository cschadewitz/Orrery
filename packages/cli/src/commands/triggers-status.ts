/**
 * `orrery triggers status [<bindingId>] [--json]` (#1852; incubating flag `feedback-triggers`):
 * where each enrolled repository stands, read from the running daemon over `triggers.list` and
 * `triggers.get` (protocol 2.79). Without an id: every binding's state, source health, intake counts,
 * lanes and what asks for a person. With one: that binding's lanes, each recent batch with its
 * run, and each effect with its outcome.
 *
 * Read-only: it calls the two reads and nothing else, so it can run beside a daemon at any time.
 * It shows ids, logins, counts and reason codes; the daemon sends no reviewer text to show.
 */
import { OrreryError } from "@orrery/core";
import {
  HELLO_METHOD,
  helloOffer,
  TRIGGERS_GET_METHOD,
  TRIGGERS_LIST_METHOD,
  TriggersGetResultSchema,
  TriggersListResultSchema,
  triggerAttention,
  type TriggerBatchView,
  type TriggerDetailView,
  type TriggerLaneView,
  type TriggerSummaryView,
} from "@orrery/protocol";
import { daemonCall } from "../daemon-client.js";
import { ORRERY_VERSION, type CommandContext } from "./index.js";

const LANE_ORDER = [
  "running",
  "publishing",
  "dispatched",
  "sealed",
  "accumulating",
  "held",
  "uncertain",
  "idle",
] as const;

/** `2m`, `3h`, `4d`: how long before `asOf` a time was. */
export function ago(at: string, asOf: string): string {
  const seconds = Math.max(0, Math.round((Date.parse(asOf) - Date.parse(at)) / 1000));
  if (seconds < 60) return `${seconds}s ago`;
  if (seconds < 3600) return `${Math.floor(seconds / 60)}m ago`;
  if (seconds < 86400) return `${Math.floor(seconds / 3600)}h ago`;
  return `${Math.floor(seconds / 86400)}d ago`;
}

const short = (id: string) => id.replace(/^sha256:/, "").slice(0, 12);
const withReason = (state: string, reason: string | undefined) => (reason ? `${state} (${reason})` : state);

export function summaryLines(view: TriggerSummaryView, asOf: string): string[] {
  const { source, events } = view;
  const scan = source.lastCompleteScanAt
    ? `last complete scan ${ago(source.lastCompleteScanAt, asOf)}`
    : "no complete scan yet";
  const lanes = LANE_ORDER.filter((state) => view.lanes[state]).map((state) => `${view.lanes[state]} ${state}`);
  const attention = triggerAttention(view);
  const asks = [
    ...(attention.suspended ? ["binding suspended"] : []),
    ...(attention.held ? [`${attention.held} held`] : []),
    ...(attention.uncertain ? [`${attention.uncertain} uncertain`] : []),
  ];
  return [
    `${view.bindingId}  ${view.repositoryName} (#${view.repositoryId})  ${withReason(view.state, view.reason)}  rev ${view.revision}`,
    `  source:    ${withReason(source.state, source.reason)}, ${scan}, ${source.dropped} dropped, ${source.saturatedPrs} saturated`,
    `  events:    ${events.accepted} accepted, ${events.suppressed} suppressed, ${events.baseline} baseline, ${events.superseded} superseded, ${events.tombstoned} tombstoned`,
    `  lanes:     ${lanes.length ? lanes.join(", ") : "none"}`,
    ...(asks.length ? [`  attention: ${asks.join(", ")}`] : []),
  ];
}

function batchLines(batch: TriggerBatchView): string[] {
  const dispatch = batch.dispatch;
  const run = dispatch?.runId
    ? `run ${dispatch.runId}`
    : dispatch
      ? `admission ${dispatch.operationId ? `${dispatch.operationId} ` : ""}not yet answered`
      : "not dispatched";
  return [
    `    batch ${batch.sequence} ${short(batch.batchId)}  head ${batch.headSha.slice(0, 12)}  ${batch.events.length} event(s)  ${run}`,
    ...batch.effects.map((effect) => {
      const outcome = effect.outcome ? withReason(effect.outcome.outcome, effect.outcome.reason) : "undecided";
      const target =
        effect.kind === "push" && effect.candidate ? ` ${effect.candidate.slice(0, 12)} to ${effect.ref}` : "";
      return `      ${effect.kind}${target}  ${outcome}  (${effect.effectId})`;
    }),
  ];
}

function laneLines(lane: TriggerLaneView, view: TriggerDetailView): string[] {
  const pending = lane.pending ? `  ${lane.pending} pending` : "";
  return [
    `  PR #${lane.prNumber}  ${withReason(lane.state, lane.reason)}${pending}  round ${lane.rounds}/${view.limits.rounds}  ${lane.batchesToday}/${view.limits.batchesPerPrPerDay} today`,
    ...lane.batches.flatMap(batchLines),
  ];
}

export function detailLines(view: TriggerDetailView, asOf: string): string[] {
  return [
    ...summaryLines(view, asOf),
    `  reviewers: ${view.reviewers.map((r) => `${r.login} (#${r.id})`).join(", ")}`,
    `  workflow:  ${view.workflowId} on agent ${view.agentId}, profile ${short(view.profileDigest)}`,
    `  baseline:  ${view.baseline ? `PRs up to #${view.baseline.maxPrNumber}, ${ago(view.baseline.completedAt, asOf)}` : "not complete"}`,
    ...view.laneViews.flatMap((lane) => laneLines(lane, view)),
    ...(view.omittedLanes ? [`  (${view.omittedLanes} more idle or older lanes not shown)`] : []),
  ];
}

export async function triggersStatusCommand(
  ctx: CommandContext,
  args: readonly string[],
  url: string,
): Promise<number> {
  if (args.length > 1) throw new OrreryError("CONFIG_INVALID", "triggers status takes at most one binding id");
  const hello = (await daemonCall(ctx, url, HELLO_METHOD, { client: `orrery/${ORRERY_VERSION}`, ...helloOffer() })) as
    { methods?: string[] } | undefined;
  if (!hello)
    throw new OrreryError("NOT_SUPPORTED", `no daemon answers at ${url}: start one with 'orrery serve'`, { url });
  if (!hello.methods?.includes(TRIGGERS_LIST_METHOD))
    throw new OrreryError(
      "NOT_SUPPORTED",
      `the daemon at ${url} reads no feedback triggers: it needs ORRERY_INCUBATING=feedback-triggers, a release with protocol 2.79, and a credential with triggers.read`,
      { url },
    );
  const call = async (method: string, params: unknown) => {
    const result = await daemonCall(ctx, url, method, params);
    if (result === undefined) throw new OrreryError("NOT_SUPPORTED", `the daemon at ${url} stopped answering`, { url });
    return result;
  };
  const json = ctx.flags.json === true;
  if (args[0] !== undefined) {
    const { trigger, asOf } = TriggersGetResultSchema.parse(await call(TRIGGERS_GET_METHOD, { bindingId: args[0] }));
    if (json) ctx.out(JSON.stringify({ trigger, asOf }, null, 2));
    else for (const line of detailLines(trigger, asOf)) ctx.out(line);
    return 0;
  }
  const { triggers, asOf } = TriggersListResultSchema.parse(await call(TRIGGERS_LIST_METHOD, {}));
  if (json) ctx.out(JSON.stringify({ triggers, asOf }, null, 2));
  else if (!triggers.length) ctx.out("No repository is enrolled.");
  else for (const line of triggers.flatMap((view) => summaryLines(view, asOf))) ctx.out(line);
  return 0;
}
