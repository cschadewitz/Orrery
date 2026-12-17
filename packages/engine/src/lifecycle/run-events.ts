/**
 * The lifecycle bus (#1932, experimental flag `hooks`; docs/hooks.md): a run's log, mapped to its
 * lifecycle events.
 *
 * In the style of the daemon's `notifications.ts`, and a pure fold for the same reason: what a
 * run's records yield depends on those records alone, so the bus, a replay after a restart and a
 * test all get the same events from the same log. A fold (`RunLifecycleFold`) starts at the run's
 * first record and is fed every record in `seq` order; it keeps only what a later record needs
 * and the record itself does not say: when the run was created (a finished run's duration), each
 * input request's kind (an answer's), each tool call's title, kind and first update (its
 * `tool.post`), and which requests and tool calls were already reported, so each is reported once.
 *
 * | Record | Lifecycle event |
 * | --- | --- |
 * | `run.started`, `run.paused`, `run.resumed` | the same name |
 * | `run.completed`, `run.failed`, `run.cancelled` | `run.finished` |
 * | `step.scheduled` with the edge it came along, on its first attempt | `node.transition` |
 * | `step.started`, `step.waiting` | the same name |
 * | `step.completed`, `step.failed`, `step.cancelled`, `step.skipped` | `step.finished` |
 * | `agent.session.opened`, `agent.session.closed` | the same name |
 * | `agent.update` of a tool call, the first time it reaches `completed` or `failed` | `tool.post` |
 * | `agent.permission` | `permission.decided` |
 * | `human.requested` | `input.opened` |
 * | `human.answered`, or a recorded continuation or revision that carries the answer, once per request | `input.answered` |
 * | `artifact.recorded` | `artifact.recorded` |
 *
 * Every other record yields nothing. A retry of a step (attempt 2 or later) is not a transition:
 * it comes along no edge, even where the log repeats the edge that led to the first attempt.
 *
 * Exact, never estimated: a value the log does not hold is left out where the payload allows it
 * (a tool call's duration when its first update is its last; its output when the log kept only
 * the first 2,000 characters, because a digest of a cut body would name content that never
 * existed; an error code longer than a code may be). A required value the log does not hold (an
 * answer to a request the log never opened) yields no event. `agent.session.opened` has no
 * `driver`: the log does not record one.
 */
import {
  sha256,
  toolBodyTruncated,
  type HookPayload,
  type LifecycleEvent,
  type OrreryEvent,
  type OrreryEventOf,
  type ToolCallBody,
} from "@orrery/core";
import { hookText, lifecycleEvent } from "./event.js";

/** An `OrreryError` code as a lifecycle payload may carry one. */
const CODE_CHARS = 64;

type HookInputKind = HookPayload<"input.opened">["kind"];

interface ToolCallState {
  /** When the call's first update was recorded. */
  readonly firstAt: string;
  title?: string;
  kind?: string;
  output?: ToolCallBody;
  reported: boolean;
}

/** What a run's earlier records tell its later ones. Feed it every record, in order, from `seq` 0. */
export class RunLifecycleFold {
  /** The `seq` of the last record folded; -1 before the first. */
  seq = -1;
  createdAt: string | undefined;
  readonly requestKinds = new Map<string, HookInputKind>();
  readonly answered = new Set<string>();
  readonly toolCalls = new Map<string, ToolCallState>();

  constructor(readonly runId: string) {}
}

/**
 * The lifecycle events `event` yields, after folding it into `fold`. Throws for a record of
 * another run or out of sequence: a fold that skipped a record would map the rest wrongly.
 */
