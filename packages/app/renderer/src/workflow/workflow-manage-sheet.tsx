/**
 * Rename or delete a workflow (#1378). Both are reviewed before anything is written: the sheet
 * shows what the daemon found (what refers to the workflow, or what a rename rewrites, what it
 * could not check, and unpublished drafts) and what this computer keeps (launches retained for
 * this workspace that name it). The action is offered only while nothing holds it back, and it
 * names only the review shown, which main holds with the daemon target it was read on
 * (`src/main/workflow-manage.ts`): main refuses it on another target, the daemon refuses it if
 * anything that review covered has changed, and main reads the retained launches again, fenced
 * against this desktop's launches of the workflow, just before it is sent.
 *
 * Deleting refuses while anything refers to the workflow; renaming rewrites those references in
 * the same change. Past runs keep the definition they started on either way.
 */
import { useCallback, useEffect, useRef, useState, type JSX } from "react";
import type { WorkflowDeleteResult, WorkflowRenameResult } from "@orrery/protocol";
import type { WorkflowManagePending, WorkflowManageReview } from "../../../src/workflow-manage-contract.js";
import { useAnnounce } from "../a11y/announce-context.js";
import { useTransientLayer } from "../layers-context.js";
import { launchUrl } from "../route-table.js";
import { counted } from "../ui/count.js";
import { Button, ConfigField, Text, textClass } from "../ui/index.js";
import { workflowIdProblem } from "./new-workflow.js";
import { referenceLabel, uncheckedLabel } from "./workflow-manage.js";

export interface WorkflowManageSheetProps {
  mode: "rename" | "delete";
  workflow: { id: string; name: string };
  /** Every id in use, for the new id's check. */
  taken: ReadonlySet<string>;
  /** Done: the id the workflow has now (absent once deleted). */
  onDone: (workflowId?: string) => void;
  onClose: () => void;
  /** The route table's opener, for Launch work. */
  onOpen: (url: string) => void;
}

type Review =
  | { phase: "idle" }
  | { phase: "loading" }
  | { phase: "error"; message: string }
  | {
      phase: "ready";
      /** Main's handle on this review; spent by an act, so a second one needs a new review. */
      reviewId: string | undefined;
      daemon: WorkflowDeleteResult | WorkflowRenameResult;
      /** The new id this review is for (rename). */
      newId?: string;
      pending: WorkflowManagePending;
    };

