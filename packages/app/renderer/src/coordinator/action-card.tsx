/**
 * One coordinator approval card (#1886; incubating flag `coordinator`, protocol 2.85's action
 * gate): what the coordinator asks to do, drawn from the action's structured arguments, with
 * Approve, Deny and an optional note.
 *
 * Four rules it keeps:
 *
 * - **The card's content is the arguments.** The question is the app's words for the tool; every
 *   argument is a row with its exact text (`argRows`), drawn as text in mono: what the agent asked
 *   for is data it produced (rule 8), never markup. Nothing the model wrote about the action is
 *   inside the card.
 * - **The model's explanation stands beside it, labelled.** When the panel has the turn that
 *   proposed it, what the agent said there is drawn after the card, under "The coordinator's
 *   words", outside the card's announced region: the explanation is the coordinator's claim
 *   about the action, not the action.
 * - **Approve sends the digest this card drew.** `onDecide` is handed the very detail the rows
 *   came from, and the hook sends its `argsDigest`; a card whose detail is not the thread's
 *   action (`mismatch`) or that has no arguments offers Deny only.
 * - **A proposed view is drawn from the daemon's reading of it** (#1974): new or a revision, the
 *   title as text, each data source with the permission it reads, the counts and the size. The
 *   spec is never rows; a proposal with no reading this app can draw offers Deny only.
 * - **A one-off workflow is drawn whole** (#2445): its graph, every step and what Orrery checked
 *   (`one-off-facts.tsx`). One that cannot be shown whole offers Deny only.
 * - **It announces assertively while it is asking**, as a gate does (rule 11): `Card` with
 *   `interrupt`. A caller that already announces the same action elsewhere passes `announce`
 *   false, so one action is never said twice at once.
 */
import { useCallback, useId, useLayoutEffect, useRef, useState, type JSX } from "react";
import { Button, Card, ObjectId, Text, Time, counted, textClass, unit } from "../ui/index.js";
import { MachineText } from "../ui/object-id.js";
import { useMemo } from "react";
import { diffText, gutterFor } from "../artifacts/diff.js";
import type { CoordinatorProposedView, CoordinatorReviewedPublish } from "@orrery/protocol";
import {
  ARG_ROWS_MAX,
  actionKindLabel,
  actionQuestion,
  bytesInWords,
  cardRows,
  mandateScope,
  mirroredInput,
  oneOffReading,
  proposalUnshown,
  proposedView,
  publishUnshown,
  reviewedPublish,
  type BoundCoordinatorAction,
  type MandateScopeView,
} from "./actions-model.js";
import { OneOffFacts } from "./one-off-facts.js";
import type { CardFocus } from "./use-card-focus.js";

export interface ActionCardProps {
  /** The detail the card draws, with the connection it was read on: a decision sends both. */
  action: BoundCoordinatorAction;
  /** Announce assertively on arrival. */
  announce: boolean;
  /** What the agent said in the turn that proposed it, when known. Drawn beside, labelled. */
  explanation?: string | undefined;
  /** The thread's view of this action disagrees with the detail: approval is not offered. */
  mismatch?: boolean;
  /** Why no decision can be made from this app now (read-only, not writable). */
  cannotDecide?: string | undefined;
  /** A decision on it is in flight. */
  pending: boolean;
  /** What the last decision on it came to, when it failed and the card is still here. */
  outcome?: string | undefined;
  onDecide: (action: BoundCoordinatorAction, decision: "approve" | "deny", note?: string) => void;
  /** Open the input this action answers (Attention links to that card rather than repeating it). */
  onOpenInput?: ((inputId: string) => void) | undefined;
  /** Open the thread the action was proposed in. */
  onOpenThread?: ((threadId: string) => void) | undefined;
  /** The list's focus keeper: where focus goes once this card leaves holding it. */
  focus?: CardFocus | undefined;
}

/**
 * A mandate request's whole scope and limits (#1894): every tool, every workflow id, every run id,
 * the most actions and how long it lasts, each a text node exactly as the arguments hold it. Never
 * cut short: the schema bounds every list, and a request that does not fit it is not drawn here.
 */
