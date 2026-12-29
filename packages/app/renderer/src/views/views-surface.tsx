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
 * - **Comment and Compare are two ways of looking** (#1972). Comment puts a target on every
 *   node of the open view and the comments in the docked panel (`comment-mode.tsx`); Compare
 *   draws the revision on screen beside another one under a list of what differs
 *   (`compare.tsx`). One at a time: each takes the whole of the open view. Neither changes
 *   which revision the person sees.
 * - **Ask the coordinator to revise** (#1974) sends a plain message, the person's own, to the
 *   coordinator thread the daemon bound the view to (`threadId`): the view by title and id, the
 *   revision on screen and its open comments by id and text, read again at the press
 *   (`revise-model.ts`, `use-ask-revise.ts`). The coordinator's revision arrives as a proposal
 *   like any other; the person compares it and uses it, or not. Sent, it opens the thread in the
 *   docked panel. It is off, saying why, without a coordinator here, a thread or a connection.
 * - **A choice belongs to the connection it was shown under.** Each control sends the binding of
 *   the read it was drawn from, and a question (rename, confirm delete) the binding it was
 *   asked under; the main process refuses one whose daemon or grant has changed since. A
 *   question still open when the connection moves is withdrawn, not carried over. A comment is
 *   the same: its draft belongs to the connection it was begun under, is sent under that
 *   binding with the revision it was written on, and is let go when the connection moves. That
 *   connection is this window's own scope when the first character was typed, and a draft can
 *   only begin on a revision read under it. So a draft never takes up a new grant: the main
 *   process on another daemon or grant refuses it, and when this window hears of the move the
 *   draft is discarded with the rest of the screen, even on the same daemon.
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
  COORDINATOR_SEND_METHOD,
  UI_DATA_QUERY_METHOD,
  UI_FEEDBACK_ADD_METHOD,
  UI_FEEDBACK_LIST_METHOD,
  UI_FEEDBACK_RESOLVE_METHOD,
  UI_VIEWS_ACTIVATE_METHOD,
  UI_VIEWS_DELETE_METHOD,
  UI_VIEWS_PIN_METHOD,
  UI_VIEWS_RENAME_METHOD,
  UI_VIEWS_UNPIN_METHOD,
  type UiViewRevisionInfo,
  type UiViewSummary,
} from "@orrery/protocol";
import { outlineOf } from "../agent-ui/outline.js";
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
import {
  CommentPanel,
  CommentTarget,
  CommentTargetsProvider,
  ViewTarget,
  focusTarget,
  type CommentTargets,
} from "./comment-mode.js";
import { CompareView } from "./compare.js";
import { anchorComments, checkComment, openCounts } from "./feedback-model.js";
import { useViewFeedback } from "./use-view-feedback.js";
import { useAskRevise } from "./use-ask-revise.js";
import { reviseBlocked } from "./revise-model.js";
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
  /**
   * The comments, handed up for the docked panel to draw (the dock is the chrome's), or `null`
   * when Comment is off. `open` says whether this report is the person asking to see it
   * (Comment turned on, a target chosen) rather than the same panel with newer content: only
   * the first may open the dock.
   */
  onPanel?: (panel: ViewsPanel | null, options: { open: boolean }) => void;
}

/** What the docked panel shows for Views: its body, and the word its head says. */
export interface ViewsPanel {
  label: string;
  body: ReactNode;
}

/** Which of the person's choices this daemon takes. An absent one has no control. */
interface Offered {
  activate: boolean;
  pin: boolean;
  unpin: boolean;
  rename: boolean;
  remove: boolean;
  /** Reading the comments on a view: Comment exists at all. */
  comments: boolean;
  /** Writing one, and resolving one: each its own method. */
  comment: boolean;
  resolve: boolean;
  /** Ask the coordinator to revise (#1974): the daemon takes a person's message to a thread. */
  coordinator: boolean;
}

const NO_CRUMBS: readonly Crumb[] = [];

