/**
 * The coordinator in the docked panel (#1883; incubating flag `coordinator`, ADR 0014): the focused
 * daemon's threads, one thread's conversation, and a composer.
 *
 * Where things are decided, so this file only draws:
 *
 * - `use-coordinator.ts` reads, listens and fences by connection;
 * - `coordinator-model.ts` orders the conversation and turns a tool call's ids into links.
 *
 * Four rules it keeps:
 *
 * - **Agent text is inert.** A message is a text node, `white-space: pre-wrap`, never markup:
 *   what the agent wrote is data, not instructions or HTML (protocol `CoordinatorMessageView`).
 * - **Streaming text is not a live region** (RULES.md rule 11). The conversation is a plain list;
 *   the host line repeats the connection's word without being a second indicator that would
 *   announce. The one thing in the panel that announces is an approval card (#1886), assertively,
 *   as a gate does, and only while Attention is not already announcing the same action.
 * - **Approval cards are inline where the coordinator proposed them** (#1886): after the tool row
 *   of the call that proposed the action, drawn from `coordinator.actions.list`'s arguments
 *   (`action-card.tsx`), with what the agent said in that turn beside it, labelled. A decided
 *   action is a line that says what it came to.
 * - **Ids go through `ObjectId`.** A thread is `⇄` and its tail; a run, a gate or a work item a
 *   tool call named is a link that opens through the route table.
 * - **Linked daemons are said as the daemon found them** (#1901): the thread header lists the daemons
 *   this person's coordinator can reach (`linked-daemons-model.ts`), reachable or not with when each
 *   was last heard, and a link the daemon refuses with its own sentence and nothing of the store
 *   behind it. A row's only control goes to Settings, to enroll it again; nothing here writes.
 * - **Watches and notifications are the thread's own** (#1895, protocol 2.91): the thread header
 *   lists its watches by run and condition, never by id, with where each stands and when
 *   (`watchRows`); an armed one can be cancelled, a person's act that confirms on its row (Keep
 *   first and focused, then ✕ Cancel watch, with what it does), offered only where the daemon lists
 *   the method. A `notify_user` notification is in the conversation where it was sent, the agent's
 *   words inert, labelled as the coordinator's; showing it marks it seen, so it no longer alerts.
 * - **Mandates are the person's to end** (#2348, protocol 2.88): each one that still covers calls is
 *   a row at the top of the thread, ended the way a watch is cancelled, and only where the daemon
 *   lists the method.
 * - **A turn that did not finish says so** (#2674): a row where it ended, with why, in the app's
 *   words. The last thing a person asked can be sent again from it, as a new message of theirs.
 * - **It says where it scrolls.** The panel's content is a split layout bounded to the dock: the
 *   thread list scrolls in list view, the conversation in thread view, and the composer stays put.
 *   The header's mandates, linked daemons and watches each keep to a share of it and scroll inside that.
 */
import {
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type FormEvent,
  type JSX,
} from "react";
import { CHROME_GLYPHS, CONNECTION_PRESENTATION } from "@orrery/design";
import {
  CoordinatorSendParamsSchema,
  type CoordinatorActionView,
  type CoordinatorThreadSummaryView,
  type CoordinatorThreadView,
} from "@orrery/protocol";

/** The longest message the daemon takes, read off the protocol's own schema. */
const MESSAGE_MAX = CoordinatorSendParamsSchema.shape.text.maxLength ?? undefined;
import { useConnection } from "../chrome/use-connection.js";
import { ArtifactLink, LinkedProse } from "../files/index.js";
import { Button, ObjectId, StateView, StatusChip, Text, Time, counted, textClass, useRowAsk } from "../ui/index.js";
import { MachineText } from "../ui/object-id.js";
import {
  agentAndModel,
  hostName,
  mandatesLeft,
  retryOffer,
  threadName,
  transcript,
  watchRows,
  type MandateLeft,
  type ToolRef,
  type ToolRowState,
  type TranscriptEntry,
  type WatchRow,
} from "./coordinator-model.js";
import type { CoordinatorNotices } from "./use-coordinator-notices.js";
import { useCoordinator, type Coordinator } from "./use-coordinator.js";
import { gateUrl, settingsUrl } from "../route-table.js";
import { ActionCard } from "./action-card.js";
import { actionOutcome, explanationOf, sameAction } from "./actions-model.js";
import { useCardFocus, type CardFocus } from "./use-card-focus.js";
import type { CoordinatorActions } from "./use-coordinator-actions.js";
import { stateConnection, linkedSummary, type LinkedDaemonRow } from "./linked-daemons-model.js";
import { useLinkedDaemons } from "./use-linked-daemons.js";
import "./coordinator.css";

