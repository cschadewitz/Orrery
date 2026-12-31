/**
 * Hooks (#1943, experimental flag `hooks`; docs/hooks.md "The `mcp` and `orrery` handlers"): what the
 * dispatcher and the gates share for the two tool handlers.
 *
 * - **Input.** The delivery's envelope is built by `buildHookEnvelope` only (redacted, bounded), and
 *   the hook's fixed template takes whole envelope fields from it (`resolveHookTemplate`). Nothing
 *   is interpolated into a string.
 * - **Trust** (`bindHookTrust`): `HookTrustStore.check` afresh at every call, bound to the grant it
 *   saw: `confirmTrust`, called synchronously as the last thing before the call with no await in
 *   between, reads the hook's record again and calls nothing unless it is that very grant. A
 *   revocation, a re-trust or a missing record is `untrusted` with nothing called (`sent: "no"`).
 *   The principal the call is made as is the one recorded as granting that trust.
 * - **`mcp`.** Before the call the trusting principal's grant of the server is asked afresh
 *   (`HookMcpSettings.grant`, which a daemon decides and audits as `capability.use`); a refusal is
 *   `server-not-granted` and nothing is called. The grant it gives is re-checked synchronously beside
 *   the trust, immediately before the call, and by the transport again before the tool call leaves
 *   (`HookMcpCall.confirm`). Observe deliveries record their intent in the effect
 *   outbox before the call (`HookMcpEffects`) and exactly one outcome after.
 * - **`orrery`.** Only a read tool, or `cancel_run` (and `pause`, once the registry has it) on the
 *   run that triggered the hook (`hookOrreryToolKind`). A `runId` argument that is not the
 *   triggering run is `run-not-allowed`; a run tool is always given the triggering run. The call is
 *   made through `HookOrrerySettings.execute` as the trusting principal with `via: { hook,
 *   delivery }`, which the daemon carries onto the actor of every event and audit record the call
 *   writes; `execute` calls `confirm` (the trust binding) synchronously as the last thing before the
 *   operation's handler. No effect outbox: a read has no effect, and a run tool's only effect is
 *   on Orrery's own run, recorded in its log by the call itself; a redelivery after a crash repeats
 *   it under the same delivery id, and cancelling a run that is already cancelled changes nothing.
 * - **What is kept.** Fixed codes, sizes and durations. Never the arguments, the tool's output or an
 *   error's message: a tool's answer is measured and dropped. At a gate, a tool hook's answer is
 *   never read as a decision: a call that succeeded is `continue`, anything else is the hook's
 *   failure, which its event counts as its failure decision. So a tool hook only ever tightens.
 */
import { createHash } from "node:crypto";
import {
  canonicalHookJson,
  hookMcpEffectId,
  hookOrreryToolKind,
  hookTimeoutSeconds,
  HOOK_LIMITS,
  HOOK_MCP_EFFECT_KIND,
  resolveHookTemplate,
  type DeclaredHook,
  type HookCommandVariables,
  type HookDecision,
  type HookEventName,
  type HookGateEvent,
  type HookMcpEffectOutcome,
  type HookTemplate,
  type HookToolFailure,
  type HookVia,
  type LifecycleEvent,
} from "@orrery/core";
import { hookOutboxId, type HookMcpEffectOutbox, type HookMcpEffectView, type InboxWriteOptions } from "@orrery/store";
import { performance } from "node:perf_hooks";
import type { LifecycleEventOf } from "../lifecycle/event.js";
import { buildHookEnvelope, type HookEnvelopeContext, type HookEnvelopeDaemon } from "./envelope.js";
import { bindHookTrust, type HookBoundLaunch, type HookTrustReader } from "./http.js";

type Json = string | number | boolean | null;

/** Thrown by a transport or executor that knows the call never left: nothing was called. */
export class HookToolNotSent extends Error {
  constructor() {
    super("the tool was not called");
    this.name = "HookToolNotSent";
  }
}

