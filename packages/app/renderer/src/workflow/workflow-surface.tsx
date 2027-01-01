/**
 * The workflow viewer (#177): a read-only graph of a workflow, and the same graph with a run
 * overlaid so the path it took is visible.
 *
 * The shape is `renderer/src/runs/`'s — the arithmetic in a plain module with a plain test
 * (`layout.ts`), the data in one hook (`use-workflow.ts`), the markup composed from `ui/`.
 * What is particular to this one:
 *
 * - **Nothing here writes; the editor does.** The viewer offers no control that changes a
 *   file. **Edit** (or **Continue editing**, when a draft exists) swaps the body for the
 *   visual editor (#181, `editor/workflow-editor.tsx`), which edits a draft and publishes
 *   only on an explicit, reviewed confirmation. The button is absent - not disabled - when
 *   this daemon has no draft methods, which is the file-mode rule (docs/design/40).
 * - **With a run overlaid, the graph is the one that run started on.** A run is pinned to its
 *   workflow version and Orrery keeps that definition (#179), so the viewer draws it and not the
 *   file as it is now, and draws nothing until it has it. When the version on disk is another
 *   one the header carries the `◷ pinned` chip and a caption names both. When it is the same one
 *   the caption claims the version only: the daemon may have answered from the file, which can be
 *   edited without a new version, and its answer does not say. When the daemon has no
 *   copy of the run's version the definition on disk is drawn and the caption says that instead:
 *   a chip on its own would leave a person believing they were looking at what ran.
 * - **The overlay picker lists runs of this workflow, filtered here.** `runs.list` has no
 *   `workflowId` parameter (`RunsListParams` — status, request, work item, parent, roots),
 *   so this is a filter over the page the daemon answered and the count says so. It is not a
 *   parameter this surface invented.
 */
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type JSX, type ReactNode } from "react";
import type { ConnectionState } from "@orrery/design";
import type { ProtocolError, RunSummaryView, WorkflowNodeView } from "@orrery/protocol";
import { PaneSplitter } from "../chrome/pane-splitter.js";
import { useMethodPresent } from "../chrome/use-connection.js";
import {
  Button,
  Chip,
  KeyValueList,
  Menu,
  StateView,
  StatusChip,
  Text,
  textClass,
  type Crumb,
  type MenuItem,
} from "../ui/index.js";
import { WorkflowEditor } from "./editor/workflow-editor.js";
import { findNode } from "./layout.js";
import { WorkflowCanvas } from "./workflow-canvas.js";
import { counted } from "../ui/count.js";
import {
  indexTraversal,
  useWorkflow,
  type RunDefinition,
  type WorkflowOverlay,
  type WorkflowState,
} from "./use-workflow.js";
import { NoDaemonView } from "../first-run/no-daemon-view.js";
import { launchUrl, workflowEditUrl, workflowUrl, workflowsUrl } from "../route-table.js";
import { ONE_OFF } from "../runs/run-rows.js";
import { useSaveOneOff } from "./save-one-off.js";
import "./workflow.css";

export interface WorkflowSurfaceProps {
  workflowId: string;
  /** The run to overlay, from `orrery://workflow/<name>?run=<id>` or from the picker. */
  runId?: string | undefined;
  /** `orrery://workflow/<name>?node=<id>` (#2253): the node to select, one object per navigation. */
  select?: { readonly nodeId?: string } | undefined;
  /** `orrery://workflow/<name>?edit`: open on the editor rather than the viewer (#181). */
  edit?: boolean;
  connection: ConnectionState;
  /** The crumbs and the header controls, handed up for the chrome to draw (as Runs does). */
  onHeader?: (header: { crumbs: readonly Crumb[]; actions: ReactNode }) => void;
  /** Open an `orrery://` URL: the editor's "Open in Runs" for a dry run (#183). */
  onOpen?: ((url: string) => void) | undefined;
}

