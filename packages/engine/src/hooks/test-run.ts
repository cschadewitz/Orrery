/**
 * Hooks (#1944, protocol 2.133, experimental flag `hooks`; docs/hooks.md "Permissions and
 * protocol"): `hooks.test`, one run of one hook against an event the caller names, whose decision
 * is reported and never applied.
 *
 * A test never loosens anything and never runs what a delivery would not:
 *
 * - **Only a trusted hook runs**, through the same launch checks as a delivery (`hookLaunch`): the
 *   trust store asked afresh, only its pinned copy and digest, the program and interpreter outside
 *   every directory agents can write. An untrusted hook is refused `HOOK_UNTRUSTED` with the trust
 *   store's reason; nothing about it is run or read.
 * - **A disabled hook, one with no command, one whose events do not include the event, or a host
 *   with no containment** is refused `HOOK_REFUSED` with a fixed reason, before anything starts.
 * - **Writable roots only from an authoritative resolver**: `roots` must be the daemon's own answer
 *   for every directory agents can write now (live sessions' included), never the configuration's
 *   roots alone. Absent, or throwing, the test is refused `HOOK_REFUSED`
 *   (`writable-roots-unavailable`) before the trust check and before anything starts; there is no
 *   fallback.
 * - **The same runner and containment** as a delivery (`runHookCommand`, the daemon's slots), with
 *   the bytes `buildHookEnvelope` makes and nothing else on stdin. The envelope has a fresh delivery
 *   id of its own, so no delivery's id is reused and nothing is recorded under one.
 * - **The decision is reported only from an accepted end** (`requireAcceptedCompletion`): on a host
 *   whose route only observes an end with no assurance (a cgroup leaf), the result says so (`completion-unverified`) and carries no
 *   decision, as a delivery would not take one.
 * - **Nothing is recorded or applied**: no journal, no run log, no trust store write, no gate. The
 *   result is fixed codes, ids, completion, exit code and duration: never stdout, stderr, a reason,
 *   context or note the hook wrote, or an error's message.
 *
 * A test is not a preview: it runs the real program, which may have external effects (whatever the
 * program does: files outside its scratch directory, the network, other services). That nothing
 * is recorded or applied by Orrery says nothing about what the program itself did.
 */
import { randomUUID } from "node:crypto";
import {
  expandHookWord,
  featureEnabled,
  hookEvents,
  hookTimeoutSeconds,
  OrreryError,
  type DeclaredHook,
  type HookAssurance,
  type HookCommandVariables,
  type HookEventName,
  type HookPathRules,
  type HookRefusedRoot,
  type LifecycleEvent,
  type RealPathOf,
  HOOKS_OFF_MESSAGE,
} from "@orrery/core";
import {
  hookContainment,
  HookCompletionNotAccepted,
  requireAcceptedCompletion,
  runHookCommand,
  type HookCompletion,
  type HookContainmentChoice,
  type HookContainmentKind,
  type HookCommandResult,
  type HookProcessSlots,
  type HookSecrets,
} from "@orrery/agents";
import type { HookTrustStore } from "@orrery/store";
import { checkLifecycleEvent } from "../lifecycle/event.js";
import { hookDeliveryId } from "./delivery-id.js";
import { judgeHookCommandResult, type HookCommandRunner } from "./dispatcher.js";
import { buildHookEnvelope, type HookEnvelopeContext, type HookEnvelopeDaemon } from "./envelope.js";
import { hookLaunch } from "./launch.js";
import { hookMatches } from "./match.js";

/** Why `hooks.test` will not run a hook here, by fixed code (`HOOK_REFUSED`'s `details.reason`). */
export type HookTestRefusal =
  | "disabled"
  | "handler-unavailable"
  | "event-not-handled"
  | "event-invalid"
  | "event-unavailable"
  | "context-unavailable"
  | "envelope-too-large"
  | "program-in-writable-root"
  | "trust-check-failed"
  | "writable-roots-unavailable"
  | "no-containment";

