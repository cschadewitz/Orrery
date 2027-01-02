/**
 * The visual workflow editor (#181, #182) over a workflow draft (#180).
 *
 * ```
 * ┌ draft bar: draft of ai-sdlc v3 · 4 changes   Undo Redo Tidy  Dry run  Review and publish  Discard  Close ┐
 * ├ palette ─┬─────────────── canvas ───────────────┬─ inspector ─┤
 * │ outline  │                                       │             │
 * │          ├──────────── validation ──────────────┤             │
 * │          ├──────── dry run (when open) ──────────┤             │
 * └──────────┴───────────────────────────────────────┴─────────────┘
 * ```
 *
 * One selection, shared by the outline, the canvas and the inspector (docs/design/70). Every
 * change is a draft operation the daemon applies and validates, so the editor never holds an
 * edit the daemon has not seen: closing the window, or the editor, loses nothing, and the
 * workflow itself changes only when a person reviews the diff and publishes it.
 */
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type JSX } from "react";
import type {
  DraftGraphPath,
  DraftIssue,
  DraftOperation,
  DryRunFixtures,
  WorkflowDraftDryRunResult,
  WorkflowDraftReview,
  WorkflowDraftView,
} from "@orrery/protocol";
import { useAnnounce } from "../../a11y/announce-context.js";
import { useAuthority, useMethodPresent } from "../../chrome/use-connection.js";
import { useNotifications } from "../../notifications-context.js";
import { diffText, gutterFor } from "../../artifacts/diff.js";
import { PaneSplitter } from "../../chrome/pane-splitter.js";
import { useConnection, useWritability } from "../../chrome/use-connection.js";
import { useOptionalConfig } from "../../config/config-context.js";
import { agentChoices, defaultSelector, useTemplateIds } from "./step-choices.js";
import { configUrl, promptsUrl } from "../../route-table.js";
import { catalogChoices, workflowScopeSupported } from "./capability-scope.js";
import { launchInputsSupported } from "./launch-inputs.js";
import { Button, Menu, StateView, Text, counted, focusAfterLeaving, textClass, unit } from "../../ui/index.js";
import { changeCount, editorGraph, freshId, issuesAt, nestedSteps, newNode, type EditorGraph } from "./draft-model.js";
import { EditorCanvas, type CanvasHandle, type EditorSelection } from "./editor-canvas.js";
import { EditorInspector, type InspectorHandle } from "./editor-inspector.js";
import { EditorSidebar, ValidationPanel, type PaletteHandle } from "./editor-panels.js";
import { DryRunPanel, traceOf } from "./dry-run-panel.js";
import { stepPrompts } from "./step-prompt-preview.js";
import { useWorkflowDraft } from "./use-workflow-draft.js";
import { readDaemon, sameDaemon, writeConnection, type Daemon } from "../create-offer.js";
import { registerWorkflowFolder } from "../new-workflow.js";
import { useTypedTextHeld, useTypedTextOwner } from "../../typed-text.js";
import { useUpdateDraft } from "../../update-drafts.js";
import "./editor.css";

export interface WorkflowEditorProps {
  workflowId: string;
  /** Back to the viewer. The draft stays, and opening the editor again resumes it. */
  onClose: () => void;
  /** A publish landed: the viewer re-reads the workflow at its new version. */
  onPublished: (version: string) => void;
  /** Open an `orrery://` URL: a dry run in the Runs surface (#183). */
  onOpen?: ((url: string) => void) | undefined;
}

export function WorkflowEditor({ workflowId, onClose, onPublished, onOpen }: WorkflowEditorProps): JSX.Element {
  const controller = useWorkflowDraft(workflowId);
  const { state } = controller;
  if (state.phase === "loading") return <StateView kind="loading" title="Opening the draft" />;
  if (state.phase === "unavailable")
    return (
      <StateView
        kind="empty"
        title="Editing is not available"
        body={state.reason}
        action={{ label: "Back to the viewer", onClick: onClose }}
      />
    );
  if (state.phase === "missing")
    return (
      <StateView
        kind="empty"
        title="No draft here"
        body={`The daemon this window is connected to now has no draft of ${workflowId}. Start one from the viewer.`}
        action={{ label: "Back to the viewer", onClick: onClose }}
      />
    );
  if (state.phase === "error")
    return (
      <StateView
        kind="error"
        title="Could not open a draft"
        body={state.error}
        action={{ label: "Back to the viewer", onClick: onClose }}
      />
    );
  return (
    <Editor
      draft={state.draft}
      daemon={state.daemon}
      controller={controller}
      onClose={onClose}
      onPublished={onPublished}
      onOpen={onOpen}
    />
  );
}

