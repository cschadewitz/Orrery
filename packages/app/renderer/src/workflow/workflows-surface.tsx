/**
 * The Workflows surface: every registered workflow, and the way into its viewer and editor.
 *
 * Before it, a workflow was reachable only by link, by a run's "the workflow it executes", or
 * from the palette - so a workflow nothing had run yet could not be reached from the rail at
 * all. Each row says what the workflow is (name, id, version, size), whether somebody has a
 * draft of it open, and offers **Open** (the viewer) and **Edit** (the editor on its draft,
 * `orrery://workflow/<id>?edit`). Both are links through the route table, so a row is the same
 * act as the palette row or a pasted URL (#165).
 *
 * **Edit is absent, not disabled, where it cannot work** - a daemon with no draft methods, or
 * a workflow the daemon says is not editable here (a managed release, a file outside the
 * configuration directory) - the file-mode rule (docs/design/40). Where it is absent for a
 * reason the daemon gave, the row says the reason.
 *
 * **New workflow (#1373)** is in the header, is the empty list's action and is a palette
 * command (`orrery://workflows?new`); **Duplicate** on a row opens the same sheet starting from
 * a copy. A workflow created and not yet published is its own row, "Draft, not published",
 * whose only action is the editor; discarding the draft removes the row. All of it is absent
 * where the daemon does not serve `workflowDrafts.create`, or says new workflows cannot be
 * made here (a managed release). An open sheet belongs to the daemon it was opened on, and its
 * writes go to no other (`create-offer.ts`).
 *
 * **Rename and Delete (#1378)** are on a row the daemon says is editable, where it serves
 * `workflowDrafts.renameWorkflow` / `workflowDrafts.deleteWorkflow`. Each opens a reviewed sheet
 * (`workflow-manage-sheet.tsx`) that also holds the act back while a launch retained on this
 * computer for this workspace names the workflow.
 */
import { useCallback, useEffect, useRef, useState, type JSX, type ReactNode } from "react";
import type { ConnectionState } from "@orrery/design";
import type {
  ProtocolError,
  WorkflowCreateTarget,
  WorkflowDraftListNewResult,
  WorkflowSummaryView,
} from "@orrery/protocol";
import { useMethodPresent } from "../chrome/use-connection.js";
import { useNotifications } from "../notifications-context.js";
import { configUrl, workflowEditUrl, workflowUrl } from "../route-table.js";
import { Button, StateView, Text, counted, textClass, type Crumb } from "../ui/index.js";
import "./workflow.css";
import { NoDaemonView } from "../first-run/no-daemon-view.js";
import {
  CHECKING,
  listNewRefused,
  sameDaemon,
  sheetDestination,
  useCreateOffer,
  type Answer,
  type Daemon,
  type OpenedOn,
} from "./create-offer.js";
import { readConnectionScope, useConnectionScope } from "../chrome/use-connection-scope.js";
import { NewWorkflowSheet } from "./new-workflow-sheet.js";
import { WorkflowManageSheet } from "./workflow-manage-sheet.js";
import { startersSupported } from "./new-workflow.js";
import { useConnection } from "../chrome/use-connection.js";
import type { WorkflowStarter } from "../../../src/workflow-starters.js";

export interface WorkflowsSurfaceProps {
  connection: ConnectionState;
  /** The route table's opener. */
  onOpen: (url: string) => void;
  /** The chrome's header: this surface has no object, so it hands up none. */
  onHeader?: (header: { crumbs: readonly Crumb[]; actions: ReactNode }) => void;
  /**
   * `orrery://workflows?new` (#1373): open the New workflow sheet. An object per navigation,
   * so the palette command opens it again after it was closed.
   */
  createRequest?: object | undefined;
}

/**
 * What the sheet is opened with: an answer that says where a new workflow goes, and the workflows
 * that can be copied, both read on one connection. Two daemons can have the same id for different
 * workflows, so a source is never offered from another's list.
 */
