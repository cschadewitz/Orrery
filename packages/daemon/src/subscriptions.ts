/**
 * One client's push stream: `Orchestrator.subscribe()` on one side, notification envelopes
 * on the other. The transport (socket.ts) owns the connection and this owns what travels on
 * it, so the fan-out can be tested by handing it a `send` that pushes onto an array.
 *
 * Three things here are not obvious from the outside.
 *
 * **Resume has no gap.** `subscribe({ runId, since })` replays the log from `since + 1`
 * before the live stream takes over. Reading the log and then attaching a listener would
 * drop anything appended in between, so it is done the other way round: the listener is
 * attached first and its events buffered, the log is read, and the buffer is then flushed
 * with everything at or below the last replayed sequence number dropped. A blip therefore
 * costs latency and never data, which is the whole contract behind the cursor.
 *
 * **Agent output is coalesced.** An agent turn appends `agent.update` events as fast as the
 * agent speaks. Sending one frame each would make the socket, not the model, the slow part
 * of watching a run, so updates are held per step for `AGENT_BATCH_MS` and sent as one
 * notification carrying many; `fromSeq` and `seq` bracket what it covers.
 *
 * **Coalescing never reorders.** A held batch is flushed before any other notification for
 * the same run is sent, so a client appending as frames arrive sees the run's log in
 * sequence order - agent output never lands after the `step.completed` that ended it.
 */
import type { ConfigGenerationStatus } from "@orrery/protocol";

import { publicEvent, type OrreryEvent } from "@orrery/core";
import {
  AGENT_CHANGED,
  AGENT_UPDATE,
  EVENT_APPENDED,
  eventTypeReadable,
  CONFIG_CHANGED,
  WORKFLOWS_CHANGED,
  PLAN_CHANGED,
  MEMORY_CHANGED,
  PEERS_CHANGED,
  COORDINATOR_CHANGED,
  COORDINATOR_UPDATE,
  UI_CHANGED,
  TRIGGERS_CHANGED,
  EVALS_CHANGED,
  HOOKS_CHANGED,
  DASHBOARD_SIGNIN_CHANGED,
  type AgentView,
  type ConfigDocument,
  type DaemonNotification,
  type NotificationMessage,
  type SubscribeParams,
} from "@orrery/protocol";
import type { CoordinatorChangeSource } from "./coordinator-model.js";
import { notificationsFor, planChangeKindsFor, wants } from "./notifications.js";
import type { HooksChangeSource } from "./hooks-model.js";
import { liveInputInvalidated, type LiveInputChangeSource } from "./live-input-notifications.js";
import type { PeersChangeSource } from "./peers-model.js";
import type { TriggerChangeSource } from "./triggers-model.js";

/** At most one `agent.update` notification per step per this many milliseconds. */
export const AGENT_BATCH_MS = 100;

/**
 * What a subscription needs of the engine: the live feed, and the log to replay from. Stated
 * structurally rather than as `Orchestrator` so a test can drive it with an event store and
 * the daemon keeps one narrow seam onto the engine.
 */
export interface SubscriptionSource {
  subscribe(listener: (event: OrreryEvent) => void, filter?: { runId?: string | undefined }): () => void;
  /**
   * One page of a run's log. A resume asks for everything after its cursor, which on a long
   * log is a short read near the end rather than the whole file (#208) - the reconnect after
   * a blip is the common case and it is the one that must not re-read a run.
   */
  eventsRange(runId: string, range?: { after?: number | undefined }): Promise<OrreryEvent[]>;
}

/**
 * What a subscription needs to push `agent.changed`: a hook that fires when an agent's
 * handshake health moves. Stated structurally for the same reason as `SubscriptionSource`;
 * `AgentModel` is what satisfies it in the daemon.
 */
export interface AgentChangeSource {
  onChange(listener: (change: { agent: AgentView; at: string }) => void): () => void;
}

/**
 * What a subscription needs to push `config.changed`: a hook that fires when one of the two
 * configuration documents is written - by `config.set`, or by Orrery itself appending a
 * standing grant to the sidecar (ADR 0009). `ConfigModel` is what satisfies it; stated
 * structurally for the same reason as the two above.
 */
export interface ConfigChangeSource {
  onChange(
    listener: (change: {
      document: ConfigDocument;
      revision: string;
      path: string;
      at: string;
      kind?: "saved" | "activated";
      generation?: ConfigGenerationStatus;
      workflows?: { id: string; version: string; removed?: boolean }[];
    }) => void,
  ): () => void;
}