function Editor({
  draft,
  daemon,
  controller,
  onClose,
  onPublished,
  onOpen,
}: {
  draft: WorkflowDraftView;
  /** The daemon `draft` was read from. */
  daemon: Daemon;
  controller: ReturnType<typeof useWorkflowDraft>;
  onClose: () => void;
  onPublished: (version: string) => void;
  onOpen?: ((url: string) => void) | undefined;
}): JSX.Element {
  const writable = useWritability();
  const announce = useAnnounce();
  const typed = useTypedTextHeld();
  useTypedTextOwner(controller.settled);
  // An edit without an answer holds back a restart for an update too.
  useUpdateDraft(controller.busy, true);
  const root = useRef<HTMLDivElement>(null);
  const returnReviewFocus = useCallback(() => {
    // The draft bar survives review invalidation, including a switch to read-only.
    root.current?.querySelector<HTMLButtonElement>(".orrery-draftbar__close")?.focus();
  }, []);
  const readOnly = !draft.owner.you || !writable.can;
  const [path, setPath] = useState<DraftGraphPath>([]);
  const [selection, setSelection] = useState<EditorSelection | undefined>(undefined);
  const [heldReview, setReview] = useState<{ value: WorkflowDraftReview; request: number; daemon: Daemon } | undefined>(
    undefined,
  );
  const reviewRequest = useRef(0);
  const latest = useRef({ draft, readOnly, busy: controller.busy, checking: controller.checking });
  latest.current = { draft, readOnly, busy: controller.busy, checking: controller.checking };
  const invalidateReview = useCallback(() => {
    reviewRequest.current += 1;
    setReview(undefined);
  }, []);
  // A review is evidence for one revision. Drop it on observed revision/base or access
  // changes, and retire outstanding review responses too, even if access later returns.
  useEffect(invalidateReview, [
    draft.revision,
    draft.base.revision,
    draft.base.current,
    draft.owner.principalId,
    readOnly,
    controller.conflict,
    // A review stands on validated findings; findings being checked again retire it.
    controller.checking,
    invalidateReview,
  ]);
  useEffect(
    () => () => {
      reviewRequest.current += 1;
    },
    [],
  );
  /* The findings were checked against the configuration that was active then: when it
     changes (a template added, an agent removed), validate the draft again (#182). */
  const stream = useNotifications();
  const { revalidate } = controller;
  useEffect(() => stream.on("config.changed", () => void revalidate()), [stream, revalidate]);

  /* The live region hears about validation only when the draft crosses between clean and not
     (#182): every edit re-validates, and a count read out after each one is noise. */
  const errorCount = draft.issues.filter((issue) => issue.severity === "error").length;
  const heardErrors = useRef(errorCount);
  useEffect(() => {
    if (controller.checking) return;
    const before = heardErrors.current;
    heardErrors.current = errorCount;
    if (before === 0 && errorCount > 0) announce(`The draft has ${counted(errorCount, "validation error")}.`);
    else if (before > 0 && errorCount === 0) announce("The draft has no validation errors.");
  }, [errorCount, controller.checking, announce]);

  const review =
    heldReview?.request === reviewRequest.current &&
    heldReview.value.revision === draft.revision &&
    !readOnly &&
    draft.base.current
      ? heldReview.value
      : undefined;
  /** The daemon whose draft the first press asked about; another daemon's draft is asked about anew. */
  const [discarding, setDiscarding] = useState<Daemon | undefined>(undefined);
  const confirmDiscard = discarding !== undefined && sameDaemon(discarding, daemon);
  /* The dry run panel (#183), and the last result it showed. A result belongs to one scope -
     this workflow's draft, its owner, and the daemon target it was asked of - and to the
     request that asked: anything that changes the scope drops it, and an answer that arrives
     for a superseded request or another target is dropped, never shown. Within its scope it
     is kept when the draft moves on, marked stale, and no longer drawn on the canvas. */
  const canDryRun = useMethodPresent("workflowDrafts.dryRun");
  const authority = useAuthority();
  const [dryOpen, setDryOpen] = useState(false);
  const [dryResult, setDryResult] = useState<
    | { value: WorkflowDraftDryRunResult; request: number; epoch: number | undefined; authority: number | undefined }
    | undefined
  >(undefined);
  const [dryNotice, setDryNotice] = useState<string | undefined>(undefined);
  const dryRequest = useRef(0);
  /* The fixtures the last dry run was asked with, and the scope they were given in (#1380): the
     inspector's step preview reuses them across revisions of the same draft, owner, daemon target
     and grant, and starts from none once any of those moves. */
  // Above the "does not parse" return, as every hook here is, so the hook order never changes.
  const [registering, setRegistering] = useState(false);
  /** Why the folder was not added, until the draft or its daemon moves on or it is tried again. */
  const [unregistered, setUnregistered] = useState<{ why: string; revision: number; daemon: Daemon } | undefined>(
    undefined,
  );
  const lastFixtures = useRef<
    | {
        fixtures: DryRunFixtures;
        workflowId: string;
        owner: string;
        epoch: number | undefined;
        authority: number | undefined;
      }
    | undefined
  >(undefined);
  const fixturesInScope = (): DryRunFixtures => {
    const last = lastFixtures.current;
    return last &&
      last.workflowId === draft.workflowId &&
      last.owner === draft.owner.principalId &&
      last.epoch === window.orrery.daemonConnection?.read().epoch &&
      last.authority === window.orrery.connection.read().authority
      ? last.fixtures
      : {};
  };
  const invalidateDry = useCallback(() => {
    dryRequest.current += 1;
    lastFixtures.current = undefined;
    setDryResult(undefined);
    setDryNotice(undefined);
  }, []);
  useEffect(invalidateDry, [draft.workflowId, draft.owner.principalId, readOnly, canDryRun, authority, invalidateDry]);
  useEffect(
    () => () => {
      dryRequest.current += 1;
    },
    [],
  );
  const currentEpoch = window.orrery.daemonConnection?.read().epoch;
  const shownDry =
    dryResult &&
    dryResult.request === dryRequest.current &&
    dryResult.epoch === currentEpoch &&
    dryResult.authority === authority &&
    authority === window.orrery.connection.read().authority
      ? dryResult.value
      : undefined;
  const workflows = useWorkflowIds();
  const config = useOptionalConfig();
  const configData = config?.state.phase === "ready" ? config.state.data : undefined;
  const capabilityChoices = useMemo(() => catalogChoices(configData?.config.parsed), [configData]);
  const stepChoices = useMemo(() => agentChoices(configData?.config.parsed), [configData]);
  const templateIds = useTemplateIds();
  const newStep = useMemo(() => ({ selector: defaultSelector(stepChoices) }), [stepChoices]);
  const daemonProtocol = useConnection().versions?.daemon;
  const inspector = useRef<InspectorHandle>(null);
  const palette = useRef<PaletteHandle>(null);
  const canvas = useRef<CanvasHandle>(null);

  /* A path into a graph the draft no longer has - its container was deleted or undone away -
     falls back to the nearest graph that still exists. */
  const graph = useMemo<EditorGraph | undefined>(() => {
    for (let depth = path.length; depth >= 0; depth -= 1) {
      const found = editorGraph(draft.document, draft.base.document, path.slice(0, depth));
      if (found) return found;
    }
    return undefined;
  }, [draft, path]);
  useEffect(() => {
    if (graph && path.length > 0 && !editorGraph(draft.document, draft.base.document, path)) setPath([]);
  }, [graph, draft, path]);

  const issues = useMemo(() => issuesAt(draft.issues, path), [draft.issues, path]);
  const changes = useMemo(() => changeCount(draft.document, draft.base.document), [draft]);
  // Findings about the workflow itself - its launch inputs and variables (#1376) - not a graph's.
  const workflowIssues = useMemo(
    () =>
      draft.issues.filter((issue) => issue.graph.length === 0 && issue.node === undefined && issue.edge === undefined),
    [draft.issues],
  );
  const scoped = useCallback(
    (ops: DraftOperation[]): DraftOperation[] =>
      path.length === 0 ? ops : ops.map((op) => (op.op === "setWorkflow" ? op : { ...op, graph: path })),
    [path],
  );
  const apply = useCallback(
    (ops: DraftOperation[]) => {
      invalidateReview();
      return controller.apply(scoped(ops), daemon);
    },
    [controller, scoped, daemon, invalidateReview],
  );
  const undo = () => {
    invalidateReview();
    return controller.undo(daemon);
  };
  const redo = () => {
    invalidateReview();
    return controller.redo(daemon);
  };

  if (!graph)
    return (
      <StateView
        kind="error"
        title="The draft does not parse"
        body="Its YAML cannot be read. Undo the last change, or discard the draft."
        action={{ label: "Undo", onClick: () => void undo() }}
      />
    );

  const ids = graph.nodes.map((node) => node.id);
  const selectedNode = selection?.kind === "node" ? graph.nodes.find((node) => node.id === selection.id) : undefined;

  /* ---------- operations the gestures turn into ---------- */

  const addAfterSelection = (type: string) => {
    const id = freshId(type, ids);
    const node = newNode(type, { workflows, agent: newStep });
    const from =
      selectedNode && selectedNode.state !== "removed" && selectedNode.type !== "end" ? selectedNode : undefined;
    let ops: DraftOperation[];
    if (!from) ops = [{ op: "addNode", id, node }];
    else {
      const out = graph.edges.filter((edge) => edge.from === from.id);
      const only = out.length === 1 && out[0]!.when === undefined ? out[0] : undefined;
      ops = only
        ? [{ op: "insertNode", id, node, edge: only.index }]
        : [
            { op: "addNode", id, node },
            { op: "addEdge", from: from.id, to: id },
          ];
    }
    void apply(ops).then((ok) => ok && setSelection({ kind: "node", id }));
  };

  const addAt = (type: string, at?: { x: number; y: number }) => {
    const id = freshId(type, ids);
    const ops: DraftOperation[] = [{ op: "addNode", id, node: newNode(type, { workflows, agent: newStep }) }];
    if (at) ops.push({ op: "place", id, x: at.x, y: at.y });
    void apply(ops).then((ok) => ok && setSelection({ kind: "node", id }));
  };

  const insertOn = (type: string, edgeIndex: number) => {
    const id = freshId(type, ids);
    void apply([{ op: "insertNode", id, node: newNode(type, { workflows, agent: newStep }), edge: edgeIndex }]).then(
      (ok) => ok && setSelection({ kind: "node", id }),
    );
  };

  /*
   * Delete — the canvas's Delete key and the inspector's Delete, Delete with its connections
   * and Delete edge alike. Each is one draft operation, which ⌘Z takes back, so none of them
   * asks (docs/design/70-workflow-editing.md).
   *
   * **Where the selection and focus go.** The node or edge goes, and so does the inspector
   * control that deleted it, which would drop keyboard focus to the page body. So the
   * selection moves to a neighbour — after a node, the node after it in file order, or the one
   * before when it was the last (`focusAfterLeaving`, the claims list's and the policy
   * panel's rule, over the outline's order); after an edge, the node it left from — and focus
   * goes to the canvas, the one tab stop where Delete, the arrows and ⌘Z are, whose active
   * descendant then names that neighbour. Focus moves only when the delete took it with it
   * (it was in the inspector, or has already fallen to the body): from the canvas's own
   * Delete key it is already there, and focus a person moved elsewhere while the operation
   * was out stays where they put it.
   */
  const remove = (detach: boolean) => {
    const live = graph.nodes.filter((node) => node.state !== "removed").map((node) => node.id);
    if (selection?.kind === "edge") {
      const edge = graph.edges.find((e) => e.index === selection.index);
      const from = edge !== undefined && live.includes(edge.from) ? edge.from : undefined;
      void apply([{ op: "removeEdge", index: selection.index }]).then((ok) => ok && landAfterDelete(from));
      return;
    }
    if (!selectedNode || selectedNode.state === "removed") return;
    if (selectedNode.id === graph.start) {
      announce("The start node stays. Connect it to something else instead.");
      return;
    }
    const gone = selectedNode.id;
    const rest = live.filter((id) => id !== gone);
    const at = focusAfterLeaving(live, rest, gone);
    void apply([{ op: "removeNode", id: gone, ...(detach ? { detach: true } : {}) }]).then(
      (ok) => ok && landAfterDelete(at === undefined ? undefined : rest[at]),
    );
  };

  const landAfterDelete = (next: string | undefined) => {
    const active = document.activeElement;
    if (active === null || active === document.body || inspector.current?.holdsFocus()) canvas.current?.focus();
    setSelection(next === undefined ? undefined : { kind: "node", id: next });
  };

  const reorder = (delta: -1 | 1) => {
    if (!selectedNode || selectedNode.state === "removed") return;
    const order = graph.nodes.filter((node) => node.state !== "removed").map((node) => node.id);
    const at = order.indexOf(selectedNode.id);
    const target = at + delta;
    if (target < 0 || target >= order.length) return;
    const without = order.filter((id) => id !== selectedNode.id);
    void apply([
      { op: "moveNode", id: selectedNode.id, ...(without[target] !== undefined ? { before: without[target] } : {}) },
    ]);
  };

  const openNested = (step: { node: string; branch?: string; forEach?: true }) => {
    setPath((current) => [
      ...current,
      {
        node: step.node,
        ...(step.branch !== undefined ? { branch: step.branch } : {}),
        ...(step.forEach ? { forEach: true as const } : {}),
      },
    ]);
    setSelection(undefined);
  };

  const goTo = (issue: DraftIssue) => {
    setPath(issue.graph);
    setSelection(
      issue.node !== undefined
        ? { kind: "node", id: issue.node }
        : issue.edge !== undefined
          ? { kind: "edge", index: issue.edge }
          : undefined,
    );
  };

  const startReview = async () => {
    if (readOnly || controller.busy || controller.checking) return;
    const request = ++reviewRequest.current;
    const revision = draft.revision;
    const result = await controller.review(daemon);
    if (
      result &&
      request === reviewRequest.current &&
      !latest.current.readOnly &&
      !latest.current.checking &&
      latest.current.draft.base.current &&
      latest.current.draft.revision === revision &&
      result.revision === revision &&
      sameDaemon(daemon, readDaemon())
    )
      setReview({ value: result, request, daemon });
  };

  const registerFolder = async (pattern: string, key: "workflows" | "templates" = "workflows") => {
    /* The pattern is this draft's, so it is added where the draft was read from and nowhere else.
       While that is being read again, or another daemon is in front, nothing is sent. */
    const expected = writeConnection(daemon);
    if (latest.current.checking || expected === undefined) return;
    setRegistering(true);
    setUnregistered(undefined);
    const outcome = await registerWorkflowFolder(pattern, key, expected);
    setRegistering(false);
    if (outcome.ok) announce(outcome.message);
    else setUnregistered({ why: outcome.message, revision: draft.revision, daemon });
    await controller.reload();
  };

  const publish = async () => {
    if (
      !review ||
      heldReview?.request !== reviewRequest.current ||
      latest.current.readOnly ||
      latest.current.busy ||
      latest.current.checking ||
      latest.current.draft.revision !== review.revision ||
      !sameDaemon(heldReview.daemon, daemon)
    )
      return;
    const result = await controller.publish(review.reviewToken, heldReview.daemon);
    if (!result) return;
    announce(`Published ${draft.workflowId} version ${result.version}.`);
    onPublished(result.version);
  };

  /* The fixtures were chosen against the revision on screen, so that is the revision asked
     for. The press is bound to its scope - this workflow's draft and owner, the daemon target
     (its epoch; the draft's own once another is in front) and the grant on it (its authority, which moves on the same target when access
     is refused or re-granted) - and that binding is checked again just before the call goes
     out and when its answer comes back; an answer from outside it is never shown. */
  const dryRun = async (fixtures: DryRunFixtures) => {
    if (readOnly || !canDryRun) return;
    const request = ++dryRequest.current;
    const scope = {
      workflowId: draft.workflowId,
      owner: draft.owner.principalId,
      epoch: sameDaemon(daemon, readDaemon()) ? window.orrery.daemonConnection?.read().epoch : daemon.epoch,
      authority: window.orrery.connection.read().authority,
    };
    lastFixtures.current = { fixtures, ...scope };
    const current = (): boolean => {
      const now = latest.current;
      return (
        request === dryRequest.current &&
        scope.epoch === window.orrery.daemonConnection?.read().epoch &&
        scope.authority === window.orrery.connection.read().authority &&
        !now.readOnly &&
        now.draft.workflowId === scope.workflowId &&
        now.draft.owner.principalId === scope.owner
      );
    };
    setDryNotice(undefined);
    const answer = await controller.dryRun(fixtures, draft.revision, daemon, current);
    if (!answer || !current()) return;
    if (answer.kind === "moved") {
      setDryNotice("The draft changed before the dry run started. Check the choices, then run it again.");
      return;
    }
    if (answer.result.run.dryRun?.draftRevision === undefined) return;
    setDryResult({ value: answer.result, request, epoch: scope.epoch, authority: scope.authority });
    const outcome = answer.result.report.outcome;
    announce(
      `Dry run ${outcome === "failure" ? "ended in failure" : outcome === "success" ? "ended in success" : "stopped"}.`,
    );
  };
  const trace =
    dryOpen && shownDry && path.length === 0 && shownDry.run.dryRun?.draftRevision === draft.revision
      ? traceOf(shownDry.report)
      : undefined;

  const discard = async () => {
    if (!confirmDiscard) {
      setDiscarding(daemon);
      return;
    }
    invalidateReview();
    if (await controller.discard(daemon)) {
      announce("Draft discarded.");
      onClose();
    }
  };

  /* ---------- drawing ---------- */

  const yamlPrefix = path
    .map(
      (step) =>
        `nodes.${step.node}.${step.branch !== undefined ? `branches.${step.branch}.` : step.forEach ? "forEach.body." : "body."}graph.`,
    )
    .join("");
  const errors = draft.issues.filter((issue) => issue.severity === "error").length;
  const owner = draft.owner.you ? "your draft" : `${draft.owner.principalId}'s draft, read-only`;
  const blocked = controller.conflict !== undefined;
  const summary = `${owner} · ${counted(changes, "change")}${draft.dirty && changes === 0 ? " to the layout" : ""}`;
  const status =
    controller.conflict !== undefined
      ? `Reloaded: ${controller.conflict}`
      : unregistered?.revision === draft.revision && sameDaemon(unregistered.daemon, daemon)
        ? unregistered.why
        : controller.message !== undefined
          ? controller.message
          : !draft.base.current
            ? draft.created
              ? (draft.publishBlocked ?? "A file already exists where this workflow would be saved.")
              : "The workflow file changed since this draft was taken; it cannot be published."
            : !writable.can
              ? writable.reason
              : controller.busy
                ? "Saving…"
                : typed
                  ? "Not in the draft yet. Leave the field to save it."
                  : "Saved in the draft";

  const draftName = draft.created
    ? `New workflow ${draft.workflowId}, not published`
    : `Draft of ${draft.workflowId} v${draft.base.version}`;

  return (
    <div ref={root} className="orrery-wfedit">
      <div
        className={`orrery-draftbar ${textClass("caption")}${blocked || !draft.base.current ? " orrery-draftbar--blocked" : ""}`}
        role="group"
        aria-label="Workflow draft"
      >
        {/* One line (RULES.md rule 15): the name and the buttons keep their width, and the two
            captions give way, the status first, cut at their end and whole in their title. */}
        <Text style="label-strong" className="orrery-draftbar__name orrery-truncate" title={draftName}>
          {draftName}
        </Text>
        <Text style="caption" className="orrery-truncate" title={summary}>
          {summary}
        </Text>
        <span role="status" className={`orrery-truncate ${textClass("caption")}`} title={status}>
          {status}
        </span>
        <span className="orrery-spacer" />
        {/* In a narrow column (a docked panel beside it) Undo, Redo, Tidy layout and Dry run move
            into More, so the bar stays one line inside its column and nothing runs under the
            panel. More sits outside the scrolling strip, so its list is never clipped by it. */}
        {!readOnly && (
          <Menu
            label="More draft actions"
            triggerClassName={`orrery-btn orrery-btn--ghost orrery-btn--sm orrery-draftbar__more ${textClass("caption")}`}
            items={[
              ...(draft.canUndo ? [{ id: "undo", label: "Undo" }] : []),
              ...(draft.canRedo ? [{ id: "redo", label: "Redo" }] : []),
              { id: "tidy", label: "Tidy layout" },
              ...(canDryRun ? [{ id: "dry", label: dryOpen ? "Close the dry run" : "Dry run" }] : []),
            ]}
            onChoose={(item) => {
              if (item.id === "undo") void undo();
              else if (item.id === "redo") void redo();
              else if (item.id === "tidy") void apply([{ op: "tidy" }]);
              else setDryOpen((open) => !open);
            }}
          >
            More
          </Menu>
        )}
        <div className="orrery-draftbar__actions">
          {!readOnly && (
            <>
              <Button
                size="sm"
                tone="ghost"
                className="orrery-draftbar__secondary"
                onClick={() => void undo()}
                disabled={!draft.canUndo}
                disabledReason="Nothing to undo"
              >
                Undo
              </Button>
              <Button
                size="sm"
                tone="ghost"
                className="orrery-draftbar__secondary"
                onClick={() => void redo()}
                disabled={!draft.canRedo}
                disabledReason="Nothing to redo"
              >
                Redo
              </Button>
              <Button
                size="sm"
                tone="ghost"
                className="orrery-draftbar__secondary"
                onClick={() => void apply([{ op: "tidy" }])}
              >
                Tidy layout
              </Button>
              <Button
                size="sm"
                tone="ghost"
                aria-pressed={dryOpen}
                className="orrery-draftbar__secondary"
                onClick={() => setDryOpen((open) => !open)}
                disabled={!canDryRun}
                disabledReason="This daemon cannot dry-run a draft: it is older than protocol 2.9"
              >
                Dry run
              </Button>
              <Button
                size="sm"
                tone={confirmDiscard ? "danger" : "ghost"}
                onClick={() => void discard()}
                onBlur={() => setDiscarding(undefined)}
              >
                {confirmDiscard
                  ? draft.created
                    ? "Discard the new workflow"
                    : "Discard every change"
                  : "Discard draft"}
              </Button>
              {/* A new workflow whose folder no configured path covers cannot be published or
                launched until it is (#1373): the configuration change, offered here. */}
              {draft.created && !draft.created.covered && draft.created.pattern !== undefined && (
                <Button
                  size="sm"
                  className="orrery-draftbar__long"
                  title={`Add ${draft.created.pattern} to the configuration`}
                  onClick={() => void registerFolder(draft.created!.pattern!)}
                  disabled={registering || controller.checking}
                  disabledReason={registering ? "Adding the folder" : "The draft is being read again."}
                >
                  {`Add ${draft.created.pattern} to the configuration`}
                </Button>
              )}
              {/* A starter's templates (#1377) need a templates path that covers them, too. */}
              {draft.created?.templatePattern !== undefined && (
                <Button
                  size="sm"
                  className="orrery-draftbar__long"
                  title={`Add ${draft.created.templatePattern} to the configuration`}
                  onClick={() => void registerFolder(draft.created!.templatePattern!, "templates")}
                  disabled={registering || controller.checking}
                  disabledReason={registering ? "Adding the folder" : "The draft is being read again."}
                >
                  {`Add ${draft.created.templatePattern} to the configuration`}
                </Button>
              )}
              <Button
                size="sm"
                tone="primary"
                onClick={() => void startReview()}
                disabled={draft.publishBlocked !== undefined || controller.checking || controller.busy}
                {...(draft.publishBlocked !== undefined
                  ? { disabledReason: draft.publishBlocked }
                  : controller.checking
                    ? { disabledReason: "The draft is being checked against the running configuration again." }
                    : {})}
              >
                Review and publish
              </Button>
            </>
          )}
          <Button size="sm" className="orrery-draftbar__close" onClick={onClose}>
            Close the editor
          </Button>
        </div>
      </div>

      {path.length > 0 && (
        <nav className={`orrery-wfedit__trail ${textClass("caption")}`} aria-label="Graph">
          <button
            type="button"
            className={`orrery-bare orrery-wfedit__crumb ${textClass("mono-id")}`}
            onClick={() => {
              setPath([]);
              setSelection(undefined);
            }}
          >
            {draft.workflowId}
          </button>
          {path.map((step, index) => (
            <span key={index}>
              <span aria-hidden="true"> ▸ </span>
              <button
                type="button"
                className={`orrery-bare orrery-wfedit__crumb ${textClass("mono-id")}`}
                aria-current={index === path.length - 1 ? "location" : undefined}
                onClick={() => {
                  setPath(path.slice(0, index + 1));
                  setSelection(undefined);
                }}
              >
                {`${step.node}${step.branch !== undefined ? ` [${step.branch}]` : step.forEach ? " [each]" : ""}`}
              </button>
            </span>
          ))}
        </nav>
      )}

      {review ? (
        <ReviewPanel
          review={review}
          creates={draft.created?.path}
          busy={controller.busy}
          errors={errors}
          message={controller.message}
          returnFocus={returnReviewFocus}
          onBack={invalidateReview}
          onPublish={() => void publish()}
        />
      ) : (
        <div className="orrery-wfedit__body">
          <EditorSidebar
            ref={palette}
            graph={graph}
            selection={selection}
            readOnly={readOnly}
            issues={issues}
            onAdd={addAfterSelection}
            onSelect={setSelection}
            onMove={(id, before) => void apply([{ op: "moveNode", id, ...(before !== undefined ? { before } : {}) }])}
            customNodeTypes={draft.customNodeTypes}
          />
          <div className="orrery-wfedit__main">
            <EditorCanvas
              ref={canvas}
              graph={graph}
              layout={draft.layout}
              path={path}
              issues={issues}
              selection={selection}
              onSelect={setSelection}
              readOnly={readOnly}
              label={`${draft.workflowId} draft graph`}
              onPlace={(id, x, y) => void apply([{ op: "place", id, x, y }])}
              onConnect={(from, to) => void apply([{ op: "addEdge", from, to }])}
              onAdd={addAt}
              onInsert={insertOn}
              onDelete={remove}
              onOpenNested={(id) => {
                const node = graph.nodes.find((n) => n.id === id);
                const first = node ? nestedSteps(node)[0] : undefined;
                if (first) openNested(first);
              }}
              onRename={() => inspector.current?.focusName()}
              onConnectMenu={() => inspector.current?.openConnect()}
              onAddMenu={() => palette.current?.focus()}
              onReorder={reorder}
              onUndo={() => void undo()}
              onRedo={() => void redo()}
              {...(trace ? { trace } : {})}
            />
            <ValidationPanel issues={draft.issues} path={path} checking={controller.checking} onGo={goTo} />
            {dryOpen && !readOnly && canDryRun && (
              <DryRunPanel
                graph={editorGraph(draft.document, draft.base.document, []) ?? graph}
                revision={draft.revision}
                busy={controller.busy}
                errors={errors}
                result={shownDry}
                notice={dryNotice}
                onRun={(fixtures) => void dryRun(fixtures)}
                onClose={() => setDryOpen(false)}
                onOpen={onOpen}
              />
            )}
          </div>
          <PaneSplitter boundary="panel" label="Resize the inspector" />
          <EditorInspector
            ref={inspector}
            graph={graph}
            path={path}
            yamlPrefix={yamlPrefix}
            selection={selection}
            issues={issues}
            readOnly={readOnly}
            workflow={workflowFields(draft.document)}
            workflows={workflows}
            capabilityChoices={capabilityChoices}
            agentChoices={stepChoices}
            templateIds={templateIds}
            onOpenConfig={onOpen ? () => onOpen(configUrl()) : undefined}
            workflowScope={workflowScopeSupported(daemonProtocol)}
            launchInputs={launchInputsSupported(daemonProtocol)}
            workflowIssues={workflowIssues}
            customNodeTypes={draft.customNodeTypes}
            stepPrompt={
              !readOnly && canDryRun && path.length === 0
                ? {
                    prompts: stepPrompts(shownDry, draft.revision),
                    busy: controller.busy,
                    onPreview: () => void dryRun(fixturesInScope()),
                    disabledReason: errors > 0 ? "Fix the validation errors first" : undefined,
                  }
                : undefined
            }
            onOpenTemplate={
              onOpen
                ? (templateId, nodeId) =>
                    onOpen(
                      promptsUrl(templateId, path.length === 0 ? { workflowId: draft.workflowId, nodeId } : undefined),
                    )
                : undefined
            }
            onApply={apply}
            onSelect={setSelection}
            onDelete={remove}
            onOpenNested={openNested}
          />
        </div>
      )}
    </div>
  );
}