export interface CoordinatorPanelProps {
  /** The thread on screen; undefined for the list. Held by the chrome so a link can choose it. */
  threadId: string | undefined;
  onSelect: (threadId: string | undefined) => void;
  /** Open an `orrery://` URL through the route table. */
  onOpen: (url: string) => void;
  /** The pending actions, read once for the chrome (#1886). Absent: no cards are drawn. */
  actions?: CoordinatorActions | undefined;
  /** Whether a card here announces: false while Attention, which announces it too, is on screen. */
  announceCards?: boolean;
  /** The coordinator's new notifications, read once for the chrome (#1895): a thread shown here is seen. */
  notices?: CoordinatorNotices | undefined;
}

export function CoordinatorPanel({
  threadId,
  onSelect,
  onOpen,
  actions,
  announceCards = true,
  notices,
}: CoordinatorPanelProps): JSX.Element {
  const coordinator = useCoordinator(threadId, onSelect);
  const connection = useConnection();
  const root = useRef<HTMLDivElement>(null);

  /* Focus that was inside the thread view when it went (Back, or a move to another daemon that
     let go of the thread) fell to the body with the element that held it. It lands on the list's
     row for the thread just left, or on the list's first control, never on the page body; focus a
     person put somewhere else stays there. */
  const shown = useRef(threadId);
  useLayoutEffect(() => {
    const left = shown.current;
    shown.current = threadId;
    if (left === undefined || threadId !== undefined) return;
    const active = document.activeElement;
    if (active !== null && active !== document.body && !root.current?.contains(active)) return;
    const row = root.current?.querySelector<HTMLElement>(`[data-thread-id="${CSS.escape(left)}"]`);
    (row ?? root.current?.querySelector<HTMLElement>("[data-coord-first]") ?? root.current)?.focus();
  });

  const back = useCallback(() => onSelect(undefined), [onSelect]);

  const open = useCallback(async () => {
    const id = await coordinator.open();
    if (id !== undefined) onSelect(id);
  }, [coordinator, onSelect]);

  return (
    <div className="orrery-coord" ref={root} tabIndex={-1} aria-label="Coordinator" role="region">
      <HostLine coordinator={coordinator} state={connection.state} />
      {connection.state !== "live" && coordinator.threads.phase !== "ready" ? (
        <StateView
          kind="disconnected"
          title="Not connected"
          body="The coordinator lives in the focused daemon. Its threads show here once it answers."
        />
      ) : coordinator.unavailable !== undefined ? (
        <StateView kind="empty" title="The coordinator is not available here" body={coordinator.unavailable} />
      ) : threadId === undefined ? (
        <ThreadList coordinator={coordinator} onSelect={onSelect} onNew={open} />
      ) : (
        <ThreadView
          coordinator={coordinator}
          onBack={back}
          onOpen={onOpen}
          actions={actions}
          announceCards={announceCards}
          notices={notices}
        />
      )}
    </div>
  );
}

/* ---------------------------------------------------------------- the header */

/** What answers here: the thread on screen's agent and model, or the agent a new thread would have. */
function hostAgentLine({ thread, threads }: Coordinator): string {
  if (thread.phase === "ready") {
    if (thread.thread.status === "closed") return "Closed thread, no agent answers";
    return agentAndModel(thread.thread.host, true);
  }
  return agentAndModel(threads.phase === "ready" ? threads.answers : undefined, false);
}

function HostLine({ coordinator, state }: { coordinator: Coordinator; state: keyof typeof CONNECTION_PRESENTATION }) {
  const name = hostName(coordinator.host);
  const presentation = CONNECTION_PRESENTATION[state];
  const agent = hostAgentLine(coordinator);
  return (
    <div className="orrery-coord__host">
      <Text style="label-strong" className="orrery-truncate" title={`Hosted by ${name}`}>
        {name}
      </Text>
      {/* The connection's glyph and word, not a second `ConnectionIndicator`: that one is a
          polite live region, and the status bar's is the one the spec allows. */}
      <span className={`orrery-conn orrery-conn--${state} ${textClass("mono-id")}`}>
        <span aria-hidden="true">{presentation.glyph}</span>
        <span>{presentation.word}</span>
      </span>
      {/* Rule 12: what the daemon does not say is said to be missing, never guessed. */}
      <Text style="caption" className="orrery-faint orrery-coord__agent" title={agent}>
        {agent}
      </Text>
    </div>
  );
}

/* ---------------------------------------------------------------- the list */

