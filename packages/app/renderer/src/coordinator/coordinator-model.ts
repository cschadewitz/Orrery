/**
 * The coordinator panel's arithmetic (#1883; incubating flag `coordinator`, ADR 0014), kept plain
 * so it has a plain test: what the daemon offers, the conversation as one ordered list, the
 * running turn's streamed output folded in, and the identifiers a tool call named turned into
 * links the route table opens.
 *
 * Nothing here reads the bridge or React. `use-coordinator.ts` holds the data and the fences;
 * `coordinator-panel.tsx` draws it.
 */
import {
  COORDINATOR_CANCEL_TURN_METHOD,
  COORDINATOR_MANDATES_REVOKE_METHOD,
  COORDINATOR_SEND_METHOD,
  COORDINATOR_THREADS_GET_METHOD,
  COORDINATOR_THREADS_LIST_METHOD,
  COORDINATOR_THREADS_OPEN_METHOD,
  COORDINATOR_WATCHES_CANCEL_METHOD,
  type CoordinatorNotificationView,
  type CoordinatorThreadSummaryView,
  type CoordinatorHostView,
  type CoordinatorThreadView,
  type CoordinatorTurnView,
  type CoordinatorUpdateParams,
  type CoordinatorWatchState,
  type CoordinatorWatchView,
} from "@orrery/protocol";
import type { ObjectKind } from "@orrery/design";
import { kindOf, parseId } from "../ui/object-id-model.js";
import { counted } from "../ui/count.js";
import { gateUrl, itemUrl, runUrl, viewUrl, workflowUrl } from "../route-table.js";

/** What the focused daemon answers of the coordinator, from `hello.methods`. */
export interface CoordinatorSupport {
  /** It lists and reads threads: the panel has something to show. */
  read: boolean;
  /** It opens threads. */
  open: boolean;
  /** It takes a person's message. */
  send: boolean;
  /** It ends a running turn. */
  cancel: boolean;
  /** It takes the owner's cancel of a watch (2.91, #1895). */
  cancelWatch: boolean;
  /** It takes the owner's end of a mandate (2.88, #2348). */
  endMandate: boolean;
}

export function coordinatorSupport(methods: readonly string[]): CoordinatorSupport {
  const has = (method: string) => methods.includes(method);
  return {
    read: has(COORDINATOR_THREADS_LIST_METHOD) && has(COORDINATOR_THREADS_GET_METHOD),
    open: has(COORDINATOR_THREADS_OPEN_METHOD),
    send: has(COORDINATOR_SEND_METHOD),
    cancel: has(COORDINATOR_CANCEL_TURN_METHOD),
    cancelWatch: has(COORDINATOR_WATCHES_CANCEL_METHOD),
    endMandate: has(COORDINATOR_MANDATES_REVOKE_METHOD),
  };
}

/**
 * Why the panel has nothing to show on this daemon, or undefined when it has. Only a daemon that
 * has answered `hello` can be said not to list the methods: before that the connection says why.
 */
export function unavailableReason(daemonVersion: string | undefined, support: CoordinatorSupport): string | undefined {
  if (support.read) return undefined;
  const daemon = daemonVersion === undefined ? "This daemon" : `orrery-daemon ${daemonVersion}`;
  return (
    `${daemon} does not list the coordinator methods. The coordinator is experimental: a daemon ` +
    "serves it only when its owner turns it on (experimental: { coordinator: true } in orrery.config.yaml) and it restarts."
  );
}

/** Why the composer is off on a daemon that reads threads, or undefined when it takes messages. */
export function sendReason(support: CoordinatorSupport): string | undefined {
  return support.send ? undefined : "This daemon reads coordinator threads but does not take messages (read-only).";
}

/** A thread's name: its title, or what a thread with none is called. */
export function threadName(thread: Pick<CoordinatorThreadSummaryView, "title">): string {
  return thread.title ?? "Untitled thread";
}

/* ------------------------------------------------------------------ paging a thread */

/** The most pages one read follows before it shows what it holds: the next change reads on. */
export const THREAD_PAGES_PER_READ = 20;

/**
 * Fold one page of `coordinator.threads.get` into the thread held so far (protocol "Paging a
 * thread"): the summary is the page's, messages are kept once each by `seq`, and turns, tool calls
 * and actions are upserted by id, because one that changes again comes again with its new state.
 * Each collection stays in journal order.
 */
