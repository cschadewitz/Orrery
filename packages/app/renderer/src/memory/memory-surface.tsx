/**
 * The Memory surface (#1407; experimental `project-memory`): what this project remembers, and a
 * person's changes to it.
 *
 * - **Two halves, Notes and Digest.** Notes is a split: every note this caller may see in a
 *   `VirtualList` (waiting, pinned, active, stale, superseded, newest first in each), and the
 *   selected one in full. Digest is the section Attention shows, over a period chosen here, under a
 *   line on whether Orrery is learning.
 * - **A waiting note is the same card Attention draws** (`ProposalCard`), answered the same way.
 * - **Edit writes a new note in the old one's place** (`memory.supersede`); nothing is rewritten,
 *   and the form says so. Pin and Unpin can each be taken back, so neither asks. **Forget purges
 *   the text and has no way back**, so it arms (RULES.md rule 17): Keep first and focused, `Esc`
 *   keeps. What it leaves behind is said in the daemon's own sentences.
 * - **A half-written note is not lost to looking around.** The form stays above the detail while
 *   notes are selected and across Notes and Digest. It belongs to the daemon and grant it was begun
 *   under and is let go when either moves, so it is never sent to another daemon.
 * - **Pausing learning is a configuration change**, so it goes where those are reviewed: the button
 *   puts it in the Settings draft and opens Settings. Nothing is saved from here.
 * - **A write the daemon does not list has no control**, and one that cannot be sent now is
 *   disabled with the reason.
 * - **The moves a note has made** are read from the daemon's journal for the open note
 *   (`use-note-history.ts`), oldest first. A daemon that does not list the read has no such part.
 *
 * Nothing here is counted in the rail, the title bar or an OS notification: a note blocks no run.
 */
import {
  useCallback,
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
  type FormEvent,
  type JSX,
  type ReactNode,
  type Ref,
} from "react";
import { CHROME_GLYPHS } from "@orrery/design";
import {
  MemoryAddParamsSchema,
  MemoryPlaceKindParamSchema,
  type MemoryAddParams,
  type MemoryEntryView,
} from "@orrery/protocol";
import { useAnnounce } from "../a11y/announce-context.js";
import { ProposalCard, MemorySection, useArm } from "../attention/memory-section.js";
import { entryEyebrow, proposedBy } from "../attention/memory-review.js";
import { useMemoryReview, type MemoryReview } from "../attention/use-memory-review.js";
import { PaneSplitter } from "../chrome/pane-splitter.js";
import { useConfigurationStudio } from "../config/configuration-studio-context.js";
import { writability, type Connection } from "../connection.js";
import { VirtualList, type VirtualListHandle } from "../list/virtual-list.js";
import { runUrl, settingsUrl } from "../route-table.js";
import {
  Button,
  Chip,
  Menu,
  ObjectId,
  StateView,
  Text,
  Time,
  counted,
  countedOf,
  focusAfterLeaving,
  textClass,
  useIdTails,
  type Crumb,
} from "../ui/index.js";
import { useUpdateDraft } from "../update-drafts.js";
import {
  DIGEST_PERIODS,
  LEVEL_MEANING,
  NEW_NOTE,
  NOTE_FILTERS,
  SOURCE_WORDS,
  STATE_MEANING,
  STATE_WORDS,
  SURFACE_DIGEST_NOTE,
  TRUST_MEANING,
  checkDraft,
  draftOf,
  learningState,
  listOrder,
  memoryOffered,
  moveWords,
  noteActions,
  noteName,
  noteState,
  oneLine,
  pauseEdits,
  placeWords,
  sameDraft,
  supersedeParams,
  visibleNotes,
  type DigestPeriod,
  type MemoryOffered,
  type NoteDraft,
  type NoteFilter,
  type NoteProblems,
} from "./memory-model.js";
import { NEW_NOTE_KEY, useMemory, type MemoryFeed } from "./use-memory.js";
import { useNoteHistory, type NoteHistory } from "./use-note-history.js";
import "../attention/attention.css";
import "./memory.css";

export interface MemorySurfaceProps {
  connection: Connection;
  /** `orrery://memory/<id>`, as the route table read it. One object per navigation. */
  open?: { entryId: string } | undefined;
  /** The route table's opener: a run a note came from, and Settings. */
  onOpen: (url: string) => void;
  /** The chrome's object header: the open note's crumb. */
  onHeader?: (crumbs: readonly Crumb[]) => void;
}

const NO_CRUMBS: readonly Crumb[] = [];
const NO_ENTRIES: readonly MemoryEntryView[] = [];