function ThreadList({
  coordinator,
  onSelect,
  onNew,
}: {
  coordinator: Coordinator;
  onSelect: (threadId: string) => void;
  onNew: () => Promise<void>;
}): JSX.Element {
  const { threads, support } = coordinator;
  const cannotOpen = support.open ? undefined : "This daemon does not open coordinator threads (read-only).";
  return (
    <>
      <div className="orrery-coord__bar">
        <Text style="label-strong">Threads</Text>
        {threads.phase === "ready" && (
          <Text style="caption" className="orrery-faint">
            {threads.total > threads.threads.length
              ? `${threads.threads.length} of ${counted(threads.total, "thread")}`
              : counted(threads.total, "thread")}
          </Text>
        )}
        <span className="orrery-spacer" />
        <Button
          size="sm"
          tone="primary"
          data-coord-first=""
          disabled={cannotOpen !== undefined || coordinator.busy}
          {...(cannotOpen !== undefined ? { disabledReason: cannotOpen } : {})}
          onClick={() => void onNew()}
        >
          New thread
        </Button>
      </div>
      {coordinator.report?.failed && (
        <Text style="caption" as="p" className="orrery-coord__report orrery-coord__report--failed">
          {coordinator.report.message}
        </Text>
      )}
      <div className="orrery-coord__scroll">
        {threads.phase === "loading" ? (
          <StateView kind="loading" title="Reading threads" />
        ) : threads.phase === "error" ? (
          <StateView kind="error" title="Could not read the threads" body={threads.message} />
        ) : threads.threads.length === 0 ? (
          <StateView
            kind="empty"
            title="No threads yet"
            body="Start one to ask the coordinator about the runs, plans and workflows on this daemon."
          />
        ) : (
          <ul className="orrery-coord__threads" aria-label="Threads">
            {threads.threads.map((thread) => (
              <li key={thread.id}>
                <ThreadRow thread={thread} onSelect={onSelect} />
              </li>
            ))}
          </ul>
        )}
      </div>
    </>
  );
}

function ThreadRow({
  thread,
  onSelect,
}: {
  thread: CoordinatorThreadSummaryView;
  onSelect: (threadId: string) => void;
}): JSX.Element {
  const facts = threadFacts(thread);
  return (
    <button
      type="button"
      className={`orrery-bare orrery-coord__thread ${textClass("label")}`}
      data-thread-id={thread.id}
      onClick={() => onSelect(thread.id)}
    >
      <ObjectId id={thread.id} name={threadName(thread)} className="orrery-coord__thread-name" />
      <span className={`orrery-coord__thread-meta ${textClass("caption")}`}>
        {facts !== "" && <span>{facts}</span>}
        <Time at={new Date(thread.updatedAt)} show="relative" />
      </span>
    </button>
  );
}

/** The words beside a thread: what is happening in it, never colour alone. */
function threadFacts(thread: CoordinatorThreadSummaryView): string {
  if (thread.status === "closed") return "closed";
  if (thread.pendingActions > 0) return `${thread.pendingActions} waiting`;
  if (thread.runningTurn !== undefined) return "answering";
  if (thread.watching !== undefined) return `watching ${counted(thread.watching, "run")}`;
  return "";
}

/* ---------------------------------------------------------------- one thread */

function ThreadView({
  coordinator,
  onBack,
  onOpen,
  actions,
  announceCards,
  notices,
}: {
  coordinator: Coordinator;
  onBack: () => void;
  onOpen: (url: string) => void;
  actions: CoordinatorActions | undefined;
  announceCards: boolean;
  notices: CoordinatorNotices | undefined;
}): JSX.Element {
  const { thread } = coordinator;
  /* A thread on screen is a thread seen: its notifications no longer alert (#1895). */
  const shownId = thread.phase === "ready" ? thread.thread.id : undefined;
  const lastNotice = thread.phase === "ready" ? thread.thread.notifications?.at(-1)?.seq : undefined;
  const markSeen = notices?.seen;
  useEffect(() => {
    if (shownId !== undefined && lastNotice !== undefined) markSeen?.(shownId, lastNotice);
  }, [shownId, lastNotice, markSeen]);
  return (
    <>
      <div className="orrery-coord__bar">
        <Button size="sm" tone="ghost" onClick={onBack} data-coord-back="">
          ← Threads
        </Button>
        {thread.phase === "ready" && (
          <>
            <ObjectId id={thread.thread.id} name={threadName(thread.thread)} className="orrery-coord__title" />
            {thread.thread.status === "closed" && (
              <Text style="caption" className="orrery-faint">
                closed
              </Text>
            )}
          </>
        )}
      </div>
      {thread.phase === "ready" && <MandatesSection coordinator={coordinator} thread={thread.thread} />}
      <LinkedDaemonsLine onOpen={onOpen} />
      {thread.phase === "ready" && <WatchesSection coordinator={coordinator} thread={thread.thread} onOpen={onOpen} />}
      {thread.phase === "ready" ? (
        <Conversation
          coordinator={coordinator}
          thread={thread.thread}
          onOpen={onOpen}
          actions={actions}
          announceCards={announceCards}
        />
      ) : (
        <div className="orrery-coord__scroll">
          {thread.phase === "missing" ? (
            <StateView
              kind="empty"
              title="No such thread on this daemon"
              body={`The focused daemon has no thread ${thread.threadId} of yours. It may belong to another daemon or another person.`}
            />
          ) : thread.phase === "error" ? (
            <StateView kind="error" title="Could not read the thread" body={thread.message} />
          ) : (
            <StateView kind="loading" title="Reading the thread" />
          )}
        </div>
      )}
    </>
  );
}