function MandateScope({ scope }: { scope: MandateScopeView }): JSX.Element {
  const value = `orrery-kv__value orrery-kv__value--line orrery-coord-action__value ${textClass("mono-body")}`;
  const name = `orrery-kv__name ${textClass("mono-id")}`;
  const list = (label: string, items: readonly string[], none: string) => (
    <div className="orrery-kv__item" data-mandate-part={label}>
      <dt className={name}>{label}</dt>
      <dd className={value}>
        {items.length === 0 ? (
          <Text style="caption">{none}</Text>
        ) : (
          <ul className="orrery-coord-action__list" aria-label={label}>
            {items.map((item) => (
              <li key={item}>{item}</li>
            ))}
          </ul>
        )}
      </dd>
    </div>
  );
  return (
    <>
      <dl className="orrery-kv orrery-coord-action__args" aria-label="What the mandate would cover, exactly">
        <div className="orrery-kv__item" data-mandate-part="summary">
          <dt className={name}>summary (the coordinator&apos;s words)</dt>
          <dd className={value}>{scope.summary}</dd>
        </div>
        <div className="orrery-kv__item" data-mandate-part="tools">
          <dt className={name}>tools</dt>
          <dd className={value}>
            <ul className="orrery-coord-action__list" aria-label="tools">
              {scope.tools.map((t) => (
                <li key={t.tool}>{`${t.tool} (${t.words})`}</li>
              ))}
            </ul>
          </dd>
        </div>
        {list("workflows", scope.workflows, "none")}
        {list("runs", scope.runs, "none named")}
        <div className="orrery-kv__item" data-mandate-part="maxActions">
          <dt className={name}>at most</dt>
          <dd className={value}>{scope.maxActions === 1 ? "1 action" : `${scope.maxActions} actions`}</dd>
        </div>
        <div className="orrery-kv__item" data-mandate-part="expiresInMinutes">
          <dt className={name}>for</dt>
          <dd className={value}>{`${scope.duration} from approval`}</dd>
        </div>
      </dl>
      {scope.runToolsOnStartedRuns.length > 0 && (
        <Text style="caption" as="p" data-mandate-part="startedRuns">
          {`It can also start workflows, so its run tools (${scope.runToolsOnStartedRuns.join(", ")}) can act on the runs its own starts create later. Those runs are not listed above, because they do not exist yet.`}
        </Text>
      )}
    </>
  );
}