export function WorkflowManageSheet({
  mode,
  workflow,
  taken,
  onDone,
  onClose,
  onOpen,
}: WorkflowManageSheetProps): JSX.Element {
  const announce = useAnnounce();
  const [newId, setNewId] = useState(workflow.id);
  const [review, setReview] = useState<Review>({ phase: mode === "delete" ? "loading" : "idle" });
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | undefined>(undefined);
  const live = useRef(true);
  const input = useRef<HTMLInputElement>(null);
  const heading = useRef<HTMLHeadingElement>(null);

  useTransientLayer(true, {
    name: `workflow-${mode}`,
    close: () => {
      if (!busy) onClose();
    },
    hasUnsentDraft: () => mode === "rename" && newId !== workflow.id,
  });
  useEffect(() => {
    live.current = true;
    const previous = document.activeElement;
    (mode === "rename" ? input.current : heading.current)?.focus();
    return () => {
      live.current = false;
      if (previous instanceof HTMLElement && previous.isConnected) previous.focus();
    };
  }, [mode]);

  const others = new Set([...taken].filter((id) => id !== workflow.id));
  const idProblem =
    mode === "rename"
      ? newId === workflow.id
        ? "Choose an id other than the current one."
        : workflowIdProblem(newId, others)
      : undefined;

  const load = useCallback(async () => {
    const bridge = window.orrery.workflowManage;
    if (!bridge) return;
    setReview({ phase: "loading" });
    setError(undefined);
    const forId = newId;
    const reviewed = await bridge.review(
      mode === "delete" ? { mode, workflowId: workflow.id } : { mode, workflowId: workflow.id, newId: forId },
    );
    if (!live.current) return;
    if (!reviewed.ok) {
      setReview({ phase: "error", message: reviewed.error.message || reviewed.error.code });
      return;
    }
    const result: WorkflowManageReview = reviewed.result;
    setReview({
      phase: "ready",
      reviewId: result.reviewId,
      daemon: result.daemon,
      ...(mode === "rename" ? { newId: forId } : {}),
      pending: result.pending,
    });
  }, [mode, newId, workflow.id]);

  /* A delete's review needs nothing from the person, so it is read on open, once. */
  const opened = useRef(false);
  useEffect(() => {
    if (opened.current || mode !== "delete") return;
    opened.current = true;
    void load();
  }, [mode, load]);

  const ready = review.phase === "ready" && (mode === "delete" || review.newId === newId) ? review : undefined;
  const blocks = ready ? blockers(mode, ready) : [];
  const pendingLaunches = ready?.pending.ok ? ready.pending.launches : [];

  const act = async () => {
    const bridge = window.orrery.workflowManage;
    const reviewId = ready?.reviewId;
    if (!bridge || !ready || reviewId === undefined || blocks.length || busy) return;
    setBusy(true);
    setError(undefined);
    // Main binds this to the reviewed target and reads the retained launches again first.
    const result = await bridge.act(reviewId);
    if (!live.current) return;
    setBusy(false);
    // The review is spent whatever came back: acting again needs a new one.
    setReview({
      ...ready,
      reviewId: undefined,
      ...(result.ok && !result.result.done ? { pending: result.result.pending } : {}),
    });
    if (!result.ok) {
      setError(`${result.error.message || result.error.code} Choose Review again.`);
      return;
    }
    if (!result.result.done) return;
    announce(mode === "delete" ? `Deleted ${workflow.name}.` : `Renamed ${workflow.id} to ${ready.newId}.`);
    onDone(mode === "delete" ? undefined : ready.newId);
  };

  const title = mode === "delete" ? `Delete ${workflow.name}` : `Rename ${workflow.name}`;
  return (
    <div className="orrery-dialog-layer">
      <form
        className="orrery-dialog orrery-wfmanage"
        role="dialog"
        aria-modal="true"
        aria-labelledby="workflow-manage-title"
        onSubmit={(event) => {
          event.preventDefault();
          if (mode === "rename" && !ready) {
            if (idProblem === undefined) void load();
          } else void act();
        }}
      >
        <h2
          id="workflow-manage-title"
          ref={heading}
          tabIndex={-1}
          className={`orrery-dialog__title ${textClass("title")}`}
        >
          {title}
        </h2>
        {mode === "rename" && (
          <ConfigField
            label="New id"
            path="id"
            help="Runs started from now on, links and the steps and settings that name it use the new id. Past runs keep the old one."
            {...(idProblem && newId !== workflow.id ? { error: idProblem } : {})}
          >
            {(control) => (
              <input
                {...control}
                ref={input}
                className={`orrery-input ${textClass("mono-id")}`}
                value={newId}
                disabled={busy}
                spellCheck={false}
                onChange={(event) => setNewId(event.target.value)}
              />
            )}
          </ConfigField>
        )}
        {review.phase === "loading" && <Text style="caption">Reviewing…</Text>}
        {review.phase === "error" && (
          <Text style="caption" as="p" role="alert">
            {review.message}
          </Text>
        )}
        {ready && (
          <div className="orrery-wfmanage__review">
            <Text style="body" as="p">
              {mode === "delete"
                ? `Deletes ${ready.daemon.path}. Past runs of this workflow stay readable.`
                : (ready.daemon as WorkflowRenameResult).newPath === ready.daemon.path
                  ? `Changes the id inside ${ready.daemon.path}.`
                  : `Moves ${ready.daemon.path} to ${(ready.daemon as WorkflowRenameResult).newPath}.`}
            </Text>
            {mode === "rename" && (ready.daemon as WorkflowRenameResult).updates.length > 0 && (
              <>
                <Text style="caption" as="p">
                  Also updated in the same change, each workflow at its next version:
                </Text>
                <ul className="orrery-wfmanage__list">
                  {(ready.daemon as WorkflowRenameResult).updates.map((use) => (
                    <li key={use}>{referenceLabel(use)}</li>
                  ))}
                </ul>
              </>
            )}
            {blocks.length > 0 && (
              <div role="alert">
                <Text style="caption" as="p">
                  {mode === "delete" ? "It cannot be deleted yet:" : "It cannot be renamed yet:"}
                </Text>
                <ul className="orrery-wfmanage__list">
                  {blocks.map((block) => (
                    <li key={block}>{block}</li>
                  ))}
                </ul>
                {pendingLaunches.length > 0 && (
                  <Button size="sm" onClick={() => onOpen(launchUrl(workflow.id))}>
                    Open Launch work
                  </Button>
                )}
              </div>
            )}
          </div>
        )}
        {error !== undefined && (
          <Text style="caption" as="p" role="alert">
            {error}
          </Text>
        )}
        <div className="orrery-dialog__actions">
          <Button onClick={onClose} disabled={busy} disabledReason="Waiting for the daemon">
            Cancel
          </Button>
          {(mode === "rename" || ready) && (
            <Button
              type={ready ? "button" : "submit"}
              disabled={busy || idProblem !== undefined}
              disabledReason={idProblem ?? "Waiting for the daemon"}
              onClick={ready ? () => void load() : undefined}
            >
              {ready ? "Review again" : "Review"}
            </Button>
          )}
          {ready && (
            <Button
              type="submit"
              tone={mode === "delete" ? "danger" : "primary"}
              disabled={busy || blocks.length > 0 || ready.reviewId === undefined}
              disabledReason={
                blocks.length
                  ? "Resolve what holds it back first"
                  : ready.reviewId === undefined
                    ? "Choose Review again"
                    : "Waiting for the daemon"
              }
            >
              {busy
                ? mode === "delete"
                  ? "Deleting…"
                  : "Renaming…"
                : mode === "delete"
                  ? "Delete workflow"
                  : "Rename"}
            </Button>
          )}
        </div>
      </form>
    </div>
  );
}