/**
 * The daemons this person's coordinator can reach (#1901), under the thread's bar. Not a live
 * region: a re-read that changes a row is not announced, as the host line's word is not.
 */
function LinkedDaemonsLine({ onOpen }: { onOpen: (url: string) => void }): JSX.Element | null {
  const { state, reload } = useLinkedDaemons();
  if (state.phase === "off") return null;
  if (state.phase === "ready" && state.rows.length === 0) return null;
  return (
    <section className="orrery-coord__linked" aria-label="Linked daemons">
      <div className="orrery-coord__linked-bar">
        <Text style="caption" className="orrery-faint">
          {state.phase === "loading"
            ? "Checking linked daemons…"
            : state.phase === "error"
              ? `Could not read the linked daemons: ${state.message}`
              : linkedSummary(state.rows)}
        </Text>
        {state.phase === "ready" && state.failed !== undefined && (
          <Text style="caption" className="orrery-coord__report--failed">
            {`Could not check again: ${state.failed}`}
          </Text>
        )}
        <span className="orrery-spacer" />
        {state.phase !== "loading" && (
          <Button size="sm" tone="ghost" onClick={reload}>
            Check again
          </Button>
        )}
      </div>
      {state.phase === "ready" && (
        <ul className="orrery-coord__linked-list">
          {state.rows.map((row) => (
            <li key={row.id} className="orrery-coord__linked-row" data-linked-daemon={row.id}>
              <LinkedDaemonItem row={row} onOpen={onOpen} />
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}

function LinkedDaemonItem({ row, onOpen }: { row: LinkedDaemonRow; onOpen: (url: string) => void }): JSX.Element {
  const conn = stateConnection(row.state);
  return (
    <>
      <span className={`orrery-conn orrery-conn--${conn} ${textClass("mono-id")}`}>
        <span aria-hidden="true">{CONNECTION_PRESENTATION[conn].glyph}</span>
        <span>{row.state}</span>
      </span>
      <Text style="label" className="orrery-truncate" title={row.name}>
        {row.name}
      </Text>
      <Text style="caption" className="orrery-faint">
        {row.whileAppOpen ? `${row.link}, only while it is open` : row.link}
      </Text>
      {row.state !== "refused" && (
        <Text style="caption" className="orrery-faint">
          {row.lastHeardAt !== undefined ? (
            <>
              {row.state === "reachable" ? "heard " : "last heard "}
              <Time at={new Date(row.lastHeardAt)} show="relative" />
            </>
          ) : (
            "never heard"
          )}
          {row.checkedAt !== undefined && (
            <>
              {" · checked "}
              <Time at={new Date(row.checkedAt)} show="relative" />
            </>
          )}
        </Text>
      )}
      {row.problem !== undefined && (
        <Text style="caption" as="p" className="orrery-coord__linked-problem">
          {row.problem}
        </Text>
      )}
      {row.enrollAgain && (
        <Button size="sm" onClick={() => onOpen(settingsUrl())}>
          Enroll again in Settings
        </Button>
      )}
    </>
  );
}

/**
 * The thread's watches (#1895, 2.91), under the linked daemons: one row each, by its run and what it
 * waits for, with where it stands and when. Not a live region: a watch that fires is said in the
 * conversation by the turn it starts.
 */
function WatchesSection({
  coordinator,
  thread,
  onOpen,
}: {
  coordinator: Coordinator;
  thread: CoordinatorThreadView;
  onOpen: (url: string) => void;
}): JSX.Element | null {
  const rows = watchRows(thread, coordinator.support.cancelWatch);
  const [armed, setArmed] = useState<string | undefined>(undefined);
  const region = useRef<HTMLElement>(null);
  if (rows.length === 0) return null;
  const watching = rows.filter((r) => r.state === "armed").length;
  return (
    <section className="orrery-coord__watches" aria-label="Watches" ref={region} tabIndex={-1}>
      <Text style="caption" className="orrery-faint">
        {watching > 0
          ? `Watching ${counted(watching, "run")}${rows.length > watching ? `; ${rows.length - watching} ended` : ""}`
          : `${counted(rows.length, "watch", "watches")}, none armed`}
      </Text>
      <ul className="orrery-coord__watch-list">
        {rows.map((row) => (
          <WatchItem
            key={row.key}
            row={row}
            onOpen={onOpen}
            asking={armed === row.watchId && row.cancellable}
            onArm={() => setArmed(row.watchId)}
            onDisarm={() => setArmed((was) => (was === row.watchId ? undefined : was))}
            onCancel={() => {
              setArmed(undefined);
              coordinator.cancelWatch(row.watchId);
              // The row's controls go with the cancel: focus stays in the section, never on the body.
              region.current?.focus();
            }}
          />
        ))}
      </ul>
    </section>
  );
}

/**
 * The thread's mandates that still cover calls (#1894, 2.88), first under the bar: one row each,
 * with the coordinator's words for the series, what is left of it and until when. The owner may end
 * one here (#2348). Not a live region: a covered action is said in the conversation.
 */
function MandatesSection({
  coordinator,
  thread,
}: {
  coordinator: Coordinator;
  thread: CoordinatorThreadView;
}): JSX.Element | null {
  const rows = mandatesLeft(thread);
  const [armed, setArmed] = useState<string | undefined>(undefined);
  const region = useRef<HTMLElement>(null);
  if (rows.length === 0) return null;
  const canEnd = coordinator.support.endMandate && thread.status === "open";
  return (
    <section className="orrery-coord__watches" aria-label="Mandates" ref={region}>
      <Text style="caption" className="orrery-faint">
        {`${counted(rows.length, "mandate")}: what ${rows.length === 1 ? "it covers" : "they cover"} runs without a card`}
      </Text>
      <ul className="orrery-coord__watch-list">
        {rows.map((row) => (
          <MandateItem
            key={row.id}
            row={row}
            canEnd={canEnd}
            asking={canEnd && armed === row.id}
            onArm={() => setArmed(row.id)}
            onDisarm={() => setArmed((was) => (was === row.id ? undefined : was))}
            onEnd={() => {
              setArmed(undefined);
              coordinator.endMandate(row.id);
              // The row goes with the mandate, and the section with the last one: focus goes to the
              // conversation, never to the body.
              region.current
                ?.closest(".orrery-coord")
                ?.querySelector<HTMLElement>(".orrery-coord__transcript")
                ?.focus();
            }}
          />
        ))}
      </ul>
    </section>
  );
}

/** One mandate. End asks in place first (Keep focused, then ✕ End mandate, with what it does). */
function MandateItem({
  row,
  canEnd,
  asking,
  onArm,
  onDisarm,
  onEnd,
}: {
  row: MandateLeft;
  canEnd: boolean;
  asking: boolean;
  onArm: () => void;
  onDisarm: () => void;
  onEnd: () => void;
}): JSX.Element {
  const consequence = useId();
  const { element, disarm, onBlur } = useRowAsk("mandate", asking, onDisarm);
  return (
    <li
      ref={element}
      className={`orrery-coord__watch${asking ? " orrery-coord__watch--armed" : ""}`}
      data-mandate-id={row.id}
      onBlur={onBlur}
    >
      <Text style="caption">{`The coordinator's words: ${row.summary}`}</Text>
      <Text style="caption" className="orrery-faint">
        {`${row.left}, expires `}
        <Time at={new Date(row.expiresAt)} show="relative" />
      </Text>
      {canEnd &&
        (asking ? (
          <span
            role="group"
            className="orrery-coord__watch-ask"
            aria-label="End this mandate?"
            aria-describedby={consequence}
          >
            <Button size="sm" data-row-keep="" onClick={() => disarm(true)}>
              Keep
            </Button>
            <Button size="sm" tone="danger" aria-describedby={consequence} onClick={onEnd}>
              <span aria-hidden="true">{CHROME_GLYPHS.danger}</span> End mandate
            </Button>
          </span>
        ) : (
          <Button size="sm" tone="ghost" data-row-ask="" onClick={onArm}>
            End
          </Button>
        ))}
      {asking && (
        <Text style="caption" as="p" id={consequence} className="orrery-coord__watch-note">
          Ends only this mandate. Another mandate can still cover the same actions without a card. An action this one
          already approved is not undone.
        </Text>
      )}
    </li>
  );
}

/**
 * One watch. An armed watch offers Cancel; pressed, the row asks in place (Keep first and focused,
 * then ✕ Cancel watch, described by what it does), and `Esc`, Keep or focus leaving the row withdraws
 * the question. Nothing is sent until the danger button is pressed.
 */
function WatchItem({
  row,
  onOpen,
  asking,
  onArm,
  onDisarm,
  onCancel,
}: {
  row: WatchRow;
  onOpen: (url: string) => void;
  asking: boolean;
  onArm: () => void;
  onDisarm: () => void;
  onCancel: () => void;
}): JSX.Element {
  const consequence = useId();
  const { element, disarm, onBlur } = useRowAsk("watch", asking, onDisarm);
  return (
    <li
      ref={element}
      className={`orrery-coord__watch${asking ? " orrery-coord__watch--armed" : ""}`}
      data-watch-state={row.state}
      onBlur={onBlur}
    >
      <Ref target={row.run} onOpen={onOpen} />
      {row.daemon !== undefined && (
        <Text style="caption" className="orrery-truncate" title={row.daemon} data-watch-daemon={row.daemon}>
          {`on ${row.daemon}`}
        </Text>
      )}
      <Text style="caption">{row.until}</Text>
      <Text style="label-strong">{row.word}</Text>
      <Text style="caption" className="orrery-faint">
        {`${row.atLabel} `}
        <Time at={new Date(row.at)} show="relative" />
      </Text>
      {row.cancellable &&
        (asking ? (
          <span
            role="group"
            className="orrery-coord__watch-ask"
            aria-label="Cancel this watch?"
            aria-describedby={consequence}
          >
            <Button size="sm" data-row-keep="" onClick={() => disarm(true)}>
              Keep
            </Button>
            <Button size="sm" tone="danger" aria-describedby={consequence} onClick={onCancel}>
              <span aria-hidden="true">{CHROME_GLYPHS.danger}</span> Cancel watch
            </Button>
          </span>
        ) : (
          <Button size="sm" tone="ghost" data-row-ask="" onClick={onArm}>
            Cancel
          </Button>
        ))}
      {asking ? (
        <Text style="caption" as="p" id={consequence} className="orrery-coord__watch-note">
          The coordinator will not be woken when this run moves. Only the coordinator can set a watch again.
        </Text>
      ) : (
        <>
          {row.why !== undefined && (
            <Text style="caption" as="p" className="orrery-coord__watch-note">
              {row.why}
            </Text>
          )}
          {row.state === "armed" && row.unreachable !== undefined && (
            <Text style="caption" as="p" className="orrery-coord__watch-note" data-watch-unreachable="">
              {`${row.daemon ?? "Its daemon"} cannot be reached; `}
              {row.unreachable.lastHeardAt !== undefined ? (
                <>
                  {"last heard "}
                  <Time at={new Date(row.unreachable.lastHeardAt)} show="relative" />
                </>
              ) : (
                "not heard since this daemon started"
              )}
              {". Nothing is known of the run since."}
            </Text>
          )}
          {row.fires !== undefined && (
            <Text style="caption" as="p" className="orrery-coord__watch-note orrery-faint">
              {row.fires}
            </Text>
          )}
        </>
      )}
    </li>
  );
}

function Conversation({
  coordinator,
  thread,
  onOpen,
  actions,
  announceCards,
}: {
  coordinator: Coordinator;
  thread: CoordinatorThreadView;
  onOpen: (url: string) => void;
  actions: CoordinatorActions | undefined;
  announceCards: boolean;
}): JSX.Element {
  const entries = transcript(thread, coordinator.live);
  // Only over the whole thread as it is now: a part of it may end before a message that came since.
  const retry = coordinator.cannotSend === undefined && coordinator.caughtUp ? retryOffer(thread) : undefined;
  const scroller = useRef<HTMLElement>(null);
  /* The cards this thread draws, in conversation order: a decided one's focus goes to its
     neighbour, or to the conversation when none is left. */
  const byCall = new Map<string, CoordinatorActionView[]>();
  for (const action of thread.actions) byCall.set(action.callId, [...(byCall.get(action.callId) ?? []), action]);
  const cardIds = thread.actions
    .filter((a) => a.status === "proposed" && actions?.pending.some((p) => p.id === a.id))
    .map((a) => a.id);
  const focus = useCardFocus(cardIds, scroller);
  /* Follow the end while the person is at it; leave them where they are once they scroll up to
     read. Measured before each render that changes what is shown, applied after it. */
  const atEnd = useRef(true);
  const onScroll = useCallback(() => {
    const box = scroller.current;
    if (box) atEnd.current = box.scrollHeight - box.scrollTop - box.clientHeight < box.clientHeight / 4;
  }, []);
  const last = entries.at(-1);
  const signature = `${entries.length}:${last?.kind === "message" ? last.text.length : ""}`;
  useLayoutEffect(() => {
    const box = scroller.current;
    if (box && atEnd.current) box.scrollTop = box.scrollHeight;
  }, [signature]);

  return (
    <>
      <section
        className="orrery-coord__transcript"
        aria-label="Conversation"
        ref={scroller}
        onScroll={onScroll}
        // A scroll region a keyboard can reach: it holds prose, not controls only.
        tabIndex={0}
      >
        {entries.length === 0 ? (
          <Text style="label" as="p" className="orrery-faint orrery-coord__empty">
            No messages yet. Ask about a run, a plan or a workflow on this daemon.
          </Text>
        ) : (
          <ol className="orrery-coord__entries">
            {entries.flatMap((entry) => {
              if (entry.kind === "failed-turn")
                return [
                  <FailedTurn
                    key={entry.key}
                    entry={entry}
                    busy={coordinator.busy}
                    onRetry={
                      retry?.turnId === entry.turnId
                        ? () => {
                            // The button goes once the message is sent: focus stays in the conversation.
                            scroller.current?.focus();
                            void coordinator.send(retry.text);
                          }
                        : undefined
                    }
                  />,
                ];
              const drawn = <Entry key={entry.key} entry={entry} onOpen={onOpen} />;
              const proposed = entry.kind === "tool" ? byCall.get(entry.callId) : undefined;
              if (!proposed || !actions) return [drawn];
              return [
                drawn,
                ...proposed.map((view) => (
                  <InlineAction
                    key={`a${view.id}`}
                    view={view}
                    thread={thread}
                    actions={actions}
                    announce={announceCards}
                    focus={focus}
                    onOpen={onOpen}
                  />
                )),
              ];
            })}
          </ol>
        )}
      </section>
      <Composer coordinator={coordinator} thread={thread} />
    </>
  );
}

/**
 * One action where the coordinator proposed it: a card while it waits and the daemon has listed
 * its arguments, else a line that says where it stands.
 */
function InlineAction({
  view,
  thread,
  actions,
  announce,
  focus,
  onOpen,
}: {
  view: CoordinatorActionView;
  thread: CoordinatorThreadView;
  actions: CoordinatorActions;
  announce: boolean;
  focus: CardFocus;
  onOpen: (url: string) => void;
}): JSX.Element {
  const detail = view.status === "proposed" ? actions.pending.find((p) => p.id === view.id) : undefined;
  if (detail !== undefined) {
    const report = actions.report?.actionId === view.id && actions.report.failed ? actions.report.message : undefined;
    return (
      <li className="orrery-coord__action">
        <ActionCard
          action={detail}
          announce={announce}
          explanation={explanationOf(thread, view.callId)}
          mismatch={!sameAction(view, detail)}
          cannotDecide={actions.cannotDecide}
          pending={actions.inFlight.has(view.id)}
          outcome={report}
          onDecide={actions.decide}
          onOpenInput={(inputId) => onOpen(gateUrl(inputId))}
          focus={focus}
        />
      </li>
    );
  }
  const settled = actions.decided.get(view.id) ?? view;
  const words =
    settled.status !== "proposed"
      ? actionOutcome(settled)
      : actions.state.phase === "loading"
        ? "Waiting for a decision. Reading what it would do."
        : actions.state.phase === "error"
          ? `Waiting for a decision. Could not read what it would do: ${actions.state.message}`
          : "Waiting for a decision.";
  return (
    <li className={`orrery-coord__action orrery-coord__action--line ${textClass("caption")}`}>
      <span className="orrery-faint">Coordinator action · </span>
      <span>{words}</span>
    </li>
  );
}

/** A turn that did not finish (#2674). Not a live region, as nothing in the conversation is. */
function FailedTurn({
  entry,
  busy,
  onRetry,
}: {
  entry: Extract<TranscriptEntry, { kind: "failed-turn" }>;
  busy: boolean;
  onRetry: (() => void) | undefined;
}): JSX.Element {
  return (
    <li className="orrery-coord__failed" data-failed-turn={entry.turnId}>
      <span className={`orrery-coord__who ${textClass("caption")}`}>
        <StatusChip status="failed" />
        <Time at={new Date(entry.at)} show="absolute" />
      </span>
      <Text style="body" as="p" className="orrery-coord__text">
        {entry.text}
      </Text>
      {onRetry !== undefined && (
        <>
          <Text style="caption" as="p">
            Send again sends your last message as a new one. Whatever the coordinator already did stays done.
          </Text>
          <Button size="sm" disabled={busy} {...(busy ? { disabledReason: "Sending." } : {})} onClick={onRetry}>
            Send again
          </Button>
        </>
      )}
    </li>
  );
}

function Entry({
  entry,
  onOpen,
}: {
  entry: Exclude<TranscriptEntry, { kind: "failed-turn" }>;
  onOpen: (url: string) => void;
}): JSX.Element {
  if (entry.kind === "tool") return <ToolRow entry={entry} onOpen={onOpen} />;
  if (entry.kind === "notice")
    return (
      <li className="orrery-coord__msg orrery-coord__msg--agent orrery-coord__msg--notice">
        <span className={`orrery-coord__who ${textClass("caption")}`}>
          <span>Coordinator · notification</span>
          <Time at={new Date(entry.at)} show="absolute" />
          {entry.link !== undefined && <Ref target={entry.link} onOpen={onOpen} />}
        </span>
        {/* Text nodes, never markup: the agent's words are data. */}
        <p className={`orrery-coord__text ${textClass("body-strong")}`}>{entry.title}</p>
        {entry.body !== undefined && (
          <p className={`orrery-coord__text ${textClass("body")}`}>
            <Words text={entry.body} runId={entry.runId} />
          </p>
        )}
      </li>
    );
  const person = entry.role === "user";
  return (
    <li
      className={`orrery-coord__msg orrery-coord__msg--${entry.role}`}
      data-streaming={entry.streaming ? "" : undefined}
    >
      <span className={`orrery-coord__who ${textClass("caption")}`}>
        <span>{person ? "You" : "Coordinator"}</span>
        {entry.at !== "" && <Time at={new Date(entry.at)} show="absolute" />}
        {entry.streaming && <span>writing…</span>}
      </span>
      {/* Text nodes, never markup: agent text is data. */}
      <p className={`orrery-coord__text ${textClass("body")}`}>
        <Words text={entry.text} runId={entry.runId} />
      </p>
    </li>
  );
}

/** What the coordinator wrote, with the paths of the run it is about as links (#2541), which say so. */
function Words({ text, runId }: { text: string; runId: string | undefined }): JSX.Element {
  const place = useMemo(() => (runId === undefined ? undefined : { runId }), [runId]);
  return (
    <LinkedProse text={text} place={place} {...(runId === undefined ? {} : { hint: `Open this file of ${runId}` })} />
  );
}

const TOOL_WORD: Record<ToolRowState, string> = {
  running: "running",
  ok: "done",
  error: "failed",
  denied: "denied",
  waiting: "waiting for approval",
};
const TOOL_CLASS: Record<ToolRowState, string> = {
  running: "orrery-tool--pending",
  ok: "",
  error: "orrery-tool--failed",
  denied: "orrery-tool--failed",
  waiting: "orrery-tool--awaiting",
};

function ToolRow({
  entry,
  onOpen,
}: {
  entry: Extract<TranscriptEntry, { kind: "tool" }>;
  onOpen: (url: string) => void;
}): JSX.Element {
  return (
    <li className={["orrery-tool", "orrery-coord__tool", TOOL_CLASS[entry.state]].filter(Boolean).join(" ")}>
      <div className="orrery-tool__head">
        <span className={`orrery-tool__name ${textClass("mono-strong")}`}>{entry.tool}</span>
        <span className={`orrery-tool__arg orrery-coord__refs ${textClass("mono-id")}`}>
          {entry.refs.map((ref) => (
            <Ref key={ref.id} target={ref} onOpen={onOpen} />
          ))}
        </span>
        <span className={`orrery-tool__meta ${textClass("caption")}`}>{TOOL_WORD[entry.state]}</span>
      </div>
    </li>
  );
}

function Ref({ target, onOpen }: { target: ToolRef; onOpen: (url: string) => void }): JSX.Element {
  if (target.artifact)
    return (
      <span className="orrery-coord__ref">
        <ArtifactLink artifactId={target.id}>
          <MachineText text={target.id} />
        </ArtifactLink>
      </span>
    );
  const drawn =
    target.kind !== undefined ? <ObjectId id={target.id} kind={target.kind} /> : <MachineText text={target.id} />;
  if (target.url === undefined) return <span className="orrery-coord__ref">{drawn}</span>;
  const url = target.url;
  return (
    <button
      type="button"
      className={`orrery-bare orrery-coord__ref orrery-coord__ref--link ${textClass("mono-id")}`}
      onClick={() => onOpen(url)}
    >
      {drawn}
    </button>
  );
}

function Composer({ coordinator, thread }: { coordinator: Coordinator; thread: CoordinatorThreadView }): JSX.Element {
  const [text, setText] = useState("");
  const field = useRef<HTMLTextAreaElement>(null);
  // A thread just opened or chosen: the person came here to write in it.
  useEffect(() => {
    field.current?.focus();
  }, [thread.id]);

  if (thread.status === "closed")
    return (
      <div className="orrery-coord__composer">
        <Text style="caption" as="p" className="orrery-faint">
          This thread is closed. It stays readable; start a new thread to go on.
        </Text>
      </div>
    );

  const reason = coordinator.cannotSend;
  const empty = text.trim() === "";
  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (empty || coordinator.busy || reason !== undefined) return;
    void coordinator.send(text.trim()).then((sent) => {
      if (sent) setText("");
      field.current?.focus();
    });
  };
  const running = thread.runningTurn !== undefined;

  return (
    <form className="orrery-coord__composer" onSubmit={submit}>
      <label className="orrery-visually-hidden" htmlFor="orrery-coord-message">
        Message the coordinator
      </label>
      <textarea
        id="orrery-coord-message"
        ref={field}
        className={`orrery-input orrery-coord__field ${textClass("body")}`}
        rows={3}
        {...(MESSAGE_MAX !== undefined && MESSAGE_MAX !== null ? { maxLength: MESSAGE_MAX } : {})}
        placeholder="Ask the coordinator"
        value={text}
        disabled={reason !== undefined}
        {...(reason !== undefined ? { title: reason } : {})}
        onChange={(event) => setText(event.target.value)}
      />
      <div className="orrery-coord__actions">
        {coordinator.report && (
          <Text
            style="caption"
            className={`orrery-truncate orrery-coord__report${coordinator.report.failed ? " orrery-coord__report--failed" : ""}`}
            title={coordinator.report.message}
          >
            {coordinator.report.message}
          </Text>
        )}
        <span className="orrery-spacer" />
        {running && coordinator.support.cancel && (
          <Button size="sm" type="button" onClick={coordinator.cancel}>
            Stop
          </Button>
        )}
        <Button
          size="sm"
          tone="primary"
          type="submit"
          disabled={empty || coordinator.busy || reason !== undefined}
          {...(reason !== undefined
            ? { disabledReason: reason }
            : empty
              ? { disabledReason: "Write a message first." }
              : {})}
        >
          Send
        </Button>
      </div>
    </form>
  );
}