export function ActionCard({
  action,
  announce,
  explanation,
  mismatch = false,
  cannotDecide,
  pending,
  outcome,
  onDecide,
  onOpenInput,
  onOpenThread,
  focus,
}: ActionCardProps): JSX.Element {
  const id = action.id;
  const card = useRef<HTMLElement | null>(null);
  const register = focus?.register;
  const cardRef = useCallback(
    (element: HTMLElement | null) => {
      card.current = element;
      register?.(id, element);
    },
    [register, id],
  );
  const leaving = focus?.leaving;
  /* The last moment the card can tell whether it holds focus: a layout effect's cleanup runs
     before React takes it out of the document (as Attention's `Wait` does). */
  useLayoutEffect(() => {
    const element = card.current;
    return () => {
      if (element?.contains(document.activeElement)) leaving?.(id);
    };
  }, [id, leaving]);
  const [note, setNote] = useState("");
  const noteId = useId();
  const rows = cardRows(action);
  const reviewed = reviewedPublish(action);
  // #1974: a proposed view is drawn from the daemon's reading of it, never from its spec.
  const proposal = proposedView(action);
  // #2445: a one-off workflow is drawn as its graph and steps, or offers Deny only.
  const oneOff = useMemo(() => oneOffReading(action), [action]);
  const shown = rows.slice(0, ARG_ROWS_MAX);
  const input = mirroredInput(action);
  const question = actionQuestion(action);
  // A mandate request is a standing grant: its card draws all of it, or offers Deny only (#1894).
  const mandate = action.kind === "mandate" && action.args !== undefined ? mandateScope(action.args) : undefined;
  const cannotApprove =
    cannotDecide ??
    (action.args === undefined
      ? "Proposed without its arguments: it cannot run. Deny it, or let it expire."
      : mismatch
        ? "The thread and the action list disagree about this action. Read it again before approving."
        : mandate !== undefined && !mandate.ok
          ? mandate.reason
          : oneOff?.ok === false
            ? `This workflow cannot be shown whole: ${oneOff.reason}. Deny it, or let it expire.`
            : (publishUnshown(action) ?? proposalUnshown(action)));
  const decide = (decision: "approve" | "deny") => {
    focus?.deciding(id);
    onDecide(action, decision, note);
  };

  return (
    <div className="orrery-coord-action" data-action-id={action.id}>
      <Card
        tone="gate"
        interrupt={announce}
        className="orrery-coord-action__card"
        eyebrow={
          <>
            <span>{actionKindLabel(action)}</span>
            <Time at={new Date(action.proposedAt)} show="relative" />
          </>
        }
      >
        <section
          ref={cardRef}
          tabIndex={-1}
          aria-label={`coordinator action, ${question}`}
          className="orrery-coord-action__body"
        >
          <p className={`orrery-card__q ${textClass("body-strong")}`}>{question}</p>
          <div className={`orrery-card__sub ${textClass("caption")}`}>
            <span className={textClass("mono-id")}>{action.tool}</span>
            {action.daemon !== undefined && (
              <>
                {" on "}
                <MachineText text={action.daemon} />
              </>
            )}
            {" · expires "}
            <Time at={new Date(action.expiresAt)} show="relative" />
          </div>
          {action.kind === "mandate" && (
            <Text style="caption" as="p">
              Approving lets the coordinator make the calls listed below without asking again, on exactly the workflows
              and runs listed, until its count or time runs out or you revoke it. It never answers a permission ask.
            </Text>
          )}
          {input !== undefined && (
            <div className="orrery-card__refs">
              <Text style="caption">Answers the input</Text>
              {onOpenInput ? (
                <button
                  type="button"
                  className={`orrery-bare orrery-coord__ref orrery-coord__ref--link ${textClass("mono-id")}`}
                  onClick={() => onOpenInput(input.inputId)}
                  aria-label={`Open the input's card, ${input.inputId}`}
                >
                  <ObjectId id={input.inputId} />
                </button>
              ) : (
                <ObjectId id={input.inputId} />
              )}
            </div>
          )}
          {reviewed !== undefined && reviewed !== "invalid" && <ReviewedDiff reviewed={reviewed} />}
          {proposal !== undefined && proposal !== "invalid" && <ProposedViewFacts proposal={proposal} />}
          {action.args === undefined ? (
            <Text style="caption" as="p">
              The daemon has no arguments for this action.
            </Text>
          ) : mandate?.ok ? (
            <MandateScope scope={mandate.scope} />
          ) : oneOff?.ok ? (
            <OneOffFacts card={oneOff.card} />
          ) : (
            <dl className="orrery-kv orrery-coord-action__args" aria-label="What it would do, exactly">
              {shown.map((row) => (
                <div className="orrery-kv__item" key={row.path}>
                  <dt className={`orrery-kv__name ${textClass("mono-id")}`}>{row.path || "(value)"}</dt>
                  {/* A text node, exactly as written: whitespace kept, never markup. */}
                  <dd
                    className={`orrery-kv__value orrery-kv__value--line orrery-coord-action__value ${textClass("mono-body")}`}
                  >
                    {row.value}
                  </dd>
                </div>
              ))}
              {rows.length > shown.length && (
                <Text style="caption" as="p">
                  {`${rows.length - shown.length} more arguments are not drawn here.`}
                </Text>
              )}
            </dl>
          )}
          <p className={`orrery-coord-action__digest ${textClass("caption")}`}>
            {proposal !== undefined
              ? "Approving binds exactly this proposal, its whole spec included: "
              : oneOff?.ok
                ? "Approving binds exactly this workflow, its inputs and what Orrery checked: "
                : "Approving binds exactly these arguments: "}
            <span className={`orrery-coord-action__hash ${textClass("mono-id")}`}>{action.argsDigest}</span>
          </p>
          <label className="orrery-coord-action__note" htmlFor={noteId}>
            <Text style="caption">Note (optional; the coordinator hears it with your decision)</Text>
          </label>
          <input
            id={noteId}
            className={`orrery-input ${textClass("body")}`}
            value={note}
            maxLength={4096}
            onChange={(event) => setNote(event.target.value)}
          />
          <div className="orrery-card__options">
            <Button
              size="sm"
              tone="primary"
              disabled={pending || cannotApprove !== undefined}
              {...(cannotApprove !== undefined ? { disabledReason: cannotApprove } : {})}
              onClick={() => decide("approve")}
            >
              Approve
            </Button>
            <Button
              size="sm"
              disabled={pending || cannotDecide !== undefined}
              {...(cannotDecide !== undefined ? { disabledReason: cannotDecide } : {})}
              onClick={() => decide("deny")}
            >
              Deny
            </Button>
            {onOpenThread && (
              <Button size="sm" tone="ghost" onClick={() => onOpenThread(action.threadId)}>
                Open the thread
              </Button>
            )}
          </div>
          {cannotApprove !== undefined && cannotDecide === undefined && (
            <p className={`orrery-card__hint ${textClass("caption")}`}>{cannotApprove}</p>
          )}
          {outcome !== undefined && <p className={`orrery-card__hint ${textClass("caption")}`}>{outcome}</p>}
        </section>
      </Card>
      {explanation !== undefined && (
        <figure className="orrery-coord-action__words" aria-label="The coordinator's words">
          <figcaption className={textClass("caption")}>The coordinator&apos;s words, not part of the action</figcaption>
          {/* A text node: the agent's prose is data. */}
          <blockquote className={`orrery-well orrery-coord-action__quote ${textClass("body")}`}>
            {explanation}
          </blockquote>
        </figure>
      )}
    </div>
  );
}

