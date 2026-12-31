/**
 * Hooks (#1937, experimental flag `hooks`; docs/hooks.md "Durability, concurrency and limits"): the
 * observe hook dispatcher. It reads the lifecycle bus as one consumer (`hooks`), matches each
 * event against the hooks that apply to it, records a delivery per match in the hook journal, and
 * runs, folds and records each delivery. Observe hooks never block anything: the bus hands the
 * dispatcher an event only after its record is durable and never waits on it, and the dispatcher
 * waits on a hook only in that hook's own lane.
 *
 * **Journal before acting.** A delivery is opened in the journal (flushed) before anything runs
 * for it, and each attempt is started in the journal before its hook is launched; an attempt's end
 * is recorded after. Only a start this dispatcher newly wrote (`fresh`) launches the hook: a start
 * the journal already held is a replay: it launches nothing and changes nothing, leaving the
 * attempt to whoever recorded it. After a crash, `recover` finds each delivery still `running` (the daemon
 * stopped between launching and recording), records it `interrupted` and delivers it again with
 * the same `deliveryId` and `redelivery: true`: that is the one duplicate window, one redelivery
 * per crash, within the five attempts. A delivery left
 * `pending` is delivered again as it was. Each log the journal follows is then read back from past
 * its last delivery, so an event made durable before the crash but not yet matched is matched now;
 * opening is idempotent (the id is a function of hook and cursor), so reading back too much records
 * nothing twice.
 *
 * **Order and limits.** Deliveries of one hook for one run (or one plan, memory journal or the
 * daemon) are serial and in log order, a delivery waiting out its backoff included; everything
 * else runs in parallel, bounded by the runner's daemon-wide process slots. At most
 * `HOOK_DELIVERY_ATTEMPTS` (5) attempts, with backoff between them. A hook with `queuePerHook`
 * deliveries not yet final gets each new one recorded `skipped: backlog`, never dropped, and an
 * attention item.
 *
 * **What runs.** Each attempt re-resolves the hook (a removed or disabled one is skipped), asks the
 * trust store afresh (only a `trusted` answer, only its pinned copy and digest), and re-checks the
 * program and interpreter against every directory agents can write now (`launch.ts`). The bytes a
 * hook gets are only ever `buildHookEnvelope`'s: redacted by the run's redaction and bounded; a
 * bus event never leaves as it is.
 *
 * **What counts.** A command hook's answer is taken only through `requireAcceptedCompletion`, and
 * that accepts the pid-namespace route's `verified` end (Linux) and the Job Object route's
 * `observed` one with `assurance: job` (Windows, #2073), which is recorded as that; a cgroup leaf's
 * bare `observed` is refused. A command delivery whose program started without an accepted end ends
 * `failed: completion-unverified`, never `succeeded`, and is not attempted again (a new attempt
 * would start another process whose end would not be accepted either); one that never
 * started ends with the runner's own reason, retried when that may pass (`spawn`, a slot wait's
 * `timeout`, `cancelled`).
 *
 * **`http` hooks (#1942)** go through the effect outbox (`HookHttpEffects`, given as `http.effects`;
 * without one they are `skipped: handler-unavailable` and nothing is sent). Each attempt is started
 * in the journal, then the runner checks the URL against `hooks.http.allowedUrls` as the scope holds
 * them now and reads the secrets, then the attempt's intent is made durable in the outbox, then the
 * hook's trust record is read again synchronously and must be the grant its launch saw (else nothing
 * is sent: `failed: untrusted`, final), and only then is the request made. Its one outcome goes to the outbox before the journal records the
 * attempt's end: `success` for a whole answer the event takes, `failed` for one it does not or for a
 * request that never left, `uncertain` when it may have reached the receiver and no whole answer
 * came back. An outcome that cannot be recorded breaks the lane, as a journal write does, and
 * recovery treats the attempt as interrupted. After a crash, `recover` reads the outbox for each
 * `running` http attempt: a recorded outcome settles or retries the delivery as it says, with no
 * request; an intent without one is recorded `uncertain` (`interrupted`) and the delivery goes again
 * under the same `deliveryId` (the `Orrery-Delivery` header) with `redelivery: true`, one attempt
 * per unknown outcome; no intent means nothing was sent, and it goes again the same way. A
 * delivery whose outbox cannot be read is left `running` and reported, never re-sent blind.
 *
 * **`mcp` and `orrery` hooks (#1943)** call a tool (`tools.ts`). An `mcp` delivery goes through its
 * own effect outbox (`HookMcpEffects`, given as `mcp.effects`) exactly as an `http` one does: the
 * trusting principal's grant of the server is asked afresh, the intent is made durable, trust and
 * the grant are re-checked synchronously, and only then is the tool called; recovery reads that
 * outbox first. An `orrery` delivery has no outbox: its call is made as the trusting principal with
 * `via: { hook, delivery }`, and after a crash between the call and its record it is made once
 * more under the same delivery id, like a command hook. Without `mcp` or `orrery` settings, such
 * hooks are `skipped: handler-unavailable`.
 *
 * **What is recorded.** Fixed reason codes, attempt numbers, completion, exit code and duration;
 * never an envelope, stdout, stderr, a hook's reason or an error's message, so nothing a run or a
 * hook wrote reaches the journal or the problem reports.
 *
 * Constructed only with the flag on; with it off the constructor refuses.
 */