/**
 * The trusting principal's grant of one server, as it stands now, and how to ask again
 * synchronously. A refusal is `server-not-granted`, or `refused` when the server is one no hook may
 * start (`refused: true`, a program agents can write). `still` answers `"stale"` when what the grant
 * was decided from has changed (the active configuration, the directories agents can write): nothing
 * is called, and a later attempt decides afresh, so it is `connect` rather than a final refusal.
 */
export type HookToolGrant =
  | { readonly granted: true; readonly still: () => boolean | "stale" }
  | { readonly granted: false; readonly refused?: true };

/** One use of a server to decide: whose, which, and for what. */
export interface HookMcpUse {
  readonly principalId: string;
  readonly server: string;
  readonly hookRef: string;
  readonly deliveryId: string;
  readonly event: HookEventName;
  /** The digest of the server's definition the hook's trust covers; another definition is refused. */
  readonly serverDefinition?: string | undefined;
  /** The run the event belongs to; absent outside a run. */
  readonly runId?: string | undefined;
}

/** One `mcp` call, as a transport makes it. */
export interface HookMcpCall {
  readonly server: string;
  readonly tool: string;
  readonly arguments: Readonly<Record<string, Json>>;
  /** The principal the server is used as: the one that trusted the hook. */
  readonly principalId: string;
  readonly hookRef: string;
  readonly deliveryId: string;
  /** The very grant this call was decided under (`HookMcpSettings.grant`'s answer). */
  readonly grant: Extract<HookToolGrant, { granted: true }>;
  /**
   * The hook's trust and the grant, together and synchronous. A transport that has to do anything
   * first (start the server, open a connection) asks it again as the last thing before the tool
   * call leaves, and throws `HookToolNotSent` unless it is `true`.
   */
  readonly confirm: () => boolean;
  readonly signal: AbortSignal;
}

/** What an MCP tool answered. The runner measures `content` and drops it. */
export interface HookMcpAnswer {
  readonly isError: boolean;
  readonly content: unknown;
  /** The transport stopped reading an answer past its own bound; `content` is not the answer. */
  readonly overBound?: true;
}

/** What the daemon gives `mcp` hooks (`packages/cli/src/hook-mcp-serve.ts` in `orrery serve`). */
export interface HookMcpSettings {
  /**
   * Whether `principalId` holds a current grant (`capabilities.use`, a grant naming the server) of
   * `server`. Decided afresh, and audited, by the daemon; a throw is a refusal.
   */
  readonly grant: (use: HookMcpUse) => Promise<HookToolGrant>;
  /** Call the tool. Throw `HookToolNotSent` when nothing reached the server. */
  readonly call: (call: HookMcpCall) => Promise<HookMcpAnswer>;
}

/** One `orrery` call, as the daemon's executor makes it. */
export interface HookOrreryCall {
  /** The principal the call is made as: the one that trusted the hook. */
  readonly principalId: string;
  readonly tool: string;
  readonly kind: "read" | "run";
  readonly arguments: Readonly<Record<string, Json>>;
  /** The daemon the envelope names; the executor adds it as `target` where the tool takes one. */
  readonly target: { readonly workspaceId: string; readonly instanceId: string };
  /** The run that triggered the hook, if any. A run tool acts on it and no other. */
  readonly runId?: string | undefined;
  readonly via: HookVia;
  /**
   * The trust binding: the executor calls it synchronously as the last thing before the
   * operation's handler and calls nothing unless it is `true`.
   */
  readonly confirm: () => boolean;
  readonly signal: AbortSignal;
}

/** What the executor says: the answer (measured and dropped), or why it refused, and whether anything ran. */
export type HookOrreryAnswer =
  | { readonly ok: true; readonly result: unknown }
  | {
      readonly ok: false;
      readonly code: "forbidden" | "tool-error" | "untrusted" | "run-not-allowed" | "tool-not-allowed";
      /** `no` when the operation's handler never ran. */
      readonly sent: "no" | "unknown";
    };