/**
 * What a proposed view is (#1974), drawn from the daemon's reading of the spec: new or a revision of
 * which view on which revision, its title as text, every data source it reads with the permission
 * that read needs, and its counts and size. The spec itself is never drawn here: the person sees
 * the view itself on Views, as a draft or a proposed revision, and decides there whether to keep
 * it. Approving covers the later revisions of the same view from the same thread.
 */
function ProposedViewFacts({ proposal }: { proposal: CoordinatorProposedView }): JSX.Element {
  const value = `orrery-kv__value orrery-kv__value--line orrery-coord-action__value ${textClass("mono-body")}`;
  const name = `orrery-kv__name ${textClass("mono-id")}`;
  const isNew = proposal.kind === "new";
  return (
    <>
      <Text style="caption" as="p" data-proposal-part="meaning">
        {isNew
          ? "A proposal is a draft: it appears on Views for you to look at, and is removed after a while unless you keep it. Nothing else changes."
          : "A proposal is a draft: it appears on Views beside the revision you see, which does not change until you use the new one."}{" "}
        Approving also lets the coordinator revise this view again from this thread without asking, each time as a new
        draft for you to keep or not.
      </Text>
      <dl className="orrery-kv orrery-coord-action__args" aria-label="The view it would propose">
        <div className="orrery-kv__item" data-proposal-part="kind">
          <dt className={name}>proposes</dt>
          <dd className={value}>
            {isNew || proposal.viewId === undefined ? (
              "a new view"
            ) : (
              <>
                {"a revision of "}
                <ObjectId id={proposal.viewId} kind="view" />
                {`, made from revision ${proposal.expectedRevision ?? "?"}`}
              </>
            )}
          </dd>
        </div>
        <div className="orrery-kv__item" data-proposal-part="title">
          <dt className={name}>title (the coordinator&apos;s words)</dt>
          {/* A text node, exactly as written. */}
          <dd className={value}>{proposal.title}</dd>
        </div>
        <div className="orrery-kv__item" data-proposal-part="sources">
          <dt className={name}>reads</dt>
          <dd className={value}>
            {proposal.sources.length === 0 ? (
              <Text style="caption">no data</Text>
            ) : (
              <>
                <ul className="orrery-coord-action__list" aria-label="Data it reads">
                  {proposal.sources.map((s) => (
                    <li key={s.source}>{`${s.source}, which needs ${s.permission}`}</li>
                  ))}
                </ul>
                <Text style="caption" as="p">
                  The view reads each as the person looking at it, with that person&apos;s own access, never as the
                  coordinator.
                </Text>
              </>
            )}
          </dd>
        </div>
        <div className="orrery-kv__item" data-proposal-part="counts">
          <dt className={name}>holds</dt>
          <dd className={value}>
            {[
              counted(proposal.components, "component"),
              `${counted(proposal.notes, "note")} in the coordinator's own words`,
              `addresses ${counted(proposal.addresses, "open comment")}`,
            ].join(", ")}
          </dd>
        </div>
        <div className="orrery-kv__item" data-proposal-part="size">
          <dt className={name}>size</dt>
          <dd className={value}>{`spec of ${bytesInWords(proposal.specBytes)}`}</dd>
        </div>
      </dl>
    </>
  );
}