/** What holds the action back, in words; empty when it may go ahead. */
export function blockers(
  mode: "rename" | "delete",
  review: {
    daemon: WorkflowDeleteResult | WorkflowRenameResult;
    pending: WorkflowManagePending;
  },
): string[] {
  const out: string[] = [];
  if (mode === "delete")
    for (const use of (review.daemon as WorkflowDeleteResult).usedBy)
      out.push(
        use.startsWith("file:")
          ? `Another file also registers this id: ${use.slice("file:".length)}`
          : `${referenceLabel(use)} uses it. Point it at another workflow first.`,
      );
  for (const entry of review.daemon.unchecked) out.push(`${uncheckedLabel(entry)}, so it cannot be checked.`);
  if (review.daemon.drafts)
    out.push(
      review.daemon.drafts === 1
        ? "Somebody has an unpublished draft of it. Publish or discard it first."
        : `${counted(review.daemon.drafts, "unpublished draft")} of it are open. Publish or discard them first.`,
    );
  if (!review.pending.ok) out.push(review.pending.message);
  else {
    if (review.pending.launches.length)
      out.push(
        review.pending.launches.length === 1
          ? "A launch of it is waiting on this computer. Recover or abandon it in Launch work first."
          : `${counted(review.pending.launches.length, "launch", "launches")} of it are waiting on this computer. Recover or abandon them in Launch work first.`,
      );
    // Started from the command palette: recovered by starting it again there, or abandoned there.
    if (review.pending.runIntents.length)
      out.push(
        review.pending.runIntents.length === 1
          ? "A run of it started from the command palette is waiting on this computer. Recover it with Start or recover a run, or abandon it with Abandon retained run intent, first."
          : `${counted(review.pending.runIntents.length, "run")} of it started from the command palette are waiting on this computer. Recover them with Start or recover a run, or abandon them with Abandon retained run intent, first.`,
      );
  }
  return out;
}
