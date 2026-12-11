/**
 * The Views surface (#1971; incubating `agent-ui`): where a person's own views live.
 *
 * A view is a screen somebody asked for, described as data, usually by an agent. This surface
 * is the part that is Orrery's and the person's: the list of their views, the frame around the
 * one that is open, and the choices only they make. It draws nothing of its own inside a view;
 * that is `agent-ui/RenderView`, which reads the spec before it draws any of it.
 *
 * - **A split.** The list (Pinned, then Drafts, then the rest) and, across a `PaneSplitter`,
 *   the open view in a `ViewFrame` whose body is the one scrolling region. The list scrolls by
 *   itself. It is a `map` and not a `VirtualList`: the daemon keeps at most a hundred views a
 *   person (`UI_VIEW_QUOTAS.views`), and a row here grows into a two-line variant to confirm a
 *   delete, which a windowed row cannot do.
 * - **The header is the chrome's.** The view's name and id token are a crumb (Copy link and
 *   Copy id are the crumb's own menu), and the controls are handed up beside it: Revisions,
 *   Use this revision or Keep, Pin or Unpin, and More with Rename and Delete.
 * - **Looking is never choosing.** Choosing a revision under Revisions previews it. Which
 *   revision the person sees elsewhere moves only when they press Use this revision or Keep,
 *   which is their own `ui.views.activate`. A draft, a preview and a waiting proposal each say
 *   what they are, and whose, in the bar under the frame's head.
 * - **An agent's work is labelled as an agent's.** A draft an agent saved is "agent draft" in
 *   the list and "Draft from the coordinator" (or "an agent") in the frame, from the author the
 *   daemon recorded, never from anything the spec says.
 * - **Delete has no way back, so it confirms on the view's own row** (RULES.md rule 17): Keep
 *   first and focused, ✕ Confirm delete in the danger tone, the consequence as the row's second
 *   line, `Esc` through the layer stack. Rename is an edit with a Cancel and does not ask.
 * - **Focus is never dropped.** When Keep or Use this revision leaves the header, focus moves
 *   to the control beside it; when a deleted view's row leaves, to the row that takes its place
 *   (`focusAfterLeaving`), or to the list when none is left.
 * - **A write control is absent where the daemon does not offer the method** (a `--read-only`
 *   daemon lists the reads only) and disabled with the reason while the daemon is away.
 * - **A choice belongs to the connection it was shown under.** Each control sends the binding of
 *   the read it was drawn from, and a question (rename, confirm delete) the binding it was
 *   asked under; the main process refuses one whose daemon or grant has changed since. A
 *   question still open when the connection moves is withdrawn, not carried over.
 *
 * A view's name is drawn in the list, the header and the frame, and is offered to the palette.
 * It is never put in the title bar, the waiting count, Attention or an OS notification.
 */
import {
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type FocusEvent as ReactFocusEvent,
  type FormEvent,
  type JSX,
  type ReactNode,
} from "react";
import { CHROME_GLYPHS } from "@orrery/design";
import {
  UI_DATA_QUERY_METHOD,
  UI_VIEWS_ACTIVATE_METHOD,
  UI_VIEWS_DELETE_METHOD,
  UI_VIEWS_PIN_METHOD,
  UI_VIEWS_RENAME_METHOD,
  UI_VIEWS_UNPIN_METHOD,
  type UiViewRevisionInfo,
  type UiViewSummary,
} from "@orrery/protocol";
import { RenderView } from "../agent-ui/render-view.js";
import { readSpec } from "../agent-ui/spec.js";
import { useViewData } from "../agent-ui/use-view-data.js";
import { oldestRead } from "../agent-ui/view-data.js";
import { PaneSplitter } from "../chrome/pane-splitter.js";
import { readConnectionScope, useConnectionScope } from "../chrome/use-connection-scope.js";
import { writability, type Connection } from "../connection.js";
import { useTransientLayer } from "../layers-context.js";
import {
  Button,
  Chip,
  Menu,
  ObjectId,
  StateView,
  Text,
  Time,
  ViewFrame,
  counted,
  focusAfterLeaving,
  formatAbsolute,
  textClass,
  useIdTails,
  type Crumb,
  type MenuItem,
} from "../ui/index.js";
import { useViewRevision, useViews, type ViewReport, type ViewRevisionResult, type ViewsFeed } from "./use-views.js";
import {
  authorWords,
  checkTitle,
  deleteConsequence,
  groupViews,
  listOrder,
  rowBadge,
  viewNotice,
} from "./views-model.js";
import "./views.css";

