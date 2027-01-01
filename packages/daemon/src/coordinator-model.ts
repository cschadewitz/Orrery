/**
 * The coordinator's daemon methods (#1880, protocol 2.83; incubating flag `coordinator`, ADR 0014).
 *
 * `CoordinatorModel` is what `MethodContext.coordinator` holds: every method of the wire surface,
 * each naming the verified actor the guard bound to the call (`MethodContext.mutationActor`). A
 * thread belongs to the principal that opened it, and every read and write is checked against
 * that: another principal's thread answers exactly as a thread that does not exist does. Nothing
 * here takes an owner or a principal from the params.
 *
 * `stubCoordinatorModel` is the model this minor ships: the thread journal (#1879) behind the
 * methods, and no agent. It opens, reads, lists and closes threads and records a person's
 * messages; `coordinator.send` starts no turn, `coordinator.cancelTurn` ends only the turn it names
 * and only while that one runs, `coordinator.stop` has nothing of the caller's to end, and the tool
 * gateway offers no tool and refuses every call. `coordinator.threads.get` answers one bounded page
 * (protocol coordinator.ts, "Paging a thread"). A close or send that loses a race with another
 * writer answers from the journal as it then is: a close stays idempotent, and a send to a thread
 * closed under it is refused with `reason: "closed"`. The real service and host session (#1881)
 * replace it behind the same interface. Constructed only while the flag is on, so with it off the
 * methods are not in the table at all and answer as unknown methods do.
 */