import {
  expandHookWord,
  featureEnabled,
  hookHandlerKind,
  hookTimeoutSeconds,
  OrreryError,
  systemClock,
  HOOK_OBSERVE_EVENTS,
  type Clock,
  type DeclaredHook,
  type HookCommandVariables,
  type HookEventName,
  type HookHandlerKind as CoreHookHandlerKind,
  type HookPathRules,
  type HookRefusedRoot,
  type RealPathOf,
  HOOKS_OFF_MESSAGE,
} from "@orrery/core";
import {
  HookCompletionNotAccepted,
  requireAcceptedCompletion,
  runHookCommand,
  runHookHttp,
  type HookHttpResult,
  type HookCommandRequest,
  type HookCommandResult,
  type HookProcessSlots,
  type HookRunnerOptions,
  type HookSecrets,
} from "@orrery/agents";
import {
  HOOK_DELIVERY_ATTEMPTS,
  hookJournalId,
  HOOK_JOURNAL_DAEMON_EVENTS,
  type HookAttemptOutcome,
  type HookDelivery,
  type HookDeliverySettle,
  type HookFailureReason,
  type HookJournal,
  type HookJournalCursor,
  type HookJournalWrite,
  type HookSkipReason,
} from "@orrery/store";
import { checkLifecycleEvent, type RawLifecycleEvent } from "../lifecycle/event.js";
import { logKey, type LifecycleCursor, type LifecycleDelivery, type LifecycleLog } from "../lifecycle/cursor.js";
import type { LifecycleConsumer } from "../lifecycle/subscription.js";
import { hookDeliveryId } from "./delivery-id.js";
import { buildHookEnvelope, type HookEnvelopeContext, type HookEnvelopeDaemon } from "./envelope.js";
import {
  hookHttpLaunch,
  hookHttpRequest,
  hookHttpRetryable,
  type HookHttpEffects,
  type HookHttpSettings,
  type HookTrustReader,
} from "./http.js";
import { hookLaunch } from "./launch.js";
import {
  hookToolInput,
  hookToolLaunch,
  hookToolRetryable,
  runHookMcp,
  runHookOrrery,
  type HookMcpEffects,
  type HookMcpSettings,
  type HookOrrerySettings,
  type HookToolResult,
} from "./tools.js";
import { hookMatches } from "./match.js";

/** What the daemon knows about one event's hooks. */
export interface HookEventScope {
  /**
   * The hooks the event can reach, in scope then declaration order: for an event in a run, those
   * of the generation it was admitted under and its pinned workflow (`runHooks`); otherwise the
   * daemon's hooks of the active generation.
   */
  readonly hooks: readonly DeclaredHook[];
  /** `hookCommandVariables` of the configuration the hooks were loaded from. */
  readonly variables: HookCommandVariables;
  /** The run and step and the run's redaction, exactly when the event names a run. */
  readonly run?: HookEnvelopeContext["run"];
  /** `hooks.limits.queuePerHook`; `HOOK_CONFIG_DEFAULTS` when absent. */
  readonly queuePerHook?: number | undefined;
  /** `hooks.http.allowedUrls` of the configuration the hooks were loaded from; nothing is allowed when absent. */
  readonly allowedUrls?: readonly string[] | undefined;
}

/** The runner the dispatcher launches command hooks with: `runHookCommand`, or a test's. */
export type HookCommandRunner = <E extends HookEventName>(
  request: HookCommandRequest<E>,
  options: HookRunnerOptions,
) => Promise<HookCommandResult<E>>;

/** Something the dispatcher could not do, by fixed code and ids only. */
export interface HookDispatchProblem {
  readonly code:
    | "scope-unavailable"
    | "journal-write-failed"
    | "recovery-failed"
    | "replay-failed"
    /** The effect outbox of an `http` delivery could not be written or read (#1942). */
    | "outbox-failed";
  readonly journalId?: string | undefined;
  readonly deliveryId?: string | undefined;
  readonly hookRef?: string | undefined;
}

/** A hook whose deliveries are being skipped for backlog. Raised once until it drains. */
export interface HookBacklogAttention {
  readonly hookRef: string;
  readonly queuePerHook: number;
}

export interface HookDispatcherOptions {
  readonly journal: HookJournal;
  readonly trust: HookTrustReader;
  /** The event's hooks and context; `undefined` when they cannot be found. Asked at open and at every attempt. */
  readonly scope: (event: RawLifecycleEvent) => Promise<HookEventScope | undefined>;
  /**
   * Every directory agents can write now for the event's run: the configuration's roots and those
   * of every live session, directories a session added included. Asked at every launch.
   */
  readonly writableRoots: (event: RawLifecycleEvent) => Promise<readonly HookRefusedRoot[]>;
  /** Every delivery of a durable log, as the bus replays it (`LifecycleBus.replay`). */
  readonly replay: (log: LifecycleLog) => Promise<readonly LifecycleDelivery[]>;
  readonly daemon: HookEnvelopeDaemon;
  readonly workspaceRoot: string;
  /** This daemon process's boot id: the key of its own records' cursors. */
  readonly bootId: string;
  readonly slots: HookProcessSlots;
  readonly secrets?: HookSecrets | undefined;
  readonly runner?: HookCommandRunner | undefined;
  /**
   * `http` hooks (#1942): the effect outbox their deliveries go through, and the runner's settings.
   * Without an outbox no `http` delivery is sent: each is `skipped: handler-unavailable`.
   */
  readonly http?: (HookHttpSettings & { readonly effects: HookHttpEffects }) | undefined;
  /**
   * `mcp` hooks (#1943): the trusting principal's grant check, the transport, and the effect outbox
   * their deliveries go through. Without them no `mcp` delivery is called: `skipped:
   * handler-unavailable`.
   */
  readonly mcp?: (HookMcpSettings & { readonly effects: HookMcpEffects }) | undefined;
  /**
   * `orrery` hooks (#1943): the daemon's executor, which makes the call as the trusting principal
   * with `via: { hook, delivery }`. Without it no `orrery` delivery is made: `skipped:
   * handler-unavailable`. No outbox: see `tools.ts`.
   */
  readonly orrery?: HookOrrerySettings | undefined;
  readonly clock?: Clock | undefined;
  /** Calls `wake` after `delayMs`; returns how to cancel. Default: an unref'd timer. */
  readonly schedule?: ((delayMs: number, wake: () => void) => () => void) | undefined;
  /** The wait after failed attempt `attempt` (1-based). */
  readonly backoffMs?: ((attempt: number) => number) | undefined;
  readonly attention?: ((item: HookBacklogAttention) => void) | undefined;
  readonly problem?: ((problem: HookDispatchProblem) => void) | undefined;
  /**
   * Told once each delivery this dispatcher ends reaches its final state, by a write it made (a
   * replayed one is not told again): the seam a daemon appends `hook.ran` to the run log through
   * (#1938; `hookRanPayload`). Ids and fixed codes only, as the journal holds them. Its failure is
   * its own: the delivery is final in the journal regardless.
   */
  readonly ran?: ((ran: HookRan) => void) | undefined;
  readonly rules?: HookPathRules | undefined;
  readonly realPathOf?: RealPathOf | undefined;
}