export function WorkflowSurface({
  workflowId,
  runId,
  edit = false,
  select,
  connection,
  onHeader,
  onOpen,
}: WorkflowSurfaceProps): JSX.Element {
  /* The run being overlaid: the URL's until a person picks another, and then theirs. A URL
     that arrives afterwards wins again, which is what the effect's dependency says. */
  const [picked, setPicked] = useState<string | undefined>(runId);
  useEffect(() => setPicked(runId), [runId]);

  const { state, runDefinition, overlay, overlayError, reload } = useWorkflow(workflowId, picked);
  const notFound = state.phase === "error" && state.error.code === "WORKFLOW_NOT_FOUND";
  /* Set during render, not in an effect, so the frame that first finds the definition still
     renders the new-workflow branch (#1373). */
  const [isNew, setIsNew] = useState(false);
  if (notFound && !isNew && edit) setIsNew(true);
  const [editing, setEditing] = useState(edit);
  useEffect(() => {
    if (edit) setEditing(true);
  }, [edit]);
  const { editable, hasDraft, refresh: refreshDraft } = useDraftPresence(workflowId, editing);
  const [selected, setSelected] = useState<string | undefined>(select?.nodeId);
  /* A link followed again selects its node again; one that names no node leaves the selection. */
  useEffect(() => {
    if (select?.nodeId !== undefined) setSelected(select.nodeId);
  }, [select]);
  const [expanded, setExpanded] = useState<ReadonlySet<string>>(() => new Set());
  const runs = useWorkflowRuns(workflowId);
  const body = useRef<HTMLDivElement>(null);
  const focusCanvas = useCallback(() => body.current?.querySelector<HTMLElement>("[role=listbox]")?.focus(), []);

  const toggleExpanded = useCallback((nodeId: string) => {
    setExpanded((open) => {
      const next = new Set(open);
      if (!next.delete(nodeId)) next.add(nodeId);
      return next;
    });
  }, []);

  /** The definition on disk, which is what Edit and Launch act on. */
  const workflow = state.phase === "ready" ? state.workflow : undefined;
  /** The definition at the version the overlaid run recorded, when the daemon has it. */
  const ran = runDefinition?.phase === "ready" ? runDefinition.workflow : undefined;
  /** What this screen is of: the run's own version while viewing one, else the file. */
  const shown = editing ? workflow : (ran ?? workflow);
  /* A run of another workflow has no path over this graph: its nodes only share names with it. */
  const foreign = overlay !== undefined && overlay.run.workflowId !== workflowId;
  const index = useMemo(
    () => (overlay && !foreign ? indexTraversal(overlay.traversal) : undefined),
    [overlay, foreign],
  );

  /* Pinned is a comparison of two facts the daemon sent: the version the run recorded, and
     the version of the definition on disk. Neither is derived and neither is guessed. A dry
     run's version names a draft (#183), so there is nothing to compare. */
  const runVersion =
    ran?.version ?? (overlay && !foreign && !overlay.run.dryRun ? overlay.run.workflowVersion : undefined);
  const pinned = runVersion !== undefined && workflow !== undefined && runVersion !== workflow.version;

  const oneOff = overlay !== undefined && !foreign && overlay.run.oneOff !== undefined;
  const openSaved = useCallback((id: string) => onOpen?.(workflowEditUrl(id)), [onOpen]);
  const save = useSaveOneOff(oneOff ? overlay.run : undefined, connection, openSaved);

  const crumbs = useMemo<readonly Crumb[]>(
    () => (shown ? [{ type: "workflow" as const, id: shown.id, label: shown.name, current: true }] : []),
    [shown],
  );

  /* Memoised, because it is handed up into the chrome's state: a fresh element on every
     render would be a fresh `onHeader` call on every render, which is a loop. */
  const actions = useMemo(
    () =>
      shown ? (
        <div className="orrery-wf__actions">
          {/* `ai-sdlc v11` — the version shown wherever a run's workflow is named. A one-off run's
              graph has neither (#2446): its id is one Orrery made, and it has no other version. */}
          {oneOff ? (
            <Chip>{ONE_OFF}</Chip>
          ) : (
            <span className={`orrery-id ${textClass("mono-id")}`}>{`${shown.id} v${shown.version}`}</span>
          )}
          {pinned && !editing && (
            <span className={`orrery-pinned ${textClass("caption")}`}>
              <span aria-hidden="true">◷</span> pinned
            </span>
          )}
          {editing ? (
            <Text style="caption">Editing a draft</Text>
          ) : (
            workflow &&
            editable && (
              <Button size="sm" tone={hasDraft ? "primary" : "default"} onClick={() => setEditing(true)}>
                {hasDraft ? "Continue editing" : "Edit"}
              </Button>
            )
          )}
          {/* After a publish, and any time after (#1373): Launch work with this workflow chosen. */}
          {!editing && workflow && onOpen && window.orrery.guidedLaunch && (
            <Button size="sm" tone="ghost" onClick={() => onOpen(launchUrl(workflow.id))}>
              Launch this workflow
            </Button>
          )}
          {!editing && save.button}
          {!editing && (
            <Menu
              label="Overlay a run"
              items={runOptions(runs, picked, workflow !== undefined)}
              onChoose={(item) => setPicked(item.id === NO_RUN ? undefined : item.id)}
              triggerClassName={`orrery-button orrery-button--ghost orrery-button--sm ${textClass("label")}`}
            >
              {picked === undefined ? "No run overlaid" : "Change the run"}
            </Menu>
          )}
        </div>
      ) : null,
    [workflow, shown, pinned, runs, picked, editing, editable, hasDraft, onOpen, oneOff, save.button],
  );

  /* Handed up rather than drawn here: the object header is the chrome's, on every screen
     that has an object, and there is one breadcrumb in the app. Through a ref, so a chrome
     that rebuilds its callback does not re-report on every frame. */
  const report = useRef(onHeader);
  report.current = onHeader;
  useEffect(() => report.current?.({ crumbs, actions }), [crumbs, actions]);

  /* A workflow created and never published (#1373) is not registered, so the definition
     read finds nothing: its editor opens on the draft alone, and Close goes back to the list
     rather than to a viewer with nothing to view. The branch is held once taken, through the
     publish and the re-read it causes, so the editor is not remounted (and its publish answer
     dropped) when the definition appears; publishing then opens the viewer's own URL. */
  if (editing && (isNew || notFound))
    return (
      <div className="orrery-wf">
        {false}
        <WorkflowEditor
          workflowId={workflowId}
          onClose={() => onOpen?.(workflowsUrl())}
          onPublished={() => {
            setIsNew(false);
            setEditing(false);
            refreshDraft();
            if (onOpen) onOpen(workflowUrl(workflowId));
            else reload();
          }}
          onOpen={onOpen}
        />
      </div>
    );
  if (state.phase === "loading") return <StateView kind="loading" title="Loading the workflow" />;
  /* A run's graph is drawn without a file on disk: the workflow may have been deleted or renamed
     since. So a failed definition read is final only once the run's own has nothing either. */
  if (!editing && runDefinition?.phase === "loading")
    return <StateView kind="loading" title="Loading the version this run started on" />;
  if (shown === undefined) {
    const error = state.phase === "error" ? state.error : undefined;
    return connection === "live" ? (
      <StateView
        kind="error"
        title="Could not load the workflow"
        body={error ? `${error.code}: ${error.message}` : workflowId}
        action={{ label: "Try again", onClick: reload }}
      />
    ) : (
      <NoDaemonView title="No daemon to read this workflow from" onRetry={reload} />
    );
  }

  /* Definition reads do not own the draft or its uncommitted inspector text. Keep the
     editor in the same position through refresh success/refusal, and say that the file
     changed without treating the new viewer snapshot as a new draft base. */
  const definitionNotice = state.phase === "ready" && (
    <>
      {(state.refreshing || state.refreshError || (editing && state.changed)) && (
        <div className={`orrery-banner ${textClass("caption")} orrery-banner--stale`} role="status">
          <Text style="caption">
            {state.refreshing
              ? "Refreshing the workflow definition…"
              : state.refreshError
                ? `Could not refresh the workflow definition: ${state.refreshError.code}: ${state.refreshError.message}`
                : "The workflow definition changed."}
            {editing && state.changed && " This draft keeps its original base; review and publish will check it."}
          </Text>
          {state.refreshError && (
            <Button size="sm" onClick={reload}>
              Try again
            </Button>
          )}
        </div>
      )}
    </>
  );

  if (editing)
    return (
      <div className="orrery-wf">
        {definitionNotice}
        <WorkflowEditor
          workflowId={workflowId}
          onClose={() => {
            setEditing(false);
            refreshDraft();
          }}
          onPublished={() => {
            setEditing(false);
            refreshDraft();
            reload();
          }}
          onOpen={onOpen}
        />
      </div>
    );

  /* Across the nested graphs too (#177): clicking a node inside an expanded `parallel` branch
     selects it, and a lookup over `shown.nodes` alone would leave the inspector saying
     "select a node" about the node just selected. One selection, wherever the node lives. */
  const node = findNode(shown, selected);

  const drawnNote = noteOnGraph({ state, runDefinition, overlay, foreign, pinned });
  /* A version the daemon does not have will not appear by asking again; any other refusal may
     pass. A run that could not be read at all has its own sentence below. */
  const retryable =
    overlay !== undefined &&
    runDefinition?.phase === "unavailable" &&
    runDefinition.error !== undefined &&
    !isVersionMissing(runDefinition.error);

  return (
    <div className="orrery-wf">
      {save.sheet}
      {definitionNotice}
      {connection !== "live" && (
        <div className={`orrery-banner ${textClass("caption")} orrery-banner--stale`} role="status">
          <Text style="caption">Not connected — this is the last the daemon said about this workflow.</Text>
        </div>
      )}

      {/* The control rail: what is overlaid, and the legend for the strokes below it. */}
      <div className={`orrery-graphctl ${textClass("caption")}`}>
        <span className="orrery-graphctl__set">
          <Text style="caption">
            {overlay ? `Run ${overlay.run.name} overlaid` : "No run overlaid — this is the definition"}
          </Text>
          {overlay && <StatusChip status={overlay.run.status} />}
        </span>
        {drawnNote && <Text style="caption">{drawnNote}</Text>}
        {retryable && <RetryRunDefinition onRetry={reload} onLeaveFocus={focusCanvas} />}
        {overlay?.unavailable === true && (
          <Text style="caption">This daemon does not send a run&rsquo;s path, so nothing is overlaid.</Text>
        )}
        {overlayError && <Text style="caption">{`That run could not be read: ${overlayError.code}.`}</Text>}
        <span className="orrery-legend">
          <span className="orrery-legend__swatch orrery-legend__swatch--active" aria-hidden="true" />
          <Text style="caption">taken</Text>
        </span>
        <span className="orrery-legend">
          <span className="orrery-legend__swatch orrery-legend__swatch--soft" aria-hidden="true" />
          <Text style="caption">not taken</Text>
        </span>
        {/* The third stroke on the canvas, and it was the one with no word beside it: a back
            edge is dotted where an untaken edge is dashed, and two dashed strokes meaning
            two different things is what rule 4 forbids. */}
        <span className="orrery-legend">
          <span className="orrery-legend__swatch orrery-legend__swatch--back" aria-hidden="true" />
          <Text style="caption">loops back</Text>
        </span>
      </div>

      <div ref={body} className="orrery-wf__body">
        <WorkflowCanvas
          workflow={shown}
          overlay={index}
          selected={selected}
          onSelect={setSelected}
          expanded={expanded}
          onToggleExpanded={toggleExpanded}
          label={`${shown.name} graph`}
        />
        {/* The inspector's boundary (#276). It shares the docked panel's id, and so its
            remembered width: they are the same kind of column, which is the decision the
            `panel-width` token had already made for their defaults. The canvas beside it pans on
            a drag of its own, and the splitter keeps the gesture from reaching it. */}
        <PaneSplitter boundary="panel" label="Resize the node inspector" />
        <Inspector node={node} />
      </div>
    </div>
  );
}