import {
  COORDINATOR_REQUEST_MANDATE_TOOL,
  coordinatorDeadlinePassed,
  coordinatorInstant,
  coordinatorWatchWakes,
  newId,
  OrreryError,
  reduceCoordinatorThread,
  systemClock,
  type Clock,
  type CoordinatorAction,
  type CoordinatorEvent,
  type CoordinatorMandate,
  type CoordinatorNotification,
  type CoordinatorThread,
  type CoordinatorWatch,
  type CoordinatorThreadState,
  type MutationActor,
} from "@orrery/core";
import {
  COORDINATOR_THREAD_NOT_FOUND,
  COORDINATOR_THREADS_LIST_MAX,
  COORDINATOR_THREAD_PAGE_BYTES,
  COORDINATOR_THREAD_PAGE_DEFAULT,
  COORDINATOR_THREAD_NOTIFICATIONS_MAX,
  COORDINATOR_THREAD_WATCHES_MAX,
  COORDINATOR_WATCH_FIRES_SHOWN,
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
  type CoordinatorActionView,
  type CoordinatorActionDetailView,
  type CoordinatorActionsDecideParams,
  type CoordinatorActionsDecideResult,
  type CoordinatorActionsListParams,
  type CoordinatorActionsListResult,
  type CoordinatorMandateDetailView,
  type CoordinatorMandateState,
  type CoordinatorMandateView,
  type CoordinatorMandatesListParams,
  type CoordinatorMandatesListResult,
  type CoordinatorMandatesRevokeParams,
  type CoordinatorMandatesRevokeResult,
  type CoordinatorMessageView,
  type CoordinatorToolCallView,
  type CoordinatorTurnView,
  type CoordinatorThreadsOpenParams,
  type CoordinatorThreadSummaryView,
  type CoordinatorThreadView,
  type CoordinatorToolsCallParams,
  type CoordinatorToolsCallResult,
  type CoordinatorToolsListParams,
  type CoordinatorToolsListResult,
  type CoordinatorUpdateItem,
  type CoordinatorDaemonsListParams,
  type CoordinatorDaemonsListResult,
  type CoordinatorFireState,
  type CoordinatorNotificationView,
  type CoordinatorWatchesCancelParams,
  type CoordinatorWatchesCancelResult,
  type CoordinatorWatchState,
  type CoordinatorWatchView,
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
   * The daemons the caller's coordinator can reach (#1898, 2.89): this one and its linked daemons.
   * Only the service answers it; the stub, which reaches nothing, leaves the method out.
   */
  daemonsList?(
    params: CoordinatorDaemonsListParams,
    actor: MutationActor | undefined,
  ): Promise<CoordinatorDaemonsListResult>;
  /** The caller's actions, with their exact arguments (#1885). */
  actionsList(
    params: CoordinatorActionsListParams,
    actor: MutationActor | undefined,
  ): Promise<CoordinatorActionsListResult>;
  /** Approve or deny one of the caller's proposed actions; an approval's call is made as the caller (#1885). */
  actionsDecide(
    params: CoordinatorActionsDecideParams,
    actor: MutationActor | undefined,
  ): Promise<CoordinatorActionsDecideResult>;
  /** The caller's mandates, every state or the ones asked for (#1894, 2.88). */
  mandatesList(
    params: CoordinatorMandatesListParams,
    actor: MutationActor | undefined,
  ): Promise<CoordinatorMandatesListResult>;
  /** End one of the caller's mandates; it covers nothing from the next call on (#1894, 2.88). */
  mandatesRevoke(
    params: CoordinatorMandatesRevokeParams,
    actor: MutationActor | undefined,
  ): Promise<CoordinatorMandatesRevokeResult>;
  /**
   * End one of the caller's thread's watches (#1895, 2.91): the owner's cancel from the thread view,
   * never the agent's. Durable before it answers; idempotent.
   */
  watchesCancel(
    params: CoordinatorWatchesCancelParams,
    actor: MutationActor | undefined,
  ): Promise<CoordinatorWatchesCancelResult>;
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

function closedError(threadId: string): OrreryError {
  return new OrreryError("COORDINATOR_INVALID", `coordinator thread ${threadId} is closed`, {
    threadId,
    reason: "closed",
  });
}

/**
 * A thread's place in `threads.list`: its `updatedAt` as an instant (epoch milliseconds), then its
 * id. Journal times may carry any offset, and two strings for one instant (or a later instant
 * with a smaller offset) do not sort by text, so the order never compares the raw strings.
 */
interface ListPosition {
  readonly at: number;
  readonly id: string;
}
const listPosition = (t: { updatedAt: string; id: string }): ListPosition => ({
  at: Date.parse(t.updatedAt),
  id: t.id,
});
/**
 * The one list order, newest first: the later instant first, then the larger id (by code unit,
 * never by locale). The sort and the cursor both use it, so a page continues exactly where the
 * previous one stopped.
 */
function newestFirst(a: ListPosition, b: ListPosition): number {
  if (a.at !== b.at) return b.at - a.at;
  return a.id === b.id ? 0 : a.id < b.id ? 1 : -1;
}
/** A list position as a cursor: the instant in UTC and the id of the last thread a page returned. */
const listCursor = (p: ListPosition) => `${new Date(p.at).toISOString()}~${p.id}`;
function decodeListCursor(cursor: string): ListPosition {
  const split = cursor.lastIndexOf("~");
  const at = split < 0 ? Number.NaN : Date.parse(cursor.slice(0, split));
  if (!Number.isFinite(at))
    throw new OrreryError("COORDINATOR_INVALID", "not a coordinator thread list cursor", { reason: "cursor" });
  return { at, id: cursor.slice(split + 1) };
}

/**
 * Where `mandate` stands at `now`: ended by its record or the thread's close, or past its expiry, or
 * used up, else active. An expired or used-up mandate is shown so whether or not that was recorded.
 */
export function mandateState(mandate: CoordinatorMandate, now: string): CoordinatorMandateState {
  if (mandate.status === "ended") return mandate.endReason ?? "revoked";
  if (coordinatorDeadlinePassed(mandate.expiresAt, now)) return "expired";
  if (mandate.actions.length >= mandate.maxActions) return "exhausted";
  return "active";
}

/** A mandate as its owner reads it. The credential it was granted with stays in the journal. */
export function mandateView(mandate: CoordinatorMandate, now: string): CoordinatorMandateView {
  const state = mandateState(mandate, now);
  return {
    id: mandate.id,
    actionId: mandate.actionId,
    approver: mandate.approver,
    summary: mandate.summary,
    scope: {
      tools: [...mandate.scope.tools],
      workflows: [...mandate.scope.workflows],
      runs: [...mandate.scope.runs],
    },
    startedRuns: [...mandate.startedRuns],
    maxActions: mandate.maxActions,
    used: mandate.actions.length,
    remaining: state === "active" ? Math.max(0, mandate.maxActions - mandate.actions.length) : 0,
    grantedAt: mandate.grantedAt,
    expiresAt: mandate.expiresAt,
    state,
    ...(mandate.endedAt !== undefined ? { endedAt: mandate.endedAt } : {}),
    actions: [...mandate.actions],
  };
}

/**
 * Where `watch` stands at `now` (2.91), in the wire's one word: an active watch past its expiry is
 * `expired` whether or not the sweep has recorded it, and one that ended on its own is `fired` only
 * when it did fire.
 */
export function watchState(watch: CoordinatorWatch, now: string): CoordinatorWatchState {
  if (watch.status === "active") return coordinatorDeadlinePassed(watch.expiresAt, now) ? "expired" : "armed";
  switch (watch.endReason) {
    case "expired":
      return "expired";
    // On a linked daemon (#1900), a link that no longer held as it was set, or an app relay that
    // ended: what it found is kept from the agent, as for a credential that no longer held.
    case "authority":
    case "unreadable":
    case "link-changed":
    case "relay-ended":
      return "withheld";
    // Its linked daemon (#1900) was not reached for long enough: ended, never that the run finished.
    case "unreachable":
      return "ended";
    case "run-finished":
    case "exhausted":
      return watch.fires.length > 0 ? "fired" : "ended";
    default:
      // Turned off by the agent, cancelled by the owner (a linked daemon's watch too), stopped, or
      // ended by the thread's close.
      return "cancelled";
  }
}

/**
 * Where one fire of `watch` stands: told, withheld, still waiting for a turn, or dropped: with its
 * watch, or because every turn it could have failed (#2676).
 */
function fireState(watch: CoordinatorWatch, fire: CoordinatorWatch["fires"][number]): CoordinatorFireState {
  if (fire.withheld !== undefined) return "withheld";
  if (fire.untold) return "dropped";
  if (fire.turnId !== undefined) return "told";
  return coordinatorWatchWakes(watch) ? "waiting" : "dropped";
}

/**
 * A watch as its owner reads it (2.91): the run, the conditions, where it stands and its latest
 * fires as the daemon classified them. The credential it was set under, its cursor and the call
 * that set it stay in the journal.
 */
export function watchView(watch: CoordinatorWatch, now: string): CoordinatorWatchView {
  return {
    id: watch.id,
    runId: watch.runId,
    until: [...watch.until],
    setAt: watch.setAt,
    expiresAt: watch.expiresAt,
    state: watchState(watch, now),
    ...(watch.endedAt !== undefined ? { endedAt: watch.endedAt } : {}),
    ...(watch.endReason !== undefined ? { endReason: watch.endReason } : {}),
    maxFires: watch.maxFires,
    fireCount: watch.fires.length,
    fires: watch.fires.slice(-COORDINATOR_WATCH_FIRES_SHOWN).map((fire) => ({
      id: fire.id,
      at: fire.at,
      condition: fire.condition,
      event: fire.event,
      ...(fire.stepRunId !== undefined ? { stepRunId: fire.stepRunId } : {}),
      ...(fire.detail !== undefined ? { detail: fire.detail } : {}),
      state: fireState(watch, fire),
      ...(fire.withheld !== undefined ? { withheld: fire.withheld } : {}),
    })),
    // A watch on a linked daemon (#1900): the daemon's label, and whether its polls last reached it.
    ...(watch.daemon !== undefined ? { daemon: watch.daemon } : {}),
    ...(watch.daemon !== undefined && watch.link?.state === "unreachable"
      ? {
          link: {
            state: "unreachable" as const,
            since: watch.link.since,
            ...(watch.link.lastHeardAt !== undefined ? { lastHeardAt: watch.link.lastHeardAt } : {}),
          },
        }
      : {}),
  };
}

/** The watches a thread view carries: every armed one, then the latest ended, newest set first. */
function watchViews(thread: CoordinatorThread, now: string): CoordinatorWatchView[] {
  const views = Object.values(thread.watches ?? {}).map((w) => watchView(w, now));
  const armed = views.filter((w) => w.state === "armed");
  const rest = views.filter((w) => w.state !== "armed");
  const newest = (a: CoordinatorWatchView, b: CoordinatorWatchView) =>
    coordinatorInstant(b.setAt) - coordinatorInstant(a.setAt) || (a.id < b.id ? 1 : a.id > b.id ? -1 : 0);
  return [...armed.sort(newest), ...rest.sort(newest)].slice(0, Math.max(armed.length, COORDINATOR_THREAD_WATCHES_MAX));
}

/** A notification as its owner reads it: the agent's words, inert, and the id-only link. */
function notificationView(n: CoordinatorNotification): CoordinatorNotificationView {
  return {
    seq: n.seq,
    at: n.at,
    turnId: n.turnId,
    title: n.title,
    ...(n.body !== undefined ? { body: n.body } : {}),
    ...(n.link !== undefined ? { link: { ...n.link } } : {}),
  };
}

/** What a thread view carries of its watches and notifications (2.91): absent when it has none. */
function watchesAndNotices(
  thread: CoordinatorThread,
  now: string,
): Pick<CoordinatorThreadView, "watches" | "notifications"> {
  const watches = watchViews(thread, now);
  const notifications = (thread.notifications ?? []).slice(-COORDINATOR_THREAD_NOTIFICATIONS_MAX).map(notificationView);
  return {
    ...(watches.length ? { watches } : {}),
    ...(notifications.length ? { notifications } : {}),
  };
}

function summary(thread: CoordinatorThread, nextSeq: number, now: string): CoordinatorThreadSummaryView {
  const active = Object.values(thread.mandates ?? {})
    .map((m) => mandateView(m, now))
    .filter((m) => m.state === "active");
  const watching = Object.values(thread.watches ?? {}).filter((w) => watchState(w, now) === "armed").length;
  const last = thread.notifications?.at(-1);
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
    ...(active.length ? { mandates: active } : {}),
    ...(watching > 0 ? { watching } : {}),
    ...(last !== undefined ? { lastNotification: { seq: last.seq, at: last.at } } : {}),
    lastSeq: Math.max(0, nextSeq - 1),
  };
}