/** What the daemon gives `orrery` hooks (`hookOperatorExecute`). */
export interface HookOrrerySettings {
  readonly execute: (call: HookOrreryCall) => Promise<HookOrreryAnswer>;
}

/** How one tool call ended. Fixed codes and sizes only. */
export interface HookToolResult {
  readonly outcome: "ok" | "failed" | "timeout";
  readonly failure?: HookToolFailure;
  /** What the server or the daemon's handler may have seen. */
  readonly sent: "no" | "unknown" | "answered";
  /** The answer's size (its JSON), when one came; never the answer. */
  readonly responseBytes?: number;
  readonly durationMs: number;
}

/** The template's input for one delivery, from its envelope, or the failure. */
export interface HookToolInput {
  readonly bytes: Uint8Array;
  readonly input: Record<string, Json>;
  readonly target: { readonly workspaceId: string; readonly instanceId: string };
}

/**
 * Build the envelope for `hook` and resolve its template from it. `envelope-too-large`,
 * `context-unavailable` or `template-field-missing` when it cannot.
 */
export function hookToolInput(
  hook: DeclaredHook,
  event: LifecycleEvent,
  context: Omit<HookEnvelopeContext, "hook">,
):
  | { readonly ok: true; readonly value: HookToolInput }
  | { readonly ok: false; readonly reason: "envelope-too-large" | "context-unavailable" | "template-field-missing" } {
  const template: HookTemplate | undefined = hook.definition.mcp?.input ?? hook.definition.orrery?.input;
  let built;
  try {
    built = buildHookEnvelope(event, {
      ...context,
      hook: { id: hook.definition.id, payload: hook.definition.payload },
    });
  } catch {
    return { ok: false, reason: "context-unavailable" };
  }
  if (!built.ok) return { ok: false, reason: "envelope-too-large" };
  let parsed: Record<string, unknown>;
  try {
    parsed = JSON.parse(new TextDecoder().decode(built.bytes)) as Record<string, unknown>;
  } catch {
    return { ok: false, reason: "context-unavailable" };
  }
  const resolved = resolveHookTemplate(template, parsed);
  if (!resolved.ok) return { ok: false, reason: "template-field-missing" };
  const daemon = parsed.daemon as { workspaceId: string; instanceId: string };
  return {
    ok: true,
    value: {
      bytes: built.bytes,
      input: resolved.input,
      target: { workspaceId: daemon.workspaceId, instanceId: daemon.instanceId },
    },
  };
}

/** Whether `hook` may be called now, bound to the grant its trust check saw. */
export async function hookToolLaunch(
  hook: DeclaredHook,
  options: { readonly trust: HookTrustReader; readonly variables: HookCommandVariables },
): Promise<HookBoundLaunch> {
  if (!hook.definition.mcp && !hook.definition.orrery) return { ok: false, skip: "handler-unavailable" };
  return bindHookTrust(hook, options);
}

function jsonBytes(value: unknown): number | undefined {
  try {
    const text = JSON.stringify(value ?? null);
    return Buffer.byteLength(text ?? "null", "utf8");
  } catch {
    return undefined;
  }
}

/** Common to both runners: the deadline, the stop, and the result's shape. */
function toolRun(timeoutSeconds: number, signal: AbortSignal | undefined) {
  const started = performance.now();
  const deadline = new AbortController();
  const timer = setTimeout(() => deadline.abort(), timeoutSeconds * 1000);
  const stopped = signal ? AbortSignal.any([deadline.signal, signal]) : deadline.signal;
  const result = (sent: HookToolResult["sent"], failure?: HookToolFailure, responseBytes?: number): HookToolResult => ({
    outcome: failure === undefined ? "ok" : failure === "timeout" ? "timeout" : "failed",
    ...(failure !== undefined ? { failure } : {}),
    sent,
    ...(responseBytes !== undefined ? { responseBytes } : {}),
    durationMs: Math.round(performance.now() - started),
  });
  const stopFailure = (sent: HookToolResult["sent"]) => result(sent, signal?.aborted ? "cancelled" : "timeout");
  /** Race `work` against the stop; `undefined` when stopped first. */
  const race = <T>(work: Promise<T>): Promise<{ value: T } | { error: unknown } | undefined> =>
    new Promise((resolve) => {
      const onAbort = () => resolve(undefined);
      if (stopped.aborted) return resolve(undefined);
      stopped.addEventListener("abort", onAbort, { once: true });
      work.then(
        (value) => {
          stopped.removeEventListener("abort", onAbort);
          resolve({ value });
        },
        (error: unknown) => {
          stopped.removeEventListener("abort", onAbort);
          resolve({ error });
        },
      );
    });
  return { stopped, result, stopFailure, race, done: () => clearTimeout(timer) };
}

