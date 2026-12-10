/**
 * The coordinator in the docked panel (#1883; incubating flag `coordinator`, ADR 0013): the focused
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
 *   nothing in this panel has `aria-live`, and the host line repeats the connection's word without
 *   being a second indicator that would announce.
 * - **Ids go through `ObjectId`.** A thread is `⇄` and its tail; a run, a gate or a work item a
 *   tool call named is a link that opens through the route table.
 * - **It says where it scrolls.** The panel's content is a split layout bounded to the dock: the
 *   thread list scrolls in list view, the conversation in thread view, and the composer stays put.
 */
import { useCallback, useEffect, useLayoutEffect, useRef, useState, type FormEvent, type JSX } from "react";
import { CONNECTION_PRESENTATION } from "@orrery/design";
import {
  CoordinatorSendParamsSchema,
  type CoordinatorThreadSummaryView,
  type CoordinatorThreadView,
} from "@orrery/protocol";

/** The longest message the daemon takes, read off the protocol's own schema. */
const MESSAGE_MAX = CoordinatorSendParamsSchema.shape.text.maxLength ?? undefined;
import { useConnection } from "../chrome/use-connection.js";
import { Button, ObjectId, StateView, Text, Time, counted, textClass } from "../ui/index.js";
import { MachineText } from "../ui/object-id.js";
import {
  hostName,
  threadName,
  transcript,
  type ToolRef,
  type ToolRowState,
  type TranscriptEntry,
} from "./coordinator-model.js";
import { useCoordinator, type Coordinator } from "./use-coordinator.js";
import "./coordinator.css";

export interface CoordinatorPanelProps {
  /** The thread on screen; undefined for the list. Held by the chrome so a link can choose it. */
  threadId: string | undefined;
  onSelect: (threadId: string | undefined) => void;
  /** Open an `orrery://` URL through the route table. */
  onOpen: (url: string) => void;
}

export function CoordinatorPanel({ threadId, onSelect, onOpen }: CoordinatorPanelProps): JSX.Element {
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
        <ThreadView coordinator={coordinator} onBack={back} onOpen={onOpen} />
      )}
    </div>
  );
}

/* ---------------------------------------------------------------- the header */

function HostLine({ coordinator, state }: { coordinator: Coordinator; state: keyof typeof CONNECTION_PRESENTATION }) {
  const name = hostName(coordinator.host);
  const presentation = CONNECTION_PRESENTATION[state];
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
      {/* Rule 12: the wire does not say which agent and model answer yet, so this says so. */}
      <Text style="caption" className="orrery-faint orrery-coord__agent">
        Host agent and model not reported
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
  return "";
}

/* ---------------------------------------------------------------- one thread */

function ThreadView({
  coordinator,
  onBack,
  onOpen,
}: {
  coordinator: Coordinator;
  onBack: () => void;
  onOpen: (url: string) => void;
}): JSX.Element {
  const { thread } = coordinator;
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
      {thread.phase === "ready" ? (
        <Conversation coordinator={coordinator} thread={thread.thread} onOpen={onOpen} />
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

function Conversation({
  coordinator,
  thread,
  onOpen,
}: {
  coordinator: Coordinator;
  thread: CoordinatorThreadView;
  onOpen: (url: string) => void;
}): JSX.Element {
  const entries = transcript(thread, coordinator.live);
  const scroller = useRef<HTMLElement>(null);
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
            {entries.map((entry) => (
              <Entry key={entry.key} entry={entry} onOpen={onOpen} />
            ))}
          </ol>
        )}
      </section>
      <Composer coordinator={coordinator} thread={thread} />
    </>
  );
}

function Entry({ entry, onOpen }: { entry: TranscriptEntry; onOpen: (url: string) => void }): JSX.Element {
  if (entry.kind === "tool") return <ToolRow entry={entry} onOpen={onOpen} />;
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
      {/* A text node, never markup: agent text is data. */}
      <p className={`orrery-coord__text ${textClass("body")}`}>{entry.text}</p>
    </li>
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