/** What a link or the palette asked the surface to show. One object per navigation. */
export interface ViewRequest {
  viewId: string;
  revision?: number;
}

export interface ViewsSurfaceProps {
  connection: Connection;
  /** `orrery://view/<id>[?rev=<n>]`, as the route table read it. */
  open?: ViewRequest | undefined;
  /** The route table's opener: where a row inside a view goes. */
  onOpen: (url: string) => void;
  /** The chrome's object header: the open view's crumb and its controls. */
  onHeader?: (header: { crumbs: readonly Crumb[]; actions: ReactNode }) => void;
}

/** Which of the person's choices this daemon takes. An absent one has no control. */
interface Offered {
  activate: boolean;
  pin: boolean;
  unpin: boolean;
  rename: boolean;
  remove: boolean;
}

const NO_CRUMBS: readonly Crumb[] = [];

export function ViewsSurface({ connection, open, onOpen, onHeader }: ViewsSurfaceProps): JSX.Element {
  const live = connection.state === "live";
  const feed = useViews(live);
  const { state } = feed;
  const bridge = window.orrery.ui;
  /* The daemon and the grant what is on screen was read under (`use-views.ts`). */
  const scope = useConnectionScope();

  const offered = useMemo<Offered>(() => {
    const has = (method: string): boolean => bridge?.views !== undefined && connection.methods.includes(method);
    return {
      activate: has(UI_VIEWS_ACTIVATE_METHOD),
      pin: has(UI_VIEWS_PIN_METHOD),
      unpin: has(UI_VIEWS_UNPIN_METHOD),
      rename: has(UI_VIEWS_RENAME_METHOD),
      remove: has(UI_VIEWS_DELETE_METHOD),
    };
  }, [bridge, connection.methods]);
  /* Why a write cannot be sent right now, for `Button`'s `disabledReason`. Not
     `useWritability()` whole: that asks for run control, and a daemon may keep views without it. */
  const blocked = useMemo(() => {
    if (live) return undefined;
    const answer = writability(connection);
    return answer.can ? "the daemon is not answering" : answer.reason;
  }, [connection, live]);

  const views = state.phase === "ready" ? state.views : undefined;
  const ordered = useMemo(() => listOrder(views ?? []), [views]);

  /* What is open: what a link last asked for, then whatever the person chose here. Looking at
     another view or another revision is local; nothing is written and no route is needed. */
  const [selection, setSelection] = useState<ViewRequest | undefined>(open);
  useEffect(() => {
    if (open !== undefined) setSelection(open);
  }, [open]);
  const selected = selection ?? (ordered[0] === undefined ? undefined : { viewId: ordered[0].id });
  const summary = views?.find((view) => view.id === selected?.viewId);
  /* The current revision named outright is the current revision. */
  const revision =
    selected?.revision !== undefined && selected.revision !== summary?.currentRevision ? selected.revision : undefined;
  const shown = useViewRevision(selected?.viewId, revision, summary?.seq, live);
  const view = summary ?? (shown.phase === "ready" ? shown.result.view : undefined);

  /* An open question, with the connection binding of what it was asked about: the answer is
     sent under that binding and no other, so the main process can refuse one that outlived it. */
  const [renaming, setRenaming] = useState<{ binding: string } | undefined>(undefined);
  const [armed, setArmed] = useState<{ viewId: string; binding: string } | undefined>(undefined);
  /* A question about a view that is no longer open, or no longer there, is withdrawn; and so is
     one asked under a daemon or a grant the app is no longer on. */
  useEffect(() => {
    setRenaming(undefined);
    setArmed(undefined);
  }, [selected?.viewId, scope]);

  const moreId = useId();
  const focusMore = useCallback(() => {
    queueMicrotask(() => document.getElementById(moreId)?.focus());
  }, [moreId]);

  const select = useCallback((viewId: string) => setSelection({ viewId }), []);
  const preview = useCallback(
    (viewId: string, number: number | undefined) =>
      setSelection(number === undefined ? { viewId } : { viewId, revision: number }),
    [],
  );
  const { activate, pin, unpin, rename, remove } = feed;
  const use = useCallback(
    (viewId: string, number: number, binding: string) => {
      void activate(viewId, number, binding).then((taken) => {
        // The revision in use is the one the person sees: the preview is over.
        if (taken) setSelection((current) => (current?.viewId === viewId ? { viewId } : current));
      });
    },
    [activate],
  );
  const confirmDelete = useCallback(
    (target: UiViewSummary, binding: string) => {
      setArmed(undefined);
      void remove(target, binding).then((gone) => {
        if (gone) setSelection((current) => (current?.viewId === target.id ? undefined : current));
      });
    },
    [remove],
  );

  /* ---------- the chrome's header: the view's crumb and its controls ---------- */

  /* The header's controls outlast a read: choosing another revision of the open view puts the
     next one on its way, and controls that left for that moment would take focus with them
     (the Revisions trigger has it, having just closed its menu). So the last answer for this
     view stands in until the next one lands. */
  const result = shown.phase === "ready" ? shown.result : shown.phase === "loading" ? shown.previous : undefined;
  const busy = view !== undefined && feed.busy.has(view.id);
  const crumbs = useMemo<readonly Crumb[]>(
    () => (view === undefined ? NO_CRUMBS : [{ type: "view", id: view.id, label: view.title, current: true }]),
    [view],
  );
  const actions = useMemo(
    () =>
      view === undefined || result === undefined ? null : (
        <ViewActions
          view={view}
          shown={result.revision.number}
          history={result.history}
          offered={offered}
          busy={busy}
          blocked={blocked}
          moreId={moreId}
          onPreview={(number) => preview(view.id, number)}
          /* Each choice carries the binding of the read these controls were drawn from. */
          onUse={(number) => use(view.id, number, result.binding)}
          onPin={() => void (view.pinned ? unpin(view.id, result.binding) : pin(view.id, result.binding))}
          onRename={() => setRenaming({ binding: result.binding })}
          onDelete={() => setArmed({ viewId: view.id, binding: result.binding })}
        />
      ),
    [view, result, offered, busy, blocked, moreId, preview, use, pin, unpin],
  );
  const report = useRef(onHeader);
  report.current = onHeader;
  useEffect(() => report.current?.({ crumbs, actions }), [crumbs, actions]);

  /* ---------- what stands in for the whole surface ---------- */

  let detail: JSX.Element;
  if (state.phase === "loading") {
    detail = live ? (
      <StateView kind="loading" title="Loading your views" />
    ) : (
      <StateView
        kind="disconnected"
        title="No daemon is answering"
        body="Your views are kept by the daemon. They are read when it answers."
      />
    );
  } else if (state.phase === "error") {
    detail = (
      <StateView
        kind="error"
        title="Could not read your views"
        body={state.error.message}
        action={{ label: "Try again", onClick: feed.reload }}
      />
    );
  } else if (selected === undefined) {
    detail = (
      <StateView
        kind="empty"
        title="No views yet"
        body="A view is a screen you asked for. When an agent proposes one for you, it appears here as a draft for you to keep or delete."
      />
    );
  } else if (shown.phase === "missing") {
    detail = (
      <div className="orrery-views__missing">
        <StateView
          kind="not-found"
          title="No view here matches"
          body="It may have been deleted, or it is not one of yours. A draft nobody kept is removed after a while."
        />
        {/* The id the link named, whole: it is what a person compares against the one they meant. */}
        <ObjectId id={selected.viewId} kind="view" variant="full" />
      </div>
    );
  } else if (shown.phase === "error") {
    detail = <StateView kind="error" title="Could not read this view" body={shown.error.message} />;
  } else if (shown.phase === "loading" || view === undefined) {
    detail = live ? (
      <StateView kind="loading" title="Loading the view" />
    ) : (
      <StateView
        kind="disconnected"
        title="No daemon is answering"
        body="This view was not read before the daemon went away."
      />
    );
  } else {
    detail = (
      <OpenView
        /* Keyed by what is drawn: another revision is another spec and other bindings. */
        key={`${view.id}@${shown.result.revision.number}`}
        view={view}
        result={shown.result}
        connection={connection}
        onOpen={onOpen}
      />
    );
  }

  return (
    <div className="orrery-views">
      <ViewList
        views={views ?? []}
        asOf={state.phase === "ready" ? state.asOf : undefined}
        live={live}
        selected={selected?.viewId}
        armed={armed?.viewId}
        held={view !== undefined && view.id === armed?.viewId ? result?.history.length : undefined}
        feed={feed}
        onSelect={select}
        onKeep={() => {
          setArmed(undefined);
          focusMore();
        }}
        /* Sent under the binding the question was asked under, not whichever is current now. */
        onConfirm={(target) => {
          if (armed !== undefined && armed.viewId === target.id) confirmDelete(target, armed.binding);
        }}
      />
      <PaneSplitter boundary="views-list" label="Resize the views list" />
      <div className="orrery-views__detail">
        {renaming !== undefined && view !== undefined && (
          <RenameBar
            view={view}
            blocked={blocked}
            onSave={(title) => rename(view.id, title, renaming.binding)}
            onClose={() => {
              setRenaming(undefined);
              focusMore();
            }}
          />
        )}
        {view !== undefined && feed.report?.viewId === view.id && feed.report.failed && (
          <p className={`orrery-views__refusal ${textClass("caption")}`}>{feed.report.message}</p>
        )}
        {detail}
      </div>
    </div>
  );
}