/**
 * Ask again for the run's version. The button goes away when the answer arrives, so if it still
 * holds focus then, focus moves to the graph it was asking for rather than to the page.
 */
function RetryRunDefinition({ onRetry, onLeaveFocus }: { onRetry: () => void; onLeaveFocus: () => void }): JSX.Element {
  const holder = useRef<HTMLSpanElement>(null);
  useLayoutEffect(() => {
    const element = holder.current;
    return () => {
      if (element?.contains(document.activeElement)) onLeaveFocus();
    };
  }, [onLeaveFocus]);
  return (
    <span ref={holder}>
      <Button size="sm" onClick={onRetry}>
        Try again
      </Button>
    </span>
  );
}

const isVersionMissing = (error: ProtocolError): boolean =>
  error.code === "WORKFLOW_VERSION_NOT_FOUND" || error.code === "WORKFLOW_NOT_FOUND";

/**
 * Which definition is on screen, in words, whenever a run is overlaid. Every sentence about the
 * run's graph is about its version: the daemon's answer does not prove more than that.
 */
function noteOnGraph({
  state,
  runDefinition,
  overlay,
  foreign,
  pinned,
}: {
  state: WorkflowState;
  runDefinition: RunDefinition | undefined;
  overlay: WorkflowOverlay | undefined;
  foreign: boolean;
  pinned: boolean;
}): string | undefined {
  if (runDefinition?.phase === "ready") {
    if (overlay?.run.oneOff)
      return "This one-off run's graph was written for its task. It is not one of the saved workflows.";
    const drawn = `The graph drawn is v${runDefinition.workflow.version}, the version this run`;
    if (state.phase === "error")
      return state.error.code === "WORKFLOW_NOT_FOUND"
        ? `${drawn} started on. No definition is on disk.`
        : `${drawn} started on. The definition on disk could not be read: ${state.error.code}.`;
    if (state.phase !== "ready") return undefined;
    return pinned
      ? `${drawn} is pinned to. The definition on disk is v${state.workflow.version}.`
      : `The graph drawn matches this run's version, v${runDefinition.workflow.version}. If the file was edited without a new version, it may differ from what ran.`;
  }
  if (!overlay || state.phase !== "ready") return undefined;
  if (foreign) return "That run did not run this workflow, so its path is not drawn.";
  const onDisk = `The graph drawn is v${state.workflow.version}, the definition on disk.`;
  if (overlay.run.dryRun) return `This is a dry run of a draft. ${onDisk}`;
  const error = runDefinition?.phase === "unavailable" ? runDefinition.error : undefined;
  if (!error) return undefined;
  const version = `${pinned ? "This run is pinned to" : "This run started on"} v${overlay.run.workflowVersion}`;
  return isVersionMissing(error)
    ? `${version}, and the daemon has no copy of that version. ${onDisk}`
    : `${version}, which could not be read: ${error.code}. ${onDisk}`;
}