/** A delivery that reached its final state, and its hook's handler kind when the dispatcher knew it. */
export interface HookRan {
  readonly delivery: HookDelivery;
  readonly handler?: HookHandlerKind | undefined;
}

/** The default backoff: 1, 4, 16 and 60 seconds. */
export function hookRetryBackoffMs(attempt: number): number {
  return Math.min(60_000, 1_000 * 4 ** (attempt - 1));
}

const QUEUE_PER_HOOK_DEFAULT = 1_000;
/** A runner failure before anything started that a later attempt may get past. */
const RETRY_NOT_STARTED: ReadonlySet<string> = new Set(["spawn", "timeout", "cancelled"]);
/** A failure, its end accepted, that no later attempt changes. */
const FINAL_ACCEPTED: ReadonlySet<string> = new Set(["refused", "secret"]);

interface Entry {
  readonly journalId: string;
  readonly event: RawLifecycleEvent;
  readonly lane: string;
  delivery: HookDelivery;
  /** Its hook's handler kind, once the dispatcher has seen the hook. */
  handler?: HookHandlerKind | undefined;
}

interface Lane {
  readonly queue: Entry[];
  busy: boolean;
  waiting: boolean;
  broken: boolean;
}

type Step = { readonly next: "done" } | { readonly next: "wait"; readonly ms: number } | { readonly next: "broken" };

/** What judging a runner result says about the delivery. */
type Judged =
  | { readonly state: "succeeded" }
  | { readonly state: "failed"; readonly reason: HookFailureReason; readonly retry: boolean };

/** The one place a command hook's result is read: through `requireAcceptedCompletion`, only. */
export function judgeHookCommandResult(result: HookCommandResult): Judged {
  let accepted;
  try {
    accepted = requireAcceptedCompletion(result);
  } catch (error) {
    if (!(error instanceof HookCompletionNotAccepted)) throw error;
    if (result.completion === "not-started") {
      const reason = result.failure ?? "refused";
      return { state: "failed", reason, retry: RETRY_NOT_STARTED.has(reason) };
    }
    // The program started and its end was not accepted: its answer, whatever it was, is not taken.
    return { state: "failed", reason: "completion-unverified", retry: false };
  }
  if (accepted.outcome === "ok") return { state: "succeeded" };
  const reason = accepted.failure ?? "decision-invalid";
  return { state: "failed", reason, retry: !FINAL_ACCEPTED.has(reason) };
}

function outcomeOf(result: HookCommandResult): HookAttemptOutcome {
  return {
    completion: result.completion,
    ...(result.assurance === undefined ? {} : { assurance: result.assurance }),
    exitCode: result.exitCode,
    durationMs: result.durationMs,
  };
}

export class HookDispatcher {
  private readonly clock: Clock;
  private readonly lanes = new Map<string, Lane>();
  /** Deliveries queued, waiting or running in this process. */
  private readonly known = new Set<string>();
  /** Deliveries not yet final, per hook reference. */
  private readonly open = new Map<string, number>();
  private readonly backlogged = new Set<string>();
  private readonly inflight = new Set<Promise<unknown>>();
  private readonly cancels = new Set<() => void>();
  private readonly abort = new AbortController();
  private ready: Promise<void> = Promise.resolve();
  private closed = false;

  constructor(private readonly options: HookDispatcherOptions) {
    if (!featureEnabled("hooks")) throw new OrreryError("NOT_SUPPORTED", HOOKS_OFF_MESSAGE);
    if (!options.bootId) throw new OrreryError("INTERNAL", "a hook dispatcher needs this process's boot id");
    this.clock = options.clock ?? systemClock;
  }

  /** The bus consumer: every observe event. */
  consumer(): LifecycleConsumer {
    return {
      name: "hooks",
      names: HOOK_OBSERVE_EVENTS,
      deliver: (delivery) => this.accept(delivery),
    };
  }

  /** Match `delivery`'s event and open a delivery per hook it reaches; hooks run in their lanes. */
  async accept(delivery: LifecycleDelivery): Promise<void> {
    await this.ready;
    await this.acceptNow(delivery);
  }

  /**
   * After a restart: deliver again every delivery the journal holds that is not final (one still
   * `running` is recorded `interrupted` first), then match what each followed log holds past its
   * last delivery, and every delivery of `logs` (runs the caller knows were active). Live
   * deliveries wait until this is done, so each lane keeps log order.
   */
  recover(options: { logs?: readonly LifecycleLog[] } = {}): Promise<void> {
    const work = this.recoverNow(options.logs ?? []).catch(() => {
      this.report({ code: "recovery-failed" });
    });
    this.ready = work;
    return work;
  }

  /** Resolves once no attempt is in progress. Deliveries waiting out a backoff stay waiting. */
  async settled(): Promise<void> {
    await this.ready;
    while (this.inflight.size) await Promise.allSettled([...this.inflight]);
  }

  /** Stop: abort what runs, record what it returns, start nothing more. Pending deliveries stay in the journal. */
  async close(): Promise<void> {
    if (this.closed) return;
    this.closed = true;
    this.abort.abort(new OrreryError("CANCELLED", "the daemon is stopping"));
    for (const cancel of this.cancels) cancel();
    this.cancels.clear();
    await this.settled();
  }

  private journalCursor(cursor: LifecycleCursor): HookJournalCursor {
    return {
      source: cursor.source,
      key: cursor.source === "daemon" ? this.options.bootId : cursor.key,
      seq: cursor.seq,
      index: cursor.index,
    };
  }

