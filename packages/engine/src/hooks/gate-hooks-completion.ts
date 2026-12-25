/**
 * Hooks (#1941, experimental flag `hooks`; docs/hooks.md "Decisions"): configured command hooks as
 * the gates of `step.completing` and `memory.admitting`. `HookCompletionGates` is a
 * `LifecycleGateRunner`, so a decision point asks it exactly as it asks plugins' gates, and every
 * answer goes through `runGates`: a hook can only make the decision stricter. It follows
 * `HookGates` (#1940) case for case; the two differ only in their events, in `step.completing`'s
 * `artifactKind` matcher, and in `memory.admitting` taking an event outside a run.
 *
 * - **Which hooks.** The caller resolves the hooks that apply to the event (a run's, from its
 *   admitted generation and pinned workflow, `runHooks`; the daemon's for an event outside a run)
 *   with their variables and, for an event in a run, the run's envelope context. Each enabled hook
 *   whose events, scope and matcher take the event is asked, in scope then declaration order, at
 *   most `HOOK_LIMITS.hooksPerGate`, one at a time, until the decision is the event's strongest.
 *   `step.completing`'s `artifactKind` takes the event when any collected artifact's kind matches.
 * - **What runs.** As for an observe delivery, every time: the trust store is asked afresh and only
 *   a `trusted` answer's pinned copy runs (`hookLaunch`), the program and interpreter are checked
 *   against every directory agents can write now, and the hook gets only `buildHookEnvelope`'s
 *   bytes, redacted and bounded (artifact ids, kinds and sizes; a note's length and digest, its text
 *   only with `payload: full`).
 * - **What counts.** A command hook's answer is taken only through `requireAcceptedCompletion`: a
 *   pid namespace's `verified` end, or a Windows Job Object's `observed` one with `assurance: job`.
 *   From any other end (a cgroup leaf's bare `observed`, `unknown`) the hook's answer is never read
 *   and the hook counts as failed. An `http` hook's answer (#1942)
 *   is taken only from a whole answer its event takes (`judgeHookHttpGateResult`).
 * - **Closed by default.** A hook that fails counts as `hookFailureDecision(event, onFailure)`:
 *   `fail` at `step.completing` and `hold` at `memory.admitting`, unless the hook set
 *   `onFailure: continue`. A failure never counts as `retry`: only a hook's own accepted answer asks
 *   for another try. If the hooks that apply cannot be found at all, the decision is the strongest.
 * - **What is kept.** Nothing a hook wrote, except a `retry`'s reason in the verdict's `answers`, in
 *   process only, which the decision point turns into the follow-up prompt (redacted, bounded and
 *   labelled, `completion-gates.ts`), and a reason in `decidedBy` only with `retainReasons`.
 *
 * Constructed only with the flag on. Nothing in `orrery serve` constructs it.
 */
import { randomBytes } from "node:crypto";
import {
  expandHookWord,
  featureEnabled,
  hookFailureDecision,
  HOOK_LIMITS,
  hookTimeoutSeconds,
  OrreryError,
  strongestHookDecision,
  type DeclaredHook,
  type HookCommandVariables,
  type HookDecision,
  type HookEventDecision,
  type HookGateEvent,
  type HookPathRules,
  type HookRefusedRoot,
  type RealPathOf,
  HOOKS_OFF_MESSAGE,
} from "@orrery/core";
import {
  HookCompletionNotAccepted,
  requireAcceptedCompletion,
  runHookCommand,
  type HookCommandRequest,
  type HookCommandResult,
  type HookProcessSlots,
  type HookSecrets,
} from "@orrery/agents";
import type { LifecycleEventOf } from "../lifecycle/event.js";
import {
  GATE_FAILURE_CODES,
  gateFailureMessage,
  runGates,
  type Gate,
  type GateAnswerRecord,
  type GateFailure,
  type GateVerdict,
  type LifecycleGateRunner,
} from "../lifecycle/gates.js";
import type { HookCommandRunner } from "./dispatcher.js";
import { buildHookEnvelope, type HookEnvelopeContext, type HookEnvelopeDaemon } from "./envelope.js";
import { askHookHttp, type HookHttpSettings, type HookTrustReader } from "./http.js";
import { askHookTool, type HookMcpSettings, type HookOrrerySettings } from "./tools.js";
import { hookLaunch } from "./launch.js";
import { hookMatches } from "./match.js";