/** One `mcp` delivery's call, resolved by its caller. */
export interface HookMcpRequest {
  readonly hookRef: string;
  readonly event: HookEventName;
  readonly deliveryId: string;
  readonly server: string;
  readonly tool: string;
  readonly input: Readonly<Record<string, Json>>;
  readonly principalId: string;
  /** The digest of the server's definition the hook's trust covers (`HookBoundLaunch`). */
  readonly serverDefinition?: string | undefined;
  /** The run the event belongs to; absent outside a run. */
  readonly runId?: string | undefined;
  readonly timeoutSeconds: number;
}

/**
 * Call one `mcp` hook's tool once: the grant afresh, then `beforeSend` (the intent), then trust and
 * the grant again synchronously, then the call. Never throws.
 */
export async function runHookMcp(
  request: HookMcpRequest,
  options: {
    readonly settings: HookMcpSettings;
    readonly confirmTrust: () => true | { readonly untrusted: string };
    readonly beforeSend?: (() => Promise<void>) | undefined;
    readonly signal?: AbortSignal | undefined;
  },
): Promise<HookToolResult> {
  const { max } = hookTimeoutSeconds(request.event);
  if (!Number.isInteger(request.timeoutSeconds) || request.timeoutSeconds < 1 || request.timeoutSeconds > max)
    return toolRun(1, undefined).result("no", "refused");
  const run = toolRun(request.timeoutSeconds, options.signal);
  try {
    // The grant, afresh: a principal that no longer holds the server is refused before anything.
    const { hookRef, event, deliveryId, server, principalId } = request;
    const decided = await run.race(
      (async () =>
        options.settings.grant({
          principalId,
          server,
          hookRef,
          deliveryId,
          event,
          serverDefinition: request.serverDefinition,
          ...(request.runId !== undefined ? { runId: request.runId } : {}),
        }))(),
    );
    if (!decided) return run.stopFailure("no");
    const grant: HookToolGrant = "value" in decided ? decided.value : { granted: false };
    if (!grant.granted) return run.result("no", grant.refused ? "refused" : "server-not-granted");
    if (run.stopped.aborted) return run.stopFailure("no");
    if (options.beforeSend) {
      try {
        await options.beforeSend();
      } catch {
        return run.result("no", "intent-unrecorded");
      }
    }
    if (run.stopped.aborted) return run.stopFailure("no");
    // The boundary: trust and the grant, synchronously, with nothing between them and the call. The
    // transport asks again (`confirm`) once its server is up, before the tool call leaves.
    let gone: "untrusted" | "server-not-granted" | "connect" | undefined;
    const confirm = (): boolean => {
      gone = "untrusted";
      try {
        if (options.confirmTrust() !== true) return false;
        gone = "server-not-granted";
        const still = grant.still();
        if (still === "stale") gone = "connect";
        if (still !== true) return false;
      } catch {
        return false;
      }
      gone = undefined;
      return true;
    };
    if (!confirm()) return run.result("no", gone);
    let call: Promise<HookMcpAnswer>;
    try {
      call = options.settings.call({
        server: request.server,
        tool: request.tool,
        arguments: request.input,
        principalId: request.principalId,
        hookRef: request.hookRef,
        deliveryId: request.deliveryId,
        grant,
        confirm,
        signal: run.stopped,
      });
    } catch (error) {
      return error instanceof HookToolNotSent
        ? run.result("no", gone ?? "connect")
        : run.result("unknown", "connection-lost");
    }
    const settled = await run.race(call);
    if (!settled) return run.stopFailure("unknown");
    if ("error" in settled)
      return settled.error instanceof HookToolNotSent
        ? run.result("no", gone ?? "connect")
        : run.result("unknown", "connection-lost");
    const bytes = settled.value.overBound ? undefined : jsonBytes(settled.value.content);
    if (bytes === undefined || bytes > HOOK_LIMITS.responseBytes)
      return run.result("answered", "response-over-bound", HOOK_LIMITS.responseBytes + 1);
    return settled.value.isError
      ? run.result("answered", "tool-error", bytes)
      : run.result("answered", undefined, bytes);
  } finally {
    run.done();
  }
}