  private async acceptNow(delivery: LifecycleDelivery): Promise<void> {
    if (this.closed) return;
    const event = delivery.event;
    const cursor = this.journalCursor(delivery.cursor);
    let scope: HookEventScope | undefined;
    try {
      scope = await this.options.scope(event);
    } catch {
      scope = undefined;
    }
    if (!scope) {
      this.report({ code: "scope-unavailable" });
      return;
    }
    const journalId = hookJournalId(cursor.source, cursor.key);
    const ids = eventIds(event);
    const queuePerHook = scope.queuePerHook ?? QUEUE_PER_HOOK_DEFAULT;
    for (const hook of scope.hooks) {
      if (!hookMatches(hook, event, scope.run)) continue;
      const deliveryId = hookDeliveryId(hook.ref, cursor);
      if (this.known.has(deliveryId)) continue;
      const skipped = this.skipAtOpen(hook, queuePerHook);
      let written: HookJournalWrite;
      try {
        written = await this.options.journal.open(journalId, {
          deliveryId,
          hook: { ref: hook.ref, id: hook.definition.id },
          event: event.name as (typeof HOOK_OBSERVE_EVENTS)[number],
          cursor,
          ...(ids.runId !== undefined ? { runId: ids.runId } : {}),
          ...(ids.stepRunId !== undefined ? { stepRunId: ids.stepRunId } : {}),
          ...(cursor.source === "daemon" ? { lifecycle: event } : {}),
          ...(skipped ? { skipped } : {}),
        });
      } catch {
        this.report({ code: "journal-write-failed", journalId, deliveryId, hookRef: hook.ref });
        return;
      }
      const handler = handlerOf(hook);
      if (written.delivery.state === "pending")
        this.enqueue({ journalId, event, lane: laneOf(hook.ref, cursor), delivery: written.delivery, handler });
      else if (written.fresh) this.told(written.delivery, handler);
    }
  }

  private skipAtOpen(hook: DeclaredHook, queuePerHook: number): HookSkipReason | undefined {
    if (hook.definition.enabled === false) return "disabled";
    if (!this.runs(hook)) return "handler-unavailable";
    if ((this.open.get(hook.ref) ?? 0) >= queuePerHook) {
      if (!this.backlogged.has(hook.ref)) {
        this.backlogged.add(hook.ref);
        try {
          this.options.attention?.({ hookRef: hook.ref, queuePerHook });
        } catch {
          // The attention sink's failure is its own; the skip is recorded regardless.
        }
      }
      return "backlog";
    }
    return undefined;
  }

  /** Whether this dispatcher was given what `hook`'s handler needs. */
  private runs(hook: DeclaredHook): boolean {
    const { definition } = hook;
    return Boolean(
      definition.command ||
      (definition.http && this.options.http) ||
      (definition.mcp && this.options.mcp) ||
      (definition.orrery && this.options.orrery),
    );
  }

  private enqueue(entry: Entry): void {
    if (this.known.has(entry.delivery.deliveryId)) return;
    this.known.add(entry.delivery.deliveryId);
    this.open.set(entry.delivery.hook.ref, (this.open.get(entry.delivery.hook.ref) ?? 0) + 1);
    let lane = this.lanes.get(entry.lane);
    if (!lane) {
      lane = { queue: [], busy: false, waiting: false, broken: false };
      this.lanes.set(entry.lane, lane);
    }
    lane.queue.push(entry);
    this.pump(entry.lane);
  }

  private release(entry: Entry): void {
    // Final now: seeing its event again finds it final in the journal and queues nothing.
    this.known.delete(entry.delivery.deliveryId);
    const ref = entry.delivery.hook.ref;
    const left = (this.open.get(ref) ?? 1) - 1;
    if (left > 0) this.open.set(ref, left);
    else this.open.delete(ref);
    this.backlogged.delete(ref);
  }

  private pump(key: string): void {
    const lane = this.lanes.get(key);
    if (!lane || lane.busy || lane.waiting || lane.broken || this.closed) return;
    const entry = lane.queue[0];
    if (!entry) {
      this.lanes.delete(key);
      return;
    }
    lane.busy = true;
    const work = this.step(entry)
      .catch((): Step => ({ next: "broken" }))
      .then((step) => {
        lane.busy = false;
        if (step.next === "done") {
          lane.queue.shift();
          this.release(entry);
          this.pump(key);
        } else if (step.next === "wait") {
          if (this.closed) return;
          lane.waiting = true;
          const schedule = this.options.schedule ?? defaultSchedule;
          const cancel = schedule(step.ms, () => {
            this.cancels.delete(cancel);
            lane.waiting = false;
            this.pump(key);
          });
          this.cancels.add(cancel);
        } else {
          // The journal could not be written: nothing more acts on this lane in this process.
          lane.broken = true;
        }
      });
    this.inflight.add(work);
    void work.finally(() => this.inflight.delete(work));
  }

  /**
   * Record `change` and keep the delivery it returns; `undefined` when the write failed, which
   * breaks the lane. The write is returned whole so a caller can tell a change this call made
   * (`fresh`) from the replay of one the journal already held.
   */
  private async record(entry: Entry, change: () => Promise<HookJournalWrite>): Promise<HookJournalWrite | undefined> {
    try {
      const written = await change();
      entry.delivery = written.delivery;
      return written;
    } catch {
      this.report({
        code: "journal-write-failed",
        journalId: entry.journalId,
        deliveryId: entry.delivery.deliveryId,
        hookRef: entry.delivery.hook.ref,
      });
      return undefined;
    }
  }

  private async finish(entry: Entry, attempt: number, settle: HookDeliverySettle): Promise<Step> {
    const { journal } = this.options;
    const written = await this.record(entry, () =>
      journal.settle(entry.journalId, entry.delivery.deliveryId, attempt, settle),
    );
    if (written?.fresh) this.told(written.delivery, entry.handler);
    return written ? { next: "done" } : { next: "broken" };
  }

  /**
   * The start of an attempt was a replay: the journal already held it, so this call did not claim
   * the attempt. It launches nothing and changes nothing: the fold it got back may describe a newer
   * or still running attempt that another owner is finishing. That owner settles it, or crash
   * recovery reconciles it after it has established ownership.
   */
  private recoverReplayedStart(): Step {
    return { next: "done" };
  }

