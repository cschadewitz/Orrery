/**
 * The coordinator's daemon methods (#1880, protocol 2.83; incubating flag `coordinator`, ADR 0013).
 *
 * `CoordinatorModel` is what `MethodContext.coordinator` holds: every method of the wire surface,
 * each naming the verified actor the guard bound to the call (`MethodContext.mutationActor`). A
 * thread belongs to the principal that opened it, and every read and write is checked against
 * that: another principal's thread answers exactly as a thread that does not exist does. Nothing
 * here takes an owner or a principal from the params.
 *
 * `stubCoordinatorModel` is the model this minor ships: the thread journal (#1879) behind the
 * methods, and no agent. It opens, reads, lists and closes threads and records a person's
 * messages; `coordinator.send` starts no turn, `coordinator.cancelTurn` and `coordinator.stop` have
 * nothing to end, and the tool gateway offers no tool. The real service and host session (#1881)
 * replace it behind the same interface. Constructed only while the flag is on, so with it off the
 * methods are not in the table at all and answer as unknown methods do.
 */
import {
  newId,
  OrreryError,
  systemClock,
  type Clock,
  type CoordinatorEvent,
  type CoordinatorThread,
  type CoordinatorThreadState,
  type MutationActor,
} from "@orrery/core";
import {
  COORDINATOR_THREAD_NOT_FOUND,
  type CoordinatorCancelTurnParams,
  type CoordinatorCancelTurnResult,
  type CoordinatorSendParams,
  type CoordinatorSendResult,
  type CoordinatorStopResult,
  type CoordinatorThreadResult,
  type CoordinatorThreadsCloseParams,
  type CoordinatorThreadsGetParams,
  type CoordinatorThreadsListParams,
  type CoordinatorThreadsListResult,
  type CoordinatorThreadsOpenParams,
  type CoordinatorThreadSummaryView,
  type CoordinatorThreadView,
  type CoordinatorToolsCallParams,
  type CoordinatorToolsCallResult,
  type CoordinatorToolsListParams,
  type CoordinatorToolsListResult,
  type CoordinatorUpdateItem,
} from "@orrery/protocol";
import type { CoordinatorJournal } from "@orrery/store";

/** One change a subscriber may hear about, already narrowed to its own threads. */
export type CoordinatorChange =
  | { kind: "changed"; threadId: string; seq: number; status: "open" | "closed"; at: string }
  | { kind: "update"; threadId: string; turnId: string; updates: CoordinatorUpdateItem[]; at: string };

/** What a subscription needs to push `coordinator.changed` and `coordinator.update`. */
export interface CoordinatorChangeSource {
  onChange(listener: (change: CoordinatorChange) => void): () => void;
}

export interface CoordinatorModel {
  list(params: CoordinatorThreadsListParams, actor: MutationActor | undefined): Promise<CoordinatorThreadsListResult>;
  get(params: CoordinatorThreadsGetParams, actor: MutationActor | undefined): Promise<CoordinatorThreadResult>;
  open(params: CoordinatorThreadsOpenParams, actor: MutationActor | undefined): Promise<CoordinatorThreadResult>;
  close(params: CoordinatorThreadsCloseParams, actor: MutationActor | undefined): Promise<CoordinatorThreadResult>;
  send(params: CoordinatorSendParams, actor: MutationActor | undefined): Promise<CoordinatorSendResult>;
  cancelTurn(
    params: CoordinatorCancelTurnParams,
    actor: MutationActor | undefined,
  ): Promise<CoordinatorCancelTurnResult>;
  stop(actor: MutationActor | undefined): Promise<CoordinatorStopResult>;
  toolsList(params: CoordinatorToolsListParams, actor: MutationActor | undefined): Promise<CoordinatorToolsListResult>;
  toolsCall(params: CoordinatorToolsCallParams, actor: MutationActor | undefined): Promise<CoordinatorToolsCallResult>;
  /**
   * The change seam for one subscriber: only changes to threads `viewer` (read as each change
   * lands) owns. Another principal's thread is not heard of at all, not even that it moved.
   */
  changesFor(viewer: () => MutationActor | undefined): CoordinatorChangeSource;
}