/** One `orrery` delivery's call, resolved by its caller. */
export interface HookOrreryRequest {
  readonly hookRef: string;
  readonly event: HookEventName;
  readonly deliveryId: string;
  readonly tool: string;
  readonly input: Readonly<Record<string, Json>>;
  readonly target: { readonly workspaceId: string; readonly instanceId: string };
  /** The run that triggered the hook; absent for an event outside a run, and for `run.admit`. */
  readonly runId?: string | undefined;
  readonly principalId: string;
  readonly timeoutSeconds: number;
}

/**
 * Call one `orrery` hook's tool once, as the trusting principal with `via: { hook, delivery }`:
 * the tool's kind, the run, trust synchronously, then the call. Never throws.
 */
export async function runHookOrrery(
  request: HookOrreryRequest,
  options: {
    readonly settings: HookOrrerySettings;
    readonly confirmTrust: () => true | { readonly untrusted: string };
    readonly signal?: AbortSignal | undefined;
  },
): Promise<HookToolResult> {
  const { max } = hookTimeoutSeconds(request.event);
  if (!Number.isInteger(request.timeoutSeconds) || request.timeoutSeconds < 1 || request.timeoutSeconds > max)
    return toolRun(1, undefined).result("no", "refused");
  const run = toolRun(request.timeoutSeconds, options.signal);
  try {
    const kind = hookOrreryToolKind(request.tool);
    if (!kind) return run.result("no", "tool-not-allowed");
    const args: Record<string, Json> = { ...request.input };
    // Only the triggering run, under any route: a runId argument that names another is refused,
    // and a run tool is always given the triggering run.
    if (Object.hasOwn(args, "runId") && args.runId !== request.runId) return run.result("no", "run-not-allowed");
    if (kind === "run") {
      if (request.runId === undefined) return run.result("no", "run-not-allowed");
      args.runId = request.runId;
    }
    const confirm = (): boolean => {
      try {
        return options.confirmTrust() === true;
      } catch {
        return false;
      }
    };
    if (!confirm()) return run.result("no", "untrusted");
    let call: Promise<HookOrreryAnswer>;
    try {
      call = options.settings.execute({
        principalId: request.principalId,
        tool: request.tool,
        kind,
        arguments: args,
        target: request.target,
        ...(request.runId !== undefined ? { runId: request.runId } : {}),
        via: { hook: request.hookRef, delivery: request.deliveryId },
        confirm,
        signal: run.stopped,
      });
    } catch (error) {
      return error instanceof HookToolNotSent
        ? run.result("no", "untrusted")
        : run.result("unknown", "connection-lost");
    }
    const settled = await run.race(call);
    if (!settled) return run.stopFailure("unknown");
    if ("error" in settled)
      return settled.error instanceof HookToolNotSent
        ? run.result("no", "untrusted")
        : run.result("unknown", "connection-lost");
    const answer = settled.value;
    if (!answer.ok) return run.result(answer.sent, answer.code);
    const bytes = jsonBytes(answer.result);
    if (bytes === undefined || bytes > HOOK_LIMITS.responseBytes)
      return run.result("answered", "response-over-bound", HOOK_LIMITS.responseBytes + 1);
    return run.result("answered", undefined, bytes);
  } finally {
    run.done();
  }
}