/** The form that is open: for a new note, or in place of `of`. Kept beside the scope it began under. */
interface OpenForm {
  scope: string;
  of: MemoryEntryView | undefined;
  began: NoteDraft;
  draft: NoteDraft;
}

export function MemorySurface({ connection, open, onOpen, onHeader }: MemorySurfaceProps): JSX.Element {
  const live = connection.state === "live";
  const feed = useMemory(live);
  const [period, setPeriod] = useState<DigestPeriod>(DIGEST_PERIODS[0]);
  const review = useMemoryReview(period.days);
  const announce = useAnnounce();
  const offered = useMemo(() => memoryOffered(connection.methods), [connection.methods]);
  /* Why a write cannot be sent now. Not `useWritability()` whole, which also asks for run control. */
  const blocked = useMemo(() => {
    if (live) return undefined;
    const answer = writability(connection);
    return answer.can ? "the daemon is not answering" : answer.reason;
  }, [connection, live]);

  const [half, setHalf] = useState<"notes" | "digest">("notes");
  const [filter, setFilter] = useState<NoteFilter>("all");
  const [text, setText] = useState("");
  /* Which note is open. A link's belongs to whichever daemon answers it, so it names no scope; one
     chosen on this screen belongs to the scope it was chosen under, and to no other. */
  const [chosenOf, setChosenOf] = useState<{ id: string; scope?: string } | undefined>(
    open === undefined ? undefined : { id: open.entryId },
  );
  const { scope } = feed;
  const chosen = chosenOf?.scope === undefined || chosenOf.scope === scope ? chosenOf?.id : undefined;
  const setChosen = useCallback(
    (id: string | undefined): void => setChosenOf(id === undefined ? undefined : { id, scope }),
    [scope],
  );
  useEffect(() => {
    if (open === undefined) return;
    setHalf("notes");
    setChosenOf({ id: open.entryId });
  }, [open]);

  const { state } = feed;
  const entries = state.phase === "ready" ? state.entries : NO_ENTRIES;
  const ordered = useMemo(() => listOrder(entries), [entries]);
  const visible = useMemo(() => visibleNotes(ordered, filter, text), [ordered, filter, text]);
  /* What a person chose, else the first of the list. */
  const selectedId = chosen ?? visible[0]?.id;
  const selected = ordered.find((entry) => entry.id === selectedId);
  const selectedIndex = visible.findIndex((entry) => entry.id === selectedId);

  /* The first note is chosen by being shown: a change that moves it down the list (Accept, Pin)
     must not put another note under the person who pressed it. */
  useEffect(() => {
    if (chosen === undefined && selectedId !== undefined) setChosen(selectedId);
  }, [chosen, selectedId, setChosen]);

  /* A chosen note that leaves (forgotten, rejected, or gone from what this caller may see) hands
     the selection to the row that took its place. One that was never here stays chosen, and the
     detail says no note matches. */
  const before = useRef<{ scope: string; ids: readonly string[] }>({ scope: feed.scope, ids: [] });
  useEffect(() => {
    const was = before.current;
    if (state.phase !== "ready") return;
    const ids = visible.map((entry) => entry.id);
    before.current = { scope: feed.scope, ids };
    if (chosen === undefined || was.scope !== feed.scope || !was.ids.includes(chosen)) return;
    if (entries.some((entry) => entry.id === chosen)) return;
    const next = focusAfterLeaving(was.ids, ids, chosen);
    setChosen(next === undefined ? undefined : ids[next]);
  }, [state.phase, visible, entries, chosen, setChosen, feed.scope]);

  /* ---------- the answer to a waiting note, once its card has gone ---------- */

  const [seen, setSeen] = useState<MemoryReview["report"]>(undefined);
  const answered =
    review.report !== undefined &&
    review.report !== seen &&
    !entries.some((entry) => entry.id === review.report?.id && entry.status === "proposed")
      ? review.report
      : undefined;
  const { reload, dismiss } = feed;
  useEffect(() => {
    // An answer changed the list too; `memory.changed` says so as well, but not to every caller.
    if (review.report !== undefined) reload();
  }, [review.report, reload]);
  useEffect(() => {
    if (answered !== undefined) announce(answered.message);
  }, [answered, announce]);
  const clearOutcome = useCallback(() => {
    dismiss();
    setSeen(review.report);
  }, [dismiss, review.report]);

  /* ---------- the form ---------- */

  const [formOf, setFormOf] = useState<OpenForm | undefined>(undefined);
  const form = formOf?.scope === feed.scope ? formOf : undefined;
  useEffect(() => {
    // Begun under a daemon or a grant the app is no longer on: let go of, not kept out of sight.
    setFormOf((current) => (current !== undefined && current.scope !== feed.scope ? undefined : current));
  }, [feed.scope]);
  useUpdateDraft(form !== undefined && !sameDraft(form.draft, form.began));
  const opener = useRef<Element | null>(null);
  const list = useRef<VirtualListHandle>(null);
  const openForm = (of: MemoryEntryView | undefined): void => {
    opener.current = document.activeElement;
    const began = of === undefined ? NEW_NOTE : draftOf(of);
    clearOutcome();
    setHalf("notes");
    setFormOf({ scope: feed.scope, of, began, draft: began });
  };
  const closeForm = (): void => {
    setFormOf(undefined);
    queueMicrotask(() => {
      const from = opener.current;
      if (from instanceof HTMLElement && from.isConnected) from.focus();
      else list.current?.focus();
    });
  };
  const send = async (params: MemoryAddParams): Promise<void> => {
    if (form === undefined) return;
    const { of } = form;
    const entry = await (of === undefined ? feed.add(params) : feed.supersede(supersedeParams(of.id, params)));
    if (entry === undefined) return;
    setFormOf((current) => (current === undefined || current.of?.id !== of?.id ? current : undefined));
    setChosen(entry.id);
  };

  /* ---------- focus is never dropped ---------- */

  /* The control a person was on can leave with its note (Forget, Accept) or with the form. A tick
     later than the commit, so a control that takes focus for itself (Keep) has already done so. */
  const focused = useRef<Element | null>(null);
  useEffect(() => {
    if (focused.current === null || focused.current.isConnected) return;
    focused.current = null;
    queueMicrotask(() => {
      if (document.activeElement === null || document.activeElement === document.body) list.current?.focus();
    });
  });

  /* ---------- the chrome's header ---------- */

  const crumbs = useMemo<readonly Crumb[]>(
    () =>
      half === "digest" || selected === undefined
        ? NO_CRUMBS
        : [{ type: "memory", id: selected.id, label: noteName(selected.text), current: true }],
    [half, selected],
  );
  const reportHeader = useRef(onHeader);
  reportHeader.current = onHeader;
  useEffect(() => reportHeader.current?.(crumbs), [crumbs]);

  const select = (id: string): void => {
    clearOutcome();
    setChosen(id);
  };
  const show = (next: "notes" | "digest"): void => {
    clearOutcome();
    setHalf(next);
  };
  const tails = useIdTails(useMemo(() => ordered.map((entry) => entry.id), [ordered]));
  const filterLabel = NOTE_FILTERS.find((item) => item.id === filter)?.label ?? "All notes";

  return (
    <div
      className="orrery-memory"
      onFocusCapture={(event) => {
        focused.current = event.target;
      }}
    >
      <div className="orrery-memory__bar">
        <div className="orrery-seg" role="group" aria-label="Memory view">
          {(["notes", "digest"] as const).map((id) => (
            <button
              key={id}
              type="button"
              className={`orrery-seg__btn ${textClass("label")}`}
              aria-pressed={half === id}
              onClick={() => show(id)}
            >
              {id === "notes" ? "Notes" : "Digest"}
            </button>
          ))}
        </div>
        {half === "notes" ? (
          <>
            <input
              className={`orrery-input ${textClass("mono-body")} orrery-memory__text`}
              type="search"
              value={text}
              aria-label="Filter notes"
              placeholder="Text, topic, kind or id"
              onChange={(event) => setText(event.target.value)}
            />
            <Menu
              label={`Filter by status, currently ${filterLabel}`}
              items={NOTE_FILTERS}
              triggerClassName={`orrery-btn ${textClass("caption")} orrery-btn--ghost orrery-btn--sm`}
              onChoose={(item) => setFilter(item.id as NoteFilter)}
            >
              {filterLabel}
              <Caret />
            </Menu>
          </>
        ) : (
          <Menu
            label={`Period, currently ${period.label}`}
            items={DIGEST_PERIODS.map(({ days, label }) => ({ id: String(days), label }))}
            triggerClassName={`orrery-btn ${textClass("caption")} orrery-btn--ghost orrery-btn--sm`}
            onChoose={(item) => setPeriod(DIGEST_PERIODS.find(({ days }) => String(days) === item.id) ?? period)}
          >
            {period.label}
            <Caret />
          </Menu>
        )}
        {offered.add && (
          <Button size="sm" {...off(blocked)} onClick={() => openForm(undefined)}>
            Remember something
          </Button>
        )}
        {half === "notes" && state.phase === "ready" && (
          <Text style="caption" className="orrery-memory__count">
            {countedOf(visible.length, ordered.length, "note")}
            {!live && (
              <>
                {" · last known "}
                <Time at={new Date(state.asOf)} show="absolute" />
              </>
            )}
          </Text>
        )}
      </div>
      {half === "digest" ? (
        <div className="orrery-memory__digest">
          <Learning onOpen={onOpen} />
          {review.state.phase === "off" ? (
            <Text style="caption">This daemon keeps memory but makes no digest of it.</Text>
          ) : (
            <MemorySection review={review} period={period.words} note={SURFACE_DIGEST_NOTE} onOpen={onOpen} />
          )}
        </div>
      ) : (
        <div className="orrery-memory__split">
          <NoteList
            handle={list}
            feed={feed}
            live={live}
            total={ordered.length}
            visible={visible}
            selectedIndex={selectedIndex === -1 ? undefined : selectedIndex}
            tails={tails}
            onSelect={select}
            onClear={() => {
              setFilter("all");
              setText("");
            }}
          />
          <PaneSplitter boundary="memory-list" label="Resize the notes list" />
          <div className="orrery-memory__detail">
            {feed.report !== undefined && (
              <div className={feed.report.failed ? "orrery-memory__outcome--failed" : ""}>
                <Text style="caption" as="p" className="orrery-memory__outcome">
                  {feed.report.message}
                </Text>
                {feed.report.lines.map((line) => (
                  <Text key={line} style="caption" as="p" className="orrery-memory__outcome">
                    {line}
                  </Text>
                ))}
              </div>
            )}
            {answered !== undefined && (
              <Text style="caption" as="p" className="orrery-memory__outcome">
                {answered.message}
              </Text>
            )}
            {form !== undefined && (
              <NoteForm
                /* Never the open note's own key: its detail is this form's sibling. */
                key={`form:${form.of?.id ?? NEW_NOTE_KEY}`}
                of={form.of}
                draft={form.draft}
                unchanged={sameDraft(form.draft, form.began)}
                busy={feed.busy.has(form.of?.id ?? NEW_NOTE_KEY)}
                blocked={blocked}
                onDraft={(draft) => setFormOf((current) => (current === undefined ? current : { ...current, draft }))}
                onSend={(params) => void send(params)}
                onCancel={closeForm}
              />
            )}
            {selected !== undefined ? (
              <NoteDetail
                key={selected.id}
                entry={selected}
                entries={ordered}
                tails={tails}
                offered={offered}
                feed={feed}
                review={review}
                blocked={blocked}
                live={live}
                editing={form?.of?.id === selected.id}
                formOpen={form !== undefined}
                onEdit={() => openForm(selected)}
                onSelect={select}
                onOpen={onOpen}
              />
            ) : (
              chosen !== undefined &&
              state.phase === "ready" && (
                <div className="orrery-memory__missing">
                  <StateView
                    kind="not-found"
                    title="No note here matches"
                    body="It may have been forgotten, or it is not one you may see."
                  />
                  {/* The id the link named, whole: it is what a person compares against the one they meant. */}
                  <ObjectId id={chosen} kind="memory" variant="full" />
                </div>
              )
            )}
          </div>
        </div>
      )}
    </div>
  );
}