/* ---------- the open view ---------- */

interface OpenViewProps {
  view: UiViewSummary;
  result: ViewRevisionResult;
  connection: Connection;
  onOpen: (url: string) => void;
}

/**
 * One revision, framed and drawn. The frame's three facts are the daemon's record and this
 * app's clock of what it read: the author the daemon recorded, the revision number, and the
 * oldest read among the bindings on screen. With nothing read, it says so.
 */
function OpenView({ view, result, connection, onOpen }: OpenViewProps): JSX.Element {
  const live = connection.state === "live";
  const { revision } = result;
  const author = authorWords(revision.author);
  /* Read here only for the binding ids to ask for; `RenderView` reads the spec again itself
     before it draws anything, and a spec that does not read asks for nothing. */
  const bindings = useMemo(() => {
    if (revision.issues !== undefined) return [];
    const reading = readSpec(revision.spec);
    return reading.ok ? Object.keys(reading.spec.data ?? {}) : [];
  }, [revision]);
  const query = connection.methods.includes(UI_DATA_QUERY_METHOD) ? window.orrery.ui?.data.query : undefined;
  /* The data belongs to the daemon and grant the view is shown under, and to this revision. */
  const scope = useConnectionScope();
  const data = useViewData({
    viewId: view.id,
    revision: revision.number,
    bindings,
    query,
    live,
    scope,
    readScope: readConnectionScope,
  });
  const notice = viewNotice(view, revision, (at) => formatAbsolute(at));

  return (
    <ViewFrame
      title={view.title}
      author={author}
      revision={revision.number}
      {...(oldestRead(data) === undefined ? {} : { dataAsOf: oldestRead(data)! })}
      {...(notice === undefined ? {} : { notice })}
      className="orrery-views__frame"
    >
      {revision.note !== undefined && (
        /* The author's own words about the revision, labelled as theirs. Plain text. */
        <p className={`orrery-views__change ${textClass("caption")}`}>
          <span className="orrery-views__change-by">{`Change note from ${author}`}</span>
          <span className={`orrery-views__change-text ${textClass("body")}`}>{revision.note}</span>
        </p>
      )}
      {revision.issues !== undefined ? (
        <StateView
          kind="unavailable"
          title="This daemon no longer accepts this view"
          body="It was saved by a version of Orrery with a different catalog. Nothing from it is shown."
        />
      ) : (
        <RenderView
          spec={revision.spec}
          data={data}
          author={author}
          onOpen={onOpen}
          timeShow={live ? "both" : "absolute"}
        />
      )}
    </ViewFrame>
  );
}