export function mergeThreadPage(
  held: CoordinatorThreadView | undefined,
  page: CoordinatorThreadView,
): CoordinatorThreadView {
  if (held === undefined || held.id !== page.id) return page;
  const bySeq = new Map(held.messages.map((m) => [m.seq, m]));
  for (const message of page.messages) bySeq.set(message.seq, message);
  const upsert = <T extends { id: string; changedSeq: number }>(before: readonly T[], after: readonly T[]): T[] => {
    const byId = new Map(before.map((item) => [item.id, item]));
    for (const item of after) byId.set(item.id, item);
    return [...byId.values()];
  };
  return {
    ...page,
    messages: [...bySeq.values()].sort((a, b) => a.seq - b.seq),
    turns: upsert(held.turns, page.turns).sort((a, b) => a.startedAt.localeCompare(b.startedAt)),
    toolCalls: upsert(held.toolCalls, page.toolCalls).sort((a, b) => a.calledAt.localeCompare(b.calledAt)),
    actions: upsert(held.actions, page.actions).sort((a, b) => a.proposedAt.localeCompare(b.proposedAt)),
  };
}

/* ------------------------------------------------------------------ what answers */

/**
 * The agent that answers and its model (2.189, #2255), in one line. An older daemon says nothing,
 * which reads as not reported; a model is named only once a thread's session has reported one.
 */
export function agentAndModel(host: CoordinatorHostView | undefined, inThread: boolean): string {
  if (host === undefined) return "Host agent and model not reported";
  if (host.agentId === undefined) return "No coordinator agent configured";
  if (host.model !== undefined) return `${host.agentId} · ${host.model}`;
  return inThread ? `${host.agentId} · model not reported yet` : host.agentId;
}

/* ------------------------------------------------------------------ streamed output */

/** A running turn's output as `coordinator.update` streamed it, before the journal has it. */
export interface LiveTurn {
  threadId: string;
  turnId: string;
  /** The agent's text so far, joined as it arrived. Data: drawn inert. */
  text: string;
  /** Tool calls the agent made, in order, by call id. */
  tools: { callId: string; tool: string }[];
}

/** Fold one `coordinator.update` frame into what the thread on screen is streaming. */
export function foldUpdate(live: LiveTurn | undefined, params: CoordinatorUpdateParams): LiveTurn {
  const same = live !== undefined && live.threadId === params.threadId && live.turnId === params.turnId;
  let text = same ? live.text : "";
  const tools = same ? [...live.tools] : [];
  for (const item of params.updates) {
    if (item.kind === "text") text += item.text;
    else if (!tools.some((t) => t.callId === item.callId)) tools.push({ callId: item.callId, tool: item.tool });
  }
  return { threadId: params.threadId, turnId: params.turnId, text, tools };
}

/**
 * Whether the journal has caught up with a streamed turn, so the stream can go: the turn is no
 * longer running, or its answer is in the journal. Until then the stream is what is on screen.
 */
export function streamSettled(thread: CoordinatorThreadView, live: LiveTurn): boolean {
  if (thread.id !== live.threadId) return true;
  if (thread.messages.some((m) => m.role === "agent" && m.turnId === live.turnId)) return true;
  const turn = thread.turns.find((t) => t.id === live.turnId);
  return turn !== undefined && turn.status !== "running";
}

/* ------------------------------------------------------------------ the conversation */

/** One identifier a tool call named, as the panel draws it. */
export interface ToolRef {
  id: string;
  /** The kind `ObjectId` draws, when the id's prefix names one. */
  kind?: ObjectKind;
  /** Where following it goes, when the route table can open it on this daemon. */
  url?: string;
  /** It names an artifact, by its id's own prefix: a file the docked panel can show (#2541). */
  artifact?: true;
}

/** The receipt an executed view proposal answers with (#1974): `ui-view:<viewId>`. */
const VIEW_RECEIPT = "ui-view:";

/** A view proposal's receipt names its view: drawn, and followed, as the view itself. */
const receiptTarget = (ref: string): string =>
  ref.startsWith(VIEW_RECEIPT) && kindOf(ref.slice(VIEW_RECEIPT.length)) === "view"
    ? ref.slice(VIEW_RECEIPT.length)
    : ref;

