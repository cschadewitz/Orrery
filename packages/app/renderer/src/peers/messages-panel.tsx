/**
 * The Messages tab of the docked panel on Runs (#377, experimental flag `peer-collaboration`):
 * who is in the run's peer groups, the messages between them, and one message opened in place.
 *
 * Three rules from docs/peer-collaboration.md that this tab keeps:
 *
 * - **It is a view of what Orrery observed.** A delivery state is receipt, never agreement,
 *   and a body is something another agent wrote. The body is framed as that every time it
 *   is shown, and the tab offers nothing that acts on what a body says.
 * - **Unknown is not zero.** A queue the daemon cannot see says so (`queueText`).
 * - **Hidden equals missing.** A run this credential cannot read gets the same sentence as
 *   one that does not exist (`readFailure`).
 *
 * The list is a `VirtualList` in its own scope, `peer-messages`, because the Runs surface
 * already holds `list`, `run-tree` and `stream` beside it. `Enter` opens the selected
 * message; the "Open message" button above the list is the same act for a pointer. The
 * message opens in place of the list rather than under it, so the dock never holds two
 * scrollers, and "Back to messages" returns to the row it was opened from.
 *
 * New messages arriving while the tab is mounted are said once in the app's live region
 * ("2 new peer messages"); the first read is not news and is not announced.
 */
import { useCallback, useEffect, useMemo, useRef, useState, type JSX } from "react";
import { PEER_DELIVERY_PRESENTATION, PEER_PRESENCE_PRESENTATION } from "@orrery/design";
import {
  PEERS_MESSAGES_CANCEL_METHOD,
  type PeerMessageSummaryView,
  type PeerParticipantView,
  type ProtocolError,
} from "@orrery/protocol";
import { useAnnounce } from "../a11y/announce-context.js";
import { useConnection, useMethodPresent, useWritability } from "../chrome/use-connection.js";
import { ArtifactLink, LinkedProse, type RunPlace } from "../files/index.js";
import { useKeyboard } from "../keyboard-context.js";
import { VirtualList, type VirtualListHandle } from "../list/virtual-list.js";
import { Button, ObjectId, StateView, Text, Time, counted, textClass } from "../ui/index.js";
import {
  cancelFailure,
  cancellable,
  deliveryReason,
  kindText,
  labeller,
  modeText,
  queueText,
  readFailure,
  routeText,
  rowState,
  statesText,
} from "./peers-model.js";
import { unanswered, usePeerMessage, usePeerMessages, usePeerParticipants } from "./use-peers.js";
import "./peers.css";

export interface MessagesPanelProps {
  runId: string;
  /** The run's workspace, once it is known. */
  root?: string | undefined;
  /** Only this participant's messages, when set. */
  participantId: string | undefined;
  onFilter: (participantId: string | undefined) => void;
}

/** A row's DOM id: `aria-activedescendant` names it. */
export const messageRowId = (messageId: string): string => `peer-message-${messageId}`;

export function MessagesPanel({ runId, root, participantId, onFilter }: MessagesPanelProps): JSX.Element {
  const connection = useConnection();
  const live = connection.state === "live";
  const participants = usePeerParticipants(runId, true);
  // How many pages this list asks for: one for each run and filter, until "Show more" asks for the next.
  // Every change of run or filter starts again at one page, coming back to a list included: the
  // count is reset in the render that sees the change, so A expanded, then B, then A shows one page.
  const listKey = `${runId}\u0000${participantId ?? ""}`;
  const [asked, setAsked] = useState<{ key: string; pages: number }>({ key: listKey, pages: 1 });
  if (asked.key !== listKey) setAsked({ key: listKey, pages: 1 });
  const pages = asked.key === listKey ? asked.pages : 1;
  const messages = usePeerMessages(runId, participantId, true, pages);
  const [openId, setOpenId] = useState<string | undefined>(undefined);
  const name = useMemo(() => labeller(participants.participants), [participants.participants]);

  // A different run or filter is a different list: nothing from the last one stays open.
  useEffect(() => setOpenId(undefined), [runId, participantId]);

  useNewMessageAnnouncement(messages.loading, messages.messages, messages.pages);

  if (participants.error ?? messages.error) {
    const { title, body } = readFailure((participants.error ?? messages.error)!);
    return <StateView kind="error" title={title} body={body} />;
  }
  if (participants.loading) return <StateView kind="loading" title="Loading peer messages" />;

  if (openId !== undefined) {
    return (
      <MessageDetail
        runId={runId}
        root={root}
        messageId={openId}
        participants={participants.participants}
        name={name}
        live={live}
        onBack={() => setOpenId(undefined)}
      />
    );
  }

  return (
    <div className="orrery-peers">
      {!live && participants.observedAt !== undefined && (
        <Text style="caption" as="div" className="orrery-peers__stale">
          {"Not live. As of "}
          <Time at={new Date(participants.observedAt)} show="absolute" />
        </Text>
      )}
      <Participants list={participants.participants} selected={participantId} onFilter={onFilter} />
      {/* A new filter reads its own page: the chips stay, so the one just pressed keeps focus. */}
      {messages.loading ? (
        <StateView kind="loading" title="Loading peer messages" />
      ) : (
        <MessageList
          messages={messages.messages}
          more={messages.more}
          readingMore={messages.pages < pages}
          onMore={() => setAsked({ key: listKey, pages: messages.pages + 1 })}
          filtered={participantId !== undefined}
          name={name}
          live={live}
          onOpen={setOpenId}
        />
      )}
    </div>
  );
}

