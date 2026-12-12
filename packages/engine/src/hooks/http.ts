/**
 * Hooks (#1942, incubating flag `hooks`; docs/hooks.md "The `http` handler's contract"): what the
 * dispatcher and the gates share for `http` hooks.
 *
 * - **Trust** (`hookHttpLaunch`): `HookTrustStore.check` afresh at every send; only `trusted`
 *   goes on. An `http` hook's trust hash covers its whole definition as written: the URL, each
 *   header's literal value or secret id (never a secret's value) and the signing key's secret id,
 *   so a change to any of them ends trust. There is no program to pin and no writable-root check.
 * - **Gates** (`askHookHttp`): the envelope is built by `buildHookEnvelope` only, posted once
 *   (`runHookHttp`) under a fresh delivery id, and the answer taken only when a whole answer came
 *   back and the event takes it. Anything else is a failure, by fixed code, which the gate counts
 *   as its event's failure decision. Every answer then goes through `runGates`, so it only makes the
 *   decision stricter. Gates are synchronous: no outbox.
 * - **Observe deliveries** go through the effect outbox (`HookHttpEffects`): the attempt's intent is
 *   durable before the request is made (the runner's `beforeSend`), and exactly one outcome after.
 */
import { createHash } from "node:crypto";
import {
  hookHttpEffectId,
  HOOK_HTTP_EFFECT_KIND,
  OrreryError,
  type DeclaredHook,
  type HookCommandVariables,
  type HookDecision,
  type HookEventName,
  type HookGateEvent,
  type HookHttpEffectIntent,
  type HookHttpEffectOutcome,
  type HookHttpFailure,
  type LifecycleEvent,
} from "@orrery/core";
import {
  runHookHttp,
  type HookHttpOptions,
  type HookHttpRequest,
  type HookHttpResult,
  type HookSecrets,
} from "@orrery/agents";
import {
  hookOutboxId,
  type HookHttpEffectOutbox,
  type HookHttpEffectView,
  type HookSkipReason,
  type HookTrustStore,
  type InboxWriteOptions,
} from "@orrery/store";
import type { LifecycleEventOf } from "../lifecycle/event.js";
import { buildHookEnvelope, type HookEnvelopeContext, type HookEnvelopeDaemon } from "./envelope.js";

/** The runner the dispatcher and gates post `http` hooks with: `runHookHttp`, or a test's. */
export type HookHttpRunner = <E extends HookEventName>(
  request: HookHttpRequest<E>,
  options: HookHttpOptions,
) => Promise<HookHttpResult<E>>;

/** What the daemon gives every `http` hook it posts. */
export interface HookHttpSettings {
  readonly runner?: HookHttpRunner | undefined;
  /** Trust anchors added to the system's (`HookHttpOptions.tls`). */
  readonly tls?: HookHttpOptions["tls"] | undefined;
}

export type HookHttpLaunch =
  | { readonly ok: true }
  | { readonly ok: false; readonly skip: HookSkipReason }
  | { readonly ok: false; readonly failure: "trust-check-failed" };

/** Whether `hook`'s `http` handler may be posted to now: trusted, afresh. */
export async function hookHttpLaunch(
  hook: DeclaredHook,
  options: { readonly trust: Pick<HookTrustStore, "check">; readonly variables: HookCommandVariables },
): Promise<HookHttpLaunch> {
  if (!hook.definition.http) return { ok: false, skip: "handler-unavailable" };
  let check;
  try {
    check = await options.trust.check(hook, options.variables);
  } catch {
    return { ok: false, failure: "trust-check-failed" };
  }
  if (!check.trusted) return { ok: false, skip: check.reason };
  // An http hook has no program: a check that names one is not this hook's.
  if (check.program !== undefined) return { ok: false, skip: "definition-changed" };
  return { ok: true };
}

/** The request for `hook`'s `http` handler. */
export function hookHttpRequest<E extends HookEventName>(
  hook: DeclaredHook,
  input: {
    readonly event: E;
    readonly deliveryId: string;
    readonly envelope: Uint8Array;
    readonly timeoutSeconds: number;
    readonly allowedUrls: readonly string[] | undefined;
  },
): HookHttpRequest<E> {
  const http = hook.definition.http;
  if (!http) throw new OrreryError("INTERNAL", "not an http hook");
  return {
    hookId: hook.definition.id,
    event: input.event,
    deliveryId: input.deliveryId,
    ...(hook.definition.onFailure !== undefined ? { onFailure: hook.definition.onFailure } : {}),
    url: http.url,
    ...(http.headers !== undefined ? { headers: http.headers } : {}),
    ...(http.signingKey !== undefined ? { signingKey: http.signingKey } : {}),
    allowedUrls: input.allowedUrls ?? [],
    envelope: input.envelope,
    timeoutSeconds: input.timeoutSeconds,
  };
}