/**
 * What a call named and what its answer named, once each, in order, as links. A run, a gate and a
 * work item open themselves, and so does a view a proposal named (#1974: on the Views surface,
 * beside the docked panel); a step opens the run it belongs to when the call named exactly one
 * run (a step is addressed by its node within a run, which a step run id alone does not give).
 * Anything else is drawn as machine text and opens nothing: the app does not guess what it is.
 */
export function toolRefs(refs: readonly string[]): ToolRef[] {
  const unique = [...new Set(refs.map(receiptTarget))];
  const runs = unique.filter((id) => kindOf(id) === "run");
  return unique.map((id): ToolRef => {
    const kind = kindOf(id);
    const url =
      kind === "run"
        ? runUrl(id)
        : kind === "gate"
          ? gateUrl(id)
          : kind === "workItem"
            ? itemUrl(id)
            : kind === "view"
              ? viewUrl(id)
              : kind === "step" && runs.length === 1
                ? runUrl(runs[0]!)
                : undefined;
    return {
      id,
      ...(kind !== undefined ? { kind } : {}),
      ...(url !== undefined ? { url } : {}),
      ...(parseId(id).prefix === "art" ? { artifact: true } : {}),
    };
  });
}

/**
 * The run whose files each turn's answer is about (#2541): the one its tool calls named, when they
 * named exactly one. A path in an answer to more, or to none, is not known to be anybody's.
 */
function runOfTurns(thread: Pick<CoordinatorThreadView, "toolCalls">): Map<string, string | undefined> {
  const only = new Map<string, string | undefined>();
  for (const call of thread.toolCalls)
    for (const id of [...call.refs, ...(call.result?.refs ?? [])])
      if (kindOf(id) === "run")
        only.set(call.turnId, only.has(call.turnId) && only.get(call.turnId) !== id ? undefined : id);
  return only;
}

/** How a tool call came out, as the row says it. `running` is a call with no answer yet. */
export type ToolRowState = "running" | "ok" | "error" | "denied" | "waiting";

export type TranscriptEntry =
  | {
      kind: "message";
      key: string;
      role: "user" | "agent";
      /** As written. Drawn as text, never as markup. */
      text: string;
      at: string;
      /** The running turn's text, still arriving. */
      streaming?: boolean;
      /** The run the paths in it are in, when the turn says which (`runOfTurns`). */
      runId?: string;
    }
  | {
      /** A `notify_user` notification (#1895, 2.91): the agent's words, drawn inert. */
      kind: "notice";
      key: string;
      title: string;
      body?: string;
      /** Where its link goes, when it has one. */
      link?: ToolRef;
      /** The run its link names: the one the paths in it are in. */
      runId?: string;
      at: string;
    }
  | {
      kind: "tool";
      key: string;
      /** The call's id: where the actions it proposed are drawn (#1886). */
      callId: string;
      tool: string;
      refs: ToolRef[];
      state: ToolRowState;
      at?: string;
    }
  | {
      /** A turn that ended without finishing (#2674): the app's words, never the agent's. */
      kind: "failed-turn";
      key: string;
      turnId: string;
      text: string;
      at: string;
    };

/** Why a turn did not finish, by the code the daemon recorded for it. */
const TURN_FAILED_WHY: Readonly<Record<string, string>> = {
  "no-coordinator-slot":
    "the coordinator was busy in another thread, and this daemon runs a limited number of coordinator sessions at once.",
  "daemon-restart": "the daemon stopped before the coordinator finished.",
  "daemon-closing": "the daemon stopped before the coordinator finished.",
  AGENT_TRANSPORT: "the coordinator's agent stopped or could not be reached.",
  AGENT_PROTOCOL: "the coordinator's agent answered in a way Orrery could not read.",
  NOT_SUPPORTED: "the configured agent cannot host the coordinator. Check coordinator.agent in the daemon's settings.",
  CONFIG_INVALID:
    "the coordinator's agent is not configured correctly. Check coordinator.agent in the daemon's settings.",
};

/**
 * Whether a turn ended without the coordinator finishing it (#2674): it failed, or the daemon
 * stopped under it. A turn a person stopped, or one whose news was all withheld, is not one.
 */
export function turnUnfinished(turn: Pick<CoordinatorTurnView, "status" | "code">): boolean {
  return (
    turn.status === "failed" ||
    turn.status === "interrupted" ||
    (turn.status === "cancelled" && turn.code === "daemon-closing")
  );
}