/* ---------- the header's controls ---------- */

interface ViewActionsProps {
  view: UiViewSummary;
  /** The revision on screen. */
  shown: number;
  /** Every revision the view still holds, oldest first. */
  history: readonly UiViewRevisionInfo[];
  offered: Offered;
  busy: boolean;
  blocked: string | undefined;
  /** The id the More trigger carries, so focus can be handed back to it. */
  moreId: string;
  onPreview: (revision: number | undefined) => void;
  onUse: (revision: number) => void;
  onPin: () => void;
  onRename: () => void;
  onDelete: () => void;
}

const RENAME = "rename";
const DELETE = "delete";

export function ViewActions({
  view,
  shown,
  history,
  offered,
  busy,
  blocked,
  moreId,
  onPreview,
  onUse,
  onPin,
  onRename,
  onDelete,
}: ViewActionsProps): JSX.Element {
  const previewing = shown !== view.currentRevision;
  const disabled = busy || blocked !== undefined;
  const reason = blocked ?? "a change to this view is on its way";

  /* Newest first: the revision a person is most likely to be looking for is the latest. */
  const revisions: MenuItem[] = [...history].reverse().map((entry) => ({
    id: String(entry.number),
    label: `Revision ${entry.number} from ${authorWords(entry.author)}, ${formatAbsolute(new Date(entry.at))}`,
    ...(entry.number === view.currentRevision ? { hint: "current" } : entry.number === shown ? { hint: "shown" } : {}),
  }));

  const pinnable = view.pinned ? offered.unpin : offered.pin;
  /* The one control that comes and goes: Use this revision while a preview is open, Keep
     while a draft's own revision is. Both are the person's `ui.views.activate`. */
  const primary = !offered.activate ? undefined : previewing ? "use" : view.status === "draft" ? "keep" : undefined;
  const more: MenuItem[] =
    offered.rename || offered.remove
      ? [
          { id: RENAME, label: "Rename", ...(offered.rename && !disabled ? {} : { disabled: true }) },
          ...(offered.remove
            ? [{ id: DELETE, label: "Delete", danger: true, ...(disabled ? { disabled: true } : {}) }]
            : []),
        ]
      : [];

  /* When the primary control leaves holding focus, the control beside it takes it (rule 10). */
  const keys = useMemo(
    () => [
      "revisions",
      ...(primary ? [primary] : []),
      ...(pinnable ? ["pin"] : []),
      ...(more.length > 0 ? ["more"] : []),
    ],
    [primary, pinnable, more.length],
  );
  const root = useRef<HTMLDivElement>(null);
  const drawn = useRef(keys);
  const pressed = useRef<string | undefined>(undefined);
  useLayoutEffect(() => {
    const before = drawn.current;
    drawn.current = keys;
    const gone = pressed.current;
    if (gone === undefined || keys.includes(gone)) return;
    pressed.current = undefined;
    // Focus a person has since put somewhere else stays where they put it.
    if (document.activeElement !== null && document.activeElement !== document.body) return;
    const at = focusAfterLeaving(before, keys, gone);
    if (at === undefined) return;
    const next = root.current?.querySelector<HTMLElement>(`[data-view-action="${keys[at]}"]`);
    // A menu's slot is a wrapper: its trigger is the control.
    (next instanceof HTMLButtonElement ? next : next?.querySelector("button"))?.focus();
  }, [keys]);

  return (
    <div className="orrery-views__actions" ref={root}>
      <span data-view-action="revisions" className="orrery-views__action">
        <Menu
          label="Revisions"
          items={revisions}
          onChoose={(item) => {
            const number = Number(item.id);
            onPreview(number === view.currentRevision ? undefined : number);
          }}
          triggerClassName={`orrery-btn ${textClass("label")}`}
          note="Choosing a revision shows it here. The revision you see does not change until you use one."
        >
          {`Revision ${shown}`}
        </Menu>
      </span>
      {primary !== undefined && (
        <Button
          tone="primary"
          data-view-action={primary}
          disabled={disabled}
          disabledReason={reason}
          onClick={() => {
            pressed.current = primary;
            onUse(shown);
          }}
        >
          {primary === "use" ? "Use this revision" : "Keep"}
        </Button>
      )}
      {pinnable && (
        <Button data-view-action="pin" disabled={disabled} disabledReason={reason} onClick={onPin}>
          {view.pinned ? "Unpin" : "Pin"}
        </Button>
      )}
      {more.length > 0 && (
        <span data-view-action="more" className="orrery-views__action">
          <Menu
            label="More actions for this view"
            items={more}
            onChoose={(item) => (item.id === RENAME ? onRename() : onDelete())}
            triggerClassName={`orrery-btn ${textClass("label")}`}
            triggerProps={{ id: moreId }}
          >
            More
          </Menu>
        </span>
      )}
    </div>
  );
}