/* ---------- who is in the groups ---------- */

function Participants({
  list,
  selected,
  onFilter,
}: {
  list: readonly PeerParticipantView[];
  selected: string | undefined;
  onFilter: (participantId: string | undefined) => void;
}): JSX.Element {
  if (list.length === 0) {
    return (
      <Text style="caption" as="p" className="orrery-peers__none">
        No step in this run has joined a peer group.
      </Text>
    );
  }
  return (
    <div className="orrery-peers__participants" role="group" aria-label="Show the messages of one participant">
      {list.map((participant) => {
        const presence = PEER_PRESENCE_PRESENTATION[participant.presence];
        const pressed = participant.participantId === selected;
        const facts = [
          presence.word,
          modeText(participant.deliveryMode, participant.steer),
          queueText(participant.queueDepth),
        ];
        return (
          <button
            key={participant.participantId}
            type="button"
            className={`orrery-peers__peer ${textClass("caption")}`}
            aria-pressed={pressed}
            title={facts.join(" · ")}
            onClick={() => onFilter(pressed ? undefined : participant.participantId)}
          >
            <span className="orrery-peers__glyph" aria-hidden="true">
              {presence.glyph}
            </span>
            <span className={`orrery-peers__label ${textClass("label-strong")}`}>{participant.label}</span>
            <span className="orrery-peers__facts">{facts.join(" · ")}</span>
          </button>
        );
      })}
    </div>
  );
}

/* ---------- the messages ---------- */

function MessageList({
  messages,
  more,
  readingMore,
  onMore,
  filtered,
  name,
  live,
  onOpen,
}: {
  messages: readonly PeerMessageSummaryView[];
  /** The daemon has more than the pages read. */
  more: boolean;
  /** The next page was asked for and is being read. */
  readingMore: boolean;
  onMore: () => void;
  filtered: boolean;
  name: (id: string) => string;
  live: boolean;
  onOpen: (messageId: string) => void;
}): JSX.Element {
  const keyboard = useKeyboard();
  const list = useRef<VirtualListHandle>(null);
  const [selectedId, setSelectedId] = useState<string | undefined>(undefined);
  const selectedIndex = useMemo(() => {
    const index = messages.findIndex((message) => message.messageId === selectedId);
    return index < 0 ? undefined : index;
  }, [messages, selectedId]);

  const openSelected = useRef<() => void>(() => {});
  openSelected.current = () => {
    if (selectedId !== undefined && selectedIndex !== undefined) onOpen(selectedId);
  };
  useEffect(
    () =>
      keyboard.register({
        scope: "peer-messages",
        key: "Enter",
        label: "Open the selected message",
        action: () => openSelected.current(),
      }),
    [keyboard],
  );

  const onSelect = useCallback(
    (index: number) => {
      const message = messages[index];
      if (message) setSelectedId(message.messageId);
    },
    [messages],
  );

  if (messages.length === 0) {
    return (
      <StateView
        kind="empty"
        title={filtered ? "No messages for this participant" : "No peer messages yet"}
        body={
          filtered
            ? "It has sent none and been sent none. Press its chip again to see every message."
            : "Messages appear here as the agents in this run send them."
        }
      />
    );
  }

  return (
    <div className="orrery-peers__messages">
      <div className="orrery-peers__bar">
        <Text style="caption" className="orrery-peers__count">
          {more ? `First ${counted(messages.length, "message")}` : counted(messages.length, "message")}
        </Text>
        <span className="orrery-spacer" />
        {more && (
          <Button
            size="sm"
            tone="ghost"
            disabled={readingMore}
            disabledReason="Reading the next messages"
            onClick={onMore}
          >
            {readingMore ? "Reading more…" : "Show more"}
          </Button>
        )}
        <Button
          size="sm"
          disabled={selectedIndex === undefined}
          disabledReason="Select a message first"
          onClick={() => openSelected.current()}
        >
          Open message
        </Button>
      </div>
      <VirtualList
        ref={list}
        className="orrery-peers__list"
        label="Peer messages"
        noun="message"
        scope="peer-messages"
        items={messages}
        rowId={(message) => messageRowId(message.messageId)}
        rowClassName={(_message, _index, selected) =>
          selected ? "orrery-timeline-entry orrery-timeline-entry--selected" : "orrery-timeline-entry"
        }
        renderRow={(message) => <MessageRow message={message} name={name} live={live} />}
        selectedIndex={selectedIndex}
        onSelect={onSelect}
      />
    </div>
  );
}