/** Failures no later attempt changes: the definition, the grant or the configuration must change first. */
const FINAL_TOOL_FAILURES: ReadonlySet<string> = new Set<HookToolFailure>([
  "refused",
  "template-field-missing",
  "server-not-granted",
  "tool-not-allowed",
  "run-not-allowed",
  "untrusted",
  "forbidden",
  "tool-error",
  "response-over-bound",
]);

/** Whether another attempt may get past `failure`. */
export function hookToolRetryable(failure: string): boolean {
  return !FINAL_TOOL_FAILURES.has(failure);
}

/** The settings a tool hook needs at a gate. */
export interface HookToolGateAsk {
  readonly trust: HookTrustReader;
  readonly variables: HookCommandVariables;
  readonly daemon: HookEnvelopeDaemon;
  readonly workspaceRoot: string;
  /** The paths are on the agent's SSH host, in its workspace `workspaceRoot` (#1947). */
  readonly remotePaths?: boolean | undefined;
  readonly run?: HookEnvelopeContext["run"];
  readonly mcp?: HookMcpSettings | undefined;
  readonly orrery?: HookOrrerySettings | undefined;
  readonly deliveryId: string;
  readonly seconds: number;
  readonly signal: AbortSignal;
}

/**
 * Ask one `mcp` or `orrery` hook at a gate: called once, never with an outbox (a gate is
 * synchronous). A call that succeeded is `continue`; its answer is never read as a decision.
 * Anything else is a failure, by fixed code. Throws only when `signal` was aborted.
 */
export async function askHookTool<E extends HookGateEvent>(
  hook: DeclaredHook,
  event: LifecycleEventOf<E>,
  ask: HookToolGateAsk,
): Promise<{ readonly ok: true; readonly answer: HookDecision<E> } | { readonly ok: false; readonly reason: string }> {
  const fail = (reason: string) => ({ ok: false as const, reason });
  const mcp = hook.definition.mcp;
  const orrery = hook.definition.orrery;
  if ((mcp && !ask.mcp) || (orrery && !ask.orrery) || (!mcp && !orrery)) return fail("handler-unavailable");
  const launch = await hookToolLaunch(hook, { trust: ask.trust, variables: ask.variables });
  if (!launch.ok) return fail("skip" in launch ? launch.skip : launch.failure);
  const built = hookToolInput(hook, event as unknown as LifecycleEvent, {
    delivery: { id: ask.deliveryId, redelivery: false },
    daemon: ask.daemon,
    workspaceRoot: ask.workspaceRoot,
    ...(ask.remotePaths === true ? { remotePaths: true } : {}),
    ...(ask.run ? { run: ask.run } : {}),
  });
  if (!built.ok) return fail(built.reason);
  const runId = (event as { readonly runId?: string }).runId;
  const result = mcp
    ? await runHookMcp(
        {
          hookRef: hook.ref,
          event: event.name,
          deliveryId: ask.deliveryId,
          server: mcp.server,
          tool: mcp.tool,
          input: built.value.input,
          principalId: launch.principalId,
          serverDefinition: launch.serverDefinition,
          ...(runId !== undefined ? { runId } : {}),
          timeoutSeconds: ask.seconds,
        },
        { settings: ask.mcp!, confirmTrust: launch.confirmTrust, signal: ask.signal },
      )
    : await runHookOrrery(
        {
          hookRef: hook.ref,
          event: event.name,
          deliveryId: ask.deliveryId,
          tool: orrery!.tool,
          input: built.value.input,
          target: built.value.target,
          // `run.admit`'s run does not exist yet: nothing may act on it.
          ...(runId !== undefined && event.name !== "run.admit" ? { runId } : {}),
          principalId: launch.principalId,
          timeoutSeconds: ask.seconds,
        },
        { settings: ask.orrery!, confirmTrust: launch.confirmTrust, signal: ask.signal },
      );
  ask.signal.throwIfAborted();
  if (result.outcome !== "ok") return fail(result.failure ?? "handler-error");
  return { ok: true, answer: { decision: "continue" } as HookDecision<E> };
}