/** The disclosure on a menu's trigger: the crumb separator turned a quarter, as on Runs. */
function Caret(): JSX.Element {
  return (
    <span className="orrery-memory__caret" aria-hidden="true">
      {CHROME_GLYPHS.crumbSeparator}
    </span>
  );
}

/** A button's disabled half from the reason it cannot be pressed, when there is one. */
const off = (reason: string | undefined): { disabled?: true; disabledReason?: string } =>
  reason === undefined ? {} : { disabled: true, disabledReason: reason };

/* ---------- the list ---------- */

function NoteList({
  handle,
  feed,
  live,
  total,
  visible,
  selectedIndex,
  tails,
  onSelect,
  onClear,
}: {
  handle: Ref<VirtualListHandle>;
  feed: MemoryFeed;
  live: boolean;
  total: number;
  visible: readonly MemoryEntryView[];
  selectedIndex: number | undefined;
  tails: (id: string) => string;
  onSelect: (id: string) => void;
  onClear: () => void;
}): JSX.Element {
  const { state } = feed;
  let body: JSX.Element;
  if (state.phase === "loading") {
    body = live ? (
      <StateView kind="loading" title="Loading notes" />
    ) : (
      <StateView
        kind="disconnected"
        title="No daemon is answering"
        body="Notes are kept by the daemon. They are read when it answers."
      />
    );
  } else if (state.phase === "error") {
    body = (
      <StateView
        kind="error"
        title="Could not read memory"
        body={state.message}
        action={{ label: "Try again", onClick: feed.reload }}
      />
    );
  } else if (total === 0) {
    body = (
      <StateView
        kind="empty"
        title="Nothing remembered yet"
        body="A note is something agents should know about working here. You can write one, and notes Orrery learns wait here for you."
      />
    );
  } else if (visible.length === 0) {
    body = (
      <StateView
        kind="no-results"
        title="No notes match the filter"
        body="Clear the filter to see every note."
        action={{ label: "Clear the filter", onClick: onClear }}
      />
    );
  } else {
    body = (
      <VirtualList
        ref={handle}
        items={visible}
        label="Notes"
        noun="note"
        variant="two-line"
        rowId={(entry) => `memory-${entry.id}`}
        rowClassName={(_entry, _index, isSelected) =>
          isSelected
            ? `orrery-memory__row orrery-memory__row--selected ${textClass("label")}`
            : `orrery-memory__row ${textClass("label")}`
        }
        selectedIndex={selectedIndex}
        onSelect={(index) => {
          const entry = visible[index];
          if (entry !== undefined) onSelect(entry.id);
        }}
        renderRow={(entry) => (
          <>
            <ObjectId id={entry.id} kind="memory" name={oneLine(entry.text)} tail={tails(entry.id)} />
            <span className={`orrery-memory__row-meta ${textClass("caption")}`}>
              {`${STATE_WORDS[noteState(entry)]} · ${entryEyebrow(entry)}`}
            </span>
          </>
        )}
      />
    );
  }
  return (
    <section className="orrery-memory__list" aria-label="Notes in memory">
      {body}
    </section>
  );
}