type Offered = WorkflowDraftListNewResult & {
  target: WorkflowCreateTarget;
  workflows: readonly WorkflowSummaryView[];
};

/** `listNew` whole: without a target it still names the drafts, which are rows of their own. */
async function readNew(scope: string): Promise<Answer<WorkflowDraftListNewResult>> {
  const answer = await window.orrery.workflowDrafts!.call("workflowDrafts.listNew", {}, scope);
  return answer.ok ? { ok: true, value: answer.result } : listNewRefused(answer.error);
}

type ListState =
  | { phase: "loading" }
  | { phase: "error"; error: ProtocolError }
  | { phase: "ready"; workflows: readonly WorkflowSummaryView[] };
const LOADING: ListState = { phase: "loading" };
const NO_FACTS: ReadonlyMap<string, DraftFacts> = new Map();

/** What the daemon says about editing one workflow. */
interface DraftFacts {
  editable: boolean;
  reason?: string;
  draft?: { owner: string; you: boolean };
}

export function WorkflowsSurface({ connection, onOpen, onHeader, createRequest }: WorkflowsSurfaceProps): JSX.Element {
  const stream = useNotifications();
  const editing = useMethodPresent("workflowDrafts.open") && window.orrery.workflowDrafts !== undefined;
  const creating = useMethodPresent("workflowDrafts.create") && editing;
  // Main holds the review to the target it was read on; an app without that seam offers neither.
  const managing = window.orrery.workflowManage !== undefined;
  const renaming = useMethodPresent("workflowDrafts.renameWorkflow") && editing && managing;
  const deleting = useMethodPresent("workflowDrafts.deleteWorkflow") && editing && managing;
  /** The Rename or Delete sheet, when open. */
  const [manage, setManage] = useState<{ mode: "rename" | "delete"; id: string; name: string } | undefined>(undefined);
  /** The sheet, when open: `from` is Duplicate's workflow. */
  const [sheet, setSheet] = useState<{ from?: string; opened?: OpenedOn<Offered> } | undefined>(undefined);
  /* The standard workflows this app ships (#1377), offered only to a daemon that takes them. */
  const takesStarters = startersSupported(useConnection().versions?.daemon);
  const [starters, setStarters] = useState<readonly WorkflowStarter[]>([]);
  useEffect(() => {
    const load = window.orrery.workflowDrafts?.starters;
    if (!creating || !takesStarters || !load) {
      setStarters([]);
      return;
    }
    let live = true;
    void load().then(
      (list) => live && setStarters(list),
      () => live && setStarters([]),
    );
    return () => {
      live = false;
    };
  }, [creating, takesStarters]);
  /* The list, with the connection it was read on and the daemon that answered. */
  const [listed, setListed] = useState<{ scope: string; daemon: Daemon; state: ListState } | undefined>(undefined);
  /* What each workflow's draft is, with the daemon that said so. */
  const [facts, setFacts] = useState<{ daemon: Daemon; of: ReadonlyMap<string, DraftFacts> } | undefined>(undefined);
  const [attempt, setAttempt] = useState(0);
  const reload = useCallback(() => setAttempt((n) => n + 1), []);
  /* Where a new workflow goes and the drafts never published (#1373), as this daemon answers now. */
  const now = useCreateOffer(readNew, { wanted: creating, live: connection === "live", attempt });
  const created = creating ? now.offer?.value : undefined;
  const scope = useConnectionScope();
  const online = connection === "live";
  /* Another daemon's rows are not this one's: they go in the very render it comes to the front. The
     same daemon's stay while they are read again. */
  const state = listed && sameDaemon(listed.daemon, now.daemon) ? listed.state : LOADING;
  const known = facts && sameDaemon(facts.daemon, now.daemon) ? facts.of : undefined;
  const drafts = known ?? NO_FACTS;
  const reading = useRef({ daemon: now.daemon, ready: false, known: false });
  reading.current = { daemon: now.daemon, ready: state.phase === "ready", known: known !== undefined };

  /* No object, so no crumbs: and saying so replaces whatever the viewer last reported. */
  const report = useRef(onHeader);
  report.current = onHeader;
  useEffect(() => report.current?.({ crumbs: [], actions: null }), []);

  useEffect(() => {
    const granted = window.orrery.connection.read().authority !== undefined;
    const { daemon, ready } = reading.current;
    // Away for now: what this daemon last said stays, and is read again when it is back.
    if (ready && (!online || !granted)) return;
    let live = true;
    void window.orrery.workflows.list({}, granted ? scope : undefined).then((result) => {
      // Read across a move this window has not drawn yet: the read that follows it answers.
      if (!live || readConnectionScope() !== scope) return;
      if (!result.ok && result.error.code === "CONNECTION_STALE") return;
      setListed({
        scope,
        daemon,
        state: result.ok
          ? { phase: "ready", workflows: result.result.workflows }
          : { phase: "error", error: result.error },
      });
    });
    return () => {
      live = false;
    };
  }, [attempt, scope, online]);

  /* A publish, or an Apply that changed the workflow set, re-reads the list. */
  useEffect(() => stream.on("workflows.changed", () => reload()), [stream, reload]);
  /* A changed configuration can change where a new workflow goes and whether it is covered. */
  useEffect(() => stream.on("config.changed", () => reload()), [stream, reload]);

  /* The palette's New workflow, once per navigation. */
  useEffect(() => {
    if (createRequest !== undefined) setSheet((was) => was ?? {});
  }, [createRequest]);

  /* One `workflowDrafts.get` per workflow: whether it can be edited here, and whose draft is
     open. A handful of workflows is the expected case; the reads go out together. */
  const ids = state.phase === "ready" ? state.workflows.map((w) => w.id).join("\u0001") : "";
  useEffect(() => {
    const bridge = window.orrery.workflowDrafts;
    if (!editing || !bridge || ids === "") {
      setFacts(undefined);
      return;
    }
    const { daemon, known } = reading.current;
    if (known && (!online || window.orrery.connection.read().authority === undefined)) return;
    let live = true;
    void Promise.all(
      ids.split("\u0001").map(async (id): Promise<[string, DraftFacts]> => {
        const result = await bridge.call("workflowDrafts.get", { workflowId: id });
        if (!result.ok) return [id, { editable: false }];
        const { editable, reason, draft } = result.result;
        return [
          id,
          {
            editable,
            ...(reason !== undefined ? { reason } : {}),
            ...(draft ? { draft: { owner: draft.owner.principalId, you: draft.owner.you } } : {}),
          },
        ];
      }),
    ).then((entries) => {
      if (live && readConnectionScope() === scope) setFacts({ daemon, of: new Map(entries) });
    });
    return () => {
      live = false;
    };
  }, [editing, ids, attempt, scope, online]);

  const target = created?.target;
  const offered: OpenedOn<Offered> | undefined =
    now.offer && target && listed?.scope === scope && state.phase === "ready"
      ? {
          daemon: now.daemon,
          offer: { ...now.offer, value: { ...now.offer.value, target, workflows: state.workflows } },
        }
      : undefined;
  /* The sheet keeps the daemon it was first drawn for: the palette can ask for it before the offer is here. */
  const opened = sheet?.opened ?? (sheet ? offered : undefined);
  if (sheet && opened && !sheet.opened) setSheet({ ...sheet, opened });
  const reason =
    now.reason ??
    (!target
      ? (created?.reason ?? "New workflows cannot be created here.")
      : offered
        ? undefined
        : state.phase === "error"
          ? `The workflows could not be read: ${state.error.code}.`
          : CHECKING);
  const held =
    opened &&
    sheetDestination(
      opened,
      { ...now, offer: offered?.offer, reason },
      sheet?.from === undefined ? "New workflow" : "Duplicate",
    );
  /* Opened with the offer on the screen, so a row's workflow and where its copy goes are one daemon's. */
  const openSheet = (from?: string) =>
    setSheet({ ...(from === undefined ? {} : { from }), ...(offered ? { opened: offered } : {}) });
  const sheetView =
    sheet !== undefined && held ? (
      <NewWorkflowSheet
        target={held.value.target}
        taken={
          new Set([
            ...held.value.workflows.map((workflow) => workflow.id),
            ...held.value.drafts.map((draft) => draft.workflowId),
          ])
        }
        copyable={held.value.workflows.map((workflow) => ({ id: workflow.id, name: workflow.name }))}
        from={sheet.from}
        starters={starters}
        destination={held.destination}
        onClose={() => setSheet(undefined)}
        onCreated={(workflowId) => {
          setSheet(undefined);
          onOpen(workflowEditUrl(workflowId));
        }}
      />
    ) : null;
  /* Beside whatever the list shows, so a list that is read again or fails does not take it away. */
  return (
    <>
      {list()}
      {sheetView}
    </>
  );

  function list(): JSX.Element {
    if (state.phase === "loading") return <StateView kind="loading" title="Loading the workflows" />;
    if (state.phase === "error")
      return connection === "live" ? (
        <StateView
          kind="error"
          title="Could not list the workflows"
          body={`${state.error.code}: ${state.error.message}`}
          action={{ label: "Try again", onClick: reload }}
        />
      ) : (
        <NoDaemonView title="No daemon to list workflows from" onRetry={reload} />
      );
    const registeredIds = new Set(state.workflows.map((workflow) => workflow.id));
    /* A draft whose id has since been registered by hand is that workflow's business, not a row. */
    const newDrafts = (created?.drafts ?? []).filter((draft) => !registeredIds.has(draft.workflowId));
    const taken = new Set([...registeredIds, ...(created?.drafts ?? []).map((draft) => draft.workflowId)]);
    const manageView =
      manage !== undefined ? (
        <WorkflowManageSheet
          mode={manage.mode}
          workflow={{ id: manage.id, name: manage.name }}
          taken={taken}
          onOpen={onOpen}
          onClose={() => setManage(undefined)}
          onDone={() => {
            setManage(undefined);
            reload();
          }}
        />
      ) : null;
    const newButton = target !== undefined && (
      <Button size="sm" tone="primary" className="orrery-wflist__new" onClick={() => openSheet()}>
        New workflow
      </Button>
    );

    if (state.workflows.length === 0 && newDrafts.length === 0)
      return (
        <StateView
          kind="empty"
          title="No workflows are configured"
          /* Nothing watches the workflow paths, and Apply only appears after a configuration
             save, so a file added to a folder that already matches is picked up by a restart
             (#1360). Without New workflow, the action opens the setting that names those paths. */
          body={
            target !== undefined
              ? "Create one here, blank, and publish it from the editor. Or add a workflow file where the workflows: patterns in orrery.config.yaml look (workflows/ by default), then restart the daemon."
              : "Add a workflow file where the workflows: patterns in orrery.config.yaml look (workflows/ by default), then restart the daemon."
          }
          action={
            target !== undefined
              ? { label: "New workflow", onClick: () => openSheet() }
              : { label: "Open Settings", onClick: () => onOpen(configUrl()) }
          }
        />
      );

    return (
      <div className="orrery-wflist">
        <header className="orrery-wflist__head">
          <h1 className={`orrery-wflist__title ${textClass("heading")}`}>Workflows</h1>
          <Text style="caption">{counted(state.workflows.length, "workflow")}</Text>
          {newButton}
        </header>
        <div className="orrery-wflist__scroll">
          <table className="orrery-table orrery-wflist__table">
            <thead>
              <tr>
                <th scope="col">Workflow</th>
                <th scope="col">Version</th>
                <th scope="col" className="orrery-table__num">
                  Nodes
                </th>
                <th scope="col">Draft</th>
                <th scope="col">
                  <span className="orrery-visually-hidden">Actions</span>
                </th>
              </tr>
            </thead>
            <tbody>
              {newDrafts.map((draft) => (
                <tr key={`new:${draft.workflowId}`}>
                  <td>
                    <div className="orrery-wflist__name">
                      <span className={textClass("body-strong")}>{draft.name}</span>
                      <span className={`orrery-id ${textClass("mono-id")}`}>{draft.workflowId}</span>
                    </div>
                    <Text style="caption" className="orrery-wflist__description">
                      {draft.covered
                        ? `Publishing creates ${draft.path}.`
                        : `${draft.path} is not in a configured workflows path yet.`}
                    </Text>
                  </td>
                  <td className={textClass("mono-id")}>—</td>
                  <td className={`orrery-table__num ${textClass("mono-id")}`}>—</td>
                  <td>
                    <Text style="caption">
                      {draft.owner.you ? "Draft, not published" : `Draft by ${draft.owner.principalId}, not published`}
                    </Text>
                  </td>
                  <td>
                    <div className="orrery-wflist__actions">
                      <Button
                        size="sm"
                        tone={draft.owner.you ? "primary" : "default"}
                        onClick={() => onOpen(workflowEditUrl(draft.workflowId))}
                      >
                        {draft.owner.you ? "Continue editing" : "View draft"}
                      </Button>
                    </div>
                  </td>
                </tr>
              ))}
              {state.workflows.map((workflow) => {
                const facts = drafts.get(workflow.id);
                const canEdit = editing && facts?.editable === true;
                return (
                  <tr key={workflow.id}>
                    <td>
                      <div className="orrery-wflist__name">
                        <span className={textClass("body-strong")}>{workflow.name}</span>
                        <span className={`orrery-id ${textClass("mono-id")}`}>{workflow.id}</span>
                      </div>
                      {workflow.description !== undefined && (
                        <Text style="caption" className="orrery-wflist__description">
                          {workflow.description}
                        </Text>
                      )}
                    </td>
                    <td className={textClass("mono-id")}>{`v${workflow.version}`}</td>
                    <td className={`orrery-table__num ${textClass("mono-id")}`}>{workflow.nodeCount}</td>
                    <td>
                      <Text style="caption">
                        {facts?.draft
                          ? facts.draft.you
                            ? "Your draft is open"
                            : `${facts.draft.owner} has a draft open`
                          : editing && facts !== undefined && !facts.editable && facts.reason !== undefined
                            ? facts.reason
                            : "—"}
                      </Text>
                    </td>
                    <td>
                      <div className="orrery-wflist__actions">
                        <Button size="sm" tone="ghost" onClick={() => onOpen(workflowUrl(workflow.id))}>
                          Open
                        </Button>
                        {canEdit && (
                          <Button
                            size="sm"
                            tone={facts.draft?.you ? "primary" : "default"}
                            onClick={() => onOpen(workflowEditUrl(workflow.id))}
                          >
                            {facts.draft?.you ? "Continue editing" : facts.draft ? "View draft" : "Edit"}
                          </Button>
                        )}
                        {target !== undefined && (
                          <Button
                            size="sm"
                            tone="ghost"
                            disabled={offered === undefined}
                            disabledReason={reason ?? CHECKING}
                            onClick={() => openSheet(workflow.id)}
                          >
                            Duplicate
                          </Button>
                        )}
                        {renaming && facts?.editable === true && (
                          <Button
                            size="sm"
                            tone="ghost"
                            onClick={() => setManage({ mode: "rename", id: workflow.id, name: workflow.name })}
                          >
                            Rename
                          </Button>
                        )}
                        {deleting && facts?.editable === true && (
                          <Button
                            size="sm"
                            tone="ghost"
                            onClick={() => setManage({ mode: "delete", id: workflow.id, name: workflow.name })}
                          >
                            Delete
                          </Button>
                        )}
                      </div>
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
        {manageView}
      </div>
    );
  }
}