/** The gates whose hooks this runner asks: closed by default, with a per-hook `onFailure: continue`. */
export const HOOK_COMPLETION_GATES = ["step.completing", "memory.admitting"] as const;
export type HookCompletionGate = (typeof HOOK_COMPLETION_GATES)[number];

/** What the daemon knows about one `step.completing` or `memory.admitting` event's hooks. */
export interface HookCompletionGateScope {
  /** The hooks the event can reach, in scope then declaration order (`runHooks`). */
  readonly hooks: readonly DeclaredHook[];
  readonly variables: HookCommandVariables;
  /**
   * The run (and step) and the run's redaction. Required for an event that names a run (every
   * `step.completing`; a `memory.admitting` asked from a consolidation run); absent otherwise.
   */
  readonly run?: HookEnvelopeContext["run"];
  /** `hooks.http.allowedUrls` of the configuration the hooks were loaded from (#1942); nothing is allowed when absent. */
  readonly allowedUrls?: readonly string[] | undefined;
}

/** One hook that failed at a gate, by fixed code, and what its failure counted as. */
export interface HookCompletionGateFailure {
  readonly hookRef: string;
  readonly hookId: string;
  readonly event: HookCompletionGate;
  /** A fixed code: the launch's skip or failure, the runner's failure, `completion-unverified`, … */
  readonly reason: string;
  readonly counted: string;
}

export interface HookCompletionGatesOptions {
  readonly trust: HookTrustReader;
  /** The event's hooks and context; `undefined` (or a throw) when they cannot be found. */
  readonly scope: (event: LifecycleEventOf<HookCompletionGate>) => Promise<HookCompletionGateScope | undefined>;
  /** Whether any hook could apply at `name`: a decision point with none builds no event. Default: yes. */
  readonly hasHooks?: ((name: HookCompletionGate) => boolean) | undefined;
  /** Every directory agents can write now for the event (its run's, when it has one), asked at every launch. */
  readonly writableRoots: (event: LifecycleEventOf<HookCompletionGate>) => Promise<readonly HookRefusedRoot[]>;
  readonly daemon: HookEnvelopeDaemon;
  readonly workspaceRoot: string;
  readonly slots: HookProcessSlots;
  readonly secrets?: HookSecrets | undefined;
  readonly runner?: HookCommandRunner | undefined;
  /** How `http` hooks are posted (#1942): the runner and trust anchors. */
  readonly http?: HookHttpSettings | undefined;
  /** How `mcp` hooks are called (#1943): the grant check and the transport. Without it they fail closed. */
  readonly mcp?: HookMcpSettings | undefined;
  /** How `orrery` hooks are called (#1943): the daemon's executor. Without it they fail closed. */
  readonly orrery?: HookOrrerySettings | undefined;
  readonly rules?: HookPathRules | undefined;
  readonly realPathOf?: RealPathOf | undefined;
  /** Keep hooks' reasons in `decidedBy` (`Gate.retainReason`). Off by default. */
  readonly retainReasons?: boolean | undefined;
  /** How long past a hook's own timeout its run may take to come back, in ms. Default 5,000. */
  readonly graceMs?: number | undefined;
  /** Told of each hook that failed, by fixed code. */
  readonly failed?: ((failure: HookCompletionGateFailure) => void) | undefined;
  /** Told of each gate failure `runGates` recorded. */
  readonly gateFailed?: ((failure: GateFailure) => void) | undefined;
}

