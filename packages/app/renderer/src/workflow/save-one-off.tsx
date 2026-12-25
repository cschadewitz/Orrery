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
 * share. An offer counts only for the connection it was read on (`use-connection-scope.ts`: the
 * daemon and the app's grant on it), and both writes name that connection. When the same daemon is
 * back, or grants access again, the offer is asked for again and what was typed stays. When another
 * daemon is in front, or this one restarted, the sheet can only be closed and opened again.
 */
import { useCallback, useEffect, useMemo, useState, type JSX } from "react";
import type { ConnectionState } from "@orrery/design";
import type { RunSummaryView, WorkflowCreateTarget } from "@orrery/protocol";
import { readConnectionScope, useConnectionScope } from "../chrome/use-connection-scope.js";
import { useAuthority, useMethodPresent } from "../chrome/use-connection.js";
import { useTarget } from "../coordinator/use-coordinator.js";
import { Button } from "../ui/index.js";
import { NewWorkflowSheet } from "./new-workflow-sheet.js";

type Offer = { phase: "checking" } | { phase: "refused"; reason: string } | ReadyOffer;
interface ReadyOffer {
  phase: "ready";
  /** The connection it was read on: what both writes name, and good for no other. */
  scope: string;
  target: WorkflowCreateTarget;
  taken: ReadonlySet<string>;
}

/** Which daemon: its verified identity, or the target's epoch until it has given one. */
interface Daemon {
  epoch: number;
  identity: { workspaceId: string; instanceId: string } | undefined;
}
const sameDaemon = (a: Daemon, b: Daemon): boolean =>
  a.identity && b.identity
    ? a.identity.workspaceId === b.identity.workspaceId && a.identity.instanceId === b.identity.instanceId
    : a.epoch === b.epoch;

const CHECKING: Offer = { phase: "checking" };
const ELSEWHERE =
  "The daemon changed or restarted since this was opened, so it cannot be saved from here. Close this, then choose Save as workflow again.";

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
  const scope = useConnectionScope();
  const granted = useAuthority() !== undefined;
  const { epoch, identity } = useTarget();
  const live = connection === "live";
  const [read, setRead] = useState<{ scope: string; offer: Offer } | undefined>(undefined);
  // An offer from another connection is none, in the very render the connection moves.
  const offer = read?.scope === scope ? read.offer : CHECKING;
  /** The sheet while it is open: the run and the daemon it is for, and the last offer that daemon made. */
  const [open, setOpen] = useState<{ runId: string; task: string; daemon: Daemon; offer: ReadyOffer } | undefined>(
    undefined,
  );

  useEffect(() => {
    if (runId === undefined || !live || !present || !granted) return;
    let current = true;
    setRead(undefined);
    void readOffer(scope).then((next) => {
      // Read across a move that has not been rendered yet: not this connection's to use.
      if (current && readConnectionScope() === scope) setRead({ scope, offer: next });
    });
    return () => {
      current = false;
    };
  }, [runId, live, present, granted, scope]);

  const reason = !live
    ? "Not connected to the daemon."
    : !present
      ? "You do not have permission to create workflows here, or this daemon is read-only."
      : !granted
        ? "This app has no current access to this daemon."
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
          onClick={() =>
            offer.phase === "ready" && setOpen({ runId, task: task ?? "", daemon: { epoch, identity }, offer })
          }
        >
          Save as workflow
        </Button>
      ),
    [runId, task, reason, offer, epoch, identity],
  );
  const elsewhere = open !== undefined && !sameDaemon(open.daemon, { epoch, identity });
  // On the same daemon it is the open run's alone; another daemon's run may only share the id.
  if (open === undefined || (!elsewhere && open.runId !== runId)) return { button, sheet: null };
  const held = !elsewhere && offer.phase === "ready" ? offer : open.offer;
  return {
    button,
    sheet: (
      <NewWorkflowSheet
        target={held.target}
        taken={held.taken}
        copyable={[]}
        run={{ id: open.runId, task: open.task }}
        destination={{ expected: held.scope, blocked: elsewhere ? ELSEWHERE : reason }}
        onClose={close}
        onCreated={(workflowId) => {
          close();
          onCreated(workflowId);
        }}
      />
    ),
  };
}

async function readOffer(scope: string): Promise<Offer> {
  const [created, registered] = await Promise.all([
    window.orrery.workflowDrafts!.call("workflowDrafts.listNew", {}, scope),
    window.orrery.workflows.list({}),
  ]);
  // Main is already on another connection: this window is told next, and asks again then.
  if (!created.ok && created.error.code === "CONNECTION_STALE") return CHECKING;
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
  return { phase: "ready", scope, target, taken: new Set([...ids, ...drafts.map((draft) => draft.workflowId)]) };
}
