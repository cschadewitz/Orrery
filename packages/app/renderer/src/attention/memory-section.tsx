/**
 * Project memory in Attention (#1403, experimental flag `project-memory`): the notes waiting for a
 * person, each answered in place (accept, accept in your own words, reject), and what the `auto`
 * admission method made active on its own, each with undo while it still applies.
 *
 * Reject and undo forget the note and purge its text, which has no way back, so each arms its own
 * card first (rule 17): **Keep** first and focused, **✕ Confirm** in the danger tone, `Esc` keeps.
 * Accept is a plain button: a note accepted by mistake can be forgotten from the CLI.
 *
 * Pin suggestions (#1404) are answered with Pin or Not now: both can be taken back (unpin, or a
 * later confirmation brings the suggestion back), so neither is armed.
 *
 * Nothing here is counted or badged: a note blocks no run (rule 6 keeps the loud channel for waits).
 */
import { useEffect, useRef, useState, type JSX, type RefObject } from "react";
import type { MemoryEntryView } from "@orrery/protocol";
import { useWritability } from "../chrome/use-connection.js";
import { useTransientLayer } from "../layers-context.js";
import { Button, Card, ObjectId, Text, Time, counted, textClass } from "../ui/index.js";
import {
  DIGEST_NOTE,
  entryEyebrow,
  proposedBy,
  reviewItems,
  type MemoryAdmissionItem,
  type MemoryPinSuggestionItem,
} from "./memory-review.js";
import type { MemoryReview } from "./use-memory-review.js";

export interface MemorySectionProps {
  review: MemoryReview;
  /** The period the digest covers, in the words its headings use. Attention's is the last week. */
  period?: string;
  /** When this digest is made, said under the heading: it differs by surface. */
  note?: string;
}

/** Attention's section, and the Digest half of the Memory surface (#1407): one digest, drawn once. */
export function MemorySection({
  review,
  period = "this week",
  note = DIGEST_NOTE,
}: MemorySectionProps): JSX.Element | null {
  const writability = useWritability();
  const { state } = review;
  if (state.phase === "off") return null;
  const { waiting, admitted, suggestions, suggestionsUnknown } = reviewItems(
    state.phase === "ready" ? state.digest : undefined,
  );
  const cannot = !review.canAnswer
    ? "This daemon does not take answers to memory from this app."
    : writability.can
      ? undefined
      : writability.reason;
  const cannotPin = !review.canPin
    ? "This daemon does not take answers to pin suggestions from this app."
    : writability.can
      ? undefined
      : writability.reason;
  return (
    <section className="orrery-attn__section" aria-label="Memory">
      <Text style="eyebrow" as="h2">
        Memory
      </Text>
      <Text style="caption">{note}</Text>
      {state.phase === "loading" && <Text style="caption">Reading the memory digest.</Text>}
      {state.phase === "error" && (
        <div role="status">
          <Text style="caption">Could not read the memory digest: {state.message}</Text>
          <Button onClick={review.reload}>Try again</Button>
        </div>
      )}
      {state.phase === "ready" && (
        <>
          <Text style="body-strong" as="h3">
            {waiting.length === 0 ? "No notes waiting for you" : `${counted(waiting.length, "note")} waiting for you`}
          </Text>
          <div className="orrery-attn__cards">
            {waiting.map((entry) => (
              <ProposalCard key={entry.id} entry={entry} review={review} cannot={cannot} />
            ))}
          </div>
          <Text style="body-strong" as="h3">
            {admitted.length === 0
              ? `Nothing was made active on its own ${period}`
              : `${counted(admitted.length, "note")} made active on its own ${period}`}
          </Text>
          {admitted.length === 0 && (
            <Text style="caption">
              With memory.admission set to ask, the default, every learned note waits for you here.
            </Text>
          )}
          <div className="orrery-attn__cards">
            {admitted.map((item) => (
              <AdmissionCard key={`${item.entryId}@${item.at}`} item={item} review={review} cannot={cannot} />
            ))}
          </div>
          {suggestionsUnknown !== undefined ? (
            <Text style="caption">Could not tell which notes to suggest pinning: {suggestionsUnknown}</Text>
          ) : (
            suggestions !== undefined &&
            suggestions.length > 0 && (
              <>
                <Text style="body-strong" as="h3">
                  {`${counted(suggestions.length, "note")} suggested for the pinned core`}
                </Text>
                <Text style="caption">Pinned notes start every brief. Pinning one is your choice.</Text>
                <div className="orrery-attn__cards">
                  {suggestions.map((item) => (
                    <SuggestionCard key={item.entry.id} item={item} review={review} cannot={cannotPin} />
                  ))}
                </div>
              </>
            )
          )}
        </>
      )}
    </section>
  );
}