/** What the thread says of an unfinished turn: whose it was, and why. An unknown code is named. */
export function turnFailedWords(turn: Pick<CoordinatorTurnView, "cause" | "code">): string {
  const why =
    (turn.code !== undefined && Object.hasOwn(TURN_FAILED_WHY, turn.code) ? TURN_FAILED_WHY[turn.code] : undefined) ??
    (turn.code !== undefined ? `the daemon reported ${turn.code}.` : "the daemon gave no reason.");
  return turn.cause === "message"
    ? `The coordinator did not finish answering: ${why}`
    : `The coordinator did not finish a turn it started by itself: ${why}`;
}

/**
 * What "Send again" sends (#2674): the person's last message, when the turn it started is the one
 * that did not finish and nothing is running or was asked since. Undefined when there is nothing to
 * offer, or the message is not certain. `turnId` is the row it belongs on.
 *
 * Which message a turn answered is read off the journal's own order, never the clock: a thread has
 * one turn at a time, and takes no message while it runs. So a message saved after the turn ended is
 * not its message, and neither is one that an earlier turn had already ended after.
 */
export function retryOffer(
  thread: Pick<CoordinatorThreadView, "status" | "messages" | "turns" | "runningTurn">,
): { turnId: string; text: string } | undefined {
  if (thread.status !== "open" || thread.runningTurn !== undefined) return undefined;
  const turns = thread.turns.filter((t) => t.cause === "message").sort((a, b) => b.changedSeq - a.changedSeq);
  const [turn, earlier] = turns;
  const asked = thread.messages.filter((m) => m.role === "user").sort((a, b) => b.seq - a.seq)[0];
  if (turn === undefined || asked === undefined || !turnUnfinished(turn)) return undefined;
  if (asked.seq > turn.changedSeq || (earlier !== undefined && asked.seq < earlier.changedSeq)) return undefined;
  return { turnId: turn.id, text: asked.text };
}

/**
 * The thread as one list: messages and tool calls in the order they happened, then whatever the
 * running turn has streamed that the journal does not hold yet.
 *
 * Messages carry a journal sequence number and tool calls a time, so the two are merged by time
 * and, within one instant, messages first in journal order: a tool call is made after the
 * message that asked for it.
 */
export function transcript(thread: CoordinatorThreadView, live?: LiveTurn): TranscriptEntry[] {
  const runs = runOfTurns(thread);
  const messages = thread.messages.map((m) => {
    const runId = m.role === "agent" && m.turnId !== undefined ? runs.get(m.turnId) : undefined;
    return {
      order: [m.at, 0, m.seq] as const,
      entry: {
        kind: "message",
        key: `m${m.seq}`,
        role: m.role,
        text: m.text,
        at: m.at,
        ...(runId === undefined ? {} : { runId }),
      } satisfies TranscriptEntry,
    };
  });
  const tools = thread.toolCalls.map((call, index) => ({
    order: [call.calledAt, 1, index] as const,
    entry: {
      kind: "tool",
      key: `t${call.id}`,
      callId: call.id,
      tool: call.tool,
      refs: toolRefs([...call.refs, ...(call.result?.refs ?? [])]),
      state: call.result?.outcome ?? "running",
      at: call.calledAt,
    } satisfies TranscriptEntry,
  }));
  const notices = (thread.notifications ?? []).map((n) => ({
    order: [n.at, 2, n.seq] as const,
    entry: noticeEntry(n),
  }));
  // Where it ended, after everything it did: what it managed to say and call stays above it.
  const failed = thread.turns.filter(turnUnfinished).map((turn) => ({
    order: [turn.endedAt ?? turn.startedAt, 3, turn.changedSeq] as const,
    entry: {
      kind: "failed-turn",
      key: `f${turn.id}`,
      turnId: turn.id,
      text: turnFailedWords(turn),
      at: turn.endedAt ?? turn.startedAt,
    } satisfies TranscriptEntry,
  }));
  const entries: TranscriptEntry[] = [...messages, ...tools, ...notices, ...failed]
    .sort((a, b) => a.order[0].localeCompare(b.order[0]) || a.order[1] - b.order[1] || a.order[2] - b.order[2])
    .map((item) => item.entry);

  if (live === undefined || streamSettled(thread, live)) return entries;
  const recorded = new Set(thread.toolCalls.map((call) => call.id));
  for (const call of live.tools)
    if (!recorded.has(call.callId))
      entries.push({
        kind: "tool",
        key: `t${call.callId}`,
        callId: call.callId,
        tool: call.tool,
        refs: [],
        state: "running",
      });
  if (live.text !== "")
    entries.push({
      kind: "message",
      key: `live${live.turnId}`,
      role: "agent",
      text: live.text,
      at: "",
      streaming: true,
    });
  return entries;
}