/** The four collections a page holds, in the order a group of one `changedSeq` lists them. */
const KINDS = ["messages", "turns", "toolCalls", "actions"] as const;
type Kind = (typeof KINDS)[number];
type Item =
  | { kind: "messages"; seq: number; id: string; view: CoordinatorMessageView }
  | { kind: "turns"; seq: number; id: string; view: CoordinatorTurnView }
  | { kind: "toolCalls"; seq: number; id: string; view: CoordinatorToolCallView }
  | { kind: "actions"; seq: number; id: string; view: CoordinatorActionView };

/** A page position: after every item ordered at or before (`seq`, `rank`, `id`); no `id` = after all of `seq`. */
interface Cursor {
  seq: number;
  rank?: number;
  id?: string;
}

const encodeCursor = (c: Cursor): string => (c.id === undefined ? `${c.seq}` : `${c.seq}.${c.rank}.${c.id}`);

function decodeCursor(raw: string): Cursor {
  const first = raw.indexOf(".");
  if (first < 0) return { seq: Number(raw) };
  const second = raw.indexOf(".", first + 1);
  return { seq: Number(raw.slice(0, first)), rank: Number(raw.slice(first + 1, second)), id: raw.slice(second + 1) };
}

/** Whether `item` is ordered after `cursor`. */
function afterCursor(item: Item, cursor: Cursor): boolean {
  if (item.seq !== cursor.seq) return item.seq > cursor.seq;
  if (cursor.id === undefined) return false;
  const rank = KINDS.indexOf(item.kind);
  if (rank !== cursor.rank) return rank > cursor.rank!;
  return item.id > cursor.id;
}