/**
 * Where changes are published and heard, each with the thread owner it may reach. The stub and the
 * service (#1881) publish into one hub, so a subscriber hears both through `changesFor`.
 */
export class CoordinatorChangeHub {
  private readonly listeners = new Set<(change: CoordinatorChange, owner: string) => void>();

  publish(change: CoordinatorChange, owner: string): void {
    for (const listener of this.listeners) {
      try {
        listener(change, owner);
      } catch {
        // A subscriber's failure is its own; the write has happened.
      }
    }
  }

  /** The changes to threads `viewer` (read as each change lands) owns, and no others. */
  source(viewer: () => MutationActor | undefined): CoordinatorChangeSource {
    return {
      onChange: (listener) => {
        const relay = (change: CoordinatorChange, owner: string) => {
          // Only the change leaves, and only to its owner.
          if (viewer()?.principalId === owner) listener(change);
        };
        this.listeners.add(relay);
        return () => this.listeners.delete(relay);
      },
    };
  }
}

export interface StubCoordinatorOptions {
  /** The thread journal (`JsonlCoordinatorJournal` under the store, #1879). */
  journal: CoordinatorJournal;
  clock?: Clock;
  /** The hub changes are published into; a private one when absent. */
  changes?: CoordinatorChangeHub;
}

/** No bound actor is no call: the guard always binds one, so this is an embedder's mistake. */
function required(actor: MutationActor | undefined): MutationActor {
  if (!actor) throw new OrreryError("NOT_SUPPORTED", "the coordinator needs an authenticated caller");
  return actor;
}

function notFound(threadId: string): OrreryError {
  return new OrreryError("COORDINATOR_INVALID", `no coordinator thread ${threadId}`, {
    threadId,
    reason: COORDINATOR_THREAD_NOT_FOUND,
  });
}

function summary(thread: CoordinatorThread, nextSeq: number): CoordinatorThreadSummaryView {
  return {
    id: thread.id,
    owner: thread.owner,
    ...(thread.title !== undefined ? { title: thread.title } : {}),
    status: thread.status,
    openedAt: thread.openedAt,
    updatedAt: thread.updatedAt,
    ...(thread.closedAt !== undefined ? { closedAt: thread.closedAt } : {}),
    ...(thread.purgedAt !== undefined ? { purgedAt: thread.purgedAt } : {}),
    messageCount: thread.messages.length,
    ...(thread.runningTurn !== undefined ? { runningTurn: thread.runningTurn } : {}),
    pendingActions: Object.values(thread.actions).filter((a) => a.status === "proposed").length,
    lastSeq: Math.max(0, nextSeq - 1),
  };
}

function view(thread: CoordinatorThread, nextSeq: number, afterSeq?: number): CoordinatorThreadView {
  return {
    ...summary(thread, nextSeq),
    messages: thread.messages.filter((m) => afterSeq === undefined || m.seq > afterSeq).map((m) => ({ ...m })),
    turns: Object.values(thread.turns).sort((a, b) => a.startedAt.localeCompare(b.startedAt)),
    toolCalls: Object.values(thread.toolCalls).map(({ result, refs, ...call }) => ({
      ...call,
      refs: [...refs],
      ...(result ? { result: { ...result, refs: [...result.refs] } } : {}),
    })),
    actions: Object.values(thread.actions),
  };
}