/* ---------- rename ---------- */

interface RenameBarProps {
  view: UiViewSummary;
  blocked: string | undefined;
  onSave: (title: string) => Promise<boolean>;
  onClose: () => void;
}

/**
 * The view's name, edited in place above its frame. An edit with a way back (Cancel, `Esc`,
 * and renaming again), so it does not confirm. The name is checked as the daemon will check
 * it before it is sent, and a refusal keeps what was typed.
 */
function RenameBar({ view, blocked, onSave, onClose }: RenameBarProps): JSX.Element {
  const [text, setText] = useState(view.title);
  const [problem, setProblem] = useState<string | undefined>(undefined);
  const [saving, setSaving] = useState(false);
  const input = useRef<HTMLInputElement>(null);
  const inputId = useId();
  const problemId = useId();
  useTransientLayer(true, { name: "view-rename", close: onClose });
  useEffect(() => {
    input.current?.focus();
    input.current?.select();
  }, []);

  const submit = (event: FormEvent): void => {
    event.preventDefault();
    if (saving) return;
    const checked = checkTitle(text);
    if (!checked.ok) {
      setProblem(checked.reason);
      return;
    }
    if (checked.title === view.title) {
      onClose();
      return;
    }
    setSaving(true);
    void onSave(checked.title).then((taken) => {
      setSaving(false);
      // A refusal is said on the view, under this bar; what was typed stays.
      if (taken) onClose();
    });
  };

  return (
    <form className="orrery-views__rename" onSubmit={submit} aria-label="Rename this view">
      <label className={`orrery-views__rename-label ${textClass("label-strong")}`} htmlFor={inputId}>
        Name
      </label>
      <input
        ref={input}
        id={inputId}
        className={`orrery-input orrery-views__name-input ${textClass("body")}${problem ? " orrery-input--invalid" : ""}`}
        value={text}
        onChange={(event) => {
          setText(event.target.value);
          setProblem(undefined);
        }}
        {...(problem === undefined ? {} : { "aria-invalid": true, "aria-describedby": problemId })}
      />
      <Button
        tone="primary"
        type="submit"
        disabled={saving || blocked !== undefined}
        disabledReason={blocked ?? "saving the name"}
      >
        Save name
      </Button>
      <Button type="button" onClick={onClose}>
        Cancel
      </Button>
      {problem !== undefined && (
        <span id={problemId} className={`orrery-views__rename-problem ${textClass("caption")}`} role="alert">
          {problem}
        </span>
      )}
    </form>
  );
}