/**
 * Every item of the journal with the `seq` of the last event that changed it. Recomputed from the
 * events so the reducer's thread needs no positions of its own.
 */
function itemsOf(events: readonly CoordinatorEvent[], thread: CoordinatorThread): Item[] {
  const changed: Record<Exclude<Kind, "messages">, Map<string, number>> = {
    turns: new Map(),
    toolCalls: new Map(),
    actions: new Map(),
  };
  for (const event of events) {
    switch (event.type) {
      case "turn.started":
      case "turn.finished":
      case "turn.interrupted":
        changed.turns.set(event.payload.turnId, event.seq);
        break;
      case "tool.called":
      case "tool.result":
      case "tool.delivered":
        changed.toolCalls.set(event.payload.callId, event.seq);
        break;
      case "action.proposed":
      case "action.decided":
      case "action.started":
      case "action.executed":
        changed.actions.set(event.payload.actionId, event.seq);
        break;
      case "thread.closed":
        // A close withdraws what was still waiting: those actions changed here.
        for (const action of Object.values(thread.actions))
          if (action.status === "withdrawn") changed.actions.set(action.id, event.seq);
        break;
      default:
        break;
    }
  }
  const at = (kind: Exclude<Kind, "messages">, id: string) => changed[kind].get(id) ?? 0;
  const items: Item[] = [
    ...thread.messages.map((m): Item => ({ kind: "messages", seq: m.seq, id: String(m.seq), view: { ...m } })),
    // The agent session a turn ran in is the journal's binding, not part of the wire view.
    ...Object.values(thread.turns).map(({ sessionId: _session, ...t }): Item => ({
      kind: "turns",
      seq: at("turns", t.id),
      id: t.id,
      view: { ...t, changedSeq: at("turns", t.id) },
    })),
    // Whether a result reached the agent is the journal's record of the service, not part of the wire view.
    ...Object.values(thread.toolCalls).map(({ result, refs, delivery: _delivery, ...call }): Item => {
      const seq = at("toolCalls", call.id);
      return {
        kind: "toolCalls",
        seq,
        id: call.id,
        view: {
          ...call,
          changedSeq: seq,
          refs: [...refs],
          ...(result ? { result: { ...result, refs: [...result.refs] } } : {}),
        },
      };
    }),
    // An action's arguments are read through `coordinator.actions.list`, not in every thread page.
    ...Object.values(thread.actions).map(({ args: _args, ...a }): Item => ({
      kind: "actions",
      seq: at("actions", a.id),
      id: a.id,
      view: { ...a, ...actionKind(a), changedSeq: at("actions", a.id) },
    })),
  ];
  return items.sort(
    (a, b) =>
      a.seq - b.seq || KINDS.indexOf(a.kind) - KINDS.indexOf(b.kind) || (a.id < b.id ? -1 : a.id > b.id ? 1 : 0),
  );
}