export interface HookTestOptions {
  readonly trust: Pick<HookTrustStore, "check">;
  /** `hookCommandVariables` of the configuration the hook was loaded from. */
  readonly variables: HookCommandVariables;
  /**
   * Every directory agents can write now, asked at the launch, as a delivery asks: the daemon's
   * authoritative answer (the configuration's roots and every live session's). Required: absent,
   * or throwing, the test is refused `writable-roots-unavailable` and nothing runs. Never stand the
   * configuration's roots alone in for it.
   */
  readonly roots?: (() => Promise<readonly HookRefusedRoot[]>) | undefined;
  readonly daemon: HookEnvelopeDaemon;
  readonly workspaceRoot: string;
  /** The daemon's process slots, shared with every delivery. */
  readonly slots: HookProcessSlots;
  readonly secrets?: HookSecrets | undefined;
  readonly signal?: AbortSignal | undefined;
  /** The route the runner would use; this host's (`hookContainment`) by default. */
  readonly containment?: (() => HookContainmentChoice) | undefined;
  readonly runner?: HookCommandRunner | undefined;
  readonly rules?: HookPathRules | undefined;
  readonly realPathOf?: RealPathOf | undefined;
}

/** The event to test against, and the run and step it happened in when it names them. */
export interface HookTestEvent {
  readonly event: LifecycleEvent;
  readonly run?: HookEnvelopeContext["run"];
}

/** What one test run showed. Fixed codes and ids only. */
export interface HookTestResult {
  readonly hookRef: string;
  /** The test's own delivery id, never one the journal holds. */
  readonly deliveryId: string;
  readonly event: HookEventName;
  /** Whether the hook's matcher and scope take this event; the hook runs either way. */
  readonly matched: boolean;
  /** `ok`: it ran and its answer was taken; `failed`: it did not give one that could be taken. */
  readonly outcome: "ok" | "failed";
  /** What the hook decided (a gate's `deny`, `ask`, `block`..., or `continue`), from an accepted end only. */
  readonly decision?: string | undefined;
  /** Why it failed, by fixed code (`HookFailureReason`). */
  readonly reasonCode?: string | undefined;
  readonly completion: HookCompletion;
  /** What an `observed` end still assures (`HookCommandResult.assurance`). */
  readonly assurance?: HookAssurance | undefined;
  readonly containment?: HookContainmentKind | undefined;
  readonly exitCode: number | null;
  readonly durationMs: number;
}

function refused(hookRef: string, reason: HookTestRefusal, details: Record<string, string> = {}): OrreryError {
  return new OrreryError("HOOK_REFUSED", `hooks.test will not run ${hookRef} here (${reason}); nothing ran`, {
    hookRef,
    reason,
    ...details,
  });
}

/** A test delivery id: a delivery id of a cursor no log has, so it is never a real delivery's. */
function testDeliveryId(hookRef: string): string {
  return hookDeliveryId(hookRef, { source: "daemon", key: `hooks.test:${randomUUID()}`, seq: 0, index: 0 });
}