/**
 * Whether this workflow can be edited here, and whether a draft of it is waiting. Asked of
 * the daemon (`workflowDrafts.get`) rather than assumed: a workflow from a managed release or
 * outside the configuration directory is viewable and not editable, and says so.
 */
function useDraftPresence(
  workflowId: string,
  editing: boolean,
): { editable: boolean; hasDraft: boolean; refresh: () => void } {
  const present = useMethodPresent("workflowDrafts.open");
  const [state, setState] = useState({ editable: false, hasDraft: false });
  const [generation, setGeneration] = useState(0);
  useEffect(() => {
    const bridge = window.orrery.workflowDrafts;
    if (!bridge || !present || editing) return;
    let live = true;
    void bridge.call("workflowDrafts.get", { workflowId }).then((result) => {
      if (!live) return;
      setState(
        result.ok
          ? { editable: result.result.editable, hasDraft: result.result.draft !== null }
          : { editable: false, hasDraft: false },
      );
    });
    return () => {
      live = false;
    };
  }, [workflowId, present, editing, generation]);
  return {
    editable: present && state.editable,
    hasDraft: state.hasDraft,
    refresh: () => setGeneration((n) => n + 1),
  };
}

/** The menu row for "no run at all", which is a choice and not an empty list. */
const NO_RUN = " none";