/**
 * One bounded page of `thread`: the items changed after `cursor`, at most `limit` of them and at
 * most `COORDINATOR_THREAD_PAGE_BYTES` as JSON (always at least one when any is left).
 */
function page(
  events: readonly CoordinatorEvent[],
  thread: CoordinatorThread,
  nextSeq: number,
  cursor: Cursor,
  limit: number,
  now: string,
): { thread: CoordinatorThreadView; nextCursor: string; complete: boolean } {
  const pending = itemsOf(events, thread).filter((item) => afterCursor(item, cursor));
  const view: CoordinatorThreadView = {
    ...summary(thread, nextSeq, now),
    messages: [],
    turns: [],
    toolCalls: [],
    actions: [],
    // Whole on every page, never paged: bounded by their own limits (2.91).
    ...watchesAndNotices(thread, now),
  };
  let bytes = 0;
  let taken = 0;
  let last: Item | undefined;
  for (const item of pending) {
    if (taken >= limit) break;
    const size = Buffer.byteLength(JSON.stringify(item.view), "utf8") + 1;
    if (taken > 0 && bytes + size > COORDINATOR_THREAD_PAGE_BYTES) break;
    (view[item.kind] as unknown[]).push(item.view);
    bytes += size;
    taken++;
    last = item;
  }
  const complete = taken === pending.length;
  const nextCursor = complete
    ? // Everything up to the journal's end: a follower reads on from there.
      encodeCursor({ seq: Math.max(0, nextSeq - 1) })
    : // Mid-journal: after the last item returned, even inside one event's group.
      encodeCursor({ seq: last!.seq, rank: KINDS.indexOf(last!.kind), id: last!.id });
  return { thread: view, nextCursor, complete };
}

/** The coordinator over its journal, with no agent: see the file comment. */
/** An action as the person deciding it reads it: the view, its thread, and its exact arguments. */
export function actionDetailView(
  threadId: string,
  action: CoordinatorAction,
  changedSeq: number,
): CoordinatorActionDetailView {
  const { args, ...rest } = action;
  return {
    ...rest,
    ...actionKind(action),
    changedSeq,
    threadId,
    ...(args !== undefined ? { args: structuredClone({ ...args }) } : {}),
  };
}

/** A mandate request's card is a mandate card (#1894). */
function actionKind(action: Pick<CoordinatorAction, "tool">): { kind?: "mandate" } {
  return action.tool === COORDINATOR_REQUEST_MANDATE_TOOL ? { kind: "mandate" } : {};
}

/**
 * `coordinator.mandates.list` over `journal`: the caller's mandates (one thread's, or every thread
 * the caller owns), most recently granted first. Another principal's thread is not found.
 */
export async function listCoordinatorMandates(
  journal: CoordinatorJournal,
  who: MutationActor,
  params: CoordinatorMandatesListParams,
  asOf: string,
): Promise<CoordinatorMandatesListResult> {
  const ids = params.threadId !== undefined ? [params.threadId] : await journal.list();
  const found: CoordinatorMandateDetailView[] = [];
  for (const id of ids) {
    let thread: CoordinatorThread | undefined;
    try {
      thread = (await journal.state(id)).thread;
    } catch (error) {
      if (!(error instanceof OrreryError) || error.code !== "COORDINATOR_INVALID") throw error;
      if (params.threadId !== undefined) throw notFound(id);
      continue;
    }
    if (!thread || thread.id !== id || thread.owner !== who.principalId) {
      if (params.threadId !== undefined) throw notFound(id);
      continue;
    }
    for (const mandate of Object.values(thread.mandates ?? {})) {
      const view = mandateView(mandate, asOf);
      if (!params.state || params.state.includes(view.state)) found.push({ ...view, threadId: id });
    }
  }
  found.sort(
    (a, b) =>
      coordinatorInstant(b.grantedAt) - coordinatorInstant(a.grantedAt) || (a.id < b.id ? -1 : a.id > b.id ? 1 : 0),
  );
  return { mandates: found.slice(0, params.limit), total: found.length, asOf };
}