  /** One attempt of the delivery at the head of its lane. */
  private async step(entry: Entry): Promise<Step> {
    const { journal } = this.options;
    const delivery = entry.delivery;
    if (delivery.state !== "pending") return { next: "done" };
    const now = this.clock.now();
    if (delivery.notBefore !== undefined && Date.parse(delivery.notBefore) > now)
      return { next: "wait", ms: Date.parse(delivery.notBefore) - now };
    const last = delivery.attempts;
    if (last >= HOOK_DELIVERY_ATTEMPTS) {
      const reason = delivery.reason;
      const failure: HookFailureReason = reason !== undefined && isFailureReason(reason) ? reason : "interrupted";
      return this.finish(entry, last, { state: "failed", reason: failure });
    }

    let scope: HookEventScope | undefined;
    try {
      scope = await this.options.scope(entry.event);
    } catch {
      scope = undefined;
    }
    if (!scope) return this.finish(entry, last, { state: "failed", reason: "context-unavailable" });
    const hook = scope.hooks.find((candidate) => candidate.ref === delivery.hook.ref);
    if (!hook) return this.finish(entry, last, { state: "skipped", reason: "hook-removed" });
    entry.handler = handlerOf(hook);
    if (hook.definition.enabled === false) return this.finish(entry, last, { state: "skipped", reason: "disabled" });
    if (hook.definition.http && this.options.http) return this.stepHttp(entry, hook, scope, this.options.http);
    if ((hook.definition.mcp && this.options.mcp) || (hook.definition.orrery && this.options.orrery))
      return this.stepTool(entry, hook, scope);
    const command = hook.definition.command;
    if (!command) return this.finish(entry, last, { state: "skipped", reason: "handler-unavailable" });

    const launch = await hookLaunch(hook, {
      trust: this.options.trust,
      variables: scope.variables,
      roots: () => this.options.writableRoots(entry.event),
      rules: this.options.rules,
      realPathOf: this.options.realPathOf,
    });
    if (!launch.ok)
      return "skip" in launch
        ? this.finish(entry, last, { state: "skipped", reason: launch.skip })
        : this.finish(entry, last, { state: "failed", reason: launch.failure });

    const attempt = last + 1;
    let bytes: Uint8Array;
    try {
      const built = buildHookEnvelope(entry.event, {
        hook: { id: hook.definition.id, payload: hook.definition.payload },
        delivery: { id: delivery.deliveryId, redelivery: attempt > 1 },
        daemon: this.options.daemon,
        workspaceRoot: this.options.workspaceRoot,
        run: scope.run,
      });
      if (!built.ok) return this.finish(entry, last, { state: "failed", reason: "envelope-too-large" });
      bytes = built.bytes;
    } catch {
      return this.finish(entry, last, { state: "failed", reason: "context-unavailable" });
    }
    let args: string[] | undefined;
    try {
      args = command.args?.map((word) => expandHookWord(word, scope.variables));
    } catch {
      return this.finish(entry, last, { state: "failed", reason: "refused" });
    }

    // Journal before acting: the attempt is durable before its hook is launched, and only a start
    // this call newly wrote launches it. A replayed start takes the recovery path instead.
    const started = await this.record(entry, () => journal.start(entry.journalId, delivery.deliveryId, attempt));
    if (!started) return { next: "broken" };
    if (!started.fresh) return this.recoverReplayedStart();

    const { runId, stepRunId } = eventIds(entry.event);
    const request: HookCommandRequest = {
      hookId: hook.definition.id,
      event: entry.event.name,
      deliveryId: delivery.deliveryId,
      program: launch.program,
      ...(launch.interpreter !== undefined ? { interpreter: launch.interpreter } : {}),
      ...(command.shell !== undefined ? { shell: command.shell } : {}),
      ...(args !== undefined ? { args } : {}),
      ...(hook.definition.env !== undefined ? { env: hook.definition.env } : {}),
      envelope: bytes,
      timeoutSeconds: hook.definition.timeout ?? hookTimeoutSeconds(entry.event.name).default,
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
    let result: HookCommandResult;
    try {
      result = await (this.options.runner ?? runHookCommand)(request, {
        slots: this.options.slots,
        secrets: this.options.secrets,
        signal: this.abort.signal,
      });
    } catch {
      return this.finish(entry, attempt, { state: "failed", reason: "handler-error" });
    }
    const judged = judgeHookCommandResult(result);
    const outcome = outcomeOf(result);
    if (judged.state === "succeeded") return this.finish(entry, attempt, { state: "succeeded", outcome });
    if (!judged.retry || attempt >= HOOK_DELIVERY_ATTEMPTS)
      return this.finish(entry, attempt, { state: "failed", reason: judged.reason, outcome });
    const wait = (this.options.backoffMs ?? hookRetryBackoffMs)(attempt);
    const notBefore = new Date(this.clock.now() + wait).toISOString();
    if (
      !(await this.record(entry, () =>
        journal.retry(entry.journalId, delivery.deliveryId, attempt, { reason: judged.reason, notBefore, outcome }),
      ))
    )
      return { next: "broken" };
    return { next: "wait", ms: wait };
  }

  /** One attempt of an `http` hook's delivery, through the effect outbox (#1942). */
  private async stepHttp(
    entry: Entry,
    hook: DeclaredHook,
    scope: HookEventScope,
    http: HookHttpSettings & { readonly effects: HookHttpEffects },
  ): Promise<Step> {
    const { journal } = this.options;
    const delivery = entry.delivery;
    const last = delivery.attempts;
    const launch = await hookHttpLaunch(hook, { trust: this.options.trust, variables: scope.variables });
    if (!launch.ok)
      return "skip" in launch
        ? this.finish(entry, last, { state: "skipped", reason: launch.skip })
        : this.finish(entry, last, { state: "failed", reason: launch.failure });

    const attempt = last + 1;
    let bytes: Uint8Array;
    try {
      const built = buildHookEnvelope(entry.event, {
        hook: { id: hook.definition.id, payload: hook.definition.payload },
        delivery: { id: delivery.deliveryId, redelivery: attempt > 1 },
        daemon: this.options.daemon,
        workspaceRoot: this.options.workspaceRoot,
        run: scope.run,
      });
      if (!built.ok) return this.finish(entry, last, { state: "failed", reason: "envelope-too-large" });
      bytes = built.bytes;
    } catch {
      return this.finish(entry, last, { state: "failed", reason: "context-unavailable" });
    }

    // Journal before acting, as for a command hook; then the outbox's intent, right before the request.
    const started = await this.record(entry, () => journal.start(entry.journalId, delivery.deliveryId, attempt));
    if (!started) return { next: "broken" };
    if (!started.fresh) return this.recoverReplayedStart();

    const effect = {
      journalId: entry.journalId,
      deliveryId: delivery.deliveryId,
      attempt,
      hookRef: hook.ref,
      event: entry.event.name,
    };
    let intended = false;
    let result: HookHttpResult;
    try {
      result = await (http.runner ?? runHookHttp)(
        hookHttpRequest(hook, {
          event: entry.event.name,
          deliveryId: delivery.deliveryId,
          envelope: bytes,
          timeoutSeconds: hook.definition.timeout ?? hookTimeoutSeconds(entry.event.name).default,
          allowedUrls: scope.allowedUrls,
        }),
        {
          secrets: this.options.secrets,
          signal: this.abort.signal,
          ...(http.tls !== undefined ? { tls: http.tls } : {}),
          // Bound to the trust the launch saw, at the outbound boundary: after the intent, with no
          // await before the request. A refusal there sends nothing and is `untrusted`, final.
          confirmTrust: launch.confirmTrust,
          beforeSend: async () => {
            try {
              await http.effects.intent(effect, bytes);
            } catch (error) {
              this.report({
                code: "outbox-failed",
                journalId: entry.journalId,
                deliveryId: delivery.deliveryId,
                hookRef: hook.ref,
              });
              throw error;
            }
            intended = true;
          },
        },
      );
    } catch {
      // The runner threw. If the intent was recorded, nothing says whether the request left: the
      // lane breaks with the attempt `running`, and recovery records it uncertain and sends again.
      if (intended) return { next: "broken" };
      return this.finish(entry, attempt, { state: "failed", reason: "handler-error" });
    }
    if (intended) {
      try {
        await http.effects.outcome(effect, result);
      } catch {
        this.report({
          code: "outbox-failed",
          journalId: entry.journalId,
          deliveryId: delivery.deliveryId,
          hookRef: hook.ref,
        });
        return { next: "broken" };
      }
    }
    const outcome: HookAttemptOutcome = {
      durationMs: result.durationMs,
      ...(result.httpStatus !== undefined ? { httpStatus: result.httpStatus } : {}),
    };
    if (result.sent === "answered" && (result.outcome === "ok" || result.outcome === "blocked"))
      return this.finish(entry, attempt, { state: "succeeded", outcome });
    const reason: HookFailureReason = result.failure ?? "handler-error";
    if (!hookHttpRetryable(reason) || attempt >= HOOK_DELIVERY_ATTEMPTS)
      return this.finish(entry, attempt, { state: "failed", reason, outcome });
    const wait = (this.options.backoffMs ?? hookRetryBackoffMs)(attempt);
    const notBefore = new Date(this.clock.now() + wait).toISOString();
    if (
      !(await this.record(entry, () =>
        journal.retry(entry.journalId, delivery.deliveryId, attempt, { reason, notBefore, outcome }),
      ))
    )
      return { next: "broken" };
    return { next: "wait", ms: wait };
  }

  /**
   * One attempt of an `mcp` or `orrery` hook's delivery (#1943). Trust afresh and bound to its grant;
   * the template from the envelope; journal before acting; for `mcp`, the outbox's intent right
   * before the call and one outcome after it.
   */
  private async stepTool(entry: Entry, hook: DeclaredHook, scope: HookEventScope): Promise<Step> {
    const { journal } = this.options;
    const delivery = entry.delivery;
    const last = delivery.attempts;
    const launch = await hookToolLaunch(hook, { trust: this.options.trust, variables: scope.variables });
    if (!launch.ok)
      return "skip" in launch
        ? this.finish(entry, last, { state: "skipped", reason: launch.skip })
        : this.finish(entry, last, { state: "failed", reason: launch.failure });

    const attempt = last + 1;
    const built = hookToolInput(hook, entry.event, {
      delivery: { id: delivery.deliveryId, redelivery: attempt > 1 },
      daemon: this.options.daemon,
      workspaceRoot: this.options.workspaceRoot,
      run: scope.run,
    });
    if (!built.ok) return this.finish(entry, last, { state: "failed", reason: built.reason });

    const started = await this.record(entry, () => journal.start(entry.journalId, delivery.deliveryId, attempt));
    if (!started) return { next: "broken" };
    if (!started.fresh) return this.recoverReplayedStart();

    const timeoutSeconds = hook.definition.timeout ?? hookTimeoutSeconds(entry.event.name).default;
    const { runId } = eventIds(entry.event);
    const mcp = hook.definition.mcp;
    const effects = this.options.mcp?.effects;
    const effect = mcp
      ? {
          journalId: entry.journalId,
          deliveryId: delivery.deliveryId,
          attempt,
          hookRef: hook.ref,
          event: entry.event.name,
          server: mcp.server,
          tool: mcp.tool,
        }
      : undefined;
    let intended = false;
    let result: HookToolResult;
    try {
      if (mcp && this.options.mcp && effects && effect) {
        result = await runHookMcp(
          {
            hookRef: hook.ref,
            event: entry.event.name,
            deliveryId: delivery.deliveryId,
            server: mcp.server,
            tool: mcp.tool,
            input: built.value.input,
            principalId: launch.principalId,
            serverDefinition: launch.serverDefinition,
            ...(runId !== undefined ? { runId } : {}),
            timeoutSeconds,
          },
          {
            settings: this.options.mcp,
            confirmTrust: launch.confirmTrust,
            signal: this.abort.signal,
            beforeSend: async () => {
              try {
                await effects.intent(effect, built.value.input);
              } catch (error) {
                this.report({
                  code: "outbox-failed",
                  journalId: entry.journalId,
                  deliveryId: delivery.deliveryId,
                  hookRef: hook.ref,
                });
                throw error;
              }
              intended = true;
            },
          },
        );
      } else {
        result = await runHookOrrery(
          {
            hookRef: hook.ref,
            event: entry.event.name,
            deliveryId: delivery.deliveryId,
            tool: hook.definition.orrery!.tool,
            input: built.value.input,
            target: built.value.target,
            ...(runId !== undefined ? { runId } : {}),
            principalId: launch.principalId,
            timeoutSeconds,
          },
          { settings: this.options.orrery!, confirmTrust: launch.confirmTrust, signal: this.abort.signal },
        );
      }
    } catch {
      if (intended) return { next: "broken" };
      return this.finish(entry, attempt, { state: "failed", reason: "handler-error" });
    }
    if (intended && effects && effect) {
      try {
        await effects.outcome(effect, result);
      } catch {
        this.report({
          code: "outbox-failed",
          journalId: entry.journalId,
          deliveryId: delivery.deliveryId,
          hookRef: hook.ref,
        });
        return { next: "broken" };
      }
    }
    const outcome: HookAttemptOutcome = { durationMs: result.durationMs };
    if (result.outcome === "ok") return this.finish(entry, attempt, { state: "succeeded", outcome });
    const reason: HookFailureReason = result.failure ?? "handler-error";
    if (!hookToolRetryable(reason) || attempt >= HOOK_DELIVERY_ATTEMPTS)
      return this.finish(entry, attempt, { state: "failed", reason, outcome });
    const wait = (this.options.backoffMs ?? hookRetryBackoffMs)(attempt);
    const notBefore = new Date(this.clock.now() + wait).toISOString();
    if (
      !(await this.record(entry, () =>
        journal.retry(entry.journalId, delivery.deliveryId, attempt, { reason, notBefore, outcome }),
      ))
    )
      return { next: "broken" };
    return { next: "wait", ms: wait };
  }

  /**
   * After a crash, an `http` attempt still `running`: what its effect says. `settled` when the
   * outbox held an outcome and the journal now records it; `retry` when the delivery goes again
   * (`interrupted`); `unknown` when the outbox could not be read, so it is left as it is.
   */
  private async recoverHttp(
    journalId: string,
    delivery: HookDelivery,
  ): Promise<{ readonly next: "settled" | "unknown" } | { readonly next: "retry"; readonly delivery: HookDelivery }> {
    const { journal } = this.options;
    const effects = this.options.http?.effects;
    const attempt = { journalId, deliveryId: delivery.deliveryId, attempt: delivery.attempts };
    let view;
    try {
      view = effects ? await effects.view(attempt) : undefined;
      if (effects && view && !view.outcome && view.state === "pending") await effects.interrupted(attempt);
    } catch {
      this.report({ code: "outbox-failed", journalId, deliveryId: delivery.deliveryId, hookRef: delivery.hook.ref });
      return { next: "unknown" };
    }
    const settled = view?.outcome;
    if (settled) {
      const outcome: HookAttemptOutcome = settled.httpStatus !== undefined ? { httpStatus: settled.httpStatus } : {};
      if (settled.outcome === "success") {
        const written = await journal.settle(journalId, delivery.deliveryId, delivery.attempts, {
          state: "succeeded",
          outcome,
        });
        if (written.fresh) this.told(written.delivery, "http");
        return { next: "settled" };
      }
      const reason: HookFailureReason = settled.reason ?? "interrupted";
      if (!hookHttpRetryable(reason) || delivery.attempts >= HOOK_DELIVERY_ATTEMPTS) {
        const written = await journal.settle(journalId, delivery.deliveryId, delivery.attempts, {
          state: "failed",
          reason,
          outcome,
        });
        if (written.fresh) this.told(written.delivery, "http");
        return { next: "settled" };
      }
      return {
        next: "retry",
        delivery: (await journal.retry(journalId, delivery.deliveryId, delivery.attempts, { reason, outcome }))
          .delivery,
      };
    }
    // An intent with no outcome (now recorded uncertain), or no intent: nothing says the receiver
    // has it. It goes again under the same id, once for this attempt.
    return {
      next: "retry",
      delivery: (await journal.retry(journalId, delivery.deliveryId, delivery.attempts, { reason: "interrupted" }))
        .delivery,
    };
  }

  /**
   * After a crash, an attempt still `running` whose effect the `mcp` outbox holds (#1943): its
   * outcome settles or retries the delivery, with no call; an intent with no outcome is recorded
   * `uncertain` (`interrupted`) and goes again under the same delivery id. `undefined` when the
   * outbox holds nothing of it (not an `mcp` attempt, or one that never recorded an intent), so the
   * other paths decide.
   */
  private async recoverMcp(
    journalId: string,
    delivery: HookDelivery,
  ): Promise<
    { readonly next: "settled" | "unknown" } | { readonly next: "retry"; readonly delivery: HookDelivery } | undefined
  > {
    const effects = this.options.mcp?.effects;
    if (!effects) return undefined;
    const { journal } = this.options;
    const attempt = { journalId, deliveryId: delivery.deliveryId, attempt: delivery.attempts };
    let view;
    try {
      view = await effects.view(attempt);
      if (!view) return undefined;
      if (!view.outcome && view.state === "pending") await effects.interrupted(attempt);
    } catch {
      this.report({ code: "outbox-failed", journalId, deliveryId: delivery.deliveryId, hookRef: delivery.hook.ref });
      return { next: "unknown" };
    }
    const settled = view.outcome;
    if (settled?.outcome === "success") {
      const written = await journal.settle(journalId, delivery.deliveryId, delivery.attempts, {
        state: "succeeded",
        outcome: {},
      });
      if (written.fresh) this.told(written.delivery, "mcp");
      return { next: "settled" };
    }
    const reason: HookFailureReason = settled?.reason ?? "interrupted";
    if (settled && (!hookToolRetryable(reason) || delivery.attempts >= HOOK_DELIVERY_ATTEMPTS)) {
      const written = await journal.settle(journalId, delivery.deliveryId, delivery.attempts, {
        state: "failed",
        reason,
        outcome: {},
      });
      if (written.fresh) this.told(written.delivery, "mcp");
      return { next: "settled" };
    }
    return {
      next: "retry",
      delivery: (await journal.retry(journalId, delivery.deliveryId, delivery.attempts, { reason })).delivery,
    };
  }

  private async recoverNow(logs: readonly LifecycleLog[]): Promise<void> {
    const { journal } = this.options;
    const replays = new Map<string, readonly LifecycleDelivery[] | undefined>();
    /** `log`'s deliveries, read back once per recovery; `undefined` when it cannot be. */
    const readBack = async (log: LifecycleLog): Promise<readonly LifecycleDelivery[] | undefined> => {
      const key = logKey(log);
      if (!replays.has(key)) {
        try {
          replays.set(key, await this.options.replay(log));
        } catch {
          this.report({ code: "replay-failed" });
          replays.set(key, undefined);
        }
      }
      return replays.get(key);
    };
    const eventOf = async (delivery: HookDelivery): Promise<RawLifecycleEvent | undefined> => {
      const { cursor } = delivery;
      if (cursor.source === "daemon")
        return delivery.lifecycle && (HOOK_JOURNAL_DAEMON_EVENTS as readonly string[]).includes(delivery.lifecycle.name)
          ? checkLifecycleEvent(delivery.lifecycle)
          : undefined;
      const found = (await readBack({ source: cursor.source, key: cursor.key }))?.find(
        (candidate) => candidate.cursor.seq === cursor.seq && candidate.cursor.index === cursor.index,
      );
      return found?.event;
    };

    const followed = new Map<string, { log: LifecycleLog; after: { seq: number; index: number } }>();
    for (const journalId of await journal.list()) {
      for (const found of await journal.deliveries(journalId)) {
        const { cursor } = found;
        if (cursor.source !== "daemon") {
          const key = logKey(cursor);
          const at = followed.get(key);
          if (!at || cursor.seq > at.after.seq || (cursor.seq === at.after.seq && cursor.index > at.after.index))
            followed.set(key, {
              log: { source: cursor.source, key: cursor.key },
              after: { seq: cursor.seq, index: cursor.index },
            });
        }
        if (found.state !== "pending" && found.state !== "running") continue;
        let delivery = found;
        const mcpRecovered = delivery.state === "running" ? await this.recoverMcp(journalId, delivery) : undefined;
        if (mcpRecovered && mcpRecovered.next !== "retry") continue;
        if (mcpRecovered?.next === "retry") delivery = mcpRecovered.delivery;
        else if (delivery.state === "running" && this.options.http) {
          // An http attempt's effect says whether it was answered (#1942); a command's has none.
          const recovered = await this.recoverHttp(journalId, delivery);
          if (recovered.next !== "retry") continue;
          delivery = recovered.delivery;
        } else if (delivery.state === "running")
          delivery = (await journal.retry(journalId, delivery.deliveryId, delivery.attempts, { reason: "interrupted" }))
            .delivery;
        const event = await eventOf(delivery);
        if (!event) {
          const settled = await journal.settle(journalId, delivery.deliveryId, delivery.attempts, {
            state: "failed",
            reason: "event-unavailable",
          });
          if (settled.fresh) this.told(settled.delivery, undefined);
          continue;
        }
        this.enqueue({ journalId, event, lane: laneOf(delivery.hook.ref, cursor), delivery });
      }
    }
    // What each followed log, and each named log, holds that the journal has not matched yet.
    for (const { log, after } of followed.values())
      for (const delivery of (await readBack(log)) ?? [])
        if (
          delivery.cursor.seq > after.seq ||
          (delivery.cursor.seq === after.seq && delivery.cursor.index > after.index)
        )
          await this.acceptNow(delivery);
    for (const log of logs) {
      if (followed.has(logKey(log))) continue;
      for (const delivery of (await readBack(log)) ?? []) await this.acceptNow(delivery);
    }
  }

  private told(delivery: HookDelivery, handler: HookHandlerKind | undefined): void {
    try {
      this.options.ran?.({ delivery, ...(handler ? { handler } : {}) });
    } catch {
      // The listener's failure is its own; the delivery is final in the journal regardless.
    }
  }

  private report(problem: HookDispatchProblem): void {
    try {
      this.options.problem?.(problem);
    } catch {
      // A reporter's failure is its own.
    }
  }
}

function isFailureReason(reason: string): reason is HookFailureReason {
  return !SKIPS.has(reason);
}
const SKIPS: ReadonlySet<string> = new Set<HookSkipReason>([
  "disabled",
  "backlog",
  "untrusted",
  "definition-changed",
  "program-moved",
  "program-changed",
  "program-unreadable",
  "pinned-copy-damaged",
  "program-in-writable-root",
  "hook-removed",
  "handler-unavailable",
]);

export type HookHandlerKind = CoreHookHandlerKind;

function handlerOf(hook: DeclaredHook): HookHandlerKind {
  return hookHandlerKind(hook.definition);
}

/** The run and step an event names, when it names them. */
function eventIds(event: RawLifecycleEvent): { runId?: string | undefined; stepRunId?: string | undefined } {
  const ids = event as { readonly runId?: string | undefined; readonly stepRunId?: string | undefined };
  return { runId: ids.runId, stepRunId: ids.stepRunId };
}

/** One hook's lane in one log: deliveries in it run one at a time, in log order. */
function laneOf(hookRef: string, cursor: HookJournalCursor): string {
  return `${hookRef}\u0000${cursor.source}\u0000${cursor.key}`;
}

function defaultSchedule(delayMs: number, wake: () => void): () => void {
  const timer = setTimeout(wake, delayMs);
  timer.unref?.();
  return () => clearTimeout(timer);
}
