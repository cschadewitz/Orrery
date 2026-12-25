/**
 * Hooks (#1940, experimental flag `hooks`; docs/hooks.md "Decisions"): configured command hooks as
 * the gates of `run.admit`, `step.pre` and `prompt.pre`. `HookGates` is a `LifecycleGateRunner`, so
 * a decision point asks it exactly as it asks plugins' gates (`chainGateRunners` asks both), and
 * every answer goes through `runGates`: a hook can only make the decision stricter.
 *
 * - **Which hooks.** The caller resolves the hooks that apply to the event's run (its admitted
 *   generation and pinned workflow, `runHooks`) with their variables and the run's envelope
 *   context. Each enabled hook whose events, scope and matcher take the event is asked, in scope
 *   then declaration order, at most `HOOK_LIMITS.hooksPerGate`, one at a time, until the decision
 *   is the event's strongest. `prompt.pre`'s `followUp` matcher is `true` for a follow-up.
 * - **What runs.** As for an observe delivery (`dispatcher.ts`), every time: the trust store is asked
 *   afresh and only a `trusted` answer's pinned copy runs (`hookLaunch`), the program and
 *   interpreter are checked against every directory agents can write now, and the hook gets only
 *   `buildHookEnvelope`'s bytes, redacted and bounded.
 * - **What counts.** A command hook's answer is taken only through `requireAcceptedCompletion`: a
 *   pid namespace's `verified` end, or a Windows Job Object's `observed` one with `assurance: job`.
 *   From any other end (a cgroup leaf's bare `observed`, `unknown`) the hook's answer is never read
 *   and the hook counts as failed. An `http` hook's answer (#1942) is taken only from a
 *   whole answer its event takes (`judgeHookHttpGateResult`): a `200` decision body or a `204`,
 *   from a URL `hooks.http.allowedUrls` allows at that send; anything else fails.
 * - **Closed by default.** A hook that fails (untrusted, refused, its end not accepted, timed out, exited
 *   other than 0 or 2, answered something its event does not take) counts as its event's failure
 *   decision, `hookFailureDecision(event, onFailure)`: the strongest decision unless the hook set
 *   `onFailure: continue`. A failure that counts as the strongest is recorded by `runGates` as
 *   `HOOK_GATE_THREW` (`HOOK_GATE_TIMEOUT` if the runner itself never returned), so the decision
 *   point names the hook and says it failed; one that counts as `continue` objects to nothing. The
 *   hook's own failure reason, a fixed code, goes to `failed`. If the hooks that apply cannot be
 *   found at all, the decision is the strongest: nothing says whether a hook would have refused.
 * - **What is kept.** Nothing a hook wrote, except what the decision point may keep under the
 *   contract: a reason only with `retainReasons` (redacted and bounded where it is recorded) and
 *   `prompt.pre` context (redacted and bounded where it is appended, `gate-outcomes.ts`).
 *
 * Constructed only with the flag on. Nothing in `orrery serve` constructs it yet: like the
 * dispatcher, it needs each run's admitted hooks and envelope context by run id.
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
export const HOOK_ADMISSION_GATES = ["run.admit", "step.pre", "prompt.pre"] as const;
export type HookAdmissionGate = (typeof HOOK_ADMISSION_GATES)[number];

/** What the daemon knows about one gate event's hooks. */
export interface HookGateScope {
  /** The hooks the event can reach, in scope then declaration order (`runHooks`). */
  readonly hooks: readonly DeclaredHook[];
  readonly variables: HookCommandVariables;
  /** The run (and step) and the run's redaction: every one of these gates is in a run. */
  readonly run: NonNullable<HookEnvelopeContext["run"]>;
  /** `hooks.http.allowedUrls` of the configuration the hooks were loaded from (#1942); nothing is allowed when absent. */
  readonly allowedUrls?: readonly string[] | undefined;
}

/** One hook that failed at a gate, by fixed code, and what its failure counted as. */
export interface HookGateFailure {
  readonly hookRef: string;
  readonly hookId: string;
  readonly event: HookAdmissionGate;
  /** A fixed code: the launch's skip or failure, the runner's failure, `completion-unverified`, … */
  readonly reason: string;
  readonly counted: string;
}

export interface HookGatesOptions {
  readonly trust: HookTrustReader;
  /** The event's hooks and context; `undefined` (or a throw) when they cannot be found. */
  readonly scope: (event: LifecycleEventOf<HookAdmissionGate>) => Promise<HookGateScope | undefined>;
  /** Whether any hook could apply at `name`: a decision point with none builds no event. Default: yes. */
  readonly hasHooks?: ((name: HookAdmissionGate) => boolean) | undefined;
  /** Every directory agents can write now for the event's run, asked at every launch. */
  readonly writableRoots: (event: LifecycleEventOf<HookAdmissionGate>) => Promise<readonly HookRefusedRoot[]>;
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
  /** Keep hooks' reasons in the verdict (`Gate.retainReason`). Off by default. */
  readonly retainReasons?: boolean | undefined;
  /** How long past a hook's own timeout its run may take to come back, in ms. Default 5,000. */
  readonly graceMs?: number | undefined;
  /** Told of each hook that failed, by fixed code. */
  readonly failed?: ((failure: HookGateFailure) => void) | undefined;
  /** Told of each gate failure `runGates` recorded. */
  readonly gateFailed?: ((failure: GateFailure) => void) | undefined;
}