/** A notification as the conversation draws it. Its link opens through the route table. */
function noticeEntry(n: CoordinatorNotificationView): TranscriptEntry {
  const link = n.link === undefined ? undefined : noticeLink(n.link);
  const runId = n.link?.kind === "run" ? n.link.id : n.link?.kind === "step" ? n.link.runId : undefined;
  return {
    kind: "notice",
    key: `n${n.seq}`,
    title: n.title,
    ...(n.body !== undefined ? { body: n.body } : {}),
    ...(link !== undefined ? { link } : {}),
    ...(runId !== undefined ? { runId } : {}),
    at: n.at,
  };
}

/** Where a notification's id-only link goes: a run, a step's run, or a workflow. */
export function noticeLink(link: NonNullable<CoordinatorNotificationView["link"]>): ToolRef {
  if (link.kind === "workflow") return { id: link.id, url: workflowUrl(link.id) };
  if (link.kind === "step") {
    const kind = kindOf(link.id);
    return {
      id: link.id,
      ...(kind !== undefined ? { kind } : {}),
      ...(link.runId !== undefined ? { url: runUrl(link.runId) } : {}),
    };
  }
  return toolRefs([link.id])[0]!;
}

/* ------------------------------------------------------------------ watches */

const CONDITION_WORDS: Record<CoordinatorWatchView["until"][number], string> = {
  finished: "finishes",
  "needs-attention": "needs attention",
  "step-change": "changes step",
};

/** "until it finishes or needs attention": what a watch waits for, in the order it was asked. */
export function untilWords(until: CoordinatorWatchView["until"]): string {
  const words = until.map((c) => CONDITION_WORDS[c]);
  const said = words.length > 1 ? `${words.slice(0, -1).join(", ")} or ${words.at(-1)}` : (words[0] ?? "");
  return `until it ${said}`;
}

const STATE_WORDS: Record<CoordinatorWatchState, string> = {
  armed: "Armed",
  fired: "Fired",
  withheld: "Withheld",
  expired: "Expired",
  cancelled: "Cancelled",
  ended: "Ended",
};

const FIRE_WORDS: Record<CoordinatorWatchView["fires"][number]["state"], string> = {
  waiting: "the coordinator is about to be told",
  told: "the coordinator was told",
  withheld: "kept from the coordinator",
  dropped: "not told: the watch ended first, or the coordinator could not be reached",
};

/** One watch as the thread view draws it: by its run and conditions, never by its id. */
export interface WatchRow {
  /** React's key only: never drawn. */
  key: string;
  /** What a cancel names. */
  watchId: string;
  run: ToolRef;
  until: string;
  state: CoordinatorWatchState;
  word: string;
  /** When the state began or ends: an armed watch's expiry, an ended one's end. */
  at: string;
  /** "until" for an armed watch, else what ended it. */
  atLabel: string;
  /** Why it ended, in a sentence, for every end but its own run's. */
  why?: string;
  /** Its fires in brief: how many, and what the last was and what came of it. */
  fires?: string;
  /** Whether a person may cancel it now. */
  cancellable: boolean;
  /**
   * The linked daemon its run is on (#1900), as the thread names it; absent for a run of this
   * daemon. Its run is then drawn without a link: the route table opens runs of this daemon only.
   */
  daemon?: string;
  /** A linked daemon's watch whose polls last found it unreachable: since when, and when last heard. */
  unreachable?: { since: string; lastHeardAt?: string };
}