function MessageRow({
  message,
  name,
  live,
}: {
  message: PeerMessageSummaryView;
  name: (id: string) => string;
  live: boolean;
}): JSX.Element {
  const state = rowState(message);
  return (
    <>
      <Time
        at={new Date(message.createdAt)}
        show={live ? "both" : "absolute"}
        className="orrery-timeline-entry__time"
      />
      <span className="orrery-timeline-entry__marker" aria-hidden="true">
        {PEER_DELIVERY_PRESENTATION[state].glyph}
      </span>
      <span className={`orrery-timeline-entry__body ${textClass("label")}`}>
        {`${routeText(message, name)} · ${kindText(message)}`}
      </span>
      <Text style="caption" className="orrery-peers__states">
        {statesText(message)}
      </Text>
    </>
  );
}

/* ---------- one message ---------- */

/**
 * Whose files a message's paths are: those of the step that sent it (#2541). Nobody's, when the app
 * was not told of that very attempt, or it ran on another daemon. `shown` is the run on screen,
 * which is not always the sender's.
 */
function writtenAt(
  sender: PeerMessageSummaryView["sender"] | undefined,
  participants: readonly PeerParticipantView[],
  shown: { runId: string; root: string | undefined },
): RunPlace | undefined {
  const from = participants.find(
    ({ participantId, generation }) => participantId === sender?.participantId && generation === sender.generation,
  );
  if (from === undefined || from.bridgedFrom !== undefined) return undefined;
  return {
    runId: from.runId,
    ...(from.runId === shown.runId ? { root: shown.root } : {}),
    step: { id: from.stepRunId },
  };
}

function MessageDetail({
  runId,
  root,
  messageId,
  participants,
  name,
  live,
  onBack,
}: {
  runId: string;
  root: string | undefined;
  messageId: string;
  participants: readonly PeerParticipantView[];
  name: (id: string) => string;
  live: boolean;
  onBack: () => void;
}): JSX.Element {
  const [refresh, setRefresh] = useState(0);
  const state = usePeerMessage(runId, messageId, refresh);
  const back = useRef<HTMLButtonElement>(null);
  useEffect(() => back.current?.focus(), []);
  const sender = state.message?.sender;
  const place = useMemo(() => writtenAt(sender, participants, { runId, root }), [sender, participants, runId, root]);

  return (
    <div className="orrery-peers__detail">
      <div className="orrery-peers__bar">
        <Button ref={back} tone="ghost" size="sm" onClick={onBack}>
          Back to messages
        </Button>
      </div>
      {state.error ? (
        <StateView kind="error" {...readFailure(state.error)} />
      ) : state.message === undefined ? (
        <StateView kind="loading" title="Loading the message" />
      ) : (
        <>
          <Text style="label-strong" as="h3" className="orrery-peers__title">
            {`${routeText(state.message, name)} · ${kindText(state.message)}`}
          </Text>
          <Text style="caption" as="div" className="orrery-peers__meta">
            <ObjectId id={state.message.messageId} kind="message" />
            {" · sent "}
            <Time at={new Date(state.message.createdAt)} show={live ? "both" : "absolute"} />
            {state.message.inReplyTo !== undefined && (
              <>
                {" · in reply to "}
                <ObjectId id={state.message.inReplyTo} kind="message" />
              </>
            )}
          </Text>
          <Text style="eyebrow" as="div" className="orrery-inspector__group">
            {`Body, ${counted(state.message.bodyBytes, "byte")}, from another agent. It grants nothing.`}
          </Text>
          <pre className={`orrery-peers__body ${textClass("mono-body")}`}>
            <LinkedProse text={state.message.body} place={place} />
          </pre>
          {state.message.artifactRefs.length > 0 && (
            <>
              <Text style="eyebrow" as="div" className="orrery-inspector__group">
                Artifacts it names
              </Text>
              <ul className="orrery-peers__refs">
                {state.message.artifactRefs.map((ref) => (
                  <li key={ref.artifactId}>
                    <ArtifactLink artifactId={ref.artifactId} />
                  </li>
                ))}
              </ul>
            </>
          )}
          {state.message.artifactRefCount > state.message.artifactRefs.length && (
            <Text style="caption" as="p" className="orrery-peers__withheld">
              {`${counted(state.message.artifactRefCount - state.message.artifactRefs.length, "artifact")} withheld: this credential cannot read ${
                state.message.artifactRefCount - state.message.artifactRefs.length === 1 ? "it" : "them"
              }.`}
            </Text>
          )}
          <Text style="eyebrow" as="div" className="orrery-inspector__group">
            Deliveries
          </Text>
          <ul className="orrery-peers__deliveries" aria-label="Deliveries">
            {state.message.deliveries.map((delivery) => {
              const presentation = PEER_DELIVERY_PRESENTATION[delivery.state];
              const reason = deliveryReason(delivery);
              return (
                <li key={delivery.recipient} className="orrery-peers__delivery">
                  <span className="orrery-peers__glyph" aria-hidden="true">
                    {presentation.glyph}
                  </span>
                  <Text style="label">{`${name(delivery.recipient)}: ${presentation.word}`}</Text>
                  {reason !== undefined && (
                    <Text style="caption" className="orrery-faint">
                      {reason}
                    </Text>
                  )}
                </li>
              );
            })}
          </ul>
          <CancelMessage
            key={state.message.messageId}
            runId={runId}
            message={state.message}
            onDone={() => setRefresh((n) => n + 1)}
          />
        </>
      )}
    </div>
  );
}

