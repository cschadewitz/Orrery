/**
 * Folding a coordinator thread's journal into the thread (incubating flag `coordinator`; ADR 0014).
 *
 * Pure: `applyCoordinatorEvent` never changes the state it is given, so a reader may keep a state,
 * fold further events onto it later, and get exactly what a replay of the whole journal gives. An
 * event that does not apply to the state it follows throws `COORDINATOR_INVALID`; the store checks
 * an event this way before appending it, so a journal on disk replays cleanly.
 *
 * The rules a journal keeps: it starts with `thread.opened` by the person who owns it; only the
 * owner writes the person's messages; the agent writes its messages and tool calls inside the one
 * running turn, as the session that turn was started for; the daemon starts, ends and interrupts
 * turns, answers calls and records whether each answer reached the agent; a call is answered once, unless its answer was `waiting`, and a call
 * with an action is answered for good only once the action is settled (`denied` after a denial,
 * expiry or withdrawal; `ok` or `error` after its execution); an action goes proposed, decided,
 * started and executed (approved only); and nothing follows `thread.closed`, which withdraws the actions still
 * waiting and is refused while an approved action has neither run nor lapsed, so its outcome can
 * always be journaled.
 *
 * An action is the exact call that asked for it: its tool and its argument digest match the
 * recorded call, and an approval that names a digest must name that one. Only the thread's owner
 * decides an action as a person. Its two deadlines are checked against event time, so no expiry
 * event has to win a race: an approval at or after `expiresAt` is refused, and so is an
 * `action.started` at or after the approval's `executeBy`. The daemon may expire a proposed action
 * only from `expiresAt`, and an approved one only from `executeBy` and only if its call never
 * started: a started call is always settled by `action.executed` (its outcome `unknown` when a
 * restart lost it, or `failed` with `attempted: false` when the daemon refused it at dispatch),
 * never lapsed. `action.executed` follows `action.started` and repeats its time.
 * Every time in the journal is an ISO 8601 instant with an offset (the schema refuses anything
 * else), compared as instants (`coordinatorInstant`), so these comparisons are exact.
 *
 * The daemon may journal a model-written summary of the thread so far (`thread.summarized`), each
 * covering more than the last; the thread keeps the latest.
 *
 * Mandates (#1894): `mandate.granted` is written by the daemon while an approved `request_mandate`
 * action of the owner's is being carried out (after its `action.started`), never wider than what
 * that request asked. An `action.decided` that names a mandate must be covered by it at the
 * decision's own time (`coordinatorMandateCovers`: active, unexpired, a use left, a tool and target it
 * names, on this daemon), and is counted as a use there, so a use is never lost; the action is then
 * decided by the mandate's approver, and its call must start before the mandate expires.
 * `mandate.used` records what a covered call started; `mandate.ended` is the owner's revocation or
 * stop, or the daemon's record of an expiry or the last use. Closing a thread ends its mandates.
 *
 * Watches (#1895): `watch.set` is the daemon carrying out a `watch_run` call of the running turn,
 * which a person's message started, within the thread's active-watch limit and the most a watch may
 * last. `watch.fired` must meet one of the watch's conditions, for a run-log event after the last it
 * fired for, while the watch is active, unexpired and has fires left. A turn with `cause: "watch"`
 * names the fires it answers, each answered once (a turn that failed before it did anything answered
 * none, #2676), never one withheld, and only while its watch may
 * still wake the thread, and at most `COORDINATOR_WAKEUPS_PER_HOUR` such turns start in an hour. In such a turn no person
 * approves an action (only a mandate does), and the daemon withdraws what no mandate covered
 * (`action.withdrawn`). `user.notified` is a `notify_user` call of the running turn, at most
 * `COORDINATOR_NOTIFICATIONS_PER_HOUR` an hour. Closing a thread ends its watches; its owner may end
 * one (`cancelled`, 2.91), and no one else writes that reason. `watch.withheld`
 * keeps a fire out of every prompt: one no turn answered, or one the running watch turn answers,
 * before that turn sends it (dispatch); once withheld, no turn answers it.
 *
 * Watches on linked daemons (#1900): `watch.set` may name a `daemon` and the `target` store it was set
 * against, both or neither; a thread holds one active watch per run on each daemon. `watch.link`
 * records a change of whether such a watch reaches its daemon, once per change. Such a watch alone
 * ends `link-changed` or `relay-ended`, and it ends `unreachable` only while recorded unreachable.
 *
 * A purged journal (coordinator/purge.ts) replays to the closed thread with its content gone.
 */
import { OrreryError } from "../errors.js";
import {
  COORDINATOR_DAEMON_CLOSING,
  COORDINATOR_MANDATES_ACTIVE_MAX,
  COORDINATOR_NOTIFICATIONS_PER_HOUR,
  COORDINATOR_NOTIFY_TOOL,
  COORDINATOR_RATE_WINDOW_MS,
  COORDINATOR_WAKEUPS_PER_HOUR,
  COORDINATOR_WATCH_TELLS_MAX,
  coordinatorTellFailed,
  COORDINATOR_WATCHES_ACTIVE_MAX,
  COORDINATOR_WATCH_MINUTES_MAX,
  COORDINATOR_WATCH_TOOL,
  coordinatorWatchWakes,
  COORDINATOR_MANDATE_NEVER_COVERS,
  COORDINATOR_MANDATE_WORKFLOW_TOOLS,
  COORDINATOR_REQUEST_MANDATE_TOOL,
  CoordinatorMandateRequestSchema,
  coordinatorInstant,
  coordinatorMandateCovers,
  type CoordinatorAction,
  type CoordinatorMandate,
  type CoordinatorEvent,
  type CoordinatorMessage,
  type CoordinatorNotification,
  type CoordinatorThread,
  type CoordinatorWatch,
  type CoordinatorToolCall,
  type CoordinatorTurn,
} from "../model/coordinator.js";