// ------------------------------------------------------------ observe deliveries

/** One `mcp` attempt as the outbox records it. */
export interface HookMcpAttempt {
  readonly journalId: string;
  readonly deliveryId: string;
  readonly attempt: number;
  readonly hookRef: string;
  readonly event: HookEventName;
  readonly server: string;
  readonly tool: string;
}

/**
 * The effect outbox of `mcp` observe deliveries: one effect per attempt, its intent durable before
 * the call, exactly one outcome after (`EffectOutbox`, #1852). Ids, digests, sizes and fixed codes.
 */
export class HookMcpEffects {
  constructor(
    private readonly outbox: HookMcpEffectOutbox,
    private readonly now: () => string,
    private readonly writeOptions?: () => InboxWriteOptions,
  ) {}

  /** Make the attempt's intent durable. */
  async intent(attempt: HookMcpAttempt, input: Readonly<Record<string, Json>>): Promise<void> {
    const canonical = canonicalHookJson(input);
    await this.outbox.recordIntent(
      hookOutboxId(attempt.journalId),
      {
        v: 1,
        effectId: hookMcpEffectId(attempt.deliveryId, attempt.attempt),
        kind: HOOK_MCP_EFFECT_KIND,
        deliveryId: attempt.deliveryId,
        attempt: attempt.attempt,
        hookRef: attempt.hookRef,
        event: attempt.event,
        server: attempt.server,
        tool: attempt.tool,
        inputDigest: `sha256:${createHash("sha256").update(canonical).digest("hex")}`,
        inputBytes: Buffer.byteLength(canonical, "utf8"),
        createdAt: this.now(),
      },
      this.write(),
    );
  }

  /** Record the attempt's one outcome, from what the runner says the server may have seen. */
  async outcome(
    attempt: Pick<HookMcpAttempt, "journalId" | "deliveryId" | "attempt">,
    result: Pick<HookToolResult, "sent" | "outcome" | "failure" | "responseBytes">,
  ): Promise<HookMcpEffectOutcome> {
    const succeeded = result.outcome === "ok";
    const outcome: HookMcpEffectOutcome = {
      v: 1,
      effectId: hookMcpEffectId(attempt.deliveryId, attempt.attempt),
      kind: HOOK_MCP_EFFECT_KIND,
      outcome: succeeded ? "success" : result.sent === "unknown" ? "uncertain" : "failed",
      ...(succeeded ? {} : { reason: result.failure ?? "connection-lost" }),
      ...(result.responseBytes !== undefined ? { responseBytes: result.responseBytes } : {}),
      at: this.now(),
    };
    return (await this.outbox.recordOutcome(hookOutboxId(attempt.journalId), outcome, this.write())).outcome;
  }

  view(attempt: Pick<HookMcpAttempt, "journalId" | "deliveryId" | "attempt">): Promise<HookMcpEffectView | undefined> {
    return this.outbox.get(hookOutboxId(attempt.journalId), hookMcpEffectId(attempt.deliveryId, attempt.attempt));
  }

  /** After a crash: an intent with no outcome is recorded `uncertain` (`interrupted`), once. */
  async interrupted(attempt: Pick<HookMcpAttempt, "journalId" | "deliveryId" | "attempt">): Promise<void> {
    await this.outbox.recordOutcome(
      hookOutboxId(attempt.journalId),
      {
        v: 1,
        effectId: hookMcpEffectId(attempt.deliveryId, attempt.attempt),
        kind: HOOK_MCP_EFFECT_KIND,
        outcome: "uncertain",
        reason: "interrupted",
        at: this.now(),
      },
      this.write(),
    );
  }

  private write(): InboxWriteOptions {
    return this.writeOptions?.() ?? {};
  }
}
