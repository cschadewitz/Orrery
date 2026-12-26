/**
 * `orrery triggers status [<bindingId>] [--json]` (#1852; experimental flag `feedback-triggers`):
 * where each enrolled repository stands, read from the running daemon over `triggers.list` and
 * `triggers.get` (protocol 2.79). Without an id: every binding's state, source health, intake counts,
 * lanes and what asks for a person. With one: that binding's lanes, each recent batch with its
 * run, and each effect with its outcome.
 *
 * Read-only: it calls the two reads and nothing else, so it can run beside a daemon at any time.
 * It also says whether this host offers sealed verify under `feedbackTriggers.verifyIsolation`, as
 * the configuration file reads now (`feedbackSealedVerify`): the file is read and parsed, nothing
 * adopted or written, and the host is asked as `serve` asks it at its start (the probe works in a
 * directory of its own under the system's temporary directory, removed when it ends). The daemon
 * decided when it started and logged it; a configuration changed since applies at its restart.
 * It follows every page the daemon offers (bindings by id, lanes by pull request number), each
 * cursor strictly past the last, and says what a view left out rather than hiding it.
 * It shows ids, logins, counts and reason codes; the daemon sends no reviewer text to show.
 */
import { readFile } from "node:fs/promises";
import { featureTurnOn, OrreryError, parseOrreryConfig, type FeedbackTriggersConfig } from "@orrery/core";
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
import { findConfig, parseConfigFile } from "../bootstrap.js";
import { daemonCall } from "../daemon-client.js";
import {
  feedbackSealedVerify,
  sealedVerifyLines,
  type FeedbackSealedVerify,
  type FeedbackSealedVerifyHost,
} from "../feedback-sealed-verify.js";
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
    `    batch ${batch.sequence} ${short(batch.batchId)}  head ${batch.headSha.slice(0, 12)}  ${batch.events.length + batch.omittedEvents} event(s)  ${run}`,
    ...batch.effects.map((effect) => {
      const outcome = effect.outcome ? withReason(effect.outcome.outcome, effect.outcome.reason) : "undecided";
      const target =
        effect.kind === "push" && effect.candidate ? ` ${effect.candidate.slice(0, 12)} to ${effect.ref}` : "";
      return `      ${effect.kind}${target}  ${outcome}  (${effect.effectId})`;
    }),
    ...(batch.omittedEffects ? [`      (${batch.omittedEffects} more effect(s) not shown)`] : []),
  ];
}

function laneLines(lane: TriggerLaneView, view: TriggerDetailView): string[] {
  const pending = lane.pending ? `  ${lane.pending} pending` : "";
  return [
    `  PR #${lane.prNumber}  ${withReason(lane.state, lane.reason)}${pending}  round ${lane.rounds}/${view.limits.rounds}  ${lane.batchesToday}/${view.limits.batchesPerPrPerDay} today`,
    ...lane.batches.flatMap(batchLines),
    ...(lane.olderBatches ? ["    (older batches not shown)"] : []),
  ];
}

