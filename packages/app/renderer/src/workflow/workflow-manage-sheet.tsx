/**
 * Rename or delete a workflow (#1378). Both are reviewed before anything is written: the sheet
 * shows what the daemon found (what refers to the workflow, or what a rename rewrites, what it
 * could not check, and unpublished drafts) and what this computer keeps (launches retained for
 * this workspace that name it, `workflow-manage.ts`). The action is offered only while nothing
 * holds it back, and it names exactly the review shown: the daemon refuses it if anything that
 * review covered has changed, and the retained launches are read again just before it is sent.
 *
 * Deleting refuses while anything refers to the workflow; renaming rewrites those references in
 * the same change. Past runs keep the definition they started on either way.
 */
import { useCallback, useEffect, useRef, useState, type JSX } from "react";
import type { WorkflowDeleteResult, WorkflowRenameResult } from "@orca/protocol";
import type { RetainedLaunch } from "../../../src/configuration-launch-contract.js";
import { useAnnounce } from "../a11y/announce-context.js";
import { useTransientLayer } from "../layers-context.js";
import { launchUrl } from "../route-table.js";
import { Button, ConfigField, Text, textClass } from "../ui/index.js";
import { workflowIdProblem } from "./new-workflow.js";
import { readPendingLaunches, referenceLabel, uncheckedLabel } from "./workflow-manage.js";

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
      daemon: WorkflowDeleteResult | WorkflowRenameResult;
      /** The new id this review is for (rename). */
      newId?: string;
      pending: { ok: true; launches: RetainedLaunch[] } | { ok: false; message: string };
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
    const bridge = window.orca.workflowDrafts;
    if (!bridge) return;
    setReview({ phase: "loading" });
    setError(undefined);
    const forId = newId;
    const [daemon, pending] = await Promise.all([
      mode === "delete"
        ? bridge.call("workflowDrafts.deleteWorkflow", { workflowId: workflow.id, validateOnly: true })
        : bridge.call("workflowDrafts.renameWorkflow", { workflowId: workflow.id, newId: forId, validateOnly: true }),
      readPendingLaunches(workflow.id),
    ]);
    if (!live.current) return;
    if (!daemon.ok) {
      setReview({ phase: "error", message: daemon.error.message || daemon.error.code });
      return;
    }
    setReview({
      phase: "ready",
      daemon: daemon.result,
      ...(mode === "rename" ? { newId: forId } : {}),
      pending: pending.ok ? { ok: true, launches: pending.pending } : pending,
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
    const bridge = window.orca.workflowDrafts;
    if (!bridge || !ready || blocks.length || busy) return;
    setBusy(true);
    setError(undefined);
    // Read again just before sending: a launch retained since the review holds it back.
    const pending = await readPendingLaunches(workflow.id);
    if (!live.current) return;
    if (!pending.ok || pending.pending.length) {
      setBusy(false);
      setReview({ ...ready, pending: pending.ok ? { ok: true, launches: pending.pending } : pending });
      return;
    }
    const result =
      mode === "delete"
        ? await bridge.call("workflowDrafts.deleteWorkflow", {
            workflowId: workflow.id,
            expectedSourceRevision: (ready.daemon as WorkflowDeleteResult).sourceRevision,
          })
        : await bridge.call("workflowDrafts.renameWorkflow", {
            workflowId: workflow.id,
            newId: ready.newId!,
            reviewToken: (ready.daemon as WorkflowRenameResult).reviewToken,
          });
    if (!live.current) return;
    setBusy(false);
    if (!result.ok) {
      setError(
        result.error.code === "CONFIG_STALE"
          ? `${result.error.message} Choose Review again.`
          : result.error.message || result.error.code,
      );
      return;
    }
    announce(mode === "delete" ? `Deleted ${workflow.name}.` : `Renamed ${workflow.id} to ${ready.newId}.`);
    onDone(mode === "delete" ? undefined : ready.newId);
  };

  const title = mode === "delete" ? `Delete ${workflow.name}` : `Rename ${workflow.name}`;
  return (
    <div className="orca-dialog-layer">
      <form
        className="orca-dialog orca-wfmanage"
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
          className={`orca-dialog__title ${textClass("title")}`}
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
                className={`orca-input ${textClass("mono-id")}`}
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
          <div className="orca-wfmanage__review">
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
                <ul className="orca-wfmanage__list">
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
                <ul className="orca-wfmanage__list">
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
        <div className="orca-dialog__actions">
          <Button onClick={onClose} disabled={busy} disabledReason="Waiting for the daemon">
            Cancel
          </Button>
          {mode === "rename" && (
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
              disabled={busy || blocks.length > 0}
              disabledReason={blocks.length ? "Resolve what holds it back first" : "Waiting for the daemon"}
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
    pending: { ok: true; launches: RetainedLaunch[] } | { ok: false; message: string };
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
        : `${review.daemon.drafts} unpublished drafts of it are open. Publish or discard them first.`,
    );
  if (!review.pending.ok) out.push(review.pending.message);
  else if (review.pending.launches.length)
    out.push(
      review.pending.launches.length === 1
        ? "A launch of it is waiting on this computer. Recover or abandon it in Launch work first."
        : `${review.pending.launches.length} launches of it are waiting on this computer. Recover or abandon them in Launch work first.`,
    );
  return out;
}