/** The exact bytes publish will write, as a diff against the live file, and the one button that writes them. */
function ReviewPanel({
  review,
  creates,
  busy,
  errors,
  message,
  returnFocus,
  onBack,
  onPublish,
}: {
  review: WorkflowDraftReview;
  /** A new workflow (#1373): the file this publish creates. */
  creates: string | undefined;
  busy: boolean;
  errors: number;
  message: string | undefined;
  returnFocus: () => void;
  onBack: () => void;
  onPublish: () => void;
}): JSX.Element {
  const diff = useMemo(() => diffText(review.baseText, review.text), [review]);
  const panel = useRef<HTMLElement>(null);
  useLayoutEffect(
    () => () => {
      if (panel.current?.contains(document.activeElement)) returnFocus();
    },
    [returnFocus],
  );
  return (
    <section ref={panel} className="orrery-wfedit__review" aria-labelledby="orrery-wfedit-review">
      <header className="orrery-wfedit__review-head">
        <h2 id="orrery-wfedit-review" className={textClass("heading")}>
          {`Publish v${review.nextVersion}`}
        </h2>
        <Text style="caption">
          {creates !== undefined
            ? `${unit(diff.added, "added")}. Publishing creates ${creates} as v${review.nextVersion}, and it can be launched from then on.`
            : `${unit(diff.added, "added")}, ${unit(diff.removed, "removed")}. Runs already started stay on v${review.baseVersion}; runs started after publishing use v${review.nextVersion}.`}
        </Text>
        {message !== undefined && (
          <Text style="caption" role="status">
            {message}
          </Text>
        )}
        <span className="orrery-spacer" />
        <Button size="sm" tone="ghost" onClick={onBack}>
          Back to editing
        </Button>
        <Button
          size="sm"
          tone="primary"
          onClick={onPublish}
          disabled={busy || errors > 0}
          {...(errors > 0 ? { disabledReason: "Fix the validation errors first" } : {})}
        >
          {`Publish v${review.nextVersion}`}
        </Button>
      </header>
      <pre className={`orrery-wfedit__diff ${textClass("mono-log")}`} aria-label="Changes to the workflow file">
        {diff.coarse && (
          <span className="orrery-wfedit__diff-note">
            {"The files are too far apart to line up; this is the whole new file.\n"}
          </span>
        )}
        {diff.lines.map((line, index) => (
          <span
            key={index}
            className={`orrery-diff__line${line.op === "add" ? " orrery-diff__line--add" : line.op === "del" ? " orrery-diff__line--del" : ""}`}
          >
            {`${gutterFor(line.op)} ${line.text}\n`}
          </span>
        ))}
      </pre>
    </section>
  );
}