/**
 * Revoke `mandateId` in the caller's thread: a durable `mandate.ended` (`revoked`) by the owner when
 * it is still active, else the mandate as it is. Whoever calls this holds the thread's action lock
 * where there is one, so a revocation lands between calls, never inside one.
 */
export async function revokeCoordinatorMandate(
  journal: CoordinatorJournal,
  who: MutationActor,
  params: CoordinatorMandatesRevokeParams,
  now: () => string,
  announce: (event: CoordinatorEvent) => void,
): Promise<CoordinatorMandatesRevokeResult> {
  const read = async () => {
    let thread: CoordinatorThread | undefined;
    try {
      thread = (await journal.state(params.threadId)).thread;
    } catch (error) {
      if (error instanceof OrreryError && error.code === "COORDINATOR_INVALID") throw notFound(params.threadId);
      throw error;
    }
    if (!thread || thread.id !== params.threadId || thread.owner !== who.principalId) throw notFound(params.threadId);
    const mandate = thread.mandates?.[params.mandateId];
    if (!mandate)
      throw new OrreryError("COORDINATOR_INVALID", `no mandate ${params.mandateId} in this thread`, {
        threadId: params.threadId,
        mandateId: params.mandateId,
        reason: COORDINATOR_THREAD_NOT_FOUND,
      });
    return mandate;
  };
  const mandate = await read();
  let revoked = false;
  // An expired or used-up mandate is ended too: nothing it could cover is left either way, and the
  // owner's record says they ended it.
  if (mandate.status === "active") {
    const written = await journal.appendDurable(params.threadId, {
      type: "mandate.ended",
      origin: { kind: "person", principal: who.principalId },
      payload: { mandateId: mandate.id, reason: "revoked" },
    });
    revoked = written.fresh;
    if (written.fresh) announce(written.event);
  }
  const asOf = now();
  return { mandate: { ...mandateView(await read(), asOf), threadId: params.threadId }, revoked, asOf };
}

/**
 * Cancel `watchId` in the caller's thread (2.91): a durable `watch.ended` (`cancelled`) by the owner
 * when it is still armed, else the watch as it is (one already ended, or past its expiry, is not
 * cancelled). `end` writes the record; whoever calls this holds the thread's action lock where there
 * is one, so a cancel lands between a fire and the next.
 */
export async function cancelCoordinatorWatch(
  journal: CoordinatorJournal,
  who: MutationActor,
  params: CoordinatorWatchesCancelParams,
  now: () => string,
  end: (thread: CoordinatorThread, watch: CoordinatorWatch) => Promise<boolean>,
): Promise<CoordinatorWatchesCancelResult> {
  const read = async () => {
    let thread: CoordinatorThread | undefined;
    try {
      thread = (await journal.state(params.threadId)).thread;
    } catch (error) {
      if (error instanceof OrreryError && error.code === "COORDINATOR_INVALID") throw notFound(params.threadId);
      throw error;
    }
    if (!thread || thread.id !== params.threadId || thread.owner !== who.principalId) throw notFound(params.threadId);
    const watch = thread.watches?.[params.watchId];
    if (!watch)
      throw new OrreryError("COORDINATOR_INVALID", `no watch ${params.watchId} in this thread`, {
        threadId: params.threadId,
        watchId: params.watchId,
        reason: COORDINATOR_THREAD_NOT_FOUND,
      });
    return { thread, watch };
  };
  const { thread, watch } = await read();
  const cancelled = watchState(watch, now()) === "armed" ? await end(thread, watch) : false;
  const asOf = now();
  return { watch: watchView((await read()).watch, asOf), cancelled, asOf };
}

/** The `seq` of the last event that changed each action of `thread`. */
export function actionChangedSeqs(events: readonly CoordinatorEvent[], thread: CoordinatorThread): Map<string, number> {
  const out = new Map<string, number>();
  for (const item of itemsOf(events, thread)) if (item.kind === "actions") out.set(item.id, item.seq);
  return out;
}