/** The four fields `plan.changed` is folded from. Every plan journal entry has them. */
export interface PlanJournalEntry {
  planId: string;
  seq: number;
  at: string;
  type: string;
}

/**
 * What a subscription needs to push `plan.changed`: the plan journal's own listener seam.
 * `PlanJournal` (`packages/store/src/plan-store.ts`) satisfies it structurally, so the daemon
 * keeps one narrow seam onto the store here in the same way `SubscriptionSource` is one onto
 * the engine - and a test can drive it with an array.
 *
 * It hears *this process's* writes, which is the same boundary the run feed has: a plan a CLI
 * beside the daemon changed lands on the next read, not as a push - a property of an
 * in-memory listener list rather than of the store, which re-reads under a lock (#196).
 */
export interface PlanChangeSource {
  subscribe(listener: (entry: PlanJournalEntry) => void): () => void;
}

/** What a subscription needs to push `memory.changed`: the memory service's change seam. */
export interface MemoryChangeSource {
  onChange(listener: (change: { at: string }) => void): () => void;
}

/**
 * What a subscription needs to push `ui.changed` (#1967): one subscriber's own view changes.
 * `UiViewService.changesFor` gives one, already narrowed to the views that subscriber owns.
 */
export interface UiChangeSource {
  onChange(listener: (change: { viewId: string; seq: number; at: string }) => void): () => void;
}

/**
 * What a subscription needs to push `dashboard.signin.changed` (#2018, protocol 2.106): the
 * waiting sign-ins' change seam. `DashboardSignIns` satisfies it; a change says when, and nothing
 * about which request.
 */
export interface DashboardSignInChangeSource {
  onChange(listener: (change: { at: string }) => void): () => void;
}

/** Where a subscription's frames go. The socket writes them; a test collects them. */
export type SendNotification = (message: NotificationMessage) => void;

export interface SubscriptionOptions {
  id: string;
  params: SubscribeParams;
  source: SubscriptionSource;
  send: SendNotification;
  /**
   * Agent health changes, when this daemon has a registry. A subscription scoped to one run
   * ignores it: agents are a property of the process, not of a run, so a run screen would
   * only be woken by work it is not showing.
   */
  agents?: AgentChangeSource | undefined;
  /**
   * Configuration writes, when this daemon serves a workspace. A subscription scoped to one
   * run ignores it for the same reason it ignores `agent.changed`: the config is a property
   * of the workspace, not of a run.
   */
  config?: ConfigChangeSource | undefined;
  /**
   * Plan journal changes, when this daemon serves a plan. A subscription scoped to one run
   * ignores it for the same reason it ignores `agent.changed`: a plan outlives every run in
   * it, so a run screen would only be woken by work it is not showing.
   */
  plans?: PlanChangeSource | undefined;
  /**
   * Project memory changes (#1397), when this daemon keeps project memory (flag on). Store-wide
   * subscriptions only, like `plan.changed`; the frame names no entry. The socket hands in a
   * source already narrowed to the subscriber (`MemoryModel.changesFor`).
   */
  memory?: MemoryChangeSource | undefined;
  /**
   * Peer collaboration's changes (#377), when this daemon has a peer service (flag on). Each names
   * the scope's root run: a store-wide subscription hears every one with that root named; a
   * run-scoped one hears its own tree's, named by the run it subscribed to. Nothing to replay; `peers.participants.list` and `peers.messages.list` are the answer.
   */
  peers?: PeersChangeSource | undefined;
  /**
   * The coordinator's thread changes and turn output (#1880), when this daemon runs the
   * coordinator (flag on). Store-wide subscriptions only; the socket hands in a source already
   * narrowed to the subscriber's own threads (`CoordinatorModel.changesFor`).
   */
  coordinator?: CoordinatorChangeSource | undefined;
  /**
   * Agent-designed view changes (#1967), when this daemon keeps views (flag on). Store-wide
   * subscriptions only; the frame names the view and its journal's last sequence number and
   * carries no content. The socket hands in a source already narrowed to the subscriber's own
   * views (`UiViewService.changesFor`).
   */
  ui?: UiChangeSource | undefined;
  /** Feedback trigger changes (#1852), when this daemon reads trigger stores (flag on). Store-wide only. */
  triggers?: TriggerChangeSource | undefined;
  /** The experiments this subscriber may see (#2474), present only with the `evals` flag on. */
  evals?: { onChange(listener: (change: { experimentId: string; at: string }) => void): () => void } | undefined;
  /** The daemon's hooks (#1938), when the `hooks` flag is on. Store-wide subscriptions only. */
  hooks?: HooksChangeSource | undefined;
  /**
   * The waiting dashboard sign-ins (#2018, 2.106), where the daemon answers
   * `dashboard.signin.pending`. Store-wide only; the socket's gate passes each frame only to a
   * subscriber holding `config.read`.
   */
  dashboardSignIns?: DashboardSignInChangeSource | undefined;
  /** Owner-local expiry, scoped and authorized like other run notifications. */
  liveInputs?: LiveInputChangeSource | undefined;
  /** Overridable so a test can hold the batch window open or close it by hand. */
  batchMs?: number | undefined;
}

