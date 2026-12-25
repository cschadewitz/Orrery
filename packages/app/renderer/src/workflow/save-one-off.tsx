/**
 * **Save as workflow** (#2446), on a one-off run in the workflow viewer: an ordinary new draft of
 * the graph the run recorded, under a name and id the person chooses. It is the New workflow sheet
 * with its source fixed to the run, so nothing reaches a workflow file until the editor's reviewed
 * publish, and the run itself never changes.
 *
 * The button is on every one-off run and says why when it cannot be used: a daemon that does not
 * take this source yet, a caller who may not create workflows (`hello.methods` lists only what the
 * caller may use), or the daemon's own reason (`workflowDrafts.listNew`).
 */
import { useCallback, useEffect, useMemo, useState, type JSX } from "react";
import type { ConnectionState } from "@orrery/design";
import type { RunSummaryView, WorkflowCreateTarget } from "@orrery/protocol";
import { useAuthority, useMethodPresent } from "../chrome/use-connection.js";
import { Button } from "../ui/index.js";
import { NewWorkflowSheet } from "./new-workflow-sheet.js";

type Offer = { phase: "checking" } | { phase: "refused"; reason: string } | ReadyOffer;
interface ReadyOffer {
  phase: "ready";
  target: WorkflowCreateTarget;
  taken: ReadonlySet<string>;
}

export interface SaveOneOff {
  /** The header's button; null when the run is not one-off. */
  button: JSX.Element | null;
  /** The sheet while it is open, drawn by the surface and not in the header. */
  sheet: JSX.Element | null;
}

export function useSaveOneOff(
  run: RunSummaryView | undefined,
  connection: ConnectionState,
  onCreated: (workflowId: string) => void,
): SaveOneOff {
  const runId = run?.oneOff ? run.id : undefined;
  const task = run?.oneOff?.task;
  const present = useMethodPresent("workflowDrafts.create") && window.orrery.workflowDrafts !== undefined;
  const authority = useAuthority();
  const live = connection === "live";
  const [offer, setOffer] = useState<Offer>({ phase: "checking" });
  /**
   * The sheet while it is open: the run it is for, so it never carries over to another, and what the
   * daemon offered then, so a connection that drops and returns does not take away what was typed.
   */
  const [open, setOpen] = useState<{ runId: string; offer: ReadyOffer } | undefined>(undefined);

  useEffect(() => {
    if (runId === undefined || !live || !present) return;
    let current = true;
    setOffer({ phase: "checking" });
    void readOffer().then((next) => {
      if (current) setOffer(next);
    });
    return () => {
      current = false;
    };
  }, [runId, live, present, authority]);

  const reason = !live
    ? "Not connected to the daemon."
    : !present
      ? "You do not have permission to create workflows here, or this daemon is read-only."
      : offer.phase === "refused"
        ? offer.reason
        : offer.phase === "checking"
          ? "Checking whether a workflow can be created here."
          : undefined;

  const close = useCallback(() => setOpen(undefined), []);
  // The header keeps what it is handed in the chrome's state, so this is one element until it changes.
  const button = useMemo(
    () =>
      runId === undefined ? null : (
        <Button
          size="sm"
          disabled={reason !== undefined}
          {...(reason === undefined ? {} : { disabledReason: reason })}
          onClick={() => offer.phase === "ready" && setOpen({ runId, offer })}
        >
          Save as workflow
        </Button>
      ),
    [runId, reason, offer],
  );
  if (runId === undefined || task === undefined) return { button: null, sheet: null };
  return {
    button,
    sheet:
      open?.runId === runId ? (
        <NewWorkflowSheet
          target={open.offer.target}
          taken={open.offer.taken}
          copyable={[]}
          run={{ id: runId, task }}
          onClose={close}
          onCreated={(workflowId) => {
            close();
            onCreated(workflowId);
          }}
        />
      ) : null,
  };
}

async function readOffer(): Promise<Offer> {
  const [created, registered] = await Promise.all([
    window.orrery.workflowDrafts!.call("workflowDrafts.listNew", {}),
    window.orrery.workflows.list({}),
  ]);
  if (!created.ok)
    return {
      phase: "refused",
      reason:
        created.error.code === "AUTH_FORBIDDEN"
          ? "Creating a workflow needs permission to read and change the configuration."
          : `Whether a workflow can be created here could not be read: ${created.error.code}.`,
    };
  const { target, reason, drafts, sources } = created.result;
  // Asked of the daemon and not read from its version: later versions landed before this source did.
  if (!sources?.includes("run"))
    return { phase: "refused", reason: "This daemon is too old to save a one-off run as a workflow." };
  if (!target) return { phase: "refused", reason: reason ?? "New workflows cannot be created here." };
  // Without the list the daemon still refuses an id that is taken, in the sheet.
  const ids = registered.ok ? registered.result.workflows.map((workflow) => workflow.id) : [];
  return { phase: "ready", target, taken: new Set([...ids, ...drafts.map((draft) => draft.workflowId)]) };
}