/* ---------- one note ---------- */

function NoteDetail({
  entry,
  entries,
  tails,
  offered,
  feed,
  review,
  blocked,
  live,
  editing,
  formOpen,
  onEdit,
  onSelect,
  onOpen,
}: {
  entry: MemoryEntryView;
  entries: readonly MemoryEntryView[];
  tails: (id: string) => string;
  offered: MemoryOffered;
  feed: MemoryFeed;
  review: MemoryReview;
  blocked: string | undefined;
  live: boolean;
  /** The form that is open is this note's. */
  editing: boolean;
  formOpen: boolean;
  onEdit: () => void;
  onSelect: (id: string) => void;
  onOpen: (url: string) => void;
}): JSX.Element {
  const forget = useArm();
  const history = useNoteHistory(entry.id, feed.scope, feed.state, offered.history && live);
  const state = noteState(entry);
  const actions = noteActions(entry, offered);
  const waiting = feed.busy.has(entry.id) ? "A change to this note is on its way." : undefined;
  const cannot = blocked ?? waiting;
  const note = (id: string): JSX.Element =>
    entries.some((other) => other.id === id) ? (
      <Button key={id} size="sm" tone="ghost" onClick={() => onSelect(id)}>
        <ObjectId id={id} kind="memory" tail={tails(id)} />
      </Button>
    ) : (
      <ObjectId key={id} id={id} kind="memory" />
    );
  const run = (id: string): JSX.Element => (
    <Button size="sm" tone="ghost" onClick={() => onOpen(runUrl(id))}>
      <ObjectId id={id} kind="run" />
    </Button>
  );

  return (
    <article className="orrery-memory__note" aria-label={`Note: ${noteName(entry.text)}`}>
      {state === "waiting" ? (
        <ProposalCard entry={entry} review={review} cannot={answerBlocked(review, blocked)} onOpen={onOpen} />
      ) : (
        <>
          <div className="orrery-memory__tags">
            <Chip>{STATE_WORDS[state]}</Chip>
            <Chip>{entry.kind}</Chip>
          </div>
          {/* A note's text is prose a person or an agent wrote, in sans, with its own line breaks. */}
          <Text style="body-strong" as="p" className="orrery-memory__prose">
            {entry.text}
          </Text>
          {entry.why !== undefined && (
            <Text style="body" as="p" className="orrery-memory__prose">
              {entry.why}
            </Text>
          )}
          {forget.armed ? (
            <div className="orrery-memory__actions" role="group" aria-label="Confirm forget">
              <Text style="caption">Forgetting purges this note's text from memory. There is no way back.</Text>
              <Button ref={forget.keepRef} onClick={forget.keep}>
                Keep
              </Button>
              <Button tone="danger" {...off(cannot)} onClick={() => void feed.forget(entry.id)}>
                ✕ Confirm forget
              </Button>
            </div>
          ) : (
            <div className="orrery-memory__actions" role="group" aria-label="Change this note">
              {actions.edit && (
                <Button
                  {...off(
                    cannot ??
                      (editing
                        ? "This note is open in the form above."
                        : formOpen
                          ? "Finish or cancel the note you are writing first."
                          : undefined),
                  )}
                  onClick={onEdit}
                >
                  Edit
                </Button>
              )}
              {actions.pin && (
                <Button {...off(cannot)} onClick={() => void feed.pin(entry.id)}>
                  Pin
                </Button>
              )}
              {actions.unpin && (
                <Button {...off(cannot)} onClick={() => void feed.unpin(entry.id)}>
                  Unpin
                </Button>
              )}
              {actions.forget && (
                <Button ref={forget.triggerRef} {...off(cannot)} onClick={forget.arm}>
                  Forget
                </Button>
              )}
            </div>
          )}
        </>
      )}

      <dl className="orrery-memory__facts">
        <Fact name="Status">{STATE_MEANING[state]}</Fact>
        <Fact name="Level">{`${entry.level}, ${LEVEL_MEANING[entry.level]}`}</Fact>
        <Fact name="Trust">{`${entry.trust}: ${TRUST_MEANING[entry.trust]}`}</Fact>
        <Fact name="Belongs to">{entry.owner.kind === "user" ? "you" : "everyone on this project"}</Fact>
        <Fact name="Applies">{placeWords(entry.place)}</Fact>
        <Fact name="Visibility">
          {entry.visibility === "private"
            ? "Private: never written outside Orrery. A session is told it only while Settings lets private notes into sessions."
            : "Shareable: it may be written outside Orrery."}
        </Fact>
        {entry.topic !== undefined && (
          <Fact name="Topic">
            <Text style="mono-body">{entry.topic}</Text>
          </Fact>
        )}
        <Fact name="Written by">
          {state === "waiting" ? proposedBy(entry) : ORIGIN_WORDS[entry.origin.kind]}
          {entry.origin.runId !== undefined && <> In {run(entry.origin.runId)}</>}
        </Fact>
        <Fact name="Created">
          <Time at={new Date(entry.createdAt)} show="both" />
        </Fact>
        <Fact name="Valid from">
          <Time at={new Date(entry.validFrom)} show="both" />
        </Fact>
        {entry.lastConfirmed !== undefined && (
          <Fact name="Last confirmed">
            <Time at={new Date(entry.lastConfirmed)} show="both" />
          </Fact>
        )}
        {entry.supersedes.length > 0 && <Fact name="Replaces">{entry.supersedes.map(note)}</Fact>}
        {entry.supersededBy !== undefined && <Fact name="Replaced by">{note(entry.supersededBy)}</Fact>}
        {entry.copyOf !== undefined && <Fact name="Copy of">{note(entry.copyOf)}</Fact>}
        {entry.copies.length > 0 && <Fact name="Copies">{entry.copies.map(note)}</Fact>}
        <Fact name="Learned from">
          <ul className="orrery-memory__sources">
            {entry.sources.map((source, index) => (
              <li key={`${source.kind}:${source.ref}:${index}`}>
                <span>{SOURCE_WORDS[source.kind]} </span>
                {source.kind === "run" ? (
                  run(source.ref)
                ) : source.kind === "entry" ? (
                  note(source.ref)
                ) : source.kind === "statement" ? (
                  <Text style="mono-id">{source.ref}</Text>
                ) : (
                  <ObjectId id={source.ref} variant="full" />
                )}
                {source.quote !== undefined && (
                  <Text style="caption" as="p" className="orrery-memory__prose">
                    {`“${source.quote}”`}
                  </Text>
                )}
              </li>
            ))}
          </ul>
        </Fact>
        {offered.history && (
          <Fact name="Moves">
            <Moves history={history} note={note} />
          </Fact>
        )}
        <Fact name="Id">
          <ObjectId id={entry.id} kind="memory" variant="full" />
        </Fact>
      </dl>
    </article>
  );
}