export function mapRunEvent(fold: RunLifecycleFold, event: OrreryEvent): LifecycleEvent[] {
  if (event.runId !== fold.runId) throw new Error(`record of run ${event.runId} folded into run ${fold.runId}`);
  if (event.seq !== fold.seq + 1)
    throw new Error(`run ${fold.runId}: record ${event.seq} folded after record ${fold.seq}`);
  fold.seq = event.seq;
  const run = { runId: event.runId };
  const step = (stepRunId: string) => ({ runId: event.runId, stepRunId });
  const at = event.at;

  switch (event.type) {
    case "run.created":
      fold.createdAt = event.at;
      return [];
    case "run.started":
      return [lifecycleEvent("run.started", at, run, {})];
    case "run.resumed":
      return [lifecycleEvent("run.resumed", at, run, {})];
    case "run.paused":
      return [
        lifecycleEvent("run.paused", at, run, {
          ...(event.payload.reason === undefined ? {} : { reason: hookText(event.payload.reason) }),
        }),
      ];
    case "run.completed":
      return [runFinished(fold, event, { status: "completed", outcome: event.payload.outcome })];
    case "run.failed":
      return [
        runFinished(fold, event, { status: "failed", outcome: "failure", ...errorCode(event.payload.error.code) }),
      ];
    case "run.cancelled":
      return [runFinished(fold, event, { status: "cancelled", outcome: "cancelled" })];

    case "step.scheduled": {
      const edge = event.payload.viaEdge;
      if (!edge || event.payload.attempt !== 1) return [];
      return [
        lifecycleEvent("node.transition", at, run, {
          from: edge.from,
          to: event.payload.nodeId,
          ...(edge.label === undefined ? {} : { label: edge.label }),
        }),
      ];
    }
    case "step.started":
      return [
        lifecycleEvent("step.started", at, step(event.payload.stepRunId), {
          inputArtifactIds: [...event.payload.inputArtifactIds],
        }),
      ];
    case "step.waiting":
      return [
        lifecycleEvent("step.waiting", at, step(event.payload.stepRunId), {
          on: event.payload.on,
          ...(event.payload.detail === undefined ? {} : { detail: hookText(event.payload.detail) }),
        }),
      ];
    case "step.completed":
      return [lifecycleEvent("step.finished", at, step(event.payload.stepRunId), { status: "completed" })];
    case "step.failed":
      return [
        lifecycleEvent("step.finished", at, step(event.payload.stepRunId), {
          status: "failed",
          ...errorCode(event.payload.error.code),
          retryable: event.payload.willRetry,
        }),
      ];
    case "step.cancelled":
      return [lifecycleEvent("step.finished", at, step(event.payload.stepRunId), { status: "cancelled" })];
    case "step.skipped":
      return [lifecycleEvent("step.finished", at, step(event.payload.stepRunId), { status: "skipped" })];

    case "agent.session.opened":
      return [
        lifecycleEvent("agent.session.opened", at, step(event.payload.stepRunId), {
          sessionId: event.payload.sessionId,
          ...(event.payload.model === undefined ? {} : { model: event.payload.model }),
        }),
      ];
    case "agent.session.closed":
      return [
        lifecycleEvent("agent.session.closed", at, step(event.payload.stepRunId), {
          sessionId: event.payload.sessionId,
          ...(event.payload.error ? errorCode(event.payload.error.code) : {}),
        }),
      ];
    case "agent.update":
      return toolPost(fold, event);
    case "agent.permission": {
      const rule = event.payload.rule;
      return [
        lifecycleEvent("permission.decided", at, step(event.payload.stepRunId), {
          ...(event.payload.toolCallId === undefined ? {} : { toolCallId: event.payload.toolCallId }),
          decision: event.payload.decision,
          ...(rule ? { basis: rule.basis } : {}),
          ...(rule?.layer === undefined
            ? {}
            : { rule: { layer: rule.layer, ...(rule.index === undefined ? {} : { index: rule.index }) } }),
          // The hooks that made it stricter (#1938): ids and decisions only, as the payload takes them.
          ...(rule?.hooks === undefined
            ? {}
            : { hooks: rule.hooks.map(({ hookId, decision }) => ({ hookId, decision })) }),
        }),
      ];
    }

    case "human.requested":
      fold.requestKinds.set(event.payload.requestId, event.payload.kind);
      return [
        lifecycleEvent("input.opened", at, step(event.payload.stepRunId), {
          requestId: event.payload.requestId,
          kind: event.payload.kind,
          question: hookText(event.payload.question),
          options: event.payload.options.map((option) => ({ id: option.id, label: option.label })),
        }),
      ];
    case "human.answered":
      return inputAnswered(fold, at, event.payload);
    case "continuation.recorded":
    case "revision.recorded":
      return event.payload.decision ? inputAnswered(fold, at, event.payload.decision) : [];

    case "artifact.recorded": {
      const artifact = event.payload.artifact;
      return [
        lifecycleEvent("artifact.recorded", at, step(event.payload.stepRunId), {
          artifactId: artifact.id,
          kind: artifact.kind,
          name: artifact.name,
          size: artifact.size,
          digest: `sha256:${artifact.contentHash}`,
        }),
      ];
    }
    default:
      return [];
  }
}