export interface CoordinatorThreadState {
  /** The `seq` the next event must carry. */
  readonly nextSeq: number;
  /** Absent until `thread.opened`. */
  readonly thread?: CoordinatorThread;
}

export const EMPTY_COORDINATOR_STATE: CoordinatorThreadState = Object.freeze({ nextSeq: 0 });

type Mutable<T> = { -readonly [K in keyof T]: T[K] };
interface Draft {
  nextSeq: number;
  thread?: Mutable<CoordinatorThread> & {
    messages: CoordinatorMessage[];
    turns: Record<string, CoordinatorTurn>;
    toolCalls: Record<string, CoordinatorToolCall>;
    actions: Record<string, CoordinatorAction>;
    mandates: Record<string, CoordinatorMandate>;
    watches: Record<string, CoordinatorWatch>;
    notifications: CoordinatorNotification[];
  };
}

/** Fold `events` onto `state` (the empty state by default). `state` itself is never changed. */
export function reduceCoordinatorThread(
  events: Iterable<CoordinatorEvent>,
  state: CoordinatorThreadState = EMPTY_COORDINATOR_STATE,
): CoordinatorThreadState {
  // One copy for the whole fold, so a long journal replays in linear time.
  const draft = structuredClone(state) as Draft;
  for (const event of events) apply(draft, event);
  return draft;
}

/** `state` with `event` folded on; throws `COORDINATOR_INVALID` when it does not apply. */
export function applyCoordinatorEvent(state: CoordinatorThreadState, event: CoordinatorEvent): CoordinatorThreadState {
  return reduceCoordinatorThread([event], state);
}

/** What a purge leaves of `thread`: its id, owner and times, closed, with no content. */
export function purgedCoordinatorThread(thread: CoordinatorThread, purgedAt: string): CoordinatorThread {
  return {
    id: thread.id,
    owner: thread.owner,
    status: "closed",
    openedAt: thread.openedAt,
    updatedAt: thread.updatedAt,
    ...(thread.closedAt !== undefined ? { closedAt: thread.closedAt } : {}),
    purgedAt,
    messages: [],
    turns: {},
    toolCalls: {},
    actions: {},
    mandates: {},
    watches: {},
    notifications: [],
  };
}