/* ---------- the list ---------- */

interface ViewListProps {
  views: readonly UiViewSummary[];
  asOf: string | undefined;
  live: boolean;
  selected: string | undefined;
  /** The view whose row is asking to confirm a delete. */
  armed: string | undefined;
  /** How many revisions the armed view holds, when that is in hand. */
  held: number | undefined;
  feed: ViewsFeed;
  onSelect: (viewId: string) => void;
  onKeep: () => void;
  onConfirm: (view: UiViewSummary) => void;
}

function ViewList({
  views,
  asOf,
  live,
  selected,
  armed,
  held,
  feed,
  onSelect,
  onKeep,
  onConfirm,
}: ViewListProps): JSX.Element {
  const groups = useMemo(() => groupViews(views), [views]);
  const keys = useMemo(() => groups.flatMap((group) => group.views.map((view) => view.id)), [groups]);
  const tailOf = useIdTails(keys);
  const section = useRef<HTMLElement>(null);

  /* The rows as the last commit drew them, and the one that left holding focus: written by the
     row's own unmount, in the same commit as the effect below that reads it (the claims list's
     arrangement, `agents-surface.tsx`). */
  const drawn = useRef(keys);
  const leftHoldingFocus = useRef<string | undefined>(undefined);
  const onLeaveHoldingFocus = useCallback((key: string) => {
    leftHoldingFocus.current = key;
  }, []);
  useLayoutEffect(() => {
    const before = drawn.current;
    drawn.current = keys;
    const gone = leftHoldingFocus.current;
    leftHoldingFocus.current = undefined;
    if (gone === undefined || keys.includes(gone)) return;
    if (document.activeElement !== null && document.activeElement !== document.body) return;
    const at = focusAfterLeaving(before, keys, gone);
    const rows = section.current?.querySelectorAll<HTMLElement>("[data-view-row]");
    ((at === undefined ? undefined : rows?.[at]) ?? section.current)?.focus();
  }, [keys]);

  /* A delete's result, once its row has left: where copies may remain is the daemon's to say. */
  const report = feed.report;
  const orphaned: ViewReport | undefined =
    report !== undefined && !views.some((view) => view.id === report.viewId) ? report : undefined;

  return (
    /* Focusable from script and never a `Tab` stop: where focus goes when the last row leaves. */
    <section ref={section} className="orrery-views__list" aria-label="Your views" tabIndex={-1}>
      <div className="orrery-views__list-head">
        <Text style="heading" as="h2">
          Your views
        </Text>
        <Text style="caption" className="orrery-views__count">
          {counted(views.length, "view")}
        </Text>
      </div>
      {!live && asOf !== undefined && (
        <p className={`orrery-views__known ${textClass("caption")}`}>
          <span>Last known, read</span>
          <Time at={new Date(asOf)} show="absolute" />
        </p>
      )}
      {orphaned !== undefined && (
        /* Not a live region: `use-views.ts` has already said it into the app's one announcer. */
        <p
          className={`orrery-views__note ${textClass("caption")}${orphaned.failed ? " orrery-views__note--failed" : ""}`}
        >
          {orphaned.message}
        </p>
      )}
      {groups.map((group) => (
        <div key={group.id} className="orrery-views__group">
          <h3 className={`orrery-eyebrow ${textClass("eyebrow")}`}>{group.label}</h3>
          <ul className="orrery-views__rows">
            {group.views.map((view) => (
              <ViewRow
                key={view.id}
                view={view}
                tail={tailOf(view.id)}
                selected={view.id === selected}
                armed={view.id === armed}
                held={view.id === armed ? held : undefined}
                onSelect={onSelect}
                onKeep={onKeep}
                onConfirm={onConfirm}
                onLeaveHoldingFocus={onLeaveHoldingFocus}
              />
            ))}
          </ul>
        </div>
      ))}
    </section>
  );
}