type AgentUpdateEvent = Extract<OrreryEvent, { type: "agent.update" }>;

/**
 * The agent output held for one step, waiting for its window to close. Keyed by step run id,
 * which is unique across runs; `runId` is kept so a run can be flushed without parsing keys.
 */
interface Batch {
  runId: string;
  sessionId: string;
  fromSeq: number;
  seq: number;
  updates: AgentUpdateEvent[];
  timer: ReturnType<typeof setTimeout>;
}

export class Subscription {
  readonly id: string;
  private readonly params: SubscribeParams;
  private readonly send: SendNotification;
  private readonly batchMs: number;
  private readonly batches = new Map<string, Batch>();
  private detach: (() => void) | undefined;
  private detachAgents: (() => void) | undefined;
  private detachConfig: (() => void) | undefined;
  private detachPlans: (() => void) | undefined;
  private detachMemory: (() => void) | undefined;
  private detachPeers: (() => void) | undefined;
  private detachCoordinator: (() => void) | undefined;
  private detachUi: (() => void) | undefined;
  private detachTriggers: (() => void) | undefined;
  private detachEvals: (() => void) | undefined;
  private detachHooks: (() => void) | undefined;
  private detachSignIns: (() => void) | undefined;
  private detachLiveInputs: (() => void) | undefined;
  /** Events that arrived while the replay was still reading the log. */
  private buffered: OrreryEvent[] | undefined;
  private stopped = false;

  constructor(private readonly opts: SubscriptionOptions) {
    this.id = opts.id;
    this.params = opts.params;
    this.send = opts.send;
    this.batchMs = opts.batchMs ?? AGENT_BATCH_MS;
  }