/** The moves the open note has made, oldest first: when, what, by whom, and any reason given. */
function Moves({ history, note }: { history: NoteHistory; note: (id: string) => JSX.Element }): JSX.Element {
  if (history.phase === "loading") return <Text style="caption">Reading the moves it has made.</Text>;
  if (history.phase === "error")
    return <Text style="caption">{`The moves could not be read: ${history.message}`}</Text>;
  return (
    <>
      {history.missed !== undefined && (
        <Text style="caption" as="p" className="orrery-memory__prose">
          As it was at <Time at={new Date(history.asOf)} show="absolute" />.{" "}
          {`Reading it again failed: ${history.missed}`}
        </Text>
      )}
      {history.earlier > 0 && (
        <Text style="caption" as="p" className="orrery-memory__prose">
          {`${counted(history.earlier, "earlier move")} not shown.`}
        </Text>
      )}
      <ol className="orrery-memory__sources" aria-label="Moves">
        {history.moves.map((move, index) => {
          const { what, notes, who } = moveWords(move);
          return (
            <li key={`${move.at}:${index}`}>
              <Time at={new Date(move.at)} show="absolute" /> <span>{what} </span>
              {notes.map(note)}
              <span>{notes.length === 0 ? who : ` ${who}`}</span>
              {move.reason !== undefined && (
                <Text style="caption" as="p" className="orrery-memory__prose">
                  {move.reason}
                </Text>
              )}
            </li>
          );
        })}
      </ol>
    </>
  );
}