/** Arms a no-way-back action on one card: Keep first and focused, Esc keeps. */
export function useArm(): {
  armed: boolean;
  arm: () => void;
  keep: () => void;
  keepRef: RefObject<HTMLButtonElement | null>;
  triggerRef: RefObject<HTMLButtonElement | null>;
} {
  const [armed, setArmed] = useState(false);
  const keepRef = useRef<HTMLButtonElement | null>(null);
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const keep = (): void => {
    setArmed(false);
    // Back to the control that armed it, once it is drawn again.
    queueMicrotask(() => triggerRef.current?.focus());
  };
  useTransientLayer(armed, { name: "memory-confirm", close: keep });
  useEffect(() => {
    if (armed) keepRef.current?.focus();
  }, [armed]);
  return { armed, arm: () => setArmed(true), keep, keepRef, triggerRef };
}

function Outcome({ review, id }: { review: MemoryReview; id: string }): JSX.Element | null {
  const report = review.report;
  if (!report || report.id !== id) return null;
  return (
    <p className={textClass("caption")} role="status">
      {report.message}
    </p>
  );
}

export function ProposalCard({
  entry,
  review,
  cannot,
}: {
  entry: MemoryEntryView;
  review: MemoryReview;
  cannot: string | undefined;
}): JSX.Element {
  const [editing, setEditing] = useState(false);
  const [words, setWords] = useState(entry.text);
  const reject = useArm();
  const busy = review.pending.has(entry.id);
  const disabled = cannot !== undefined || busy;
  const reason = cannot ?? (busy ? "An answer to this note is on its way." : undefined);
  const replaces = entry.replaces;
  return (
    <Card tone="gate" eyebrow={entryEyebrow(entry)}>
      <div className="orrery-attn__card-body orrery-attn__note">
        {/* A note's text is prose a person or an agent wrote about how to work, in sans. */}
        <Text style="body-strong">{entry.text}</Text>
        {entry.why && <Text style="body">{entry.why}</Text>}
        <Text style="caption">{proposedBy(entry)}</Text>
        {replaces && (
          <Text style="caption">
            Accepting it replaces <ObjectId id={replaces} /> .
          </Text>
        )}
        <Text style="mono-id">
          <ObjectId id={entry.id} /> · <Time at={new Date(entry.createdAt)} show="both" />
        </Text>
        {editing && (
          <label className={textClass("caption")}>
            Your words
            <textarea
              className={`orrery-input ${textClass("body")}`}
              value={words}
              rows={3}
              onChange={(event) => setWords(event.target.value)}
            />
          </label>
        )}
        <Outcome review={review} id={entry.id} />
        {reject.armed ? (
          <div role="group" aria-label="Confirm reject">
            <Text style="caption">Rejecting forgets this note and purges its text. There is no way back.</Text>
            <Button ref={reject.keepRef} onClick={reject.keep}>
              Keep
            </Button>
            <Button
              tone="danger"
              disabled={disabled}
              {...(reason ? { disabledReason: reason } : {})}
              onClick={() => review.reject(entry.id)}
            >
              ✕ Confirm reject
            </Button>
          </div>
        ) : (
          <div role="group" aria-label="Answer this note">
            <Button
              tone="primary"
              disabled={disabled || (editing && !words.trim())}
              {...(reason ? { disabledReason: reason } : {})}
              onClick={() => review.accept(entry, editing ? words : undefined)}
            >
              {editing ? "Accept in my words" : "Accept"}
            </Button>
            <Button
              disabled={disabled}
              {...(reason ? { disabledReason: reason } : {})}
              onClick={() => {
                setEditing((open) => !open);
                setWords(entry.text);
              }}
            >
              {editing ? "Use the note as written" : "Edit"}
            </Button>
            <Button
              ref={reject.triggerRef}
              disabled={disabled}
              {...(reason ? { disabledReason: reason } : {})}
              onClick={reject.arm}
            >
              Reject
            </Button>
          </div>
        )}
      </div>
    </Card>
  );
}