/**
 * Everything a publish would write (#1892), drawn from the review the daemon stored in the action's
 * arguments: the workflow file's diff, exactly the bytes publish writes; each new template a starter
 * brings, whole; and the layout sidecar's change. All of it is what the approval binds, so all of it
 * is inside the card, as text, gutters and all.
 */
function ReviewedDiff({ reviewed }: { reviewed: CoordinatorReviewedPublish }): JSX.Element {
  const diff = useMemo(() => diffText(reviewed.baseText, reviewed.text), [reviewed]);
  const layout = useMemo(() => diffText(reviewed.writes.layout.before ?? "", reviewed.writes.layout.after), [reviewed]);
  const creates = reviewed.baseText === "";
  const { writes } = reviewed;
  const layoutSame = writes.layout.before === writes.layout.after;
  return (
    <>
      <figure className="orrery-coord-action__review" aria-label="The reviewed diff it would publish">
        <figcaption className={textClass("caption")}>
          {creates
            ? `Creates ${reviewed.workflowId} at v${reviewed.nextVersion} in ${writes.path}: ${unit(diff.added, "added")}.`
            : `${reviewed.workflowId} v${reviewed.baseVersion} to v${reviewed.nextVersion} in ${writes.path}: ${unit(diff.added, "added")}, ${unit(diff.removed, "removed")}. Runs already started keep v${reviewed.baseVersion}.`}
        </figcaption>
        <DiffLines diff={diff} />
      </figure>
      {writes.templates.map((template) => (
        <figure
          key={template.path}
          className="orrery-coord-action__review"
          aria-label={`A new template it would write, ${template.id}`}
        >
          <figcaption className={textClass("caption")}>
            {`Creates the template ${template.id} at ${template.path}: ${counted(lineCount(template.text), "line")}.`}
          </figcaption>
          <DiffLines diff={diffText("", template.text)} />
        </figure>
      ))}
      <figure className="orrery-coord-action__review" aria-label="The layout it would write">
        <figcaption className={textClass("caption")}>
          {writes.layout.before === null
            ? `Creates the layout file ${writes.layout.path}.`
            : layoutSame
              ? `Rewrites the layout file ${writes.layout.path} unchanged.`
              : `Changes the layout file ${writes.layout.path}: ${unit(layout.added, "added")}, ${unit(layout.removed, "removed")}.`}
        </figcaption>
        {!layoutSame && <DiffLines diff={layout} />}
      </figure>
    </>
  );
}

function lineCount(text: string): number {
  return text === "" ? 0 : text.split("\n").length - (text.endsWith("\n") ? 1 : 0);
}

function DiffLines({ diff }: { diff: ReturnType<typeof diffText> }): JSX.Element {
  return (
    <pre className={`orrery-coord-action__diff ${textClass("mono-log")}`}>
      {diff.coarse && "The files are too far apart to line up; this is the whole new file.\n"}
      {diff.lines.map((line, index) => (
        <span
          key={index}
          className={`orrery-diff__line${line.op === "add" ? " orrery-diff__line--add" : line.op === "del" ? " orrery-diff__line--del" : ""}`}
        >
          {`${gutterFor(line.op)} ${line.text}\n`}
        </span>
      ))}
    </pre>
  );
}