/** The coordinator over its journal, with no agent: see the file comment. */
export function stubCoordinatorModel(options: StubCoordinatorOptions): CoordinatorModel {
  const { journal } = options;
  const clock = options.clock ?? systemClock;
  const now = () => clock.isoNow();
  const hub = options.changes ?? new CoordinatorChangeHub();

  const announce = (owner: string, threadId: string, event: CoordinatorEvent, status: "open" | "closed") =>
    hub.publish({ kind: "changed", threadId, seq: event.seq, status, at: event.at }, owner);

  /** The caller's thread, or not found: an unknown id and another principal's answer alike. */
  const owned = async (
    threadId: string,
    actor: MutationActor,
  ): Promise<{ state: CoordinatorThreadState; thread: CoordinatorThread }> => {
    const state = await journal.state(threadId);
    const thread = state.thread;
    if (!thread || thread.owner !== actor.principalId) throw notFound(threadId);
    return { state, thread };
  };
  const person = (actor: MutationActor) => ({ kind: "person" as const, principal: actor.principalId });
  const result = (state: CoordinatorThreadState, afterSeq?: number): CoordinatorThreadResult => ({
    thread: view(state.thread!, state.nextSeq, afterSeq),
    asOf: now(),
  });

  return {
    async list(params, actor) {
      const who = required(actor);
      const mine: CoordinatorThreadSummaryView[] = [];
      for (const id of await journal.list()) {
        const state = await journal.state(id);
        const thread = state.thread;
        if (!thread || thread.owner !== who.principalId) continue;
        if (params.status && thread.status !== params.status) continue;
        mine.push(summary(thread, state.nextSeq));
      }
      mine.sort((a, b) => b.updatedAt.localeCompare(a.updatedAt) || b.id.localeCompare(a.id));
      return { threads: mine.slice(0, params.limit), total: mine.length, asOf: now() };
    },
    async get(params, actor) {
      const { state } = await owned(params.threadId, required(actor));
      return result(state, params.afterSeq);
    },
    async open(params, actor) {
      const who = required(actor);
      const threadId = newId("thr", clock.now());
      const event = await journal.append(threadId, {
        type: "thread.opened",
        origin: person(who),
        payload: { threadId, owner: who.principalId, ...(params.title !== undefined ? { title: params.title } : {}) },
      });
      announce(who.principalId, threadId, event, "open");
      return result(await journal.state(threadId));
    },
    async close(params, actor) {
      const who = required(actor);
      const { thread } = await owned(params.threadId, who);
      if (thread.status === "open") {
        const event = await journal.append(params.threadId, {
          type: "thread.closed",
          origin: person(who),
          payload: params.reason !== undefined ? { reason: params.reason } : {},
        });
        announce(who.principalId, params.threadId, event, "closed");
      }
      return result(await journal.state(params.threadId));
    },
    async send(params, actor) {
      const who = required(actor);
      const { thread } = await owned(params.threadId, who);
      if (thread.status === "closed")
        throw new OrreryError("COORDINATOR_INVALID", `coordinator thread ${params.threadId} is closed`, {
          threadId: params.threadId,
          reason: "closed",
        });
      const event = await journal.append(params.threadId, {
        type: "message.user",
        origin: person(who),
        payload: { text: params.text },
      });
      announce(who.principalId, params.threadId, event, "open");
      // No agent behind the stub: the message is recorded and no turn starts.
      return { threadId: params.threadId, seq: event.seq, asOf: now() };
    },
    async cancelTurn(params, actor) {
      const who = required(actor);
      await owned(params.threadId, who);
      // The stub never starts a turn, so there is never one to end.
      return { threadId: params.threadId, cancelled: false, asOf: now() };
    },
    async stop(actor) {
      required(actor);
      return { sessionsClosed: 0, turnsCancelled: 0, mandatesEnded: 0, asOf: now() };
    },
    async toolsList(params, actor) {
      await owned(params.threadId, required(actor));
      return { tools: [], asOf: now() };
    },
    async toolsCall(params, actor) {
      const { thread } = await owned(params.threadId, required(actor));
      // Calls are made inside a running turn, and the stub runs none.
      if (thread.runningTurn !== params.turnId)
        throw new OrreryError("COORDINATOR_INVALID", `turn ${params.turnId} is not the running turn`, {
          threadId: params.threadId,
          turnId: params.turnId,
          reason: "turn-not-running",
        });
      throw new OrreryError("NOT_SUPPORTED", "this daemon's coordinator offers no tools yet");
    },
    changesFor: (viewer) => hub.source(viewer),
  };
}