const ORIGIN_WORDS: Readonly<Record<MemoryEntryView["origin"]["kind"], string>> = {
  person: "A person.",
  agent: "An agent.",
  policy: "A policy.",
  system: "Orrery.",
};

const answerBlocked = (review: MemoryReview, blocked: string | undefined): string | undefined =>
  review.canAnswer ? blocked : "This daemon does not take answers to memory from this app.";

function Fact({ name, children }: { name: string; children: ReactNode }): JSX.Element {
  return (
    <>
      <dt className={`orrery-memory__fact ${textClass("caption")}`}>{name}</dt>
      <dd className={`orrery-memory__value ${textClass("label")}`}>{children}</dd>
    </>
  );
}

/* ---------- writing one ---------- */

const KINDS = MemoryAddParamsSchema.shape.kind.options.map((id) => ({ id, label: id }));
const OWNERS = [
  { id: "shared", label: "Everyone on this project" },
  { id: "user", label: "Only you" },
] as const;
const PLACES = MemoryPlaceKindParamSchema.options.map((id) => ({
  id,
  label: id === "everywhere" ? "Everywhere" : id === "repo" ? "This repository" : "This project",
}));
const VISIBILITIES = [
  { id: "private", label: "Private" },
  { id: "shareable", label: "Shareable" },
] as const;