export function ViewsSurface({ connection, open, onOpen, onHeader, onPanel }: ViewsSurfaceProps): JSX.Element {
  const live = connection.state === "live";
  const feed = useViews(live);
  const { state } = feed;
  const bridge = window.orrery.ui;
  /* The daemon and the grant what is on screen was read under (`use-views.ts`). */
  const scope = useConnectionScope();

  const offered = useMemo<Offered>(() => {
    const has = (method: string): boolean => bridge?.views !== undefined && connection.methods.includes(method);
    const says = (method: string): boolean => bridge?.feedback !== undefined && connection.methods.includes(method);
    return {
      comments: says(UI_FEEDBACK_LIST_METHOD),
      comment: says(UI_FEEDBACK_LIST_METHOD) && says(UI_FEEDBACK_ADD_METHOD),
      resolve: says(UI_FEEDBACK_LIST_METHOD) && says(UI_FEEDBACK_RESOLVE_METHOD),
      activate: has(UI_VIEWS_ACTIVATE_METHOD),
      pin: has(UI_VIEWS_PIN_METHOD),
      unpin: has(UI_VIEWS_UNPIN_METHOD),
      rename: has(UI_VIEWS_RENAME_METHOD),
      remove: has(UI_VIEWS_DELETE_METHOD),
      coordinator: bridge?.coordinator !== undefined && connection.methods.includes(COORDINATOR_SEND_METHOD),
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
  /* Comment (#1972): on or off for the surface, and where the next comment goes on this view. */
  const [commenting, setCommenting] = useState(false);
  const [anchor, setAnchor] = useState<string | undefined>(undefined);
  /* What is typed and not yet sent, with the connection it was begun under: this window's scope
     when the first character was typed, which is the binding it is sent under and the only
     scope it is shown in. It has no other binding to take up later. */
  const [draftOf, setDraftOf] = useState<{ scope: string; text: string } | undefined>(undefined);
  const draft = draftOf !== undefined && draftOf.scope === scope ? draftOf.text : "";
  const [problem, setProblem] = useState<string | undefined>(undefined);
  const [focusRequest, setFocusRequest] = useState(0);
  const focusAnswered = useRef(0);
  /* Compare (#1972): the revision the one on screen is drawn beside. */
  const [against, setAgainst] = useState<number | undefined>(undefined);
  /* A question about a view that is no longer open, or no longer there, is withdrawn, and so
     is a comment half written about it and a comparison of its revisions; and so is any of
     them asked or written under a daemon or a grant the app is no longer on. */
  useEffect(() => {
    setRenaming(undefined);
    setArmed(undefined);
    setAnchor(undefined);
    setDraftOf(undefined);
    setProblem(undefined);
    setAgainst(undefined);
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

  /* ---------- comment and compare (#1972) ---------- */

  const shownNumber = result?.revision.number;
  /* The revision on screen beside itself is not a comparison. */
  const comparing = against !== undefined && against !== shownNumber ? against : undefined;
  /* And choosing that revision to look at ends the comparison, rather than suspending it. */
  useEffect(() => {
    if (against !== undefined && against === shownNumber) setAgainst(undefined);
  }, [against, shownNumber]);
  const other = useViewRevision(comparing === undefined ? undefined : selected?.viewId, comparing, summary?.seq, live);

  const commentable = commenting && offered.comments && comparing === undefined;
  const feedback = useViewFeedback(view?.id, view?.seq, live, commentable);
  /* The nodes of the revision on screen: what a comment may sit on, and be written on. */
  const outline = useMemo(() => {
    if (result === undefined || result.revision.issues !== undefined) return [];
    const reading = readSpec(result.revision.spec);
    return reading.ok ? outlineOf(reading.spec.root) : [];
  }, [result]);
  const comments = useMemo(
    () => (feedback.state.phase === "ready" ? anchorComments(feedback.state.feedback, outline) : undefined),
    [feedback.state, outline],
  );
  /* A target chosen on one revision that the next does not have is the whole view again. */
  const anchorNode = useMemo(() => outline.find((node) => node.id === anchor), [outline, anchor]);

  /* Whether the next report of the panel is the person asking to see it. */
  const openDock = useRef(false);
  const pick = useCallback((nodeId: string | undefined) => {
    setAnchor(nodeId);
    setProblem(undefined);
    openDock.current = true;
    setFocusRequest((count) => count + 1);
  }, []);
  const targets = useMemo<CommentTargets | undefined>(
    () =>
      commentable
        ? { canWrite: offered.comment, anchor: anchorNode?.id, counts: openCounts(comments ?? []), onPick: pick }
        : undefined,
    [commentable, offered.comment, anchorNode, comments, pick],
  );

  const { add } = feedback;
  const viewId = view?.id;
  /* A draft can begin only on a revision read under this window's own connection: the binding
     the revision came with is the scope, or there is nothing here to write a comment on. */
  const writable = result !== undefined && result.binding === scope;
  const writeDraft = useCallback(
    (text: string) => {
      /* Bound to the scope it is typed under, and to no other: one begun under another scope
         was let go when the scope moved, and one emptied begins again under this same one. */
      setDraftOf(text === "" || !writable ? undefined : { scope, text });
      setProblem(undefined);
    },
    [scope, writable],
  );
  /* The binding a draft is sent under is the scope it was begun under, while that is still this
     window's scope: never the binding of whatever was read since. */
  const draftBinding = draftOf !== undefined && draftOf.scope === scope ? draftOf.scope : undefined;
  const submitComment = useCallback(() => {
    if (viewId === undefined || shownNumber === undefined) return;
    const checked = checkComment(draft);
    if (!checked.ok) {
      setProblem(checked.reason);
      return;
    }
    setProblem(undefined);
    void add(
      {
        viewId,
        revision: shownNumber,
        ...(anchorNode === undefined ? {} : { nodeId: anchorNode.id }),
        text: checked.text,
      },
      /* Under the connection the draft was begun under, not whichever is current at the press. */
      draftBinding,
    ).then((taken) => {
      // A refusal keeps what was typed.
      if (taken) setDraftOf(undefined);
    });
  }, [viewId, shownNumber, draft, draftBinding, anchorNode, add]);

  const panel = useMemo<ViewsPanel | null>(
    () =>
      !commentable || shownNumber === undefined
        ? null
        : {
            label: "Comments",
            body: (
              <CommentPanel
                revision={shownNumber}
                feed={feedback}
                comments={comments}
                anchor={anchorNode}
                canWrite={offered.comment}
                canResolve={offered.resolve}
                blocked={blocked}
                draft={draft}
                problem={problem}
                onDraft={writeDraft}
                onSubmit={submitComment}
                onLocate={focusTarget}
                focusRequest={focusRequest}
                focusAnswered={focusAnswered}
              />
            ),
          },
    [
      commentable,
      shownNumber,
      feedback,
      comments,
      anchorNode,
      offered.comment,
      offered.resolve,
      blocked,
      draft,
      problem,
      writeDraft,
      submitComment,
      focusRequest,
    ],
  );
  const reportPanel = useRef(onPanel);
  reportPanel.current = onPanel;
  useEffect(() => {
    reportPanel.current?.(panel, { open: openDock.current });
    openDock.current = false;
  }, [panel]);
  /* Leaving the surface takes its panel out of the dock. */
  useEffect(() => () => reportPanel.current?.(null, { open: false }), []);

  const toggleComment = useCallback(() => {
    setCommenting((on) => {
      if (!on) {
        openDock.current = true;
        setAgainst(undefined);
      }
      return !on;
    });
  }, []);
  const compare = useCallback((number: number | undefined) => {
    setAgainst(number);
    if (number !== undefined) setCommenting(false);
  }, []);

  /* Ask the coordinator to revise (#1974): a message to the view's thread, under the view's binding. */
  const asking = useAskRevise(onOpen);
  const { ask } = asking;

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
          commenting={commentable}
          comparing={comparing}
          onComment={toggleComment}
          onCompare={compare}
          onPreview={(number) => preview(view.id, number)}
          /* Each choice carries the binding of the read these controls were drawn from. */
          onUse={(number) => use(view.id, number, result.binding)}
          onPin={() => void (view.pinned ? unpin(view.id, result.binding) : pin(view.id, result.binding))}
          onRename={() => setRenaming({ binding: result.binding })}
          onDelete={() => setArmed({ viewId: view.id, binding: result.binding })}
          /* Offered where the daemon has a coordinator to ask, or the view names a thread. */
          revise={
            offered.coordinator || view.threadId !== undefined
              ? {
                  reason: reviseBlocked({
                    threadId: view.threadId,
                    coordinator: offered.coordinator,
                    blocked,
                    sending: asking.sending,
                  }),
                  onAsk: () => void ask(view, result.revision.number, result.binding, offered.comments),
                }
              : undefined
          }
        />
      ),
    [
      view,
      result,
      offered,
      busy,
      blocked,
      moreId,
      commentable,
      comparing,
      toggleComment,
      compare,
      preview,
      use,
      pin,
      unpin,
      asking.sending,
      ask,
    ],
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
  } else if (comparing !== undefined) {
    if (other.phase === "ready") {
      const [before, after] =
        other.result.revision.number < shown.result.revision.number
          ? [other.result, shown.result]
          : [shown.result, other.result];
      detail = (
        <CompareView
          key={`${view.id}@${before.revision.number}-${after.revision.number}`}
          view={view}
          before={before}
          after={after}
          connection={connection}
          onOpen={onOpen}
        />
      );
    } else if (other.phase === "missing") {
      detail = (
        <StateView
          kind="not-found"
          title={`This daemon no longer holds revision ${comparing}`}
          body="A view keeps a bounded number of revisions. Choose another one under Compare."
        />
      );
    } else if (other.phase === "error") {
      detail = <StateView kind="error" title={`Could not read revision ${comparing}`} body={other.error.message} />;
    } else {
      detail = live ? (
        <StateView kind="loading" title={`Loading revision ${comparing}`} />
      ) : (
        <StateView
          kind="disconnected"
          title="No daemon is answering"
          body={`Revision ${comparing} was not read before the daemon went away.`}
        />
      );
    }
  } else {
    detail = (
      <OpenView
        /* Keyed by what is drawn: another revision is another spec and other bindings. */
        key={`${view.id}@${shown.result.revision.number}`}
        view={view}
        result={shown.result}
        connection={connection}
        onOpen={onOpen}
        targets={targets}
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
        {view !== undefined && asking.report?.viewId === view.id && asking.report.failed && (
          <p className={`orrery-views__refusal ${textClass("caption")}`}>{asking.report.message}</p>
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
  /** Comment is on: every node is drawn in its target (#1972). */
  targets?: CommentTargets | undefined;
}

/**
 * One revision, framed and drawn. The frame's three facts are the daemon's record and this
 * app's clock of what it read: the author the daemon recorded, the revision number, and the
 * oldest read among the bindings on screen. With nothing read, it says so.
 */
function OpenView({ view, result, connection, onOpen, targets }: OpenViewProps): JSX.Element {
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
        <CommentTargetsProvider value={targets}>
          <ViewTarget />
          <RenderView
            spec={revision.spec}
            data={data}
            author={author}
            onOpen={onOpen}
            timeShow={live ? "both" : "absolute"}
            frame={targets === undefined ? undefined : CommentTarget}
          />
        </CommentTargetsProvider>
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
  /** Comment is on (#1972). */
  commenting: boolean;
  /** The revision the one on screen is compared with, while comparing. */
  comparing: number | undefined;
  onComment: () => void;
  onCompare: (revision: number | undefined) => void;
  onPreview: (revision: number | undefined) => void;
  onUse: (revision: number) => void;
  onPin: () => void;
  onRename: () => void;
  onDelete: () => void;
  /**
   * Ask the coordinator to revise (#1974): absent where the daemon has no coordinator to ask and
   * the view names no thread; otherwise drawn, and off with `reason` while it cannot be sent.
   */
  revise?: { reason: string | undefined; onAsk: () => void } | undefined;
}

const RENAME = "rename";
const DELETE = "delete";
const STOP = "stop";

export function ViewActions({
  view,
  shown,
  history,
  offered,
  busy,
  blocked,
  moreId,
  commenting,
  comparing,
  onComment,
  onCompare,
  onPreview,
  onUse,
  onPin,
  onRename,
  onDelete,
  revise,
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

  /* Compare: every other revision the view holds, newest first. With one revision there is
     nothing to compare and no control. Stop comparing is first while a comparison is open. */
  const others: MenuItem[] = [...history]
    .reverse()
    .filter((entry) => entry.number !== shown)
    .map((entry) => ({
      id: String(entry.number),
      label: `With revision ${entry.number} from ${authorWords(entry.author)}, ${formatAbsolute(new Date(entry.at))}`,
      ...(entry.number === comparing
        ? { hint: "compared" }
        : entry.number === view.currentRevision
          ? { hint: "current" }
          : {}),
    }));
  const comparable = others.length > 0;
  const compareItems: MenuItem[] =
    comparing === undefined ? others : [{ id: STOP, label: "Stop comparing" }, ...others];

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

  const revisable = revise !== undefined;
  /* When the primary control leaves holding focus, the control beside it takes it (rule 10). */
  const keys = useMemo(
    () => [
      "revisions",
      ...(primary ? [primary] : []),
      ...(pinnable ? ["pin"] : []),
      ...(offered.comments ? ["comment"] : []),
      ...(comparable ? ["compare"] : []),
      ...(revisable ? ["revise"] : []),
      ...(more.length > 0 ? ["more"] : []),
    ],
    [primary, pinnable, offered.comments, comparable, revisable, more.length],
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
          label={`Revision ${shown}, choose a revision`}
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
      {offered.comments && (
        /* A mode, so a pressed button: on, every block of the view is a target and the
           comments are in the docked panel. Reading needs no daemon answer, so it is never
           disabled; what cannot be sent says so on its own control. */
        <Button data-view-action="comment" aria-pressed={commenting} onClick={onComment}>
          Comment
        </Button>
      )}
      {comparable && (
        <span data-view-action="compare" className="orrery-views__action">
          <Menu
            label={comparing === undefined ? "Compare" : `Comparing with revision ${comparing}`}
            items={compareItems}
            onChoose={(item) => onCompare(item.id === STOP ? undefined : Number(item.id))}
            triggerClassName={`orrery-btn ${textClass("label")}`}
            note="Comparing draws two revisions side by side and lists what differs. It changes nothing."
          >
            {comparing === undefined ? "Compare" : `Comparing with revision ${comparing}`}
          </Menu>
        </span>
      )}
      {revise !== undefined && (
        <Button
          data-view-action="revise"
          disabled={revise.reason !== undefined}
          {...(revise.reason !== undefined ? { disabledReason: revise.reason } : {})}
          onClick={revise.onAsk}
        >
          Ask the coordinator to revise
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