/** Run `hook` once against `input`; report its decision, apply nothing. */
export async function testHook(
  hook: DeclaredHook,
  input: HookTestEvent,
  options: HookTestOptions,
): Promise<HookTestResult> {
  if (!featureEnabled("hooks")) throw new OrreryError("NOT_SUPPORTED", HOOKS_OFF_MESSAGE);
  const ref = hook.ref;
  if (hook.definition.enabled === false) throw refused(ref, "disabled");
  const command = hook.definition.command;
  if (!command) throw refused(ref, "handler-unavailable");
  const event = checkLifecycleEvent(input.event);
  if (!event) throw refused(ref, "event-invalid");
  if (!hookEvents(hook.definition).includes(event.name)) throw refused(ref, "event-not-handled");

  // Writable roots now, from the authoritative resolver only: none, or one that fails, and the
  // test is refused before the trust check reads anything and before anything starts.
  const resolveRoots = options.roots;
  if (typeof resolveRoots !== "function") throw refused(ref, "writable-roots-unavailable");
  let roots: readonly HookRefusedRoot[];
  try {
    roots = await resolveRoots();
  } catch {
    throw refused(ref, "writable-roots-unavailable");
  }
  if (!Array.isArray(roots)) throw refused(ref, "writable-roots-unavailable");

  // The same checks as a delivery's launch: trust afresh, the pinned copy, writable roots now.
  const launch = await hookLaunch(hook, {
    trust: options.trust,
    variables: options.variables,
    roots: () => Promise.resolve(roots),
    rules: options.rules,
    realPathOf: options.realPathOf,
  });
  if (!launch.ok) {
    if ("failure" in launch) throw refused(ref, "trust-check-failed");
    if (launch.skip === "program-in-writable-root") throw refused(ref, "program-in-writable-root");
    if (launch.skip === "handler-unavailable") throw refused(ref, "handler-unavailable");
    throw new OrreryError("HOOK_UNTRUSTED", `${ref} is not trusted now (${launch.skip}); nothing ran`, {
      hookRef: ref,
      reason: launch.skip,
    });
  }

  const choice = (options.containment ?? hookContainment)();
  if (choice.refusal) throw refused(ref, "no-containment", { refusal: choice.refusal.code });

  const deliveryId = testDeliveryId(ref);
  let bytes: Uint8Array;
  try {
    const built = buildHookEnvelope(event, {
      hook: { id: hook.definition.id, payload: hook.definition.payload },
      delivery: { id: deliveryId, redelivery: false },
      daemon: options.daemon,
      workspaceRoot: options.workspaceRoot,
      run: input.run,
    });
    if (!built.ok) throw refused(ref, "envelope-too-large");
    bytes = built.bytes;
  } catch (error) {
    if (error instanceof OrreryError && error.code === "HOOK_REFUSED") throw error;
    throw refused(ref, "context-unavailable");
  }
  let args: string[] | undefined;
  try {
    args = command.args?.map((word) => expandHookWord(word, options.variables));
  } catch {
    throw refused(ref, "handler-unavailable");
  }

  const { runId, stepRunId } = event as { readonly runId?: string; readonly stepRunId?: string };
  const result: HookCommandResult = await (options.runner ?? runHookCommand)(
    {
      hookId: hook.definition.id,
      event: event.name,
      deliveryId,
      ...(hook.definition.onFailure !== undefined ? { onFailure: hook.definition.onFailure } : {}),
      program: launch.program,
      ...(launch.interpreter !== undefined ? { interpreter: launch.interpreter } : {}),
      ...(command.shell !== undefined ? { shell: command.shell } : {}),
      ...(args !== undefined ? { args } : {}),
      ...(hook.definition.env !== undefined ? { env: hook.definition.env } : {}),
      envelope: bytes,
      timeoutSeconds: hook.definition.timeout ?? hookTimeoutSeconds(event.name).default,
      ...(runId !== undefined
        ? {
            run: {
              id: runId,
              ...(stepRunId !== undefined ? { stepRunId } : {}),
              workspaceDir: options.workspaceRoot,
            },
          }
        : {}),
    },
    { slots: options.slots, secrets: options.secrets, signal: options.signal, containment: choice },
  );

  const common = {
    hookRef: ref,
    deliveryId,
    event: event.name,
    matched: hookMatches(hook, event, input.run),
    completion: result.completion,
    ...(result.assurance === undefined ? {} : { assurance: result.assurance }),
    ...(result.containment !== undefined && result.containment !== "proc-scan"
      ? { containment: result.containment }
      : {}),
    exitCode: result.exitCode,
    durationMs: Math.max(0, Math.round(result.durationMs)),
  };
  // A refusal for want of a containment after the check above (the route went away) is still one.
  if (result.refusal !== undefined) throw refused(ref, "no-containment", { refusal: result.refusal });
  let accepted;
  try {
    accepted = requireAcceptedCompletion(result);
  } catch (error) {
    if (!(error instanceof HookCompletionNotAccepted)) throw error;
    // Not started (its runner's reason), or started without an accepted end: no answer is taken.
    const judged = judgeHookCommandResult(result);
    return {
      ...common,
      outcome: "failed",
      reasonCode: judged.state === "failed" ? judged.reason : "completion-unverified",
    };
  }
  // A gate's `blocked` is an answer like `ok`: the decision is what the test reports.
  if (accepted.outcome === "ok" || accepted.outcome === "blocked")
    return { ...common, outcome: "ok", decision: String(accepted.decision) };
  return {
    ...common,
    outcome: "failed",
    reasonCode: accepted.failure ?? (accepted.outcome === "timeout" ? "timeout" : "decision-invalid"),
  };
}