function apply(state: Draft, event: CoordinatorEvent): void {
  const refuse = (message: string, details: Record<string, unknown> = {}): never => {
    throw new OrreryError("COORDINATOR_INVALID", `coordinator journal #${event.seq} (${event.type}): ${message}`, {
      seq: event.seq,
      type: event.type,
      ...details,
    });
  };
  if (event.seq !== state.nextSeq) refuse(`expected sequence number ${state.nextSeq}`);
  const at = event.at;
  const origin = event.origin;

  if (event.type === "thread.opened" || (event.type === "thread.redacted" && event.payload.was === "thread.opened")) {
    if (state.thread) refuse(`thread ${state.thread.id} is already open`);
    const payload = event.payload as { threadId: string; owner: string; title?: string; purgedAt?: string };
    if (event.type === "thread.opened" && (origin.kind !== "person" || origin.principal !== payload.owner))
      refuse("a thread is opened by the person who owns it");
    state.thread = {
      id: payload.threadId,
      owner: payload.owner,
      ...(payload.title !== undefined ? { title: payload.title } : {}),
      status: "open",
      openedAt: at,
      updatedAt: at,
      ...(payload.purgedAt !== undefined ? { purgedAt: payload.purgedAt } : {}),
      messages: [],
      turns: {},
      toolCalls: {},
      actions: {},
      mandates: {},
      watches: {},
      notifications: [],
    };
    state.nextSeq++;
    return;
  }

  const thread = state.thread ?? refuse("a journal starts with thread.opened");
  if (thread.status === "closed") refuse(`thread ${thread.id} is closed`);
  if ((event.type === "thread.redacted") !== (thread.purgedAt !== undefined))
    refuse(thread.purgedAt !== undefined ? "a purged thread holds only redacted events" : "only a purge redacts");

  const owner = () => {
    if (origin.kind !== "person" || origin.principal !== thread.owner) refuse("only the thread's owner writes this");
  };
  const ownerOrDaemon = () => {
    if (origin.kind !== "daemon") owner();
  };
  const by = (kind: "agent" | "daemon") => {
    if (origin.kind !== kind) refuse(`written by the ${kind}, not ${origin.kind}`);
  };
  const inRunningTurn = (turnId: string) => {
    if (thread.runningTurn !== turnId) refuse(`turn ${turnId} is not the running turn`, { turnId });
  };
  /** The agent writing into `turnId` is the session that turn was started for. */
  const asTurnSession = (turnId: string) => {
    inRunningTurn(turnId);
    const sessionId = thread.turns[turnId]!.sessionId;
    if (origin.kind !== "agent" || origin.sessionId !== sessionId)
      refuse(`turn ${turnId} belongs to session ${sessionId}`, { turnId });
  };
  /**
   * A watch's turn that failed, was interrupted or was cut off as the daemon closed may never have told
   * the agent its fires (#2676): they are unanswered again, for another turn. Not once the turn notified
   * the person or proposed an action, which another turn could do twice, and not past
   * `COORDINATOR_WATCH_TELLS_MAX` such turns.
   */
  const untell = (turnId: string) => {
    const turn = thread.turns[turnId]!;
    const closing = turn.status === "cancelled" && turn.code === COORDINATOR_DAEMON_CLOSING;
    if (turn.fires === undefined || !(closing || coordinatorTellFailed(turn))) return;
    if (thread.notifications.some((n) => n.turnId === turnId)) return;
    if (Object.values(thread.actions).some((a) => thread.toolCalls[a.callId]?.turnId === turnId)) return;
    const turns = Object.values(thread.turns).filter(coordinatorTellFailed);
    for (const watch of Object.values(thread.watches)) {
      if (!watch.fires.some((f) => f.turnId === turnId)) continue;
      thread.watches[watch.id] = {
        ...watch,
        fires: watch.fires.map((fire) => {
          if (fire.turnId !== turnId || fire.withheld !== undefined) return fire;
          if (turns.filter((t) => t.fires?.includes(fire.id)).length >= COORDINATOR_WATCH_TELLS_MAX)
            return { ...fire, untold: true };
          const { turnId: _answered, ...waiting } = fire;
          return waiting;
        }),
      };
    }
  };
  const endTurn = (turnId: string, status: CoordinatorTurn["status"], code: string | undefined) => {
    inRunningTurn(turnId);
    thread.turns[turnId] = {
      ...thread.turns[turnId]!,
      status,
      endedAt: at,
      ...(code !== undefined ? { code } : {}),
    };
    delete thread.runningTurn;
    untell(turnId);
  };
  const action = (actionId: string): CoordinatorAction =>
    thread.actions[actionId] ?? refuse(`no action ${actionId}`, { actionId });
  /** A journal time as epoch milliseconds; refuses one that does not parse. */
  const time = (value: string, what: string): number => {
    const ms = coordinatorInstant(value);
    if (Number.isNaN(ms)) refuse(`${what} is not a time: ${value}`);
    return ms;
  };
  const now = (): number => time(at, "the event time");
  /** Whether `callId` was made in a turn a watch started (#1895). */
  const inWatchTurn = (callId: string): boolean => {
    const call = thread.toolCalls[callId];
    return call !== undefined && thread.turns[call.turnId]?.cause === "watch";
  };
  /** How many of `times` fall in the rate window that ends now. */
  const inWindow = (times: readonly string[]): number =>
    times.filter((t) => time(t, "a time") > now() - COORDINATOR_RATE_WINDOW_MS).length;

  switch (event.type) {
    case "thread.renamed":
      ownerOrDaemon();
      thread.title = event.payload.title;
      break;
    case "thread.closed": {
      ownerOrDaemon();
      if (thread.runningTurn !== undefined) refuse(`turn ${thread.runningTurn} is still running; end it first`);
      // An approved call may be running now: its outcome must still be recordable after this.
      const pending = Object.values(thread.actions).find((a) => a.status === "approved");
      if (pending)
        refuse(`action ${pending.id} is approved and has neither run nor lapsed; record that first`, {
          actionId: pending.id,
        });
      thread.status = "closed";
      thread.closedAt = at;
      for (const [id, waiting] of Object.entries(thread.actions))
        if (waiting.status === "proposed") thread.actions[id] = { ...waiting, status: "withdrawn", decidedAt: at };
      // A thread's mandates end with it (#1894).
      for (const [id, mandate] of Object.entries(thread.mandates))
        if (mandate.status === "active")
          thread.mandates[id] = { ...mandate, status: "ended", endedAt: at, endReason: "thread-closed" };
      // And its watches (#1895): nothing wakes a closed thread.
      for (const [id, watch] of Object.entries(thread.watches))
        if (watch.status === "active")
          thread.watches[id] = { ...watch, status: "ended", endedAt: at, endReason: "thread-closed" };
      break;
    }
    case "message.user":
      owner();
      thread.messages.push({ seq: event.seq, at, role: "user", text: event.payload.text });
      break;
    case "message.agent":
      by("agent");
      asTurnSession(event.payload.turnId);
      thread.messages.push({
        seq: event.seq,
        at,
        role: "agent",
        text: event.payload.text,
        turnId: event.payload.turnId,
      });
      break;
    case "turn.started": {
      by("daemon");
      const { turnId, cause, sessionId, fires } = event.payload;
      if (thread.runningTurn !== undefined) refuse(`turn ${thread.runningTurn} is still running`);
      if (thread.turns[turnId]) refuse(`turn ${turnId} already ran`, { turnId });
      if (cause === "watch") {
        // A watch's turn answers fires the journal holds and no turn answered, of watches that may
        // still wake it (#1895), within the thread's wake-up rate.
        const answers = fires ?? [];
        if (answers.length === 0) refuse("a watch's turn names the fires it answers", { turnId });
        if (new Set(answers).size !== answers.length) refuse("a fire is answered once", { turnId });
        const started = Object.values(thread.turns)
          .filter((t) => t.cause === "watch")
          .map((t) => t.startedAt);
        if (inWindow(started) >= COORDINATOR_WAKEUPS_PER_HOUR)
          refuse(`watches start at most ${COORDINATOR_WAKEUPS_PER_HOUR} turns an hour in a thread`, { turnId });
        for (const fireId of answers) {
          const watch = Object.values(thread.watches).find((w) => w.fires.some((f) => f.id === fireId));
          const fire = watch?.fires.find((f) => f.id === fireId);
          if (!watch || !fire) refuse(`no fire ${fireId}`, { turnId, fireId });
          if (fire!.turnId !== undefined) refuse(`fire ${fireId} was answered by turn ${fire!.turnId}`, { fireId });
          if (fire!.withheld !== undefined) refuse(`fire ${fireId} was withheld (${fire!.withheld})`, { fireId });
          if (!coordinatorWatchWakes(watch!)) refuse(`watch ${watch!.id} ended (${watch!.endReason})`, { fireId });
          thread.watches[watch!.id] = {
            ...watch!,
            fires: watch!.fires.map((f) => (f.id === fireId ? { ...f, turnId } : f)),
          };
        }
      } else if (fires !== undefined) refuse("only a watch's turn answers fires", { turnId });
      thread.turns[turnId] = {
        id: turnId,
        cause,
        sessionId,
        status: "running",
        startedAt: at,
        ...(fires !== undefined ? { fires: [...fires] } : {}),
      };
      thread.runningTurn = turnId;
      break;
    }
    case "turn.finished":
      by("daemon");
      endTurn(event.payload.turnId, event.payload.outcome, event.payload.code);
      break;
    case "turn.interrupted":
      by("daemon");
      endTurn(event.payload.turnId, "interrupted", event.payload.reason);
      break;
    case "tool.called": {
      by("agent");
      const { turnId, callId, tool, argsDigest, refs } = event.payload;
      asTurnSession(turnId);
      if (thread.toolCalls[callId]) refuse(`call ${callId} was already made`, { callId });
      thread.toolCalls[callId] = { id: callId, turnId, tool, argsDigest, refs, calledAt: at };
      break;
    }
    case "tool.result": {
      by("daemon");
      const { callId, outcome, resultDigest, refs, code, coveredBy } = event.payload;
      const call = thread.toolCalls[callId] ?? refuse(`no call ${callId}`, { callId });
      if (call.result && call.result.outcome !== "waiting") refuse(`call ${callId} was already answered`, { callId });
      const gated = Object.values(thread.actions).find((a) => a.callId === callId);
      if (coveredBy !== undefined) {
        // Covered by an approval that was made and came out ok; never a call that is an action itself.
        const cover = thread.actions[coveredBy];
        if (!cover || cover.status !== "executed" || cover.outcome !== "ok")
          refuse(`call ${callId} names ${coveredBy}, which is no executed approval`, { callId, actionId: coveredBy });
        if (gated) refuse(`call ${callId} is an action; no other approval covers it`, { callId, actionId: gated.id });
      }
      if (gated) {
        // A gated call's answer follows its action: waiting while it is open, then what it came to.
        const allowed: Record<CoordinatorAction["status"], readonly string[]> = {
          proposed: ["waiting"],
          approved: ["waiting"],
          denied: ["denied"],
          expired: ["denied"],
          withdrawn: ["denied"],
          executed: ["ok", "error"],
        };
        if (!allowed[gated.status].includes(outcome))
          refuse(`call ${callId}'s action is ${gated.status}; its answer cannot be ${outcome}`, {
            callId,
            actionId: gated.id,
          });
      }
      // A later answer to a `waiting` call is delivered (or not) on its own: no earlier record carries over.
      const { delivery: _earlier, ...answered } = call;
      thread.toolCalls[callId] = {
        ...answered,
        result: {
          outcome,
          ...(resultDigest !== undefined ? { resultDigest } : {}),
          refs,
          ...(code !== undefined ? { code } : {}),
          ...(coveredBy !== undefined ? { coveredBy } : {}),
          at,
        },
      };
      break;
    }
    case "tool.delivered": {
      by("daemon");
      const { callId, delivery, code } = event.payload;
      const call = thread.toolCalls[callId] ?? refuse(`no call ${callId}`, { callId });
      if (!call.result) refuse(`call ${callId} has no result to deliver`, { callId });
      if (call.delivery) refuse(`call ${callId}'s delivery was already recorded`, { callId });
      thread.toolCalls[callId] = {
        ...call,
        delivery: { outcome: delivery, ...(code !== undefined ? { code } : {}), at },
      };
      break;
    }
    case "memory.briefed": {
      by("daemon");
      const { turnId, sessionId, hash, entries, bytes } = event.payload;
      inRunningTurn(turnId);
      if (thread.turns[turnId]!.sessionId !== sessionId)
        refuse(`turn ${turnId} belongs to session ${thread.turns[turnId]!.sessionId}`, { turnId });
      const briefs = thread.briefs ?? [];
      if (briefs.some((b) => b.turnId === turnId)) refuse(`turn ${turnId} was already briefed`, { turnId });
      thread.briefs = [...briefs, { turnId, sessionId, hash, entries: entries.map((e) => ({ ...e })), bytes, at }];
      break;
    }
    case "memory.withheld": {
      by("daemon");
      const { turnId, sessionId, hash, reason } = event.payload;
      inRunningTurn(turnId);
      const briefs = thread.briefs ?? [];
      const i = briefs.findIndex((b) => b.turnId === turnId);
      if (i < 0) refuse(`turn ${turnId} was not briefed`, { turnId });
      const brief = briefs[i]!;
      if (brief.sessionId !== sessionId || brief.hash !== hash)
        refuse(`turn ${turnId} was briefed with another brief`, { turnId });
      if (brief.withheld) refuse(`turn ${turnId}'s brief was already withheld`, { turnId });
      thread.briefs = briefs.map((b, j) => (j === i ? { ...b, withheld: { reason, at } } : b));
      break;
    }
    case "action.proposed": {
      by("daemon");
      const { actionId, callId, tool, effect, argsDigest, callArgsDigest, args, daemon, expiresAt } = event.payload;
      const call = thread.toolCalls[callId] ?? refuse(`no call ${callId}`, { callId });
      if (call.tool !== tool) refuse(`call ${callId} was to ${call.tool}, not ${tool}`, { callId });
      if (call.argsDigest !== (callArgsDigest ?? argsDigest))
        refuse(`call ${callId} was made with other arguments than the action names`, { callId });
      if (time(expiresAt, "expiresAt") <= now()) refuse("an action expires after it is proposed", { actionId });
      if (call.result && call.result.outcome !== "waiting") refuse(`call ${callId} was already answered`, { callId });
      if (thread.actions[actionId]) refuse(`action ${actionId} already exists`, { actionId });
      if (Object.values(thread.actions).some((a) => a.callId === callId))
        refuse(`call ${callId} already has an action`, { callId });
      thread.actions[actionId] = {
        id: actionId,
        callId,
        tool,
        effect,
        argsDigest,
        ...(args !== undefined ? { args } : {}),
        ...(daemon !== undefined ? { daemon } : {}),
        expiresAt,
        status: "proposed",
        proposedAt: at,
      };
      break;
    }
    case "action.decided": {
      const { actionId, decision, mandateId, note, executeBy, argsDigest } = event.payload;
      const current = action(actionId);
      if (decision === "expired") {
        by("daemon");
        if (mandateId !== undefined || note !== undefined || executeBy !== undefined || argsDigest !== undefined)
          refuse("an expiry names no mandate, no note, no deadline and no digest");
      }
      if (decision === "expired" && current.status === "approved") {
        // A started call is settled by its execution record, never lapsed under it.
        if (current.startedAt !== undefined)
          refuse(`action ${actionId}'s call was started; record how it ended`, { actionId });
        // The execution deadline: an approval nobody acted on lapses, never into a late execution.
        if (now() < time(current.executeBy!, "executeBy"))
          refuse(`action ${actionId} may run until ${current.executeBy}`, { actionId });
        thread.actions[actionId] = { ...current, status: "expired", lapsedAt: at };
        break;
      }
      if (current.status !== "proposed") refuse(`action ${actionId} is ${current.status}`, { actionId });
      const deadline = time(current.expiresAt, "expiresAt");
      if (decision === "expired") {
        if (now() < deadline) refuse(`action ${actionId} is open until ${current.expiresAt}`, { actionId });
      } else {
        if (mandateId !== undefined) {
          by("daemon");
          if (decision !== "approved") refuse("a mandate only approves");
          // An answer, a publish or a mandate request is the person's own decision, every time
          // (#1892, #1894): the one never-covered list, ahead of any mandate's own scope.
          if (COORDINATOR_MANDATE_NEVER_COVERS.includes(current.tool))
            refuse(`a mandate never covers ${current.tool}; a person decides it`, { actionId });
          // The one coverage rule (#1894), at the decision's own time: active, unexpired, a use
          // left, a tool and target it names, on this daemon.
          const mandate = thread.mandates[mandateId] ?? refuse(`no mandate ${mandateId}`, { actionId, mandateId });
          if (mandate.approver !== thread.owner) refuse(`mandate ${mandateId} is not the owner's`, { mandateId });
          const miss = coordinatorMandateCovers(mandate, current, at);
          if (miss !== undefined)
            refuse(`mandate ${mandateId} does not cover action ${actionId} (${miss})`, { actionId, mandateId, miss });
          // A covered call must start while the mandate holds.
          if (executeBy !== undefined && time(executeBy, "executeBy") > time(mandate.expiresAt, "expiresAt"))
            refuse(`a covered call must start before mandate ${mandateId} expires`, { actionId, mandateId });
        } else if (origin.kind !== "person") refuse("a person decides an action, or a mandate approves it");
        else {
          owner();
          // A turn nobody asked for opens no card (#1895): only a mandate granted earlier approves it.
          if (decision === "approved" && inWatchTurn(current.callId))
            refuse(`action ${actionId} was asked for in a watch's turn; only a mandate approves it`, { actionId });
        }
        if (argsDigest !== undefined && decision !== "approved")
          refuse("only an approval names the digest it approved");
        if (argsDigest !== undefined && argsDigest !== current.argsDigest)
          refuse(`action ${actionId} was proposed with other arguments than the approval names`, { actionId });
        if (decision === "approved") {
          if (now() >= deadline) refuse(`action ${actionId} expired at ${current.expiresAt}`, { actionId });
          const executeDeadline = executeBy ?? refuse("an approval sets an execution deadline (executeBy)");
          if (time(executeDeadline, "executeBy") <= now()) refuse("an execution deadline falls after the approval");
        } else if (executeBy !== undefined) refuse("only an approval sets an execution deadline");
      }
      if (mandateId !== undefined) {
        const mandate = thread.mandates[mandateId]!;
        thread.mandates[mandateId] = { ...mandate, actions: [...mandate.actions, actionId] };
      }
      thread.actions[actionId] = {
        ...current,
        status: decision,
        decidedAt: at,
        ...(origin.kind === "person" ? { decidedBy: origin.principal } : {}),
        // A mandate's decision is its approver's, given earlier (#1894).
        ...(mandateId !== undefined ? { decidedBy: thread.mandates[mandateId]!.approver } : {}),
        ...(mandateId !== undefined ? { mandateId } : {}),
        ...(note !== undefined ? { note } : {}),
        ...(executeBy !== undefined ? { executeBy } : {}),
      };
      break;
    }
    case "action.started": {
      by("daemon");
      const { actionId, idempotencyKey } = event.payload;
      const current = action(actionId);
      if (current.status !== "approved") refuse(`action ${actionId} is ${current.status}, not approved`, { actionId });
      if (current.startedAt !== undefined) refuse(`action ${actionId}'s call was already started`, { actionId });
      if (now() < time(current.decidedAt!, "decidedAt")) refuse("a call starts after its approval", { actionId });
      if (now() >= time(current.executeBy!, "executeBy"))
        refuse(`action ${actionId} had to start before ${current.executeBy}`, { actionId });
      thread.actions[actionId] = { ...current, startedAt: at, idempotencyKey };
      break;
    }
    case "action.executed": {
      by("daemon");
      const { actionId, startedAt, outcome, receipt, code, attempted, held } = event.payload;
      const current = action(actionId);
      if (current.status !== "approved") refuse(`action ${actionId} is ${current.status}, not approved`, { actionId });
      // Only a call whose start was journaled first is ever recorded as made.
      if (current.startedAt === undefined) refuse(`action ${actionId}'s call was never started`, { actionId });
      if (time(startedAt, "startedAt") !== time(current.startedAt!, "startedAt"))
        refuse(`action ${actionId}'s call started at ${current.startedAt}`, { actionId });
      // A call that never reached the method did nothing: it cannot be ok, nor of unknown effect.
      if (attempted === false && outcome !== "failed")
        refuse(`action ${actionId}'s call was not attempted, so it cannot be ${outcome}`, { actionId });
      // Words wait for a next prompt only when the message was made.
      if (held !== undefined && (outcome !== "ok" || current.tool !== "message_agent"))
        refuse(`action ${actionId} is no delivered message_agent call, so nothing of it is held`, { actionId });
      thread.actions[actionId] = {
        ...current,
        status: "executed",
        startedAt,
        executedAt: at,
        outcome,
        ...(receipt !== undefined ? { receipt } : {}),
        ...(code !== undefined ? { code } : {}),
        ...(attempted !== undefined ? { attempted } : {}),
        ...(held !== undefined ? { held } : {}),
      };
      break;
    }
    case "action.delivery": {
      by("daemon");
      const { actionId, outcome } = event.payload;
      const current = action(actionId);
      if (current.held === undefined) refuse(`action ${actionId} held nothing for a next prompt`, { actionId });
      if (current.delivery !== undefined)
        refuse(`action ${actionId}'s words already came out ${current.delivery}`, { actionId });
      thread.actions[actionId] = { ...current, delivery: outcome };
      break;
    }
    case "action.notified": {
      by("daemon");
      const { actionId, turnId } = event.payload;
      const current = action(actionId);
      if (current.delivery === undefined) refuse(`action ${actionId} has no outcome to tell`, { actionId });
      if (current.notified) refuse(`action ${actionId}'s outcome was already told`, { actionId });
      if (!thread.turns[turnId]) refuse(`no turn ${turnId}`, { turnId });
      thread.actions[actionId] = { ...current, notified: true };
      break;
    }
    case "mandate.granted": {
      by("daemon");
      const { mandateId, actionId, approver, credentialId, summary, scope, maxActions, expiresAt } = event.payload;
      const request = action(actionId);
      if (request.tool !== COORDINATOR_REQUEST_MANDATE_TOOL)
        refuse(`action ${actionId} is no mandate request`, { actionId });
      // Granted only while the approved request is being carried out: after its start, before its end.
      if (request.status !== "approved" || request.startedAt === undefined)
        refuse(`action ${actionId} is not an approved request being carried out`, { actionId });
      if (request.decidedBy !== approver || approver !== thread.owner)
        refuse(`mandate ${mandateId} is granted by the request's approver, the thread's owner`, { mandateId });
      if (thread.mandates[mandateId]) refuse(`mandate ${mandateId} already exists`, { mandateId });
      if (Object.values(thread.mandates).some((m) => m.actionId === actionId))
        refuse(`action ${actionId} already granted a mandate`, { actionId });
      const active = Object.values(thread.mandates).filter((m) => m.status === "active").length;
      if (active >= COORDINATOR_MANDATES_ACTIVE_MAX)
        refuse(`a thread holds at most ${COORDINATOR_MANDATES_ACTIVE_MAX} active mandates`, { mandateId });
      if (time(expiresAt, "expiresAt") <= now()) refuse("a mandate expires after it is granted", { mandateId });
      // Never wider than the request the person read: the same series, at most its count and time.
      const asked = CoordinatorMandateRequestSchema.safeParse(request.args);
      if (!asked.success) refuse(`action ${actionId}'s request cannot be read`, { actionId });
      const req = asked.data!;
      const within = (granted: readonly string[], requested: readonly string[]) =>
        granted.every((x) => requested.includes(x));
      if (
        summary !== req.summary ||
        !within(scope.tools, req.tools) ||
        !within(scope.workflows, req.workflows) ||
        !within(scope.runs, req.runs) ||
        maxActions > req.maxActions ||
        time(expiresAt, "expiresAt") > now() + req.expiresInMinutes * 60_000
      )
        refuse(`mandate ${mandateId} is wider than the request it carries out`, { mandateId, actionId });
      thread.mandates[mandateId] = {
        id: mandateId,
        actionId,
        approver,
        credentialId,
        summary,
        scope: { tools: [...scope.tools], workflows: [...scope.workflows], runs: [...scope.runs] },
        maxActions,
        grantedAt: at,
        expiresAt,
        status: "active",
        actions: [],
        startedRuns: [],
      };
      break;
    }
    case "mandate.used": {
      by("daemon");
      const { mandateId, actionId, runs } = event.payload;
      const mandate = thread.mandates[mandateId] ?? refuse(`no mandate ${mandateId}`, { mandateId });
      const used = action(actionId);
      if (used.mandateId !== mandateId || !mandate.actions.includes(actionId))
        refuse(`action ${actionId} was not decided by mandate ${mandateId}`, { actionId, mandateId });
      if (used.status !== "executed") refuse(`action ${actionId} has not been executed`, { actionId });
      if ((mandate.recorded ?? []).includes(actionId))
        refuse(`action ${actionId}'s use was already recorded`, { actionId, mandateId });
      // Only an admission that came out ok started a run the mandate may then act on.
      if (
        runs.length > 0 &&
        (used.outcome !== "ok" || !(COORDINATOR_MANDATE_WORKFLOW_TOOLS as readonly string[]).includes(used.tool))
      )
        refuse(`action ${actionId} started no run`, { actionId, mandateId });
      thread.mandates[mandateId] = {
        ...mandate,
        recorded: [...(mandate.recorded ?? []), actionId],
        startedRuns: [...mandate.startedRuns, ...runs.filter((r) => !mandate.startedRuns.includes(r))],
      };
      break;
    }
    case "mandate.ended": {
      const { mandateId, reason } = event.payload;
      const mandate = thread.mandates[mandateId] ?? refuse(`no mandate ${mandateId}`, { mandateId });
      if (mandate.status !== "active") refuse(`mandate ${mandateId} already ended`, { mandateId });
      if (reason === "revoked" || reason === "stopped") owner();
      else {
        by("daemon");
        if (reason === "expired" && now() < time(mandate.expiresAt, "expiresAt"))
          refuse(`mandate ${mandateId} holds until ${mandate.expiresAt}`, { mandateId });
        if (reason === "exhausted" && mandate.actions.length < mandate.maxActions)
          refuse(`mandate ${mandateId} has uses left`, { mandateId });
      }
      thread.mandates[mandateId] = { ...mandate, status: "ended", endedAt: at, endReason: reason };
      break;
    }
    case "watch.set": {
      by("daemon");
      const { watchId, callId, turnId, runId, until, credentialId, after, maxFires, expiresAt, daemon, target } =
        event.payload;
      const call = thread.toolCalls[callId] ?? refuse(`no call ${callId}`, { callId });
      if (call.tool !== COORDINATOR_WATCH_TOOL) refuse(`call ${callId} was to ${call.tool}`, { callId });
      if (call.turnId !== turnId) refuse(`call ${callId} was made in turn ${call.turnId}`, { callId });
      inRunningTurn(turnId);
      // A person's message started the turn: a watch's own turn never sets a watch.
      if (thread.turns[turnId]!.cause !== "message") refuse("only a turn a person started sets a watch", { turnId });
      if (call.result) refuse(`call ${callId} was already answered`, { callId });
      if (thread.watches[watchId]) refuse(`watch ${watchId} already exists`, { watchId });
      if (Object.values(thread.watches).some((w) => w.callId === callId))
        refuse(`call ${callId} already set a watch`, { callId });
      const active = Object.values(thread.watches).filter((w) => w.status === "active");
      if (active.length >= COORDINATOR_WATCHES_ACTIVE_MAX)
        refuse(`a thread holds at most ${COORDINATOR_WATCHES_ACTIVE_MAX} active watches`, { watchId });
      // A watch on a linked daemon (#1900) names it and the store it was set against, both or neither.
      if ((daemon === undefined) !== (target === undefined))
        refuse("a watch on a linked daemon names it and its store", { watchId });
      if (active.some((w) => w.runId === runId && w.daemon === daemon))
        refuse(`run ${runId} is already watched in this thread`, { watchId });
      if (new Set(until).size !== until.length) refuse("a condition is named once", { watchId });
      const expires = time(expiresAt, "expiresAt");
      if (expires <= now()) refuse("a watch expires after it is set", { watchId });
      if (expires > now() + COORDINATOR_WATCH_MINUTES_MAX * 60_000)
        refuse(`a watch lasts at most ${COORDINATOR_WATCH_MINUTES_MAX} minutes`, { watchId });
      thread.watches[watchId] = {
        id: watchId,
        callId,
        turnId,
        runId,
        until: [...until],
        owner: thread.owner,
        credentialId,
        after,
        maxFires,
        setAt: at,
        expiresAt,
        status: "active",
        fires: [],
        cursor: after,
        ...(daemon !== undefined && target !== undefined ? { daemon, target: { ...target } } : {}),
      };
      break;
    }
    case "watch.link": {
      by("daemon");
      const { watchId, state, lastHeardAt } = event.payload;
      const watch = thread.watches[watchId] ?? refuse(`no watch ${watchId}`, { watchId });
      if (watch.status !== "active") refuse(`watch ${watchId} ended`, { watchId });
      if (watch.daemon === undefined) refuse(`watch ${watchId} is on this daemon`, { watchId });
      // One record per change: unreachable once, then reachable once it answers again.
      if ((watch.link?.state ?? "reachable") === state) refuse(`watch ${watchId} is already ${state}`, { watchId });
      if (state === "reachable" && lastHeardAt !== undefined) refuse("a reachable daemon was heard now", { watchId });
      thread.watches[watchId] = {
        ...watch,
        link: { state, since: at, ...(lastHeardAt !== undefined ? { lastHeardAt } : {}) },
      };
      break;
    }
    case "watch.fired": {
      by("daemon");
      const { watchId, fireId, eventSeq, condition, event: type, stepRunId, detail } = event.payload;
      const watch = thread.watches[watchId] ?? refuse(`no watch ${watchId}`, { watchId });
      if (watch.status !== "active") refuse(`watch ${watchId} ended`, { watchId });
      if (now() >= time(watch.expiresAt, "expiresAt")) refuse(`watch ${watchId} expired at ${watch.expiresAt}`);
      if (watch.fires.length >= watch.maxFires) refuse(`watch ${watchId} fired its ${watch.maxFires} times`);
      if (!watch.until.includes(condition)) refuse(`watch ${watchId} does not watch for ${condition}`, { watchId });
      // Each event fires once, in log order.
      if (eventSeq <= watch.cursor) refuse(`watch ${watchId} is past event #${eventSeq}`, { watchId });
      if (Object.values(thread.watches).some((w) => w.fires.some((f) => f.id === fireId)))
        refuse(`fire ${fireId} already exists`, { fireId });
      thread.watches[watchId] = {
        ...watch,
        cursor: eventSeq,
        fires: [
          ...watch.fires,
          {
            id: fireId,
            seq: event.seq,
            at,
            eventSeq,
            condition,
            event: type,
            ...(stepRunId !== undefined ? { stepRunId } : {}),
            ...(detail !== undefined ? { detail } : {}),
          },
        ],
      };
      break;
    }
    case "watch.ended": {
      const { watchId, reason } = event.payload;
      const watch = thread.watches[watchId] ?? refuse(`no watch ${watchId}`, { watchId });
      if (watch.status !== "active") refuse(`watch ${watchId} already ended`, { watchId });
      if (reason === "stopped") ownerOrDaemon();
      // A person's cancel from the thread view (2.91): the owner's alone, never the agent's or the daemon's.
      else if (reason === "cancelled") owner();
      else {
        by("daemon");
        if (reason === "expired" && now() < time(watch.expiresAt, "expiresAt"))
          refuse(`watch ${watchId} holds until ${watch.expiresAt}`, { watchId });
        if (reason === "exhausted" && watch.fires.length < watch.maxFires)
          refuse(`watch ${watchId} has fires left`, { watchId });
        // A linked daemon's watch (#1900) alone ends for its link, and unreachable only once recorded so.
        if ((reason === "link-changed" || reason === "relay-ended") && watch.daemon === undefined)
          refuse(`watch ${watchId} is on this daemon`, { watchId });
        if (reason === "unreachable" && watch.link?.state !== "unreachable")
          refuse(`watch ${watchId} was not recorded unreachable`, { watchId });
      }
      thread.watches[watchId] = { ...watch, status: "ended", endedAt: at, endReason: reason };
      break;
    }
    case "watch.withheld": {
      by("daemon");
      const { watchId, fireId, reason, turnId } = event.payload;
      const watch = thread.watches[watchId] ?? refuse(`no watch ${watchId}`, { watchId });
      const fire = watch.fires.find((f) => f.id === fireId) ?? refuse(`watch ${watchId} has no fire ${fireId}`);
      if (fire.withheld !== undefined) refuse(`fire ${fireId} was already withheld`, { fireId });
      if (reason === "link-changed" && watch.daemon === undefined)
        refuse(`watch ${watchId} is on this daemon`, { watchId });
      // Before a turn answers it, or by the running turn that answers it, before that turn sends it.
      if (fire.turnId !== turnId) refuse(`fire ${fireId} is not ${turnId ? `turn ${turnId}'s` : "unanswered"}`);
      if (turnId !== undefined && thread.runningTurn !== turnId) refuse(`turn ${turnId} is not running`, { turnId });
      thread.watches[watchId] = {
        ...watch,
        fires: watch.fires.map((f) => (f.id === fireId ? { ...f, withheld: reason } : f)),
      };
      break;
    }
    case "action.withdrawn": {
      by("daemon");
      const { actionId } = event.payload;
      const current = action(actionId);
      if (current.status !== "proposed") refuse(`action ${actionId} is ${current.status}`, { actionId });
      if (!inWatchTurn(current.callId)) refuse(`action ${actionId} was not asked for in a watch's turn`, { actionId });
      thread.actions[actionId] = { ...current, status: "withdrawn", decidedAt: at };
      break;
    }
    case "user.notified": {
      by("daemon");
      const { callId, turnId, title, body, link } = event.payload;
      const call = thread.toolCalls[callId] ?? refuse(`no call ${callId}`, { callId });
      if (call.tool !== COORDINATOR_NOTIFY_TOOL) refuse(`call ${callId} was to ${call.tool}`, { callId });
      if (call.turnId !== turnId) refuse(`call ${callId} was made in turn ${call.turnId}`, { callId });
      inRunningTurn(turnId);
      if (call.result) refuse(`call ${callId} was already answered`, { callId });
      if (thread.notifications.some((n) => n.callId === callId)) refuse(`call ${callId} already notified`, { callId });
      if (inWindow(thread.notifications.map((n) => n.at)) >= COORDINATOR_NOTIFICATIONS_PER_HOUR)
        refuse(`a thread sends at most ${COORDINATOR_NOTIFICATIONS_PER_HOUR} notifications an hour`, { callId });
      thread.notifications.push({
        seq: event.seq,
        at,
        callId,
        turnId,
        title,
        ...(body !== undefined ? { body } : {}),
        ...(link !== undefined ? { link: { ...link } } : {}),
      });
      break;
    }
    case "thread.summarized": {
      // The model wrote it; the daemon journals it, labelled as the model's.
      by("daemon");
      const { throughSeq, writtenBy, agentId, turnId, text } = event.payload;
      if (throughSeq >= event.seq) refuse("a summary covers only events before it");
      if (thread.summary && throughSeq <= thread.summary.throughSeq)
        refuse(`a summary covers more than the last one (through #${thread.summary.throughSeq})`);
      if (turnId !== undefined && !thread.turns[turnId]) refuse(`no turn ${turnId}`, { turnId });
      thread.summary = {
        seq: event.seq,
        at,
        throughSeq,
        writtenBy,
        ...(agentId !== undefined ? { agentId } : {}),
        ...(turnId !== undefined ? { turnId } : {}),
        text,
      };
      break;
    }
    case "thread.redacted":
      // Only what replay needs is left: the close. Everything else advances the sequence.
      if (event.payload.was === "thread.closed") {
        thread.status = "closed";
        thread.closedAt = at;
      }
      break;
    default:
      refuse("an unknown event");
  }
  thread.updatedAt = at;
  state.nextSeq++;
}