function NoteForm({
  of,
  draft,
  unchanged,
  busy,
  blocked,
  onDraft,
  onSend,
  onCancel,
}: {
  of: MemoryEntryView | undefined;
  draft: NoteDraft;
  unchanged: boolean;
  busy: boolean;
  blocked: string | undefined;
  onDraft: (draft: NoteDraft) => void;
  onSend: (params: MemoryAddParams) => void;
  onCancel: () => void;
}): JSX.Element {
  const base = useId();
  const first = useRef<HTMLTextAreaElement>(null);
  useEffect(() => first.current?.focus(), []);
  const [tried, setTried] = useState(false);
  const checked = checkDraft(draft);
  const problems: NoteProblems = tried && !checked.ok ? checked.problems : {};
  const set = <K extends keyof NoteDraft>(key: K, value: NoteDraft[K]): void => onDraft({ ...draft, [key]: value });
  const cannot =
    blocked ??
    (busy
      ? "This note is on its way."
      : of !== undefined && unchanged
        ? "Nothing has changed in this note yet."
        : undefined);
  const submit = (event: FormEvent): void => {
    event.preventDefault();
    if (cannot !== undefined) return;
    setTried(true);
    if (checked.ok) onSend(checked.params);
  };
  const typed = (key: keyof NoteProblems, label: string, help: string, rows: number): JSX.Element => {
    const problem = problems[key];
    const control = {
      id: `${base}-${key}`,
      className: `orrery-input orrery-memory__field-input ${problem === undefined ? "" : "orrery-input--invalid "}${textClass(key === "topic" ? "mono-body" : "body")}`,
      value: draft[key],
      "aria-describedby": `${base}-${key}-help`,
      ...(problem === undefined ? {} : { "aria-invalid": true as const }),
    };
    return (
      <div className="orrery-memory__field">
        <label className={textClass("label-strong")} htmlFor={control.id}>
          {label}
        </label>
        {rows > 1 ? (
          <textarea
            {...control}
            {...(key === "text" ? { ref: first } : {})}
            rows={rows}
            onChange={(event) => set(key, event.target.value)}
          />
        ) : (
          <input {...control} type="text" onChange={(event) => set(key, event.target.value)} />
        )}
        <span
          id={`${base}-${key}-help`}
          className={`${problem === undefined ? "orrery-field__help" : "orrery-field__error"} ${textClass("caption")}`}
        >
          {problem ?? help}
        </span>
      </div>
    );
  };
  const choice = <K extends "kind" | "owner" | "place" | "visibility">(
    key: K,
    label: string,
    items: readonly { id: NoteDraft[K]; label: string }[],
  ): JSX.Element => {
    const current = items.find((item) => item.id === draft[key])?.label ?? draft[key];
    return (
      <div className="orrery-memory__choice">
        <Text style="caption">{label}</Text>
        <Menu
          label={`${label}, currently ${current}`}
          items={items}
          triggerClassName={`orrery-btn ${textClass("caption")} orrery-btn--sm`}
          onChoose={(item) => set(key, item.id as NoteDraft[K])}
        >
          {current}
          <Caret />
        </Menu>
      </div>
    );
  };
  return (
    <form className="orrery-memory__form" aria-label={of === undefined ? "New note" : "Edit note"} onSubmit={submit}>
      <Text style="heading" as="h2">
        {of === undefined ? "Remember something" : "Edit this note"}
      </Text>
      {of !== undefined && (
        <Text style="caption">
          Saving writes a new note in place of this one, which is kept as superseded.
          {of.level === "L3" ? " The new note is not pinned until you pin it." : ""}
          {` It still belongs to ${of.owner.kind === "user" ? "you" : "everyone on this project"} and applies ${placeWords(of.place)}.`}
        </Text>
      )}
      {typed("text", "Note", "What an agent should know, as you would tell it.", 4)}
      {typed("why", "Why", "Optional. The reason helps an agent judge when it applies.", 2)}
      {typed("topic", "Topic", "Optional. Notes on one topic are compared, like test-runner.", 1)}
      <div className="orrery-memory__choices">
        {choice("kind", "Kind", KINDS)}
        {of === undefined && choice("owner", "Belongs to", OWNERS)}
        {of === undefined && choice("place", "Applies", PLACES)}
        {choice("visibility", "Visibility", VISIBILITIES)}
      </div>
      {draft.visibility === "private" && (
        <Text style="caption">
          A private note is never written outside Orrery, and sessions are told it only while Settings lets private
          notes into sessions.
        </Text>
      )}
      <div className="orrery-memory__actions">
        <Button type="submit" tone="primary" {...off(cannot)}>
          {of === undefined ? "Remember" : "Save as a new note"}
        </Button>
        <Button onClick={onCancel}>Cancel</Button>
      </div>
    </form>
  );
}