function errorCode(code: string): { errorCode?: string } {
  return code.length > 0 && code.length <= CODE_CHARS ? { errorCode: code } : {};
}

function runFinished(
  fold: RunLifecycleFold,
  event: OrreryEventOf<"run.completed" | "run.failed" | "run.cancelled">,
  end: Omit<HookPayload<"run.finished">, "durationMs">,
): LifecycleEvent {
  const duration = elapsed(fold.createdAt, event.at);
  // A log without its `run.created` has no duration; the event is then refused where it is checked.
  return lifecycleEvent("run.finished", event.at, { runId: event.runId }, {
    ...end,
    ...(duration === undefined ? {} : { durationMs: duration }),
  } as HookPayload<"run.finished">);
}

function inputAnswered(
  fold: RunLifecycleFold,
  at: string,
  answer: {
    stepRunId: string;
    requestId: string;
    answer: string;
    actor?: { principalId: string } | undefined;
  },
): LifecycleEvent[] {
  const kind = fold.requestKinds.get(answer.requestId);
  if (kind === undefined || fold.answered.has(answer.requestId)) return [];
  fold.answered.add(answer.requestId);
  return [
    lifecycleEvent(
      "input.answered",
      at,
      { runId: fold.runId, stepRunId: answer.stepRunId },
      {
        requestId: answer.requestId,
        kind,
        answer: answer.answer,
        ...(answer.actor ? { answeredByPrincipalId: answer.actor.principalId } : {}),
      },
    ),
  ];
}

function toolPost(fold: RunLifecycleFold, event: OrreryEventOf<"agent.update">): LifecycleEvent[] {
  const update = event.payload.update;
  if ((update.kind !== "tool_call" && update.kind !== "tool_call_update") || update.toolCallId === undefined) return [];
  // Tool call ids are the agent's, unique within its session only.
  const key = `${event.payload.sessionId}\u0000${update.toolCallId}`;
  let call = fold.toolCalls.get(key);
  const first = call === undefined;
  if (!call) {
    call = { firstAt: event.at, reported: false };
    fold.toolCalls.set(key, call);
  }
  if (update.title !== undefined) call.title = update.title;
  if (update.toolKind !== undefined) call.kind = update.toolKind;
  if (update.result !== undefined) call.output = update.result;
  if (call.reported || (update.status !== "completed" && update.status !== "failed")) return [];
  call.reported = true;
  const duration = first ? undefined : elapsed(call.firstAt, event.at);
  const output = call.output && !toolBodyTruncated(call.output) ? call.output : undefined;
  return [
    lifecycleEvent(
      "tool.post",
      event.at,
      { runId: event.runId, stepRunId: event.payload.stepRunId },
      {
        toolCallId: update.toolCallId,
        ...(call.kind === undefined ? {} : { kind: call.kind }),
        title: hookText(call.title ?? ""),
        status: update.status,
        ...(duration === undefined ? {} : { durationMs: duration }),
        ...(output ? { output: { length: output.length, digest: `sha256:${sha256(output.text)}` } } : {}),
      },
    ),
  ];
}

/** Milliseconds from `from` to `to` by Orrery's clock; undefined when either is not a time or time ran back. */
function elapsed(from: string | undefined, to: string): number | undefined {
  if (from === undefined) return undefined;
  const ms = Date.parse(to) - Date.parse(from);
  return Number.isSafeInteger(ms) && ms >= 0 ? ms : undefined;
}
