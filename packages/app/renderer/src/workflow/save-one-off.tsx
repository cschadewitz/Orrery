/**
 * **Save as workflow** (#2446), on a one-off run in the workflow viewer: an ordinary new draft of
 * the graph the run recorded, under a name and id the person chooses. It is the New workflow sheet
 * with its source fixed to the run, so nothing reaches a workflow file until the editor's reviewed
 * publish, and the run itself never changes.
 *
 * The button is on every one-off run and says why when it cannot be used: a daemon that does not
 * take this source yet, a caller who may not create workflows (`hello.methods` lists only what the
 * caller may use), or the daemon's own reason (`workflowDrafts.listNew`).
 *
 * **The sheet belongs to the daemon it was opened on**, not to the run's id, which a copied store can
 * share: see `create-offer.ts`, which New workflow uses too.
 */
import { useCallback, useMemo, useState, type JSX } from "react";
import type { ConnectionState } from "@orrery/design";
import type { RunSummaryView, WorkflowCreateTarget } from "@orrery/protocol";
import { Button } from "../ui/index.js";
import { listNewRefused, sheetDestination, useCreateOffer, type Answer, type OpenedOn } from "./create-offer.js";
import { NewWorkflowSheet } from "./new-workflow-sheet.js";

interface Offer {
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
  const now = useCreateOffer(readOffer, { wanted: runId !== undefined, live: connection === "live" });
  const { offer, reason } = now;
  const { epoch, identity } = now.daemon;
  /** The sheet while it is open: the run it is for, and what it was opened with. */
  const [open, setOpen] = useState<({ runId: string; task: string } & OpenedOn<Offer>) | undefined>(undefined);

  const close = useCallback(() => setOpen(undefined), []);
  const offered = offer?.value;
  const scope = offer?.scope;
  // The header keeps what it is handed in the chrome's state, so this is one element until it changes.
  const button = useMemo(
    () =>
      runId === undefined ? null : (
        <Button
          size="sm"
          disabled={reason !== undefined}
          {...(reason === undefined ? {} : { disabledReason: reason })}
          onClick={() => {
            if (!offered || scope === undefined) return;
            setOpen({ runId, task: task ?? "", daemon: { epoch, identity }, offer: { scope, value: offered } });
          }}
        >
          Save as workflow
        </Button>
      ),
    [runId, task, reason, offered, scope, epoch, identity],
  );
  if (open === undefined) return { button, sheet: null };
  const { elsewhere, value, destination } = sheetDestination(open, now, "Save as workflow");
  // On the same daemon it is the open run's alone; another daemon's run may only share the id.
  if (!elsewhere && open.runId !== runId) return { button, sheet: null };
  return {
    button,
    sheet: (
      <NewWorkflowSheet
        target={value.target}
        taken={value.taken}
        copyable={[]}
        run={{ id: open.runId, task: open.task }}
        destination={destination}
        onClose={close}
        onCreated={(workflowId) => {
          close();
          onCreated(workflowId);
        }}
      />
    ),
  };
}

async function readOffer(scope: string): Promise<Answer<Offer>> {
  const [created, registered] = await Promise.all([
    window.orrery.workflowDrafts!.call("workflowDrafts.listNew", {}, scope),
    window.orrery.workflows.list({}, scope),
  ]);
  const refused = (reason: string) => ({ ok: false as const, reason });
  if (!created.ok) return listNewRefused(created.error);
  const { target, reason, drafts, sources } = created.result;
  // Asked of the daemon and not read from its version: later versions landed before this source did.
  if (!sources?.includes("run")) return refused("This daemon is too old to save a one-off run as a workflow.");
  if (!target) return refused(reason ?? "New workflows cannot be created here.");
  // Without the list the daemon still refuses an id that is taken, in the sheet.
  const ids = registered.ok ? registered.result.workflows.map((workflow) => workflow.id) : [];
  return { ok: true, value: { target, taken: new Set([...ids, ...drafts.map((draft) => draft.workflowId)]) } };
}