function AdmissionCard({
  item,
  review,
  cannot,
}: {
  item: MemoryAdmissionItem;
  review: MemoryReview;
  cannot: string | undefined;
}): JSX.Element {
  const undo = useArm();
  const busy = review.pending.has(item.entryId);
  const disabled = cannot !== undefined || busy;
  const reason = cannot ?? (busy ? "An answer to this note is on its way." : undefined);
  return (
    <Card eyebrow={item.entry ? entryEyebrow(item.entry) : "forgotten"}>
      <div className="orrery-attn__card-body orrery-attn__note">
        {item.entry ? (
          <Text style="body-strong">{item.entry.text}</Text>
        ) : (
          <Text style="caption">Undone or forgotten. Its text is gone.</Text>
        )}
        <Text style="mono-id">
          <ObjectId id={item.entryId} /> · made active <Time at={new Date(item.at)} show="both" />
        </Text>
        <Outcome review={review} id={item.entryId} />
        {item.entry &&
          (!item.undoable ? (
            <Text style="caption">A person has changed it since, so undo no longer applies.</Text>
          ) : undo.armed ? (
            <div role="group" aria-label="Confirm undo">
              <Text style="caption">Undoing forgets this note and purges its text. There is no way back.</Text>
              <Button ref={undo.keepRef} onClick={undo.keep}>
                Keep
              </Button>
              <Button
                tone="danger"
                disabled={disabled}
                {...(reason ? { disabledReason: reason } : {})}
                onClick={() => review.undo(item.entryId)}
              >
                ✕ Confirm undo
              </Button>
            </div>
          ) : (
            <Button
              ref={undo.triggerRef}
              disabled={disabled}
              {...(reason ? { disabledReason: reason } : {})}
              onClick={undo.arm}
            >
              Undo
            </Button>
          ))}
      </div>
    </Card>
  );
}

function SuggestionCard({
  item,
  review,
  cannot,
}: {
  item: MemoryPinSuggestionItem;
  review: MemoryReview;
  cannot: string | undefined;
}): JSX.Element {
  const { entry } = item;
  const busy = review.pending.has(entry.id);
  const disabled = cannot !== undefined || busy;
  const reason = cannot ?? (busy ? "An answer to this note is on its way." : undefined);
  return (
    <Card eyebrow={entryEyebrow(entry)}>
      <div className="orrery-attn__card-body orrery-attn__note">
        <Text style="body-strong">{entry.text}</Text>
        <Text style="caption">
          Read {counted(item.reads, "time")} and confirmed {counted(item.confirmations, "time")}.
        </Text>
        <Text style="mono-id">
          <ObjectId id={entry.id} />
        </Text>
        <Outcome review={review} id={entry.id} />
        <div role="group" aria-label="Answer this suggestion">
          <Button
            tone="primary"
            disabled={disabled}
            {...(reason ? { disabledReason: reason } : {})}
            onClick={() => review.pin(entry.id)}
          >
            Pin
          </Button>
          <Button
            disabled={disabled}
            {...(reason ? { disabledReason: reason } : {})}
            onClick={() => review.declinePin(entry.id)}
          >
            Not now
          </Button>
        </div>
      </div>
    </Card>
  );
}