const COMPLETION: ReadonlySet<string> = new Set(HOOK_COMPLETION_GATES);
const CROCKFORD = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/** A fresh delivery id for one gate ask: a gate is asked once, never redelivered. */
function gateDeliveryId(): string {
  const bytes = randomBytes(26);
  let out = "hd_";
  for (const byte of bytes) out += CROCKFORD[byte & 31];
  return out;
}

/** A hook's failure that counts as its event's strongest decision. Its message is fixed. */
class HookCompletionGateFailed extends Error {
  constructor() {
    super("the hook failed");
  }
}

/** Configured command hooks at `step.completing` and `memory.admitting`. */
export class HookCompletionGates implements LifecycleGateRunner {
  private readonly events: ReadonlySet<string>;

  constructor(
    private readonly options: HookCompletionGatesOptions,
    events: readonly HookCompletionGate[] = HOOK_COMPLETION_GATES,
  ) {
    if (!featureEnabled("hooks")) throw new OrreryError("NOT_SUPPORTED", HOOKS_OFF_MESSAGE);
    this.events = new Set(events.filter((name) => COMPLETION.has(name)));
  }

  has(name: HookGateEvent): boolean {
    return this.events.has(name) && (this.options.hasHooks?.(name as HookCompletionGate) ?? true);
  }

  async decide<E extends HookGateEvent, C extends HookEventDecision<E>>(
    event: LifecycleEventOf<E>,
    current: C,
    signal?: AbortSignal,
  ): Promise<GateVerdict<E, C>> {
    const name = event.name;
    const strongest = strongestHookDecision(name);
    if (!this.has(name))
      return { decision: current as unknown as GateVerdict<E, C>["decision"], answers: [], failures: [] };
    const gateEvent = event as unknown as LifecycleEventOf<HookCompletionGate>;
    let scope: HookCompletionGateScope | undefined;
    try {
      scope = await this.options.scope(gateEvent);
    } catch {
      scope = undefined;
    }
    signal?.throwIfAborted();
    if (!scope) {
      // Nothing says whether a hook would have objected: closed.
      const failure: GateFailure = {
        gateId: "hooks",
        event: name,
        ...ids(event),
        reason: "threw",
        code: GATE_FAILURE_CODES.threw,
        message: gateFailureMessage("threw", { event: name }),
        counted: strongest,
      };
      this.tell(failure);
      return {
        decision: strongest as unknown as GateVerdict<E, C>["decision"],
        decidedBy: { gateId: "hooks", failed: true, failure: GATE_FAILURE_CODES.threw },
        answers: [],
        failures: [failure],
      };
    }
    const found = scope;
    const hooks = found.hooks
      .filter((hook) => hook.definition.enabled !== false && completionHookMatches(hook, gateEvent, found.run))
      .slice(0, HOOK_LIMITS.hooksPerGate);

    let decision: HookEventDecision<E> = current;
    let decidedBy: GateVerdict<E, C>["decidedBy"];
    const answers: GateAnswerRecord<E>[] = [];
    const failures: GateFailure[] = [];
    const grace = this.options.graceMs ?? 5_000;
    for (const hook of hooks) {
      if (decision === strongest) break;
      const seconds = hook.definition.timeout ?? hookTimeoutSeconds(name).default;
      const gate: Gate<E> = {
        id: hook.definition.id,
        retainReason: this.options.retainReasons === true,
        gate: (asked, _current, gateSignal) =>
          this.ask(hook, asked as unknown as LifecycleEventOf<HookCompletionGate>, found, seconds, gateSignal),
      };
      const verdict = await runGates<E, HookEventDecision<E>>(event, decision, [gate], {
        timeoutMs: seconds * 1000 + 2 * grace,
        signal,
        failed: (failure) => this.tell(failure),
      });
      const next = verdict.decision as unknown as HookEventDecision<E>;
      if (next !== decision) decidedBy = verdict.decidedBy;
      decision = next;
      answers.push(...verdict.answers);
      failures.push(...verdict.failures);
    }
    return {
      decision: decision as unknown as GateVerdict<E, C>["decision"],
      ...(decidedBy ? { decidedBy } : {}),
      answers,
      failures,
    };
  }