function workflowFields(document: unknown):
  | {
      name?: string;
      description?: string;
      capabilities?: unknown;
      vars?: unknown;
      inputs?: unknown;
      inputSchema?: unknown;
    }
  | undefined {
  if (!document || typeof document !== "object") return undefined;
  const record = document as Record<string, unknown>;
  return {
    ...(typeof record.name === "string" ? { name: record.name } : {}),
    ...(typeof record.description === "string" ? { description: record.description } : {}),
    ...(record.capabilities !== undefined ? { capabilities: record.capabilities } : {}),
    ...(record.vars !== undefined ? { vars: record.vars } : {}),
    ...(record.inputs !== undefined ? { inputs: record.inputs } : {}),
    ...(record.inputSchema !== undefined ? { inputSchema: record.inputSchema } : {}),
  };
}

/** Registered workflow ids, for a subworkflow's target. One read; the list rarely changes mid-edit. */
function useWorkflowIds(): readonly string[] {
  const [ids, setIds] = useState<readonly string[]>([]);
  useEffect(() => {
    let live = true;
    void window.orrery.workflows.list().then((result) => {
      if (live && result.ok) setIds(result.result.workflows.map((workflow) => workflow.id));
    });
    return () => {
      live = false;
    };
  }, []);
  return ids;
}