interface ViewRowProps {
  view: UiViewSummary;
  tail: string;
  selected: boolean;
  armed: boolean;
  held: number | undefined;
  onSelect: (viewId: string) => void;
  onKeep: () => void;
  onConfirm: (view: UiViewSummary) => void;
  onLeaveHoldingFocus: (key: string) => void;
}

/**
 * One view. At rest: its name and id token, and a badge for what waits there (an agent's draft,
 * a proposal). Asked to confirm a delete, the row is its declared two-line variant: **Keep**
 * first and focused, **✕ Confirm delete** in the danger tone, and under them what deleting
 * does. `Esc`, Keep and focus leaving the row all keep the view.
 */
function ViewRow({
  view,
  tail,
  selected,
  armed,
  held,
  onSelect,
  onKeep,
  onConfirm,
  onLeaveHoldingFocus,
}: ViewRowProps): JSX.Element {
  const row = useRef<HTMLLIElement>(null);
  const consequenceId = useId();
  const badge = rowBadge(view);
  const consequence = deleteConsequence(view, held);
  /* Whether focus has landed in the armed controls yet: until it has, a `focusout` is the
     header's menu closing, not the person moving away. */
  const settled = useRef(false);

  useTransientLayer(armed, { name: "view-delete-confirm", close: onKeep });

  useLayoutEffect(() => {
    if (!armed) {
      settled.current = false;
      return;
    }
    /* After the menu that armed the row has handed focus back to its trigger. */
    queueMicrotask(() => {
      row.current?.querySelector<HTMLElement>("[data-view-keep]")?.focus();
      settled.current = true;
    });
  }, [armed]);

  useLayoutEffect(() => {
    const element = row.current;
    return () => {
      if (element?.contains(document.activeElement)) onLeaveHoldingFocus(view.id);
    };
  }, [view.id, onLeaveHoldingFocus]);

  const onBlur = (event: ReactFocusEvent<HTMLLIElement>): void => {
    if (!armed || !settled.current) return;
    const next = event.relatedTarget;
    if (next !== null && event.currentTarget.contains(next)) return;
    // The window lost focus, not the row: the person comes back to the same question.
    if (next === null && !document.hasFocus()) return;
    onKeep();
  };

  const className = [
    "orrery-views__row",
    selected ? "orrery-views__row--selected" : "",
    /* Two declared heights and no third: a row with something waiting says what on its second
       line, and an armed row says what deleting does there instead. */
    armed || badge !== undefined ? "orrery-views__row--two-line" : "",
    armed ? "orrery-views__row--armed" : badge !== undefined ? "orrery-views__row--noted" : "",
  ]
    .filter(Boolean)
    .join(" ");

  return (
    <li className={className} ref={row} onBlur={onBlur}>
      <button
        type="button"
        className={`orrery-views__open ${textClass("label")}`}
        data-view-row=""
        aria-current={selected ? "true" : undefined}
        onClick={() => onSelect(view.id)}
      >
        <ObjectId id={view.id} kind="view" name={view.title} tail={tail} />
      </button>
      {badge !== undefined && !armed && (
        <span className="orrery-views__badge" title={badge.title}>
          <Chip>{badge.label}</Chip>
        </span>
      )}
      {armed && (
        <>
          <span className="orrery-views__ask" role="group" aria-label={`Confirm deleting ${view.title}`}>
            <Button size="sm" data-view-keep="" onClick={onKeep}>
              Keep
            </Button>
            <Button
              size="sm"
              tone="danger"
              aria-describedby={consequenceId}
              onClick={() => {
                /* The question goes with the answer. Focus stays on this row, on its own
                   control, so that when the row leaves it is the row that was holding it. */
                row.current?.querySelector<HTMLElement>("[data-view-row]")?.focus();
                onConfirm(view);
              }}
            >
              <span className="orrery-views__danger-glyph" aria-hidden="true">
                {CHROME_GLYPHS.danger}
              </span>{" "}
              Confirm delete
            </Button>
          </span>
          <span id={consequenceId} className={`orrery-views__consequence ${textClass("caption")}`} title={consequence}>
            {consequence}
          </span>
        </>
      )}
    </li>
  );
}