function runOptions(runs: readonly RunSummaryView[], picked: string | undefined, onDisk: boolean): readonly MenuItem[] {
  // Without a definition on disk, taking the run off would leave nothing to draw.
  const rows: MenuItem[] = onDisk
    ? [{ id: NO_RUN, label: "No run — the definition only", ...(picked === undefined ? { hint: "shown" } : {}) }]
    : [];
  for (const run of runs) {
    rows.push({
      id: run.id,
      label: run.name,
      // Runs of one workflow are usually called the same thing, so the name is followed by
      // the run's id token — the one thing that tells two of them apart.
      labelId: run.id,
      // The status word and the version the run is pinned to: the two facts that decide
      // which of a dozen runs a person meant. In mono, never re-cased: `v3` is Orrery's.
      hintMachine: `${run.status} · v${run.workflowVersion}`,
    });
  }
  return rows;
}

/**
 * The runs of this workflow, for the overlay picker.
 *
 * One `runs.list` and a local filter, because the wire has no `workflowId` parameter. No
 * subscription: a run appearing while the menu is shut is not something this surface has to
 * notice, and the overlaid run's own changes are `use-workflow.ts`'s.
 */
function useWorkflowRuns(workflowId: string): readonly RunSummaryView[] {
  const [runs, setRuns] = useState<readonly RunSummaryView[]>([]);
  useEffect(() => {
    let live = true;
    void window.orrery.runs.list().then((result) => {
      if (!live) return;
      setRuns(result.ok ? result.result.runs.filter((run) => run.workflowId === workflowId) : []);
    });
    return () => {
      live = false;
    };
  }, [workflowId]);
  return runs;
}