const ADMISSION: ReadonlySet<string> = new Set(HOOK_ADMISSION_GATES);
const CROCKFORD = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/** A fresh delivery id for one gate ask: a gate is asked once, never redelivered. */
export function hookGateDeliveryId(): string {
  const bytes = randomBytes(26);
  let out = "hd_";
  for (const byte of bytes) out += CROCKFORD[byte & 31];
  return out;
}

/** A hook's failure that counts as its event's strongest decision. Its message is fixed. */
class HookGateHookFailed extends Error {
  constructor() {
    super("the hook failed");
  }
}

/** Configured command hooks at `run.admit`, `step.pre` and `prompt.pre`. */
export class HookGates implements LifecycleGateRunner {
  private readonly events: ReadonlySet<string>;

  constructor(
    private readonly options: HookGatesOptions,
    events: readonly HookAdmissionGate[] = HOOK_ADMISSION_GATES,
  ) {
    if (!featureEnabled("hooks")) throw new OrreryError("NOT_SUPPORTED", HOOKS_OFF_MESSAGE);
    this.events = new Set(events.filter((name) => ADMISSION.has(name)));
  }

  has(name: HookGateEvent): boolean {
    return this.events.has(name) && (this.options.hasHooks?.(name as HookAdmissionGate) ?? true);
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
    const gateEvent = event as unknown as LifecycleEventOf<HookAdmissionGate>;
    let scope: HookGateScope | undefined;
    try {
      scope = await this.options.scope(gateEvent);
    } catch {
      scope = undefined;
    }
    signal?.throwIfAborted();
    if (!scope) {
      // Nothing says whether a hook would have refused: closed.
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
    const matchView = matchable(gateEvent);
    const hooks = found.hooks
      .filter((hook) => hook.definition.enabled !== false && hookMatches(hook, matchView, found.run))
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
          this.ask(hook, asked as unknown as LifecycleEventOf<HookAdmissionGate>, found, seconds, gateSignal),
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
    event: LifecycleEventOf<HookAdmissionGate>,
    scope: HookGateScope,
    seconds: number,
    signal: AbortSignal,
  ): Promise<HookDecision<HookAdmissionGate> | undefined> {
    const name = event.name;
    const counted = hookFailureDecision(name, hook.definition.onFailure);
    const fail = (reason: string): undefined => {
      try {
        this.options.failed?.({ hookRef: hook.ref, hookId: hook.definition.id, event: name, reason, counted });
      } catch {
        // The listener's failure is its own.
      }
      if (counted === "continue") return undefined;
      throw new HookGateHookFailed();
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
        deliveryId: hookGateDeliveryId(),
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
        deliveryId: hookGateDeliveryId(),
        seconds,
        graceMs: this.options.graceMs ?? 5_000,
        signal,
      });
      if (!answered.ok) return fail(answered.reason);
      const { answer } = answered;
      return {
        decision: answer.decision,
        ...(answer.reason !== undefined ? { reason: answer.reason } : {}),
        ...(name === "prompt.pre" && "context" in answer && answer.context !== undefined
          ? { context: answer.context }
          : {}),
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

    const deliveryId = hookGateDeliveryId();
    let bytes: Uint8Array;
    try {
      const built = buildHookEnvelope(event, {
        hook: { id: hook.definition.id, payload: hook.definition.payload },
        delivery: { id: deliveryId, redelivery: false },
        daemon: this.options.daemon,
        workspaceRoot: this.options.workspaceRoot,
        run: scope.run,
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
    const request: HookCommandRequest<HookAdmissionGate> = {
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
    let result: HookCommandResult<HookAdmissionGate> | "deadline";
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
      // The program started (or not) and the end of everything it started was not accepted: its
      // answer, whatever it was, is not read.
      return fail(result.completion === "not-started" ? (result.failure ?? "refused") : "completion-unverified");
    }
    if (accepted.outcome === "failed" || accepted.outcome === "timeout")
      return fail(accepted.failure ?? (accepted.outcome === "timeout" ? "timeout" : "decision-invalid"));
    return {
      decision: accepted.decision,
      ...(accepted.reason !== undefined ? { reason: accepted.reason } : {}),
      ...(name === "prompt.pre" && accepted.context !== undefined ? { context: accepted.context } : {}),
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

/** The event as a matcher reads it: `prompt.pre`'s `followUp` is `true` for any follow-up. */
function matchable(event: LifecycleEventOf<HookAdmissionGate>): { name: HookAdmissionGate; payload: object } {
  if (event.name !== "prompt.pre") return event;
  const payload = event.payload as { followUp: number };
  return { name: event.name, payload: { ...payload, followUp: payload.followUp > 0 } };
}