  /** Attach, replay from the cursor if there is one, and return how many frames the replay sent. */
  async start(): Promise<number> {
    const { runId, since } = this.params;
    // Attach before replay: exact identities fence even an in-flight inputs.list result.
    if (this.opts.liveInputs)
      this.detachLiveInputs = this.opts.liveInputs.onInvalidated((target) => {
        if (this.stopped || (runId !== undefined && runId !== target.runId)) return;
        this.emit(liveInputInvalidated(target, this.id));
      });
    // Buffer from the first live event: attaching after the read would lose the gap.
    this.buffered = [];
    this.detach = this.opts.source.subscribe(
      (event) => {
        if (this.buffered) this.buffered.push(event);
        else this.deliver(event);
      },
      runId === undefined ? undefined : { runId },
    );
    // Agent health is the process's, not a run's, so only a store-wide subscription hears
    // it. There is nothing to replay: health is in memory, it has no sequence number, and
    // the current answer is one `agents.list` away.
    if (runId === undefined && this.opts.agents)
      this.detachAgents = this.opts.agents.onChange((change) => {
        if (this.stopped) return;
        // One of the seven since protocol 1.5 (#241), so it goes out through `emit` like the
        // rest and honours `methods` - a client that asked only for `run.changed` is not
        // woken by an agent. What it still does not carry is a `runId` or a `seq`.
        this.emit({
          method: AGENT_CHANGED,
          params: { subscriptionId: this.id, at: change.at, agent: change.agent },
        });
      });
    // `config.changed` follows `agent.changed` exactly: store-wide subscriptions only, no
    // cursor, nothing to replay. A client that finds `revision` equal to the one it already
    // holds - its own write, echoed back - re-reads nothing.
    if (runId === undefined && this.opts.config)
      this.detachConfig = this.opts.config.onChange((change) => {
        if (this.stopped) return;
        this.emit({
          method: CONFIG_CHANGED,
          params: {
            subscriptionId: this.id,
            document: change.document,
            ...(change.kind ? { kind: change.kind } : {}),
            ...(change.generation ? { generation: change.generation } : {}),
            revision: change.revision,
            path: change.path,
            at: change.at,
          },
        });
        for (const workflow of change.workflows ?? [])
          this.emit({
            method: WORKFLOWS_CHANGED,
            params: { subscriptionId: this.id, ...workflow, at: change.at },
          });
      });

    // A plan is not a run either, so the same rule: store-wide subscriptions only. There is
    // nothing to replay - `since` is a run's sequence number - and the current answer is one
    // `schedule.get` away.
    if (runId === undefined && this.opts.plans)
      this.detachPlans = this.opts.plans.subscribe((entry) => {
        if (this.stopped) return;
        this.emit({
          method: PLAN_CHANGED,
          params: {
            subscriptionId: this.id,
            planId: entry.planId,
            kinds: planChangeKindsFor(entry.type),
            seq: entry.seq,
            at: entry.at,
          },
        });
      });

    // Memory is not a run's either (#1397). Nothing to replay; `memory.list` is the answer.
    if (runId === undefined && this.opts.memory)
      this.detachMemory = this.opts.memory.onChange((change) => {
        if (this.stopped) return;
        this.emit({ method: MEMORY_CHANGED, params: { subscriptionId: this.id, at: change.at } });
      });

    // A scoped invalidation about one root run's peers: no cursor of the run's, nothing to replay.
    // A run-scoped subscription matches on its run's root, so one on a child run hears its tree,
    // and the frame names the subscribed run: the guard then judges exactly the run this
    // subscriber was let in for, never a wider one (#377 review).
    if (this.opts.peers) {
      const peers = this.opts.peers;
      const root = runId === undefined ? undefined : ((await peers.rootOf?.(runId)) ?? runId);
      if (!this.stopped)
        this.detachPeers = peers.onChange((change) => {
          if (this.stopped || (root !== undefined && root !== change.runId)) return;
          this.emit({
            method: PEERS_CHANGED,
            params: {
              subscriptionId: this.id,
              runId: runId ?? change.runId,
              mailboxSeq: change.seq,
              ...(change.presence ? { reason: "presence" as const } : {}),
            },
          });
        });
    }
    // Nor is a coordinator thread (#1880). Nothing to replay; `coordinator.threads.get` is the answer.
    if (runId === undefined && this.opts.coordinator)
      this.detachCoordinator = this.opts.coordinator.onChange((change) => {
        if (this.stopped) return;
        if (change.kind === "changed")
          this.emit({
            method: COORDINATOR_CHANGED,
            params: {
              subscriptionId: this.id,
              threadId: change.threadId,
              seq: change.seq,
              status: change.status,
              at: change.at,
            },
          });
        else
          this.emit({
            method: COORDINATOR_UPDATE,
            params: {
              subscriptionId: this.id,
              threadId: change.threadId,
              turnId: change.turnId,
              updates: change.updates,
              at: change.at,
            },
          });
      });

    // Nor is a view (#1967). Nothing to replay; `ui.views.list` is the answer.
    if (runId === undefined && this.opts.ui)
      this.detachUi = this.opts.ui.onChange((change) => {
        if (this.stopped) return;
        this.emit({
          method: UI_CHANGED,
          params: { subscriptionId: this.id, viewId: change.viewId, seq: change.seq, at: change.at },
        });
      });

    // Triggers are not a run's either (#1852). Ids only; `triggers.get` is the answer.
    if (runId === undefined && this.opts.triggers)
      this.detachTriggers = this.opts.triggers.onChange((change) => {
        if (this.stopped) return;
        this.emit({ method: TRIGGERS_CHANGED, params: { subscriptionId: this.id, ...change } });
      });

    // Nor is an experiment (#2474), whose trials are. `evals.experiments.get` is the answer.
    if (runId === undefined && this.opts.evals)
      this.detachEvals = this.opts.evals.onChange((change) => {
        if (this.stopped) return;
        this.emit({ method: EVALS_CHANGED, params: { subscriptionId: this.id, ...change } });
      });

    // The daemon's hooks are not a run's either (#1938). Nothing to replay; `hooks.list` is the answer.
    if (runId === undefined && this.opts.hooks)
      this.detachHooks = this.opts.hooks.onChange((change) => {
        if (this.stopped) return;
        this.emit({ method: HOOKS_CHANGED, params: { subscriptionId: this.id, at: change.at } });
      });

    // Nor are the browsers waiting to sign in to the dashboard (#2018). No code travels; the
    // answer is one `dashboard.signin.pending` away.
    if (runId === undefined && this.opts.dashboardSignIns)
      this.detachSignIns = this.opts.dashboardSignIns.onChange((change) => {
        if (this.stopped) return;
        this.emit({ method: DASHBOARD_SIGNIN_CHANGED, params: { subscriptionId: this.id, at: change.at } });
      });

    let replayed = 0;
    let through = -1;
    if (runId !== undefined && since !== undefined) {
      for (const event of await this.opts.source.eventsRange(runId, { after: since })) {
        replayed += this.deliver(event);
        through = event.seq;
      }
      // The replay is a catch-up, not live output: nothing waits in a batch window.
      this.flushAll();
    }

    const buffered = this.buffered ?? [];
    this.buffered = undefined;
    // Anything the replay already sent, the live listener also saw. Sequence numbers are
    // per-run and gap-free, so "at or below the last replayed seq" is exactly the overlap.
    for (const event of buffered) if (event.seq > through) this.deliver(event);
    return replayed;
  }