/* ---------- learning ---------- */

/** Whether Orrery learns here, from the configuration file, and the way to pause it. */
function Learning({ onOpen }: { onOpen: (url: string) => void }): JSX.Element {
  const studio = useConfigurationStudio();
  if (studio === undefined) {
    return (
      <Text style="caption">
        This app has not read the configuration here, so it cannot say whether learning is paused.
      </Text>
    );
  }
  const draft = studio.value;
  const { paused, consolidates, drafted } = learningState(studio.source.config.parsed, draft);
  const wanted = !(drafted ?? paused);
  const edits = pauseEdits(draft, wanted);
  const access = studio.editAccess(edits);
  const cannot =
    studio.mode !== "form"
      ? "The configuration is open in Edit YAML. Change it there, or switch Settings back to Form."
      : access.allowed
        ? undefined
        : access.reason;
  return (
    <section className="orrery-memory__learning" aria-label="Learning">
      <Text style="body-strong" as="h2">
        {paused ? "Learning is paused" : consolidates ? "Orrery is learning" : "Orrery is not learning here"}
      </Text>
      <Text style="caption">
        {paused
          ? "No new notes are learned or made active on their own. What memory holds is unchanged."
          : consolidates
            ? "After a request ends, Orrery reads its record and proposes notes."
            : "Learning from finished requests is off in Settings, so only people and agents add notes."}
      </Text>
      {drafted !== undefined && (
        <Text style="caption">
          {`A change to ${drafted ? "pause" : "resume"} learning is waiting in Settings to be saved.`}
        </Text>
      )}
      <div className="orrery-memory__actions">
        {drafted !== undefined && (
          <Button size="sm" onClick={() => onOpen(settingsUrl())}>
            Review in Settings
          </Button>
        )}
        {drafted === undefined && (
          <Button
            size="sm"
            {...off(cannot)}
            onClick={() => {
              studio.edit(edits);
              onOpen(settingsUrl());
            }}
          >
            {wanted ? "Pause learning in Settings" : "Resume learning in Settings"}
          </Button>
        )}
      </div>
    </section>
  );
}