export function detailLines(view: TriggerDetailView, asOf: string): string[] {
  return [
    ...summaryLines(view, asOf),
    `  reviewers: ${view.reviewers.map((r) => `${r.login} (#${r.id})`).join(", ")}${view.omittedReviewers ? ` and ${view.omittedReviewers} more` : ""}`,
    `  workflow:  ${view.workflowId} on agent ${view.agentId}, profile ${short(view.profileDigest)}`,
    `  baseline:  ${view.baseline ? `PRs up to #${view.baseline.maxPrNumber}, ${ago(view.baseline.completedAt, asOf)}` : "not complete"}`,
    ...view.laneViews.flatMap((lane) => laneLines(lane, view)),
  ];
}

/** At most this many pages of either read: far past any workspace, and a stop for a daemon that loops. */
const PAGES_MAX = 10_000;

/** Every binding, page after page, each cursor strictly past the one before. */
async function allTriggers(call: (method: string, params: unknown) => Promise<unknown>) {
  const triggers: TriggerSummaryView[] = [];
  let cursor: string | undefined;
  let asOf = "";
  for (let page = 0; page < PAGES_MAX; page++) {
    const result = TriggersListResultSchema.parse(await call(TRIGGERS_LIST_METHOD, cursor ? { cursor } : {}));
    triggers.push(...result.triggers);
    asOf ||= result.asOf;
    if (result.nextCursor === undefined) return { triggers, asOf };
    if (cursor !== undefined && result.nextCursor <= cursor) break;
    cursor = result.nextCursor;
  }
  throw new OrreryError("NOT_SUPPORTED", "the daemon's triggers.list pages did not end");
}

/** One binding with every lane, page after page, each cursor strictly below the one before. */
async function wholeTrigger(call: (method: string, params: unknown) => Promise<unknown>, bindingId: string) {
  let laneCursor: number | undefined;
  let whole: { trigger: TriggerDetailView; asOf: string } | undefined;
  for (let page = 0; page < PAGES_MAX; page++) {
    const result = TriggersGetResultSchema.parse(
      await call(TRIGGERS_GET_METHOD, { bindingId, ...(laneCursor ? { laneCursor } : {}) }),
    );
    if (!whole) whole = result;
    else whole.trigger.laneViews.push(...result.trigger.laneViews);
    const next = result.trigger.nextLaneCursor;
    if (next === undefined) {
      const { nextLaneCursor: _last, ...trigger } = whole.trigger;
      return { trigger, asOf: whole.asOf };
    }
    if (laneCursor !== undefined && next >= laneCursor) break;
    laneCursor = next;
  }
  throw new OrreryError("NOT_SUPPORTED", "the daemon's triggers.get lane pages did not end");
}

/** The workspace's `feedbackTriggers:` as its configuration file reads now: read and parsed, nothing written. */
export async function readFeedbackTriggersSettings(
  cwd: string,
  configPath?: string,
): Promise<FeedbackTriggersConfig | undefined> {
  const file = configPath ?? (await findConfig(cwd));
  if (!file) return undefined;
  try {
    return parseOrreryConfig(parseConfigFile(file, await readFile(file, "utf8"))).feedbackTriggers;
  } catch (error) {
    throw new OrreryError("CONFIG_INVALID", `${file}: ${error instanceof Error ? error.message : String(error)}`);
  }
}

/** Sealed verify on this host, or why it is not known (a configuration that cannot be read). */
async function localSealedVerify(
  ctx: CommandContext,
  host: FeedbackSealedVerifyHost | undefined,
): Promise<FeedbackSealedVerify | { state: "unknown"; reason: string }> {
  let settings: FeedbackTriggersConfig | undefined;
  try {
    settings = await readFeedbackTriggersSettings(ctx.cwd, ctx.configPath);
  } catch (error) {
    return { state: "unknown", reason: error instanceof Error ? error.message : String(error) };
  }
  return (await feedbackSealedVerify(settings, host)).status;
}

export async function triggersStatusCommand(
  ctx: CommandContext,
  args: readonly string[],
  url: string,
  sealedVerifyHost?: FeedbackSealedVerifyHost,
): Promise<number> {
  if (args.length > 1) throw new OrreryError("CONFIG_INVALID", "triggers status takes at most one binding id");
  const hello = (await daemonCall(ctx, url, HELLO_METHOD, { client: `orrery/${ORRERY_VERSION}`, ...helloOffer() })) as
    { methods?: string[] } | undefined;
  if (!hello)
    throw new OrreryError("NOT_SUPPORTED", `no daemon answers at ${url}: start one with 'orrery serve'`, { url });
  if (!hello.methods?.includes(TRIGGERS_LIST_METHOD))
    throw new OrreryError(
      "NOT_SUPPORTED",
      `the daemon at ${url} reads no feedback triggers: it needs ${featureTurnOn("feedback-triggers")}; a release with protocol 2.79, and a credential with triggers.read`,
      { url },
    );
  const call = async (method: string, params: unknown) => {
    const result = await daemonCall(ctx, url, method, params);
    if (result === undefined) throw new OrreryError("NOT_SUPPORTED", `the daemon at ${url} stopped answering`, { url });
    return result;
  };
  const json = ctx.flags.json === true;
  const sealedLines = (sealed: Awaited<ReturnType<typeof localSealedVerify>>) =>
    sealed.state === "unknown" ? [`sealed verify: not known: ${sealed.reason}`] : sealedVerifyLines(sealed);
  if (args[0] !== undefined) {
    const { trigger, asOf } = await wholeTrigger(call, args[0]);
    const sealedVerify = await localSealedVerify(ctx, sealedVerifyHost);
    if (json) ctx.out(JSON.stringify({ trigger, asOf, sealedVerify }, null, 2));
    else for (const line of [...detailLines(trigger, asOf), ...sealedLines(sealedVerify)]) ctx.out(line);
    return 0;
  }
  const { triggers: pages, asOf } = await allTriggers(call);
  const sealedVerify = await localSealedVerify(ctx, sealedVerifyHost);
  // The daemon pages by id; a person reads them by name.
  const triggers = pages.sort(
    (a, b) => a.repositoryName.localeCompare(b.repositoryName) || a.bindingId.localeCompare(b.bindingId),
  );
  if (json) ctx.out(JSON.stringify({ triggers, asOf, sealedVerify }, null, 2));
  else {
    if (!triggers.length) ctx.out("No repository is enrolled.");
    else for (const line of triggers.flatMap((view) => summaryLines(view, asOf))) ctx.out(line);
    for (const line of sealedLines(sealedVerify)) ctx.out(line);
  }
  return 0;
}