  /** Flush whatever is held and detach from the engine. Safe to call twice. */
  stop(): void {
    if (this.stopped) return;
    this.stopped = true;
    this.flushAll();
    this.detach?.();
    this.detach = undefined;
    this.detachAgents?.();
    this.detachAgents = undefined;
    this.detachConfig?.();
    this.detachConfig = undefined;
    this.detachPlans?.();
    this.detachPlans = undefined;
    this.detachMemory?.();
    this.detachMemory = undefined;
    this.detachPeers?.();
    this.detachPeers = undefined;
    this.detachCoordinator?.();
    this.detachCoordinator = undefined;
    this.detachUi?.();
    this.detachUi = undefined;
    this.detachTriggers?.();
    this.detachTriggers = undefined;
    this.detachEvals?.();
    this.detachEvals = undefined;
    this.detachHooks?.();
    this.detachHooks = undefined;
    this.detachSignIns?.();
    this.detachSignIns = undefined;
    this.detachLiveInputs?.();
    this.detachLiveInputs = undefined;
  }

  /** Route one event, returning how many frames it produced. */
  private deliver(raw: OrreryEvent): number {
    // A log written before #365 still holds credential ids on disk; no subscriber is sent one.
    const event = publicEvent(raw);
    if (this.stopped) return 0;
    if (event.type === "agent.update") return this.batch(event);
    // Order over latency: anything held for this run goes first, so frames stay in seq order.
    let sent = this.flushRun(event.runId);
    for (const notification of notificationsFor(event, this.id)) sent += this.emit(notification);
    return sent;
  }

  private emit(notification: DaemonNotification): number {
    if (!wants(this.params.methods, notification.method)) return 0;
    // An event type newer than the subscriber's event schema would fail its parse (#357).
    if (
      notification.method === EVENT_APPENDED &&
      !eventTypeReadable((notification.params as { event: OrreryEvent }).event.type, this.params.protocol)
    )
      return 0;
    this.send({ kind: "notification", method: notification.method, params: notification.params });
    return 1;
  }

  /** Hold one `agent.update` event, opening a window if this step has none. */
  private batch(event: AgentUpdateEvent): number {
    if (!wants(this.params.methods, AGENT_UPDATE)) return 0;
    const key = event.payload.stepRunId;
    const open = this.batches.get(key);
    if (open) {
      open.seq = event.seq;
      open.updates.push(event);
      return 0;
    }
    // A pending window must not be what keeps the process alive at shutdown.
    const timer = setTimeout(() => void this.flush(key), this.batchMs);
    timer.unref?.();
    this.batches.set(key, {
      runId: event.runId,
      sessionId: event.payload.sessionId,
      fromSeq: event.seq,
      seq: event.seq,
      updates: [event],
      timer,
    });
    return 0;
  }

  private flush(key: string): number {
    const batch = this.batches.get(key);
    if (!batch) return 0;
    this.batches.delete(key);
    clearTimeout(batch.timer);
    return this.emit({
      method: AGENT_UPDATE,
      params: {
        subscriptionId: this.id,
        runId: batch.runId,
        seq: batch.seq,
        at: batch.updates[batch.updates.length - 1]!.at,
        stepRunId: key,
        sessionId: batch.sessionId,
        fromSeq: batch.fromSeq,
        updates: batch.updates.map((e) => e.payload.update),
      },
    });
  }

  private flushRun(runId: string): number {
    let sent = 0;
    for (const [key, batch] of [...this.batches]) if (batch.runId === runId) sent += this.flush(key);
    return sent;
  }

  private flushAll(): number {
    let sent = 0;
    for (const key of [...this.batches.keys()]) sent += this.flush(key);
    return sent;
  }
}
