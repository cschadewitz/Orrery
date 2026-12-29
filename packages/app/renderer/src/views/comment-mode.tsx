/**
 * Comment mode on the Views surface (#1972): pointing at a part of a view and saying what is
 * wrong with it.
 *
 * - **Every node is a target, in the view's own order.** While Comment is on, each node of the
 *   view is drawn inside `CommentTarget`, which puts one bar above it: the word for its kind,
 *   its label (or its id, in mono, when it has none), and how many open comments sit on it. The
 *   bar is a button, in the flow of the view, so `Tab` reaches the targets in reading order and
 *   a nested node's bar is inside its parent's box rather than on top of it. Its accessible
 *   name is "Comment on <kind> <label>". The view as a whole has a bar of its own, first.
 * - **Choosing a target chooses where the next comment goes**, and nothing else. It is a
 *   pressed button, not a selection that moves anything, and the comment is written in the
 *   docked panel.
 * - **A marker is words.** "2 open comments", never a dot or a colour alone.
 * - **The list is in the docked panel**: open comments first, oldest first as the daemon
 *   answers them, then the resolved ones. Each says where it sits in the revision on screen. A
 *   comment whose node this revision does not have sits on the whole view and says so.
 * - **A comment a revision says it addresses says which revision**, and stays open: only the
 *   person resolves one. Nothing reopens a comment, so no control offers to.
 * - **Reading and writing are offered separately.** A daemon that lists only
 *   `ui.feedback.list` shows the markers and the list and no way to write; the composer and
 *   Resolve are each present only for a method the daemon lists, and disabled with the reason
 *   while it is away.
 * - **Focus is never dropped.** When Resolve takes a comment out of the open list, focus moves
 *   to the next open comment's Resolve, or to the list.
 *
 * The comment text is the person's own prose: sans, drawn as a text node, line breaks kept.
 */
import {
  createContext,
  useContext,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  type FormEvent,
  type JSX,
  type ReactNode,
  type RefObject,
} from "react";
import { UI_VIEW_QUOTAS } from "@orrery/protocol";
import type { NodeInfo } from "../agent-ui/outline.js";
import {
  Button,
  Chip,
  MachineText,
  StateView,
  Text,
  Time,
  counted,
  focusAfterLeaving,
  textClass,
} from "../ui/index.js";
import {
  anchorWords,
  commentState,
  commentSummary,
  commentText,
  isOpen,
  type AnchoredComment,
} from "./feedback-model.js";
import type { FeedbackFeed } from "./use-view-feedback.js";

/* ---------- the targets, in the view ---------- */

export interface CommentTargets {
  /** The daemon takes new comments: a target is a control. Otherwise it is a marker. */
  canWrite: boolean;
  /** Where the next comment goes: a node's id, or `undefined` for the whole view. */
  anchor: string | undefined;
  /** Open comments, as they sit in the revision on screen. */
  counts: { view: number; nodes: ReadonlyMap<string, number> };
  onPick: (nodeId: string | undefined) => void;
}

const TargetsContext = createContext<CommentTargets | undefined>(undefined);

/** Around the drawn view while Comment is on. Without it a target draws only its node. */
export function CommentTargetsProvider({
  value,
  children,
}: {
  value: CommentTargets | undefined;
  children: ReactNode;
}): JSX.Element {
  return <TargetsContext.Provider value={value}>{children}</TargetsContext.Provider>;
}

/** The attribute a target's control carries, so the list can hand focus to it. */
const targetKey = (nodeId: string | undefined): string => nodeId ?? "";

interface TargetBarProps {
  /** `undefined` is the whole view. */
  node: NodeInfo | undefined;
  count: number;
  selected: boolean;
  canWrite: boolean;
  onPick: () => void;
}