  /** One hook's answer at its gate, or its failure as its `onFailure` counts it. */
  private async ask(
    hook: DeclaredHook,
    event: LifecycleEventOf<HookCompletionGate>,
    scope: HookCompletionGateScope,
    seconds: number,
    signal: AbortSignal,
  ): Promise<HookDecision<HookCompletionGate> | undefined> {
    const name = event.name;
    const counted = hookFailureDecision(name, hook.definition.onFailure);
    const fail = (reason: string): undefined => {
      try {
        this.options.failed?.({ hookRef: hook.ref, hookId: hook.definition.id, event: name, reason, counted });
      } catch {
        // The listener's failure is its own.
      }
      if (counted === "continue") return undefined;
      throw new HookCompletionGateFailed();
    };

    if (hook.definition.mcp || hook.definition.orrery) {
      // A tool hook's answer is never a decision: a call that succeeded is no objection (#1943).
      const answered = await askHookTool(hook, event, {
        trust: this.options.trust,
        variables: scope.variables,
        daemon: this.options.daemon,
        workspaceRoot: this.options.workspaceRoot,
        ...(scope.run ? { run: scope.run } : {}),
        mcp: this.options.mcp,
        orrery: this.options.orrery,
        deliveryId: gateDeliveryId(),
        seconds,
        signal,
      });
      if (!answered.ok) return fail(answered.reason);
      return { decision: answered.answer.decision };
    }
    if (hook.definition.http) {
      const answered = await askHookHttp(hook, event, {
        trust: this.options.trust,
        variables: scope.variables,
        allowedUrls: scope.allowedUrls,
        daemon: this.options.daemon,
        workspaceRoot: this.options.workspaceRoot,
        ...(scope.run ? { run: scope.run } : {}),
        secrets: this.options.secrets,
        http: this.options.http,
        deliveryId: gateDeliveryId(),
        seconds,
        graceMs: this.options.graceMs ?? 5_000,
        signal,
      });
      if (!answered.ok) return fail(answered.reason);
      const { answer } = answered;
      // As a command hook's: `continue` is no objection and is not sent as a decision.
      return {
        ...(answer.decision === undefined || answer.decision === "continue" ? {} : { decision: answer.decision }),
        ...(answer.reason !== undefined ? { reason: answer.reason } : {}),
      };
    }
    const command = hook.definition.command;
    if (!command) return fail("handler-unavailable");
    const launch = await hookLaunch(hook, {
      trust: this.options.trust,
      variables: scope.variables,
      roots: () => this.options.writableRoots(event),
      rules: this.options.rules,
      realPathOf: this.options.realPathOf,
    });
    if (!launch.ok) return fail("skip" in launch ? launch.skip : launch.failure);

    const deliveryId = gateDeliveryId();
    let bytes: Uint8Array;
    try {
      const built = buildHookEnvelope(event, {
        hook: { id: hook.definition.id, payload: hook.definition.payload },
        delivery: { id: deliveryId, redelivery: false },
        daemon: this.options.daemon,
        workspaceRoot: this.options.workspaceRoot,
        ...(scope.run ? { run: scope.run } : {}),
      });
      if (!built.ok) return fail("envelope-too-large");
      bytes = built.bytes;
    } catch {
      return fail("context-unavailable");
    }
    let args: string[] | undefined;
    try {
      args = command.args?.map((word) => expandHookWord(word, scope.variables));
    } catch {
      return fail("refused");
    }
    const { runId, stepRunId } = ids(event);
    const request: HookCommandRequest<HookCompletionGate> = {
      hookId: hook.definition.id,
      event: name,
      deliveryId,
      ...(hook.definition.onFailure !== undefined ? { onFailure: hook.definition.onFailure } : {}),
      program: launch.program,
      ...(launch.interpreter !== undefined ? { interpreter: launch.interpreter } : {}),
      ...(command.shell !== undefined ? { shell: command.shell } : {}),
      ...(args !== undefined ? { args } : {}),
      ...(hook.definition.env !== undefined ? { env: hook.definition.env } : {}),
      envelope: bytes,
      timeoutSeconds: seconds,
      ...(runId !== undefined
        ? {
            run: {
              id: runId,
              ...(stepRunId !== undefined ? { stepRunId } : {}),
              workspaceDir: this.options.workspaceRoot,
            },
          }
        : {}),
    };

    // The runner keeps its own timeout; this deadline only bounds a runner that never returns.
    const stop = new AbortController();
    const abandon = () => stop.abort(signal.reason);
    signal.addEventListener("abort", abandon, { once: true });
    let timer: ReturnType<typeof setTimeout> | undefined;
    let result: HookCommandResult<HookCompletionGate> | "deadline";
    try {
      result = await Promise.race([
        (this.options.runner ?? runHookCommand)(request, {
          slots: this.options.slots,
          secrets: this.options.secrets,
          signal: stop.signal,
        }),
        new Promise<"deadline">((resolve) => {
          timer = setTimeout(
            () => {
              stop.abort(new OrreryError("CANCELLED", "the hook's deadline passed"));
              resolve("deadline");
            },
            seconds * 1000 + (this.options.graceMs ?? 5_000),
          );
        }),
      ]);
    } catch {
      signal.throwIfAborted();
      return fail("handler-error");
    } finally {
      clearTimeout(timer);
      signal.removeEventListener("abort", abandon);
    }
    signal.throwIfAborted();
    if (result === "deadline") return fail("timeout");

    let accepted;
    try {
      accepted = requireAcceptedCompletion(result);
    } catch (error) {
      if (!(error instanceof HookCompletionNotAccepted)) return fail("handler-error");
      // The end of everything the hook started was not accepted: its answer is not read.
      return fail(result.completion === "not-started" ? (result.failure ?? "refused") : "completion-unverified");
    }
    if (accepted.outcome === "failed" || accepted.outcome === "timeout")
      return fail(accepted.failure ?? (accepted.outcome === "timeout" ? "timeout" : "decision-invalid"));
    // `continue` is no objection: it leaves the decision as it stands. Sent as a decision, it would
    // read as weaker than a `retry` an earlier hook asked for, and fail the step.
    return {
      ...(accepted.decision === "continue" ? {} : { decision: accepted.decision }),
      ...(accepted.reason !== undefined ? { reason: accepted.reason } : {}),
    };
  }