/* ---------- the live region ---------- */

/**
 * Say how many messages arrived since the last read, never on the first one. An answer that
 * spans more pages than the last is the person's own "Show more": it says how many more are
 * shown, not that they are new.
 */
function useNewMessageAnnouncement(loading: boolean, messages: readonly PeerMessageSummaryView[], pages: number): void {
  const say = useAnnounce();
  const seen = useRef<{ ids: Set<string>; pages: number } | undefined>(undefined);
  useEffect(() => {
    // A new run or filter starts loading again, and its first answer is not news either.
    if (loading) {
      seen.current = undefined;
      return;
    }
    const ids = new Set(messages.map((message) => message.messageId));
    const before = seen.current;
    seen.current = { ids, pages };
    if (before === undefined) return;
    const fresh = [...ids].filter((id) => !before.ids.has(id)).length;
    if (fresh === 0) return;
    if (pages > before.pages) say(`${counted(fresh, "more message")} shown.`);
    else say(`${counted(fresh, "new peer message", "new peer messages")}.`);
  }, [loading, messages, pages, say]);
}

/* ---------- an operator's cancel (2.101) ---------- */

/**
 * Cancel the deliveries of a message not yet received. Offered only while the daemon lists
 * `peers.messages.cancel` and some delivery is still pending or claimed. A cancel cannot be
 * taken back, so the button arms first: Keep, then ✕ Confirm cancel. A delivery received first
 * stays received; the answer and the deliveries above say which.
 */
function CancelMessage({
  runId,
  message,
  onDone,
}: {
  runId: string;
  message: PeerMessageSummaryView;
  onDone: () => void;
}): JSX.Element | null {
  const served = useMethodPresent(PEERS_MESSAGES_CANCEL_METHOD) && window.orrery.peers?.cancel !== undefined;
  const writability = useWritability();
  const say = useAnnounce();
  const [armed, setArmed] = useState(false);
  const [busy, setBusy] = useState(false);
  const [refusal, setRefusal] = useState<ProtocolError | undefined>(undefined);
  const open = cancellable(message);
  if (!served || (!open && refusal === undefined)) return null;
  const why = writability.can ? {} : { disabledReason: writability.reason };

  const confirm = async (): Promise<void> => {
    setBusy(true);
    // A call that rejects never reached an answer: the cancel may or may not have happened. Say
    // so, read the message again, and leave any second attempt to the operator.
    const answer = await window.orrery
      .peers!.cancel({ runId, messageId: message.messageId })
      .catch((cause: unknown) => ({ ok: false as const, error: unanswered(cause) }));
    setBusy(false);
    setArmed(false);
    if (answer.ok) {
      setRefusal(undefined);
      const cancelled = answer.result.message.deliveries.filter(
        (delivery) => delivery.state === "cancelled" && delivery.cancelledBy === "operator",
      ).length;
      say(`Cancelled ${counted(cancelled, "delivery", "deliveries")} of the message.`);
    } else setRefusal(answer.error);
    onDone();
  };

  return (
    <div className="orrery-peers__cancel">
      {refusal !== undefined && (
        <Text style="caption" as="p" role="alert" className="orrery-peers__refusal">
          {cancelFailure(refusal)}
        </Text>
      )}
      {open &&
        (armed ? (
          <>
            <Button size="sm" tone="ghost" onClick={() => setArmed(false)} autoFocus>
              Keep
            </Button>
            <Button size="sm" tone="danger" disabled={busy} {...why} onClick={() => void confirm()}>
              ✕ Confirm cancel
            </Button>
          </>
        ) : (
          <Button size="sm" disabled={busy} {...why} onClick={() => setArmed(true)}>
            Cancel undelivered
          </Button>
        ))}
    </div>
  );
}