function TargetBar({ node, count, selected, canWrite, onPick }: TargetBarProps): JSX.Element {
  const name = anchorWords({ node });
  const marker = count > 0 ? counted(count, "open comment") : undefined;
  const parts = (
    <>
      {node === undefined ? (
        <span className="orrery-views__target-name">Whole view</span>
      ) : (
        <>
          {/* The spaces draw nothing in this row; they keep the words apart in what is read aloud. */}
          <span className="orrery-views__target-kind">{node.word}</span>{" "}
          {node.label === undefined ? (
            <MachineText text={node.id} className="orrery-views__target-name orrery-truncate" />
          ) : (
            <span className="orrery-views__target-name orrery-truncate" title={node.label}>
              {node.label}
            </span>
          )}
        </>
      )}
      {marker !== undefined && (
        <>
          {" "}
          <span className="orrery-views__target-count">{marker}</span>
        </>
      )}
    </>
  );
  if (!canWrite) {
    return (
      /* Not a control: a marker. Focusable from script, so the list can show where a comment sits. */
      <p
        className={`orrery-views__target orrery-views__target--marker ${textClass("caption")}`}
        data-comment-target={targetKey(node?.id)}
        tabIndex={-1}
      >
        {parts}
      </p>
    );
  }
  return (
    <button
      type="button"
      className={`orrery-views__target ${textClass("caption")}${selected ? " orrery-views__target--selected" : ""}`}
      aria-pressed={selected}
      aria-label={`Comment on ${node === undefined ? "the whole view" : name}${marker === undefined ? "" : `, ${marker}`}`}
      data-comment-target={targetKey(node?.id)}
      onClick={onPick}
    >
      {parts}
    </button>
  );
}

/**
 * The frame `RenderView` draws each node in while Comment is on: the node's bar, then the
 * node. With no targets around it, or with nothing to mark on a daemon that takes no
 * comments, it is the node alone.
 */
export function CommentTarget({ node, children }: { node: NodeInfo; children: ReactNode }): JSX.Element {
  const targets = useContext(TargetsContext);
  const count = targets?.counts.nodes.get(node.id) ?? 0;
  if (targets === undefined || (!targets.canWrite && count === 0)) return <>{children}</>;
  const selected = targets.canWrite && targets.anchor === node.id;
  return (
    <div className={`orrery-views__commented${selected ? " orrery-views__commented--selected" : ""}`}>
      <TargetBar
        node={node}
        count={count}
        selected={selected}
        canWrite={targets.canWrite}
        onPick={() => targets.onPick(node.id)}
      />
      {children}
    </div>
  );
}

/** The view as a whole, as a target: first in the frame, above the root node. */
export function ViewTarget(): JSX.Element | null {
  const targets = useContext(TargetsContext);
  if (targets === undefined || (!targets.canWrite && targets.counts.view === 0)) return null;
  return (
    <TargetBar
      node={undefined}
      count={targets.counts.view}
      selected={targets.canWrite && targets.anchor === undefined}
      canWrite={targets.canWrite}
      onPick={() => targets.onPick(undefined)}
    />
  );
}

/** Hand focus to a target's bar in the view, and bring it into sight. */
export function focusTarget(nodeId: string | undefined): void {
  const target = [...document.querySelectorAll<HTMLElement>("[data-comment-target]")].find(
    (element) => element.dataset["commentTarget"] === targetKey(nodeId),
  );
  target?.scrollIntoView?.({ block: "nearest" });
  target?.focus();
}

/* ---------- the docked panel ---------- */

export interface CommentPanelProps {
  /** The revision on screen: the one a new comment is written on. */
  revision: number;
  feed: FeedbackFeed;
  /** The comments as they sit in the revision on screen; `undefined` until they are read. */
  comments: readonly AnchoredComment[] | undefined;
  /** Where the next comment goes. */
  anchor: NodeInfo | undefined;
  canWrite: boolean;
  canResolve: boolean;
  /** Why a write cannot be sent right now. */
  blocked: string | undefined;
  /** What is typed and not yet sent. Held by the surface, so closing the dock keeps it. */
  draft: string;
  problem: string | undefined;
  onDraft: (text: string) => void;
  onSubmit: () => void;
  /** Show where a comment sits: its target in the view. */
  onLocate: (nodeId: string | undefined) => void;
  /** Raised when a target is chosen: the composer takes focus once per raise. */
  focusRequest: number;
  /** The last raise the composer answered, held by the surface so a reopened dock does not answer it again. */
  focusAnswered: RefObject<number>;
}