/** A gate hook's answer, or why it gave none that can be taken, by fixed code. */
export type HookHttpGateAnswer<E extends HookGateEvent> =
  { readonly ok: true; readonly answer: HookDecision<E> } | { readonly ok: false; readonly reason: string };

export interface HookHttpGateAsk {
  readonly trust: Pick<HookTrustStore, "check">;
  readonly variables: HookCommandVariables;
  readonly allowedUrls: readonly string[] | undefined;
  readonly daemon: HookEnvelopeDaemon;
  readonly workspaceRoot: string;
  readonly run?: HookEnvelopeContext["run"];
  readonly secrets?: HookSecrets | undefined;
  readonly http?: HookHttpSettings | undefined;
  readonly deliveryId: string;
  readonly seconds: number;
  /** How long past the hook's own timeout the runner may take to come back, in ms. */
  readonly graceMs: number;
  readonly signal: AbortSignal;
}

/** Ask one `http` hook at a gate. Throws only when `signal` was aborted. */
export async function askHookHttp<E extends HookGateEvent>(
  hook: DeclaredHook,
  event: LifecycleEventOf<E>,
  ask: HookHttpGateAsk,
): Promise<HookHttpGateAnswer<E>> {
  const fail = (reason: string): HookHttpGateAnswer<E> => ({ ok: false, reason });
  const launch = await hookHttpLaunch(hook, { trust: ask.trust, variables: ask.variables });
  if (!launch.ok) return fail("skip" in launch ? launch.skip : launch.failure);
  let bytes: Uint8Array;
  try {
    const built = buildHookEnvelope(event as unknown as LifecycleEvent, {
      hook: { id: hook.definition.id, payload: hook.definition.payload },
      delivery: { id: ask.deliveryId, redelivery: false },
      daemon: ask.daemon,
      workspaceRoot: ask.workspaceRoot,
      ...(ask.run ? { run: ask.run } : {}),
    });
    if (!built.ok) return fail("envelope-too-large");
    bytes = built.bytes;
  } catch {
    return fail("context-unavailable");
  }
  const request = hookHttpRequest(hook, {
    event: event.name,
    deliveryId: ask.deliveryId,
    envelope: bytes,
    timeoutSeconds: ask.seconds,
    allowedUrls: ask.allowedUrls,
  });

  // The runner keeps its own timeout; this deadline only bounds a runner that never returns.
  const stop = new AbortController();
  const abandon = () => stop.abort(ask.signal.reason);
  ask.signal.addEventListener("abort", abandon, { once: true });
  let timer: ReturnType<typeof setTimeout> | undefined;
  let result: HookHttpResult<E> | "deadline";
  try {
    result = await Promise.race([
      (ask.http?.runner ?? runHookHttp)(request, {
        secrets: ask.secrets,
        signal: stop.signal,
        ...(ask.http?.tls !== undefined ? { tls: ask.http.tls } : {}),
      }),
      new Promise<"deadline">((resolve) => {
        timer = setTimeout(
          () => {
            stop.abort(new OrreryError("CANCELLED", "the hook's deadline passed"));
            resolve("deadline");
          },
          ask.seconds * 1000 + ask.graceMs,
        );
      }),
    ]);
  } catch {
    ask.signal.throwIfAborted();
    return fail("handler-error");
  } finally {
    clearTimeout(timer);
    ask.signal.removeEventListener("abort", abandon);
  }
  ask.signal.throwIfAborted();
  if (result === "deadline") return fail("timeout");
  return judgeHookHttpGateResult(result);
}

/** The one place a gate takes an `http` hook's answer: a whole answer its event takes, only. */
export function judgeHookHttpGateResult<E extends HookGateEvent>(result: HookHttpResult<E>): HookHttpGateAnswer<E> {
  if (result.sent !== "answered" || result.outcome === "failed" || result.outcome === "timeout")
    return { ok: false, reason: result.failure ?? (result.outcome === "timeout" ? "timeout" : "handler-error") };
  return {
    ok: true,
    answer: {
      decision: result.decision,
      ...(result.reason !== undefined ? { reason: result.reason } : {}),
      ...(result.context !== undefined ? { context: result.context } : {}),
      ...(result.note !== undefined ? { note: result.note } : {}),
    },
  };
}