function whyEnded(watch: CoordinatorWatchView): string | undefined {
  switch (watch.endReason) {
    case "off":
      return "The coordinator turned it off.";
    case "cancelled":
      return "You cancelled it.";
    case "stopped":
      return "Stopped with the coordinator.";
    case "thread-closed":
      return "Ended when the thread closed.";
    case "authority":
      return "Ended because the credential it was set under no longer holds; what it found was kept from the coordinator.";
    case "unreadable":
      return "Ended because you can no longer read the run; what it found was kept from the coordinator.";
    case "exhausted":
      return `Ended after firing its most times (${watch.maxFires}).`;
    case "run-finished":
      return watch.state === "ended" ? "The run finished without meeting what it waited for." : undefined;
    case "unreachable":
      return `Ended because ${watch.daemon ?? "its daemon"} could not be reached; nothing is known of the run since.`;
    case "link-changed":
      return `Ended because the link to ${watch.daemon ?? "its daemon"} changed; what it found was kept from the coordinator.`;
    case "relay-ended":
      return "Ended because the app relay it watched through ended; what it found was kept from the coordinator.";
    default:
      return undefined;
  }
}

/**
 * The thread's watches as rows (2.91): armed first, as the daemon orders them. A thread view from a
 * daemon before 2.91, or a thread with none, has none.
 */
export function watchRows(thread: Pick<CoordinatorThreadView, "watches" | "status">, canCancel: boolean): WatchRow[] {
  return (thread.watches ?? []).map((watch) => {
    const last = watch.fires.at(-1);
    const why = whyEnded(watch);
    const armed = watch.state === "armed";
    return {
      key: watch.id,
      watchId: watch.id,
      // A run on a linked daemon (#1900) is named, never opened here: this daemon has no such run.
      run: linkedRun(watch),
      until: untilWords(watch.until),
      state: watch.state,
      word: STATE_WORDS[watch.state],
      at: armed ? watch.expiresAt : (watch.endedAt ?? watch.expiresAt),
      atLabel: armed ? "until" : watch.state === "expired" && watch.endedAt === undefined ? "at" : "ended",
      ...(why !== undefined ? { why } : {}),
      ...(last !== undefined
        ? {
            fires:
              `${counted(watch.fireCount, "fire")}; last: ${last.event}` +
              `${last.detail !== undefined ? ` (${last.detail})` : ""}, ${FIRE_WORDS[last.state]}`,
          }
        : {}),
      cancellable: canCancel && armed && thread.status === "open",
      ...(watch.daemon !== undefined ? { daemon: watch.daemon } : {}),
      ...(watch.link !== undefined
        ? {
            unreachable: {
              since: watch.link.since,
              ...(watch.link.lastHeardAt !== undefined ? { lastHeardAt: watch.link.lastHeardAt } : {}),
            },
          }
        : {}),
    };
  });
}

/** A watch's run as a ref: on a linked daemon (#1900) with its kind but no route. */
function linkedRun(watch: CoordinatorWatchView): ToolRef {
  const ref = toolRefs([watch.runId])[0]!;
  if (watch.daemon === undefined) return ref;
  const { url: _url, ...named } = ref;
  return named;
}

/* ------------------------------------------------------------------ the host */

/** What the panel header needs of the focused connection to name the machine. */
export interface HostFacts {
  /** The focused machine's name on the Machines surface, when the app watches more than one. */
  fleetName?: string;
  /** An app-managed SSH profile's name. */
  profileName?: string;
  /** How the connection was made: `bundled` and `development` are this computer's daemon. */
  source?: string;
  url?: string;
}

/** Which machine hosts the coordinator: the focused daemon, by the name the app already uses. */
export function hostName(facts: HostFacts): string {
  if (facts.fleetName) return facts.fleetName;
  if (facts.profileName) return facts.profileName;
  if (facts.source === "bundled") return "This computer";
  if (facts.url) {
    try {
      return new URL(facts.url).host;
    } catch {
      return facts.url;
    }
  }
  return "The focused daemon";
}

/** One active mandate as the thread header shows it (#1894): what is left of it. */
export interface MandateLeft {
  id: string;
  /** The agent's words for the series: shown inert, as the coordinator's. */
  summary: string;
  /** "2 of 5 actions left". */
  left: string;
  expiresAt: string;
}

/**
 * The thread's mandates that still cover calls, with what is left of each, from the summary the
 * daemon sends (absent before 2.88, and when there are none).
 */
export function mandatesLeft(thread: Pick<CoordinatorThreadSummaryView, "mandates">): MandateLeft[] {
  return (thread.mandates ?? [])
    .filter((m) => m.state === "active" && m.remaining > 0)
    .map((m) => ({
      id: m.id,
      summary: m.summary,
      left: `${m.remaining} of ${m.maxActions} ${m.maxActions === 1 ? "action" : "actions"} left`,
      expiresAt: m.expiresAt,
    }));
}