export function CommentPanel({
  revision,
  feed,
  comments,
  anchor,
  canWrite,
  canResolve,
  blocked,
  draft,
  problem,
  onDraft,
  onSubmit,
  onLocate,
  focusRequest,
  focusAnswered,
}: CommentPanelProps): JSX.Element {
  const field = useRef<HTMLTextAreaElement>(null);
  const fieldId = useId();
  const problemId = useId();
  const countId = useId();

  useEffect(() => {
    if (focusRequest === focusAnswered.current) return;
    focusAnswered.current = focusRequest;
    field.current?.focus();
  }, [focusRequest, focusAnswered]);

  const submit = (event: FormEvent): void => {
    event.preventDefault();
    if (feed.adding || blocked !== undefined) return;
    onSubmit();
  };

  const length = commentText(draft).length;
  const where = anchor === undefined ? "the whole view" : anchorWords({ node: anchor });

  return (
    <div className="orrery-views__comments">
      {canWrite ? (
        <form className="orrery-views__composer" onSubmit={submit} aria-label="Add a comment">
          <label className={`orrery-views__composer-label ${textClass("label-strong")}`} htmlFor={fieldId}>
            {`Comment on ${where}`}
          </label>
          <Text style="caption" className="orrery-views__composer-on">
            {`Written on revision ${revision}. Choose a block in the view to comment on it.`}
          </Text>
          <textarea
            ref={field}
            id={fieldId}
            className={`orrery-input orrery-views__comment-input ${textClass("body")}${problem ? " orrery-input--invalid" : ""}`}
            value={draft}
            readOnly={feed.adding}
            onChange={(event) => onDraft(event.target.value)}
            aria-describedby={problem === undefined ? countId : `${problemId} ${countId}`}
            {...(problem === undefined ? {} : { "aria-invalid": true })}
          />
          <div className="orrery-views__composer-foot">
            <Button
              tone="primary"
              type="submit"
              disabled={feed.adding || blocked !== undefined}
              disabledReason={blocked ?? "the comment is on its way"}
            >
              Add comment
            </Button>
            <span id={countId} className={`orrery-views__composer-count ${textClass("caption")}`}>
              {`${length} of ${counted(UI_VIEW_QUOTAS.feedbackChars, "character")}`}
            </span>
          </div>
          {problem !== undefined && (
            <span id={problemId} className={`orrery-views__comment-problem ${textClass("caption")}`} role="alert">
              {problem}
            </span>
          )}
        </form>
      ) : (
        <p className={`orrery-views__comments-readonly ${textClass("caption")}`}>
          Comments can be read here. This daemon does not take new ones.
        </p>
      )}
      {feed.refusal !== undefined && (
        /* Not a live region: `use-view-feedback.ts` has already said it into the app's one announcer. */
        <p className={`orrery-views__comment-refusal ${textClass("caption")}`}>{feed.refusal}</p>
      )}
      <CommentList
        feed={feed}
        comments={comments}
        revision={revision}
        canResolve={canResolve}
        blocked={blocked}
        onLocate={onLocate}
      />
    </div>
  );
}

interface CommentListProps {
  feed: FeedbackFeed;
  comments: readonly AnchoredComment[] | undefined;
  revision: number;
  canResolve: boolean;
  blocked: string | undefined;
  onLocate: (nodeId: string | undefined) => void;
}