// ------------------------------------------------------------ observe deliveries

/** Failures no later attempt changes: the definition or the configuration must change first. */
const FINAL_HTTP_FAILURES: ReadonlySet<string> = new Set<HookHttpFailure>([
  "refused",
  "url-not-allowed",
  "secret",
  "redirect",
  "decision-invalid",
]);

/** Whether another attempt may get past `failure`. */
export function hookHttpRetryable(failure: string): boolean {
  return !FINAL_HTTP_FAILURES.has(failure);
}

/** One attempt as the outbox records it. */
export interface HookHttpAttempt {
  readonly journalId: string;
  readonly deliveryId: string;
  readonly attempt: number;
  readonly hookRef: string;
  readonly event: HookEventName;
}

/**
 * The effect outbox of `http` observe deliveries: one effect per attempt, its intent durable before
 * the request, exactly one outcome after (`EffectOutbox`, #1852). Ids, digests, sizes and fixed
 * codes only.
 */
export class HookHttpEffects {
  constructor(
    private readonly outbox: HookHttpEffectOutbox,
    private readonly now: () => string,
    private readonly writeOptions?: () => InboxWriteOptions,
  ) {}

  /** Make the attempt's intent durable. A replay of the same intent is fine; another is refused. */
  async intent(attempt: HookHttpAttempt, body: Uint8Array): Promise<void> {
    const intent: HookHttpEffectIntent = {
      v: 1,
      effectId: hookHttpEffectId(attempt.deliveryId, attempt.attempt),
      kind: HOOK_HTTP_EFFECT_KIND,
      deliveryId: attempt.deliveryId,
      attempt: attempt.attempt,
      hookRef: attempt.hookRef,
      event: attempt.event,
      bodyDigest: `sha256:${createHash("sha256").update(body).digest("hex")}`,
      bodyBytes: body.byteLength,
      createdAt: this.now(),
    };
    await this.outbox.recordIntent(hookOutboxId(attempt.journalId), intent, this.write());
  }

  /** Record the attempt's one outcome, from what the runner says the receiver may have seen. */
  async outcome(
    attempt: Pick<HookHttpAttempt, "journalId" | "deliveryId" | "attempt">,
    result: Pick<HookHttpResult, "sent" | "outcome" | "failure" | "httpStatus" | "responseBytes">,
  ): Promise<HookHttpEffectOutcome> {
    const succeeded = result.sent === "answered" && (result.outcome === "ok" || result.outcome === "blocked");
    const outcome: HookHttpEffectOutcome = {
      v: 1,
      effectId: hookHttpEffectId(attempt.deliveryId, attempt.attempt),
      kind: HOOK_HTTP_EFFECT_KIND,
      outcome: succeeded ? "success" : result.sent === "unknown" ? "uncertain" : "failed",
      ...(succeeded ? {} : { reason: result.failure ?? "connection-lost" }),
      ...(result.httpStatus !== undefined ? { httpStatus: result.httpStatus } : {}),
      ...(result.responseBytes !== undefined ? { responseBytes: result.responseBytes } : {}),
      at: this.now(),
    };
    return (await this.outbox.recordOutcome(hookOutboxId(attempt.journalId), outcome, this.write())).outcome;
  }

  /** The attempt's effect, if its intent was recorded. */
  view(
    attempt: Pick<HookHttpAttempt, "journalId" | "deliveryId" | "attempt">,
  ): Promise<HookHttpEffectView | undefined> {
    return this.outbox.get(hookOutboxId(attempt.journalId), hookHttpEffectId(attempt.deliveryId, attempt.attempt));
  }

  /**
   * After a crash: an attempt whose intent has no outcome is recorded `uncertain` (`interrupted`),
   * once. Its next attempt, under the same delivery id, is its only reconciliation.
   */
  async interrupted(attempt: Pick<HookHttpAttempt, "journalId" | "deliveryId" | "attempt">): Promise<void> {
    await this.outbox.recordOutcome(
      hookOutboxId(attempt.journalId),
      {
        v: 1,
        effectId: hookHttpEffectId(attempt.deliveryId, attempt.attempt),
        kind: HOOK_HTTP_EFFECT_KIND,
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