  private tell(failure: GateFailure): void {
    try {
      this.options.gateFailed?.(failure);
    } catch {
      // The listener's failure is its own.
    }
  }
}

/** The run and step an event names. */
function ids(event: object): { runId?: string; stepRunId?: string } {
  const named = event as { readonly runId?: string; readonly stepRunId?: string };
  return {
    ...(named.runId === undefined ? {} : { runId: named.runId }),
    ...(named.stepRunId === undefined ? {} : { stepRunId: named.stepRunId }),
  };
}

/**
 * Whether `hook` takes `event`. `step.completing`'s `artifactKind` is not a payload field: it
 * matches when any collected artifact's kind matches, and never when no artifact was collected.
 */
export function completionHookMatches(
  hook: DeclaredHook,
  event: LifecycleEventOf<HookCompletionGate>,
  run: HookEnvelopeContext["run"],
): boolean {
  const match = (hook.definition.match ?? {}) as Readonly<Record<string, unknown>>;
  if (event.name !== "step.completing" || match.artifactKind === undefined) return hookMatches(hook, event, run);
  const { artifactKind, ...rest } = match;
  const without: DeclaredHook = { ...hook, definition: { ...hook.definition, match: rest } };
  if (!hookMatches(without, event, run)) return false;
  const onKind: DeclaredHook = { ...hook, definition: { ...hook.definition, match: { artifactKind } } };
  const payload = event.payload as { readonly artifacts: readonly { readonly kind: string }[] };
  return payload.artifacts.some((artifact) =>
    hookMatches(onKind, { name: event.name, payload: { artifactKind: artifact.kind } }, run),
  );
}