/**
 * `coordinator.actions.list` over `journal`: the caller's actions (one thread's, or every thread the
 * caller owns), most recently proposed first. Another principal's thread is not found, as for a read.
 */
export async function listCoordinatorActions(
  journal: CoordinatorJournal,
  who: MutationActor,
  params: CoordinatorActionsListParams,
  asOf: string,
): Promise<CoordinatorActionsListResult> {
  const ids = params.threadId !== undefined ? [params.threadId] : await journal.list();
  const found: CoordinatorActionDetailView[] = [];
  for (const id of ids) {
    let events: CoordinatorEvent[];
    let thread: CoordinatorThread | undefined;
    try {
      events = await journal.read(id);
      thread = reduceCoordinatorThread(events).thread;
    } catch (error) {
      if (!(error instanceof OrreryError) || error.code !== "COORDINATOR_INVALID") throw error;
      if (params.threadId !== undefined) throw notFound(id);
      continue;
    }
    if (!thread || thread.id !== id || thread.owner !== who.principalId) {
      if (params.threadId !== undefined) throw notFound(id);
      continue;
    }
    const seqs = actionChangedSeqs(events, thread);
    for (const action of Object.values(thread.actions))
      if (!params.status || params.status.includes(action.status))
        found.push(actionDetailView(id, action, seqs.get(action.id) ?? 0));
  }
  found.sort(
    (a, b) =>
      coordinatorInstant(b.proposedAt) - coordinatorInstant(a.proposedAt) || (a.id < b.id ? -1 : a.id > b.id ? 1 : 0),
  );
  return { actions: found.slice(0, params.limit), total: found.length, asOf };
}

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
  ): Promise<{ state: CoordinatorThreadState; thread: CoordinatorThread; events: CoordinatorEvent[] }> => {
    const events = await journal.read(threadId);
    const state = reduceCoordinatorThread(events);
    const thread = state.thread;
    // A journal answers only for the thread it is named after (a copied file lends no owner).
    if (!thread || thread.id !== threadId || thread.owner !== actor.principalId) throw notFound(threadId);
    return { state, thread, events };
  };
  const person = (actor: MutationActor) => ({ kind: "person" as const, principal: actor.principalId });
  /** A bounded page of the caller's thread from `cursor` (the beginning by default). */
  const result = async (
    threadId: string,
    actor: MutationActor,
    cursor: Cursor = { seq: -1 },
    limit = COORDINATOR_THREAD_PAGE_DEFAULT,
  ): Promise<CoordinatorThreadResult> => {
    const { state, thread, events } = await owned(threadId, actor);
    const asOf = now();
    return { ...page(events, thread, state.nextSeq, cursor, limit, asOf), asOf };
  };

  /**
   * Append `input` to the caller's thread. When the journal refuses it because the thread moved
   * under this call (another writer closed it), answer as the thread now is: `onClosed` decides.
   */
  const appendOrAnswer = async <T>(
    threadId: string,
    actor: MutationActor,
    input: Parameters<CoordinatorJournal["append"]>[1],
    onClosed: () => Promise<T>,
  ): Promise<CoordinatorEvent | T> => {
    try {
      return await journal.append(threadId, input);
    } catch (error) {
      if (!(error instanceof OrreryError) || error.code !== "COORDINATOR_INVALID") throw error;
      const { thread } = await owned(threadId, actor);
      if (thread.status === "closed") return onClosed();
      throw error;
    }
  };

  return {
    async list(params, actor) {
      const who = required(actor);
      // The cursor is checked before any journal is read.
      const after = params.cursor !== undefined ? decodeListCursor(params.cursor) : undefined;
      const mine: CoordinatorThreadSummaryView[] = [];
      for (const id of await journal.list()) {
        let state: CoordinatorThreadState;
        try {
          state = await journal.state(id);
        } catch (error) {
          // One unreadable journal (not an event, or another thread's copy) hides only itself.
          if (error instanceof OrreryError && error.code === "COORDINATOR_INVALID") continue;
          throw error;
        }
        const thread = state.thread;
        if (!thread || thread.owner !== who.principalId) continue;
        if (params.status && thread.status !== params.status) continue;
        mine.push(summary(thread, state.nextSeq, now()));
      }
      const placed = mine.map((view) => ({ view, pos: listPosition(view) })).sort((a, b) => newestFirst(a.pos, b.pos));
      const limit = Math.min(params.limit, COORDINATOR_THREADS_LIST_MAX);
      const rest = after ? placed.filter((t) => newestFirst(after, t.pos) < 0) : placed;
      const page = rest.slice(0, limit);
      return {
        threads: page.map((t) => t.view),
        total: mine.length,
        ...(rest.length > limit ? { nextCursor: listCursor(page.at(-1)!.pos) } : {}),
        asOf: now(),
      };
    },
    async get(params, actor) {
      const who = required(actor);
      if (params.afterSeq !== undefined && params.cursor !== undefined)
        throw new OrreryError("COORDINATOR_INVALID", "name afterSeq or cursor, not both", {
          threadId: params.threadId,
          reason: "cursor",
        });
      const cursor = params.cursor !== undefined ? decodeCursor(params.cursor) : { seq: params.afterSeq ?? -1 };
      return result(params.threadId, who, cursor, params.limit);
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
      return result(threadId, who);
    },
    async close(params, actor) {
      const who = required(actor);
      const { thread } = await owned(params.threadId, who);
      if (thread.status === "open") {
        // A close that loses to another close is still a close: idempotent either way.
        const event = await appendOrAnswer(
          params.threadId,
          who,
          {
            type: "thread.closed",
            origin: person(who),
            payload: params.reason !== undefined ? { reason: params.reason } : {},
          },
          async () => undefined,
        );
        if (event) announce(who.principalId, params.threadId, event, "closed");
      }
      return result(params.threadId, who);
    },
    async send(params, actor) {
      const who = required(actor);
      const { thread } = await owned(params.threadId, who);
      if (thread.status === "closed") throw closedError(params.threadId);
      const event = await appendOrAnswer(
        params.threadId,
        who,
        { type: "message.user", origin: person(who), payload: { text: params.text } },
        () => Promise.reject(closedError(params.threadId)),
      );
      announce(who.principalId, params.threadId, event, "open");
      // No agent behind the stub: the message is recorded and no turn starts.
      return { threadId: params.threadId, seq: event.seq, asOf: now() };
    },
    async cancelTurn(params, actor) {
      const who = required(actor);
      const { thread } = await owned(params.threadId, who);
      // Only the named turn, and only while it is the running one: a turn that ended, or another
      // that started since, is never touched. The stub starts no turn itself, but ends one its
      // journal holds as running (a journal written by an earlier service) the way the service will.
      if (thread.runningTurn === params.turnId) {
        const event = await journal.append(params.threadId, {
          type: "turn.finished",
          origin: { kind: "daemon" },
          payload: { turnId: params.turnId, outcome: "cancelled" },
        });
        announce(who.principalId, params.threadId, event, "open");
        return {
          threadId: params.threadId,
          turnId: params.turnId,
          cancelled: true,
          turnStatus: "cancelled",
          asOf: now(),
        };
      }
      const turn = thread.turns[params.turnId];
      return {
        threadId: params.threadId,
        turnId: params.turnId,
        cancelled: false,
        reason: turn ? "ended" : "unknown",
        ...(turn ? { turnStatus: turn.status } : {}),
        asOf: now(),
      };
    },
    async stop(actor) {
      // Only the caller's own sessions, turns and mandates are ever stopped; the stub has none.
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
    async actionsList(params, actor) {
      return listCoordinatorActions(journal, required(actor), params, now());
    },
    async mandatesList(params, actor) {
      return listCoordinatorMandates(journal, required(actor), params, now());
    },
    async mandatesRevoke(params, actor) {
      const who = required(actor);
      return revokeCoordinatorMandate(journal, who, params, now, (event) =>
        announce(who.principalId, params.threadId, event, "open"),
      );
    },
    async watchesCancel(params, actor) {
      const who = required(actor);
      return cancelCoordinatorWatch(journal, who, params, now, async (thread, watch) => {
        const written = await journal.appendDurable(thread.id, {
          type: "watch.ended",
          origin: person(who),
          payload: { watchId: watch.id, reason: "cancelled" },
        });
        if (written.fresh) announce(who.principalId, thread.id, written.event, "open");
        return written.fresh;
      });
    },
    async actionsDecide(params, actor) {
      await owned(params.threadId, required(actor));
      // No gateway behind the stub: nothing could make the call, so nothing is decided.
      throw new OrreryError("NOT_SUPPORTED", "this daemon's coordinator makes no calls", {
        threadId: params.threadId,
        reason: "not-executable",
      });
    },
    changesFor: (viewer) => hub.source(viewer),
  };
}