/**
 * The selected node's configuration, as the daemon flattened it for display.
 *
 * `fields` is `unknown`-valued on purpose — "a `custom:<name>` node is a plugin's, and the
 * protocol has nothing true to say about its shape" — so a value that is not a string is
 * printed as JSON rather than coerced into a sentence the node never said. It is a
 * `KeyValueList`, the display a run's variables use: a key in mono, a scalar on the line, and
 * an object or an array — a gate's `options`, an agent's `completion` — as its indented JSON
 * in a well, clamped, rather than one compact line nobody could read. Keyed by the node, so a
 * block opened on one node is not still open on the next.
 */
function Inspector({ node }: { node: WorkflowNodeView | undefined }): JSX.Element {
  if (!node) {
    return (
      <aside className="orrery-wf__inspector" aria-label="Node detail">
        <Text style="caption">Select a node to see what it is configured with.</Text>
      </aside>
    );
  }
  return (
    <aside className="orrery-wf__inspector" aria-label={`Node detail: ${node.name ?? node.id}`}>
      <h2 className={`orrery-wf__inspector-name ${textClass("mono-strong")}`}>{node.name ?? node.id}</h2>
      {/* A run of chips, so it wraps: a plugin's `custom:<name>` kind beside the attempts
          is wider than the inspector at its narrowest. */}
      <div className="orrery-wf__inspector-meta orrery-chips">
        <Chip>{node.type}</Chip>
        {node.maxAttempts !== undefined && <Chip>{`up to ${counted(node.maxAttempts, "attempt")}`}</Chip>}
      </div>
      {node.description !== undefined && <Text style="caption">{node.description}</Text>}
      {Object.keys(node.fields).length === 0 ? (
        <Text style="caption">This node type carries no configuration.</Text>
      ) : (
        <KeyValueList key={node.id} values={node.fields} className="orrery-wf__fields" />
      )}
    </aside>
  );
}