function CommentList({ feed, comments, revision, canResolve, blocked, onLocate }: CommentListProps): JSX.Element {
  const section = useRef<HTMLElement>(null);
  const open = useMemo(() => (comments ?? []).filter((comment) => isOpen(comment.item)), [comments]);
  const resolved = useMemo(() => (comments ?? []).filter((comment) => !isOpen(comment.item)), [comments]);
  const keys = useMemo(() => open.map((comment) => comment.item.id), [open]);

  /* The open comments as the last commit drew them, and the one whose Resolve was pressed:
     when it leaves the open list, the next one's Resolve takes focus, or the list does. */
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
    const buttons = section.current?.querySelectorAll<HTMLElement>("[data-comment-resolve]");
    ((at === undefined ? undefined : buttons?.[at]) ?? section.current)?.focus();
  }, [keys]);

  const { state } = feed;
  let body: JSX.Element;
  if (comments === undefined) {
    body =
      state.phase === "error" ? (
        <StateView
          kind="error"
          title="Could not read the comments"
          body={state.error.message}
          action={{ label: "Try again", onClick: feed.reload }}
        />
      ) : (
        <StateView kind="loading" title="Loading the comments" />
      );
  } else if (comments.length === 0) {
    body = (
      <StateView
        kind="empty"
        title="No comments on this view"
        body="A comment says what is wrong with a part of the view, in your words, for whoever revises it."
      />
    );
  } else {
    const row = (comment: AnchoredComment): JSX.Element => (
      <CommentRow
        key={comment.item.id}
        comment={comment}
        revision={revision}
        canResolve={canResolve}
        resolving={feed.resolving.has(comment.item.id)}
        blocked={blocked}
        onLocate={onLocate}
        onResolve={() => {
          pressed.current = comment.item.id;
          void feed.resolve(comment.item.id).then((taken) => {
            if (!taken && pressed.current === comment.item.id) pressed.current = undefined;
          });
        }}
      />
    );
    body = (
      <>
        <p className={`orrery-views__comments-summary ${textClass("caption")}`}>
          {commentSummary(comments.map((comment) => comment.item))}
        </p>
        {open.length > 0 && (
          <div className="orrery-views__comment-group">
            <h3 className={`orrery-eyebrow ${textClass("eyebrow")}`}>Open</h3>
            <ul className="orrery-views__comment-rows">{open.map(row)}</ul>
          </div>
        )}
        {resolved.length > 0 && (
          <div className="orrery-views__comment-group">
            <h3 className={`orrery-eyebrow ${textClass("eyebrow")}`}>Resolved</h3>
            <ul className="orrery-views__comment-rows">{resolved.map(row)}</ul>
          </div>
        )}
      </>
    );
  }

  return (
    /* Focusable from script and never a `Tab` stop: where focus goes when the last open comment is resolved. */
    <section ref={section} className="orrery-views__comment-list" aria-label="Comments on this view" tabIndex={-1}>
      {body}
    </section>
  );
}

interface CommentRowProps {
  comment: AnchoredComment;
  revision: number;
  canResolve: boolean;
  resolving: boolean;
  blocked: string | undefined;
  onLocate: (nodeId: string | undefined) => void;
  onResolve: () => void;
}

function CommentRow({
  comment,
  revision,
  canResolve,
  resolving,
  blocked,
  onLocate,
  onResolve,
}: CommentRowProps): JSX.Element {
  const { item, node, lost } = comment;
  const state = commentState(item, revision);
  const open = isOpen(item);
  return (
    <li className="orrery-views__comment">
      <div className="orrery-views__comment-head">
        <button
          type="button"
          className={`orrery-views__comment-anchor ${textClass("label")}`}
          title="Show where this comment sits in the view"
          onClick={() => onLocate(node?.id)}
        >
          {node === undefined ? (
            "Whole view"
          ) : (
            <>
              <span className="orrery-views__target-kind">{node.word}</span>{" "}
              {node.label === undefined ? <MachineText text={node.id} /> : node.label}
            </>
          )}
        </button>
        {state !== undefined && (
          <span className="orrery-views__comment-state" title={state.title}>
            <Chip>{state.label}</Chip>
          </span>
        )}
      </div>
      {lost && (
        <p className={`orrery-views__comment-lost ${textClass("caption")}`}>
          {`Its block is not in revision ${revision}, so it sits on the whole view.`}
        </p>
      )}
      <p className={`orrery-views__comment-text ${textClass("body")}`}>{item.text}</p>
      <p className={`orrery-views__comment-meta ${textClass("caption")}`}>
        <span>{`You, on revision ${item.revision}`}</span>
        <Time at={new Date(item.at)} show="absolute" />
      </p>
      {!open && item.resolvedAt !== undefined && (
        <p className={`orrery-views__comment-meta ${textClass("caption")}`}>
          <span>Resolved</span>
          <Time at={new Date(item.resolvedAt)} show="absolute" />
        </p>
      )}
      {open && canResolve && (
        <div className="orrery-views__comment-acts">
          <Button
            size="sm"
            data-comment-resolve={item.id}
            disabled={resolving || blocked !== undefined}
            disabledReason={blocked ?? "the comment is being resolved"}
            onClick={onResolve}
          >
            Resolve
          </Button>
        </div>
      )}
    </li>
  );
}
