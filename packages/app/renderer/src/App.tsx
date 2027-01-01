/**
 * The window chrome: title bar, sidebar, primary pane, docked panel, status bar and the
 * command palette, per docs/design/10-information-architecture.md. Routing here is which
 * of the surfaces (`chrome/surfaces.ts`, from `semantics.json`'s `surface` map) is
 * active, and what a deep link or the palette asked each one to show.
 */
import { useCallback, useEffect, useMemo, useRef, useState, type JSX, type ReactNode } from "react";
import { Announcer } from "./a11y/announcer.js";
import { surfacesFor, type SurfaceId } from "./chrome/surfaces.js";
import { takeResumeSurface } from "./chrome/resume-surface.js";
import { Sidebar } from "./chrome/sidebar.js";
import { TitleBar } from "./chrome/title-bar.js";
import { StatusBar } from "./chrome/status-bar.js";
import { PrimaryPane } from "./chrome/primary-pane.js";
import { PaneSplitter } from "./chrome/pane-splitter.js";
import { DockedPanel } from "./chrome/docked-panel.js";
import { useDock } from "./chrome/use-dock.js";
import { fileLinkName, resolveFileLink } from "./files/file-link.js";
import { followFileLink } from "./files/follow-file-link.js";
import { PaletteFiles } from "./files/palette-files.js";
import { useConnection } from "./chrome/use-connection.js";
import { ConnectionBanner, MismatchDialog } from "./chrome/connection-banner.js";
import { ReopenNotice } from "./first-run/reopen-notice.js";
import { useSidebarCollapsed, usePanelOverlay } from "./chrome/use-breakpoints.js";
import { useChromeShortcuts } from "./chrome/use-chrome-shortcuts.js";
import { useEscapeClosesTopLayer, useTransientLayer } from "./layers-context.js";
import { ArtifactPanelProvider } from "./artifacts/panel-context.js";
import { PeerPanelProvider } from "./peers/peer-panel-context.js";
import { CommandPalette } from "./palette/command-palette.js";
import { useCommandPalette } from "./palette/use-command-palette.js";
import { RunsSurface } from "./runs/runs-surface.js";
import { AgentsSurface } from "./agents/agents-surface.js";
import { MachinesSurface } from "./machines/machines-surface.js";
import { ConfigProvider } from "./config/config-context.js";
import { ConfigSurface } from "./config/config-surface.js";
import { AttentionSurface } from "./attention/attention-surface.js";
import { WorkflowSurface } from "./workflow/workflow-surface.js";
import { WorkflowsSurface } from "./workflow/workflows-surface.js";
import { PlanSurface, type PlanHeader, type PlanPanel } from "./plan/index.js";
import { useAttention } from "./attention/use-attention.js";
import { InlineAsksProvider } from "./attention/inline-asks.js";
import { useAlertActivation } from "./attention/use-alert-activation.js";
import type { AlertActivation } from "../../src/bridge.js";
import { PaletteObjectSources } from "./palette/object-sources.js";
import { GuidedLaunchProvider } from "./guided-launch/launch-context.js";
import { GuidedLaunchRoute } from "./guided-launch/launch-route.js";
import { PaletteGuidedLaunch } from "./guided-launch/palette-launch.js";
import { PaletteStartRun, START_RUN_LABEL } from "./palette/start-run.js";
import { PaletteConnectAgent } from "./agents/palette-connect.js";
import { PaletteNewWorkflow } from "./workflow/palette-new-workflow.js";
import { PalettePrompts, PaletteNewPrompt } from "./template-authoring/palette-prompts.js";
import { PromptsSurface } from "./template-authoring/prompts-surface.js";
import { WorkflowsHome } from "./workflow/workflows-home.js";
import { SuiteDraftsGuard } from "./evals/suite-drafts.js";
import { EvalsSurface, type EvalsHeader, type EvalsPanel, type EvalsRequest } from "./evals/evals-surface.js";
import { PaletteViews } from "./views/palette-views.js";
import { ViewsSurface, type ViewsPanel } from "./views/views-surface.js";
import { MemorySurface } from "./memory/memory-surface.js";
import {
  describeRoute,
  configUrl,
  launchUrl,
  connectAgentUrl,
  gateUrl,
  resolveRoute,
  resolveCoordinatorLink,
  coordinatorUrl,
  runUrl,
  urlForCrumb,
  counterpartUrl,
  type Route,
} from "./route-table.js";
import { Button, ObjectHeader, ObjectId, StateView, Text, textClass, type Crumb } from "./ui/index.js";
import { onSurfaceRequest } from "./surface-requests.js";
import { CoordinatorPanel } from "./coordinator/coordinator-panel.js";
import { useCoordinatorActions } from "./coordinator/use-coordinator-actions.js";
import { useCoordinatorNotices } from "./coordinator/use-coordinator-notices.js";
import { noticeAlertItems } from "./coordinator/notices-model.js";
import { actionAlertItems } from "./coordinator/actions-model.js";
import { PaletteCoordinator } from "./coordinator/palette-coordinator.js";

// Attention is always first: the app's default landing surface (docs/design/10-information-architecture.md).
// The data-driven half of the landing rule — Attention showing running runs when nothing is
// waiting — is still not built: the surface says nothing needs you rather than filling the
// space with runs nobody has to look at.
const DEFAULT_SURFACE: SurfaceId = "attention";

/** One empty trail, so a surface with no object does not remount the header every render. */
const NO_CRUMBS: readonly Crumb[] = [];

export function App(): JSX.Element {
  const [active, setActive] = useState<SurfaceId>(() => takeResumeSurface() ?? DEFAULT_SURFACE);
  /* Where a URL led. The route table resolves every `orrery://` URL — a cold start's, an
     `open-url`, a second launch's, and the palette's jump row — and this is the one place
     the answer is held, so all four select the same object (#165). */
  const [route, setRoute] = useState<Route | undefined>(undefined);
  // A route object represents one explicit navigation, including repeated identical URLs.
  // Chrome renders must not create another request and reclaim the reader's selection.
  const openRunRoute = useMemo(
    () =>
      route?.kind === "run"
        ? {
            runId: route.runId,
            ...(route.step ? { nodeId: route.step.nodeId } : {}),
            ...(route.step?.attempt ? { attempt: route.step.attempt } : {}),
          }
        : route?.kind === "artifact" && route.runId
          ? { runId: route.runId }
          : undefined,
    [route],
  );
  /* The same for a view (#1971): one object per followed link, so following it again asks again. */
  const openViewRoute = useMemo(
    () =>
      route?.kind === "view"
        ? { viewId: route.viewId, ...(route.revision === undefined ? {} : { revision: route.revision }) }
        : undefined,
    [route],
  );
  /* And for Evals (#2475): an experiment, or the suites with one of them chosen. */
  const openEvalsRoute = useMemo<EvalsRequest | undefined>(
    () =>
      route?.kind === "eval"
        ? { experimentId: route.experimentId }
        : route?.kind === "evals"
          ? "edit" in route
            ? { edit: route.edit }
            : { ...(route.suiteId === undefined ? {} : { suiteId: route.suiteId }) }
          : undefined,
    [route],
  );
  /* And for a note (#1407). */
  const openNoteRoute = useMemo(
    () => (route?.kind === "memory" && route.entryId !== undefined ? { entryId: route.entryId } : undefined),
    [route],
  );
  /* What a link could not do, said out loud rather than dropped — see `LinkNotice`. Held
     apart from `route`: dismissing the sentence is not leaving the place it was about, and
     on Workflows the route is what puts the viewer on screen rather than the list. */
  const [notice, setNotice] = useState<LinkProblem | undefined>(undefined);
  /* The dock (`chrome/use-dock.ts`): what a surface or an artifact put there, or the coordinator
     (#1883), and over either one a file somebody opened (#2541). The coordinator stands beside any
     surface, so it is the dock's content rather than a route: opening an artifact or selecting a
     Plan row takes the dock back, and `orrery://coordinator` or the palette brings the coordinator
     back to it. The thread is held here, above the panel, so a link can choose it and closing the
     dock does not forget it. */
  const dock = useDock();
  const { show: showDock, toggle: togglePanel, open: panelOpen } = dock;
  const [coordinatorThread, setCoordinatorThread] = useState<string | undefined>(undefined);
  /* The object header is the chrome's, on every screen that has an object
     (docs/design/10-information-architecture.md): one breadcrumb in the app, drawn in one
     place. A surface hands up the crumbs for whatever it has selected and the chrome draws
     them into `PrimaryPane`'s header slot — Runs is the first surface with an object to put
     there. */
  /* …and the controls for it: the workflow viewer's version text, its `◷ pinned` chip and
     its overlay picker are the header's actions (#177).

     The surface that reported them is held with them, and the header is drawn only while
     that is the surface on screen. Clearing on the way to a new surface does not work and
     the reason is React's: a surface reports from an effect, and a child's effects run
     before its parent's — so a `setCrumbs([])` in the navigation would run *after* the
     surface it was switching to had already said what it had, and throw it away. */
  const [header, setHeader] = useState<{
    surface: SurfaceId;
    crumbs: readonly Crumb[];
    actions: ReactNode;
    /* Plan's segmented mode control (#170): a variant of the header rather than a control
       in the surface, because a mode switch keeps the object and the header is what says
       which object is on screen. */
    mode?: PlanHeader["mode"];
  }>({
    surface: DEFAULT_SURFACE,
    crumbs: [],
    actions: null,
  });
  // Launch work stands in Runs' place (#1366) and has no object of its own to name.
  const crumbs = header.surface === active && route?.kind !== "launch" ? header.crumbs : NO_CRUMBS;
  const setCrumbs = useCallback(
    (next: readonly Crumb[]) => setHeader({ surface: "runs", crumbs: next, actions: null }),
    [],
  );
  const onWorkflowHeader = useCallback(
    (reported: { crumbs: readonly Crumb[]; actions: ReactNode }) =>
      setHeader({ surface: "workflows", crumbs: reported.crumbs, actions: reported.actions }),
    [],
  );
  const onPlanHeader = useCallback(
    (reported: PlanHeader) =>
      setHeader({ surface: "plan", crumbs: reported.crumbs, actions: reported.actions, mode: reported.mode }),
    [],
  );
  const onViewsHeader = useCallback(
    (reported: { crumbs: readonly Crumb[]; actions: ReactNode }) =>
      setHeader({ surface: "views", crumbs: reported.crumbs, actions: reported.actions }),
    [],
  );
  const onMemoryHeader = useCallback(
    (reported: readonly Crumb[]) => setHeader({ surface: "memory", crumbs: reported, actions: null }),
    [],
  );
  /* What Views has put in the dock: the comments on the open view, while Comment is on
     (#1972). As with Plan's inspector below, only a person asking to see it opens the dock. */
  const [viewsPanel, setViewsPanel] = useState<ViewsPanel | null>(null);
  const showViewsPanel = useCallback(
    (content: ViewsPanel | null, options: { open: boolean }) => {
      setViewsPanel(content);
      /* Asking for the comments takes the dock back from the coordinator, as selecting a Plan row
       does (#1883). */
      if (content !== null && options.open) showDock("default");
    },
    [showDock],
  );
  const onEvalsHeader = useCallback((reported: EvalsHeader) => setHeader({ surface: "evals", ...reported }), []);
  /* What Evals has put in the dock: the trials of the cell that was opened (#2475). */
  const [evalsPanel, setEvalsPanel] = useState<EvalsPanel | null>(null);
  const showEvalsPanel = useCallback(
    (content: EvalsPanel | null, options: { open: boolean }) => {
      setEvalsPanel(content);
      if (content !== null && options.open) showDock("default");
    },
    [showDock],
  );
  /* What Plan has put in the dock. Held here because the docked panel is above every
     surface, exactly as the artifact it otherwise shows is. */
  const [planInspector, setPlanInspector] = useState<PlanPanel | null>(null);
  /* Selecting a row opens the inspector, which means opening the dock it is drawn in —
     the same act the artifact panel's `onOpen` performs for a chip on a step. Closing it
     again is `⌘\`; selecting another row opens it once more, because that press is a
     person asking to see what the row waits for.

     A *selection* is what opens it, never a change of content. The inspector re-renders
     when the dependencies and risks behind it land, a tick after the click, and when a
     `plan.changed` frame moves them again later — and a dock that reopened on each of
     those would take back the `⌘\` a person had just pressed. The surface says which kind
     of report this is; the dock only has to believe it.

     The panel names itself: a work item, a risk (#172), a decision (#173) or a relationship
     (#171) — the dock's head says which rather than calling everything a work item. */
  const showInspector = useCallback(
    (content: PlanPanel | null, options: { open: boolean }) => {
      setPlanInspector(content);
      if (content !== null && options.open) showDock("default");
    },
    [showDock],
  );

  /* Read by `navigate`, which stays one function: where a person was when they opened Launch
     work is where closing it takes them (#1366). */
  const activeRef = useRef(active);
  activeRef.current = active;
  const routeRef = useRef(route);
  routeRef.current = route;
  const launchFrom = useRef<SurfaceId>("runs");

  const connection = useConnection();
  /* Read by `navigate` when a link arrives, without making the opener a new function on
     every connection change: whether a daemon was answering *then* is what the landing says. */
  const live = useRef(connection.state === "live");
  live.current = connection.state === "live";
  /* A link that landed with no daemon answering stops being a problem once one answers: the
     surface it landed on reads the object then, and the sentence would be out of date. */
  useEffect(() => {
    if (connection.state === "live") setNotice((current) => (current?.kind === "offline" ? undefined : current));
  }, [connection.state]);
  /* The surfaces this daemon offers (#1971). Views and Evals are each in the rail, with a `⌘<n>`
     and a place in the palette, only while the focused daemon lists the method it exists for;
     against any other daemon the app has the seven surfaces it always had. One stable array per answer, so the
     shortcuts are registered once and not on every connection snapshot. */
  const surfaces = useMemo(() => surfacesFor(connection.methods), [connection.methods]);
  const offered = useRef(surfaces);
  offered.current = surfaces;
  const heldLink = useRef<string | undefined>(undefined);
  /* Counts the links to a file, so one that is still being checked gives way to a later one. */
  const askedFile = useRef(0);
  /* A surface the daemon stopped offering (another daemon was focused, the flag went off) is
     not left on screen with no place in the rail: the app goes back to where it starts. */
  useEffect(() => {
    if (!surfaces.some((surface) => surface.id === active)) setActive(DEFAULT_SURFACE);
  }, [surfaces, active]);
  /* What needs a person, read *here* rather than inside the Attention surface, because the
     title bar and the sidebar carry the same number and it is only one number
     (docs/design/20-attention-and-gates.md). A count hook of its own beside the surface's
     own read would be a second answer to one question, and the two would differ by exactly
     one for as long as a push took to reach both. It is also what keeps the count live on
     every screen: the chrome is mounted whichever surface is showing. */
  /* The coordinator's pending actions (#1886): read here for the same reason, since the panel's
     cards, Attention's section, the badge and the notifications all show them. Each one counts
     toward the waiting number, added to the daemon's own count of inputs, never a recount. */
  const coordinatorActions = useCoordinatorActions();
  const actionsWaiting = coordinatorActions.state.phase === "ready" ? coordinatorActions.state.total : 0;
  /* The coordinator's new notifications (#1895): an OS notification for a window in the background,
     a card in Attention, and seen once the panel shows their thread. They ask nothing, so they add
     nothing to the waiting number. */
  const coordinatorNotices = useCoordinatorNotices();
  const coordinatorAlerts = useMemo(
    () => ({
      waiting: actionsWaiting,
      items: [...actionAlertItems(coordinatorActions.pending), ...noticeAlertItems(coordinatorNotices.unseen)],
    }),
    [actionsWaiting, coordinatorActions.pending, coordinatorNotices.unseen],
  );
  const attention = useAttention(coordinatorAlerts);
  // Zero until the daemon has answered, which both bars render as nothing at all: a count
  // is a fact and there is not one yet.
  const waitingCount = (attention.state.phase === "ready" ? attention.state.waiting : 0) + actionsWaiting;
  const sidebarCollapsed = useSidebarCollapsed();
  const panelOverlay = usePanelOverlay();

  /* The Workflows nav item means the list: arriving there by the rail leaves whichever
     workflow a link last opened, rather than reopening it (#181). Every other surface keeps
     its route, as it always has. */
  const selectSurface = useCallback((id: SurfaceId) => {
    setActive(id);
    if (id === "workflows") setRoute((current) => (current?.kind === "workflow" ? undefined : current));
    // And the Evals nav item means the suites, not the experiment or the editor a link last opened (#2475, #2476).
    if (id === "evals")
      setRoute((current) =>
        current?.kind === "eval" || (current?.kind === "evals" && "edit" in current) ? undefined : current,
      );
    // Any rail choice leaves Launch work, so no launch route outlives it: its draft is the provider's (#1366).
    setRoute((current) => (current?.kind === "launch" ? undefined : current));
  }, []);

  /**
   * Open an `orrery://` URL. The surface is selected first and always — including for
   * `orrery://item/…` and `orrery://workflow/…`, whose surfaces do not exist until v0.5.0 and
   * v0.6.0, because landing on an unbuilt surface with the id in hand is honest and
   * dropping the link is not (docs/design/10-information-architecture.md).
   *
   * A link that worked says nothing: the object header names what is open, and a bar
   * repeating it on every row clicked, crumb followed and palette jump was an alert with
   * nothing to report. A link that did not work says why.
   */
  const navigate = useCallback(
    (url: string) => {
      /* The coordinator names no surface (#1883): it opens the dock beside the one on screen. */
      const coordinator = resolveCoordinatorLink(url);
      if (coordinator) {
        showDock("coordinator");
        setCoordinatorThread(coordinator.threadId);
        setNotice(undefined);
        return;
      }
      /* Nor does a file (#2541): it covers the dock, once it has passed what a click on it passes. */
      const file = resolveFileLink(url);
      if (file !== undefined) {
        const asked = (askedFile.current += 1);
        if (file === "malformed") setNotice({ kind: "unresolved", url: new URL(url).href });
        else if (!live.current) {
          heldLink.current = url;
          setNotice({ kind: "offline", type: "file", id: fileLinkName(file) });
        } else {
          setNotice(undefined);
          void followFileLink(file, () => askedFile.current === asked).then(
            (text) => text !== undefined && setNotice({ kind: "unavailable", text }),
          );
        }
        return;
      }
      const next = resolveRoute(url);
      if (!next) {
        setNotice({ kind: "unresolved", url });
        return;
      }
      // Launch work returns to where it was opened from (#1366). Only a link while it is on screen keeps
      // the first origin: a launch route left behind by a surface switch is not Launch work being open.
      const launchOpen = routeRef.current?.kind === "launch" && activeRef.current === "runs";
      if (next.kind === "launch" && !launchOpen) launchFrom.current = activeRef.current;
      /* A link to a surface this daemon does not offer (#1971: a view, against a daemon that
       keeps none) is not dropped and does not land on a screen that is not there: it says why. */
      if (!offered.current.some((surface) => surface.id === next.surface)) {
        /* Before a daemon has answered nobody knows what it offers: the link is held, said to be
         waiting on the daemon, and followed when it answers (`heldLink`, below). */
        if (live.current) setNotice({ kind: "unoffered", ...describeRoute(next) });
        else {
          heldLink.current = url;
          setNotice({ kind: "offline", ...describeRoute(next) });
        }
        return;
      }
      setRoute(next);
      setActive(next.surface);
      setNotice(live.current ? undefined : { kind: "offline", ...describeRoute(next) });
    },
    [showDock],
  );

  /* A link held because no daemon had said whether it offers the link's surface (#1971): once
     one answers, it is followed, and lands on its surface or on the sentence saying why not. */
  useEffect(() => {
    const url = heldLink.current;
    if (url === undefined || connection.state !== "live") return;
    heldLink.current = undefined;
    navigate(url);
  }, [surfaces, connection.state, navigate]);

  /* A Launch link's workflow (#1373), one object per followed link: following it again is a new request. */
  const launchLink = useMemo(
    () => (route?.kind === "launch" && route.workflowId !== undefined ? { workflowId: route.workflowId } : undefined),
    [route],
  );

  const closeLaunch = useCallback(() => {
    setRoute(undefined);
    setNotice(undefined);
    setActive(launchFrom.current);
  }, []);

  /* Plan is the one surface that reports a link's object is not there (#170): a work item
     the plan does not hold. The others do not say so yet (docs/archive/reviews/2026-10-10-design-conformance.md). */
  const onPlanMissing = useCallback((id: string) => setNotice({ kind: "missing", type: "work item", id }), []);

  /* A palette write that was refused after the palette closed (#2396). */
  const showRefusal = useCallback((text: string) => setNotice({ kind: "unavailable", text }), []);

  /* Held rather than written inline: Plan memoises its inspector on the callbacks it was
     handed, and a fresh arrow on every render of the chrome would be a fresh inspector on
     every render, which is a fresh `onInspector` call, which is another render. */
  const openRun = useCallback((runId: string) => navigate(runUrl(runId)), [navigate]);

  useDeepLinks(navigate);
  // The connection dialog's next steps (#1233) open a surface from outside this tree.
  useEffect(() => onSurfaceRequest(selectSurface), [selectSurface]);
  /* "New coordinator thread" from the palette: opened on the focused daemon, then shown. */
  const newCoordinatorThread = useCallback(() => {
    const bridge = window.orrery.coordinator;
    if (!bridge) return;
    void bridge.open({}).then((answer) => {
      if (answer.ok) navigate(coordinatorUrl(answer.result.thread.id));
      else setNotice({ kind: "unavailable", text: `No coordinator thread was opened: ${answer.error.message}.` });
    });
  }, [navigate]);

  useChromeShortcuts({ onSurface: selectSurface, onTogglePanel: togglePanel, surfaces });
  /* A notification was clicked, or a permission ask took the attention of a window that
     already had focus. The activation carries the alert it was about, so it goes through the
     same route table every other arrival does (#165): a waiting ask lands on its card, a
     failure lands on its run, and an alert whose item has since been answered lands on the
     surface, which is all that is left to say about it. */
  useAlertActivation(
    useCallback(
      (activation: AlertActivation) => {
        const item = activation.item;
        // An alert from a machine that is not focused cannot open a route here: every route
        // reads the focused daemon. Machines is where that machine's work is (#882).
        if (item?.machine && !item.machine.focused) selectSurface("machines");
        else if (item?.coordinator) navigate(coordinatorUrl(item.coordinator.threadId));
        else if (item?.inputId) navigate(gateUrl(item.inputId));
        else if (item?.runId) navigate(runUrl(item.runId));
        else selectSurface("attention");
      },
      [navigate, selectSurface],
    ),
  );
  useEscapeClosesTopLayer();
  const palette = useCommandPalette();

  const activeSurface = surfaces.find((s) => s.id === active) ?? surfaces[0]!;
  const gridPanel = panelOpen && !panelOverlay;
  const bodyClassName = gridPanel ? "orrery-body orrery-body--panel" : "orrery-body";

  /* Only the overlaid panel is transient: as a grid column it is part of the layout, and
     Esc must not close what a person put there to read alongside the pane. */
  useTransientLayer(panelOpen && panelOverlay, { name: "docked-panel", close: togglePanel });

  /* Bound rather than returned, and then wrapped at the bottom of this function: the
     provider is a wrap, and re-indenting the whole tree to nest it would make every line
     of the chrome a line this change touched. */
  const chrome = (
    <div className="orrery-window">
      <TitleBar
        platform={window.orrery.platform}
        waitingCount={waitingCount}
        onOpenAttention={() => selectSurface("attention")}
        onOpenPalette={palette.openPalette}
      />
      <div
        className={bodyClassName}
        data-sidebar={sidebarCollapsed ? "collapsed" : undefined}
        data-panel={panelOpen && panelOverlay ? "overlay" : undefined}
      >
        <Sidebar active={active} onSelect={selectSurface} waitingCount={waitingCount} surfaces={surfaces} />
        {/* The first of the app's pane boundaries (#276), and a grid item between the two it
            separates. Not rendered below `bp-sidebar-collapse`: there the rail is icons and its
            width is the breakpoint's, so a boundary offered there would be a control fighting a
            layout rule. */}
        {!sidebarCollapsed && <PaneSplitter boundary="sidebar" label="Resize the sidebar" />}
        {/* Keyed by surface: a switch mounts a new pane, which is what re-applies that
            surface's remembered density. */}
        <PrimaryPane
          key={activeSurface.id}
          surface={activeSurface.id}
          header={
            crumbs.length > 0 ? (
              /* Both openers go through the route table rather than through a second
                 navigation path: a crumb, a counterpart, a palette row and a pasted URL
                 are four ways of naming the same object and there is one resolver (#165).
                 A crumb with no canonical URL opens nothing, which is what `urlForCrumb`
                 answering undefined means. */
              <ObjectHeader
                crumbs={crumbs}
                {...(header.surface === active && header.mode ? { mode: header.mode } : {})}
                actions={header.actions}
                onOpen={(crumb) => {
                  const url = urlForCrumb(crumbs, crumb);
                  if (url) navigate(url);
                }}
                onOpenCounterpart={(crumb, counterpart) => {
                  const url = counterpartUrl(crumbs, crumb, counterpart);
                  /* Three of the four counterparts are queries over data the header does
                     not hold, and the surfaces that answer them are v0.5.0's. Saying so is
                     what a person gets instead of a menu item that did nothing. */
                  if (url) navigate(url);
                  else
                    setNotice({
                      kind: "unavailable",
                      text: `${counterpart.label} is not something this app can open yet.`,
                    });
                }}
              />
            ) : undefined
          }
          notices={
            <>
              {/* Drawn by the chrome, once, under whichever header is showing: the state is
                  one state (#163), and the bar that says the data is last-known goes where
                  docs/design/40 puts it. The five seconds of silence in front of it are the
                  main process's. */}
              <ConnectionBanner connection={connection} />
              {/* What a link could not do. One that worked says nothing; one to an object the
                  daemon cannot currently produce "lands on the object's screen in its
                  disconnected state with the id shown, never on a blank window or a generic
                  error". */}
              <LinkNotice problem={notice} onDismiss={() => setNotice(undefined)} />
              {/* A save outside Settings that could not be bound for reopening (#2197). */}
              <ReopenNotice />
            </>
          }
        >
          {activeSurface.id === "attention" ? (
            /* `onOpenRun` is `G` and a card's run name, and it goes through the route table
               the rest of the app arrives by. It is a prop rather than a call into the router
               because the card registers `G` only when there is somewhere for it to go. */
            <AttentionSurface
              connection={connection.state}
              feed={attention}
              coordinatorActions={coordinatorActions}
              coordinatorNotices={coordinatorNotices}
              onOpenInput={(inputId) => navigate(gateUrl(inputId))}
              onOpenThread={(threadId) => navigate(coordinatorUrl(threadId))}
              onOpenRun={(runId) => navigate(runUrl(runId))}
              onOpenConfig={() => selectSurface("config")}
              onOpen={navigate}
            />
          ) : activeSurface.id === "runs" ? (
            /* A `run` route selects the row; an `artifact` route names the run that
               produced it, which is the run to land on while the panel opens over it. */
            /* Launch work (#1366) is Runs' to start: its entry is in the Runs filter bar and the
               palette, it stands in the list's place while open, and closing it returns to
               the surface it was opened from. */
            route?.kind === "launch" ? (
              <GuidedLaunchRoute
                onConfiguration={() => navigate(configUrl())}
                onStartFromPalette={() => palette.openPaletteAt(START_RUN_LABEL)}
                onClose={closeLaunch}
              />
            ) : (
              <RunsSurface
                connection={connection.state}
                onCrumbs={setCrumbs}
                open={openRunRoute}
                onOpen={navigate}
                {...(window.orrery.guidedLaunch ? { onLaunch: () => navigate(launchUrl()) } : {})}
              />
            )
          ) : activeSurface.id === "plan" ? (
            /* `orrery://item/<slug-or-id>` lands here with the item selected and its
               explanation open, which is the information architecture's promise for that
               URL and was the one line in it that named an unbuilt surface. */
            <PlanSurface
              connection={connection.state}
              capabilities={connection.capabilities}
              open={route?.kind === "item" ? route.itemId : undefined}
              focus={route?.kind === "plan" ? { mode: route.mode, id: route.focus } : undefined}
              onHeader={onPlanHeader}
              onInspector={showInspector}
              onOpenRun={openRun}
              onMissing={onPlanMissing}
            />
          ) : activeSurface.id === "agents" ? (
            /* `onOpen` is the route table's, as everywhere else: the policy panel's link to
               the Config form is a link to another object and there is one resolver (#165). */
            <AgentsSurface
              connection={connection.state}
              onOpen={navigate}
              {...(route?.kind === "agent" && route.permissions
                ? { openPermissions: route.agentId, openRequest: route }
                : {})}
              {...(route?.kind === "connect" ? { connect: route } : {})}
              {...(route?.kind === "agent" ? { focus: route } : {})}
            />
          ) : activeSurface.id === "workflows" ? (
            /* Workflows has its own place in the rail since the editor (#181): with no
               workflow named it is the list of them, and `orrery://workflow/…` - a link, the
               run header's "the workflow it executes", the palette, a row of the list - is
               the viewer, or the editor with `?edit`. Keyed by the workflow, so following a
               link from one workflow to another starts the viewer afresh. */
            route?.kind === "workflow" ? (
              <WorkflowSurface
                key={route.workflowId}
                workflowId={route.workflowId}
                runId={route.runId}
                {...(route.edit ? { edit: true } : {})}
                select={route}
                connection={connection.state}
                onHeader={onWorkflowHeader}
                onOpen={navigate}
              />
            ) : route?.kind === "prompts" ? (
              /* The Prompts tab (#1380): prompt templates beside the workflows that use them. */
              <WorkflowsHome tab="prompts" onOpen={navigate}>
                <PromptsSurface
                  templateId={route.templateId}
                  fromStep={route.fromStep}
                  createRequest={route.create ? route : undefined}
                  onOpen={navigate}
                />
              </WorkflowsHome>
            ) : (
              <WorkflowsHome tab="workflows" onOpen={navigate}>
                <WorkflowsSurface
                  connection={connection.state}
                  onOpen={navigate}
                  onHeader={onWorkflowHeader}
                  createRequest={route?.kind === "workflows" && route.create ? route : undefined}
                />
              </WorkflowsHome>
            )
          ) : activeSurface.id === "config" ? (
            /* Its own header rather than the chrome's: the two documents Settings shows are
               its objects, and the segmented control that switches between the form and the
               raw text is an action on the one in view (#175). A workflow route lands on the
               Workflows surface above (#177, #181) rather than on a config document. */
            <ConfigSurface
              connection={connection.state}
              onOpen={navigate}
              {...(route?.kind === "config"
                ? { open: route.document, openRequest: route, ...(route.form ? { openForm: true } : {}) }
                : {})}
              onConnectAgent={() => navigate(connectAgentUrl())}
              {...(route?.kind === "agent-settings" ? { agentEntry: route } : {})}
            />
          ) : activeSurface.id === "machines" ? (
            /* Every daemon at once (#882). Only the focused one's objects open, through the
               same route table as everywhere else; the rest are read-only rows. */
            <MachinesSurface
              onOpenRun={(runId) => navigate(runUrl(runId))}
              onOpenInput={(inputId) => navigate(gateUrl(inputId))}
            />
          ) : activeSurface.id === "views" ? (
            /* A person's own agent-designed views (#1971). Here only while the daemon offers
               them; `orrery://view/<id>` lands with that view open, on the revision named. */
            <ViewsSurface
              connection={connection}
              open={openViewRoute}
              onOpen={navigate}
              onHeader={onViewsHeader}
              onPanel={showViewsPanel}
            />
          ) : activeSurface.id === "evals" ? (
            /* Eval suites and what their experiments found (#2475). Here only while the daemon
               offers them; `orrery://eval/<id>` lands on that experiment. */
            <EvalsSurface
              connection={connection}
              open={openEvalsRoute}
              onOpen={navigate}
              onHeader={onEvalsHeader}
              onPanel={showEvalsPanel}
            />
          ) : activeSurface.id === "memory" ? (
            /* Project memory (#1407), here only while the daemon offers it; `orrery://memory/<id>`
               lands with that note open. */
            <MemorySurface connection={connection} open={openNoteRoute} onOpen={navigate} onHeader={onMemoryHeader} />
          ) : (
            <StateView kind="empty" title={activeSurface.label} body="This surface has not been built yet." />
          )}
        </PrimaryPane>
        {/* The dock's boundary, and only while the dock is a grid column: an overlaid panel is
            the layout a narrow window falls back to, and it floats over the pane rather than
            trading width with it, so there is nothing there to drag (#276). */}
        {gridPanel && <PaneSplitter boundary="panel" label="Resize the panel" />}
        {panelOpen ? (
          <DockedPanel
            onClose={togglePanel}
            {...(dock.file === undefined
              ? {}
              : { file: { request: dock.file, over: dock.over, onClose: dock.closeFile } })}
            content={
              dock.shows === "coordinator"
                ? {
                    label: "Coordinator",
                    body: (
                      <CoordinatorPanel
                        threadId={coordinatorThread}
                        onSelect={setCoordinatorThread}
                        onOpen={navigate}
                        actions={coordinatorActions}
                        // Under a file nothing of the thread is on screen, so nothing in it has been seen.
                        notices={dock.file === undefined ? coordinatorNotices : undefined}
                        // Attention announces the same cards while it is on screen: never twice at once.
                        announceCards={activeSurface.id !== "attention"}
                      />
                    ),
                  }
                : active === "plan" && planInspector !== null
                  ? planInspector
                  : active === "views" && viewsPanel !== null
                    ? viewsPanel
                    : active === "evals" && evalsPanel !== null
                      ? evalsPanel
                      : undefined
            }
          />
        ) : null}
      </div>
      <StatusBar connection={connection} />
      {/* The app's one polite live region (#167). Here, and only here: a region per surface
          would announce the same failure twice whenever two of them were mounted, and the
          chrome is the only thing mounted on every screen. It says step transitions and
          terminal states; streaming output is never announced (rule 11). */}
      <Announcer />
      {/* The palette's object rows: recent runs, agents, and search over what the daemon
          can be asked for. Registered here rather than inside a surface because they are
          reads of the store rather than views of a surface's state (#206). */}
      <PaletteObjectSources onOpen={navigate} />
      {/* And the one write that belongs to no surface: start a run of any registered
          workflow, from wherever a person is standing (#178). */}
      {window.orrery.guidedLaunch && <PaletteGuidedLaunch onOpen={navigate} />}
      <PaletteStartRun onOpen={navigate} onRefused={showRefusal} />
      <PaletteConnectAgent onOpen={navigate} />
      <PaletteNewWorkflow onOpen={navigate} />
      <PalettePrompts onOpen={navigate} />
      <PaletteNewPrompt onOpen={navigate} />
      <PaletteFiles />
      <PaletteCoordinator onOpen={navigate} onNewThread={newCoordinatorThread} />
      {/* A person's pinned views (#1971), only while this daemon offers views. */}
      {surfaces.some((surface) => surface.id === "views") && <PaletteViews onOpen={navigate} />}
      {/* Last, so it is over the panel in paint order as well as in z-index. */}
      <CommandPalette controller={palette} onJump={(target) => navigate(target.url)} />
      {/* Blocking, once per detection, and last of all: a version mismatch is the one
          connection state that stops a person before they read anything. */}
      <MismatchDialog connection={connection} />
    </div>
  );

  /* Two wraps, for the same reason: both are held above every surface because more than one
     surface reaches them. The docked panel's artifact, so that a chip on a step, a gate card
     and an `orrery://artifact/spec.md@v3` deep link can all put one there — opening the panel
     itself stays the chrome's, which is what `onOpen` hands over. And the waiting feed, so
     that a step parked on a gate renders the *same* card the Attention list does without a
     second `inputs.list` and a second opinion about the one count (#161). */
  /* And a third, for a reason of its own: the configuration draft. `ConfigSurface` is
     unmounted by the surface switch above like every other screen, and a draft that
     disappeared because somebody looked at a run would be the app throwing away what a
     person typed. It is held here, outside the switch, and both of its consumers — the
     Config surface and the Agents surface's policy panel — read the one model
     (`config/config-context.tsx`). */
  return (
    <ArtifactPanelProvider onOpen={() => showDock("default")}>
      <PeerPanelProvider onOpen={() => showDock("default")}>
        <ConfigProvider>
          <GuidedLaunchProvider
            active={active === "runs" && route?.kind === "launch"}
            onOpen={navigate}
            preselect={launchLink}
          >
            <InlineAsksProvider feed={attention}>
              <SuiteDraftsGuard />
              {chrome}
            </InlineAsksProvider>
          </GuidedLaunchProvider>
        </ConfigProvider>
      </PeerPanelProvider>
    </ArtifactPanelProvider>
  );
}

/**
 * Every `orrery://` URL the main process has for this window: the one it was opened for, then
 * every one that arrives while it is open.
 *
 * The cold-start URL is *taken* rather than read, and taken before subscribing, for the
 * same reason the connection snapshot is read before subscribing: a link is delivered once,
 * so a reload must not replay it and drag a person back to a place they have left.
 */
function useDeepLinks(navigate: (url: string) => void): void {
  useEffect(() => {
    const waiting = window.orrery.deepLink.take();
    if (waiting !== undefined) navigate(waiting);
    return window.orrery.deepLink.subscribe(navigate);
  }, [navigate]);
}

/** Something a link could not do. A link that worked is not one of these, and says nothing. */
type LinkProblem =
  /** A URL this version does not understand. */
  | { kind: "unresolved"; url: string }
  /** A counterpart the app cannot follow yet, or a palette write that was refused, in words. */
  | { kind: "unavailable"; text: string }
  /** A URL that arrived while no daemon was answering. */
  | { kind: "offline"; type: string; id: string }
  /** A URL whose surface says the object is not there. */
  | { kind: "missing"; type: string; id: string }
  /** A URL to a surface the focused daemon does not offer. */
  | { kind: "unoffered"; type: string; id: string };

/**
 * What a link that could not be honoured says about itself.
 *
 * Five cases and each one is a different sentence, because "nothing happened" is the
 * failure this component exists to prevent:
 *
 * - a counterpart the app cannot follow yet — say which, rather than swallow the click;
 * - a URL this version does not understand — say the URL, because a newer app may know it;
 * - a URL that arrived while no daemon is answering — the disconnected landing, naming the
 *   object it is holding, which is the information architecture's rule;
 * - a URL to an object the surface does not have — name the id it was holding, because "a
 *   link is never dropped and never answered with something that was not asked for";
 * - a URL to a surface this daemon does not offer (#1971: a view, against a daemon without
 *   the methods) — say that, and the id, rather than open a screen that is not in the rail.
 *
 * A link that resolved used to say "Opened …" too, on every row, crumb and palette jump. The
 * object header already names what is open, so that was a bar with nothing to report, drawn
 * in the stale banner's colours.
 *
 * Only the disconnected landing is drawn as stale, because it is the one that is about the
 * data. The others are about the link, and are the plain banner.
 */
function LinkNotice({
  problem,
  onDismiss,
}: {
  problem: LinkProblem | undefined;
  onDismiss: () => void;
}): JSX.Element | null {
  if (problem === undefined) return null;
  switch (problem.kind) {
    case "unavailable":
      return (
        <Landing onDismiss={onDismiss}>
          <Text style="caption">{problem.text}</Text>
        </Landing>
      );
    case "unresolved":
      return (
        <Landing onDismiss={onDismiss}>
          <Text style="caption">This app does not know how to open</Text>
          <span className={`orrery-mono ${textClass("mono-id")}`}>{problem.url}</span>
        </Landing>
      );
    case "missing":
      return (
        <Landing onDismiss={onDismiss}>
          <Text style="caption">{`No ${problem.type} here matches`}</Text>
          {/* The id the link named, whole: it is what a person compares against the one they
              meant, so it is never cut to a token here. */}
          <ObjectId id={problem.id} variant="full" />
        </Landing>
      );
    case "unoffered":
      return (
        <Landing onDismiss={onDismiss}>
          <Text style="caption">{`This daemon does not offer ${problem.type}s, so this link cannot be opened here:`}</Text>
          <ObjectId id={problem.id} variant="full" />
        </Landing>
      );
    case "offline":
      return (
        <Landing stale onDismiss={onDismiss}>
          <Text style="caption">{`No daemon is answering, so this ${problem.type} cannot be read:`}</Text>
          <ObjectId id={problem.id} variant="full" />
        </Landing>
      );
  }
}

/**
 * The bar itself: one weight, one dismissal. Dismissing it hides the sentence and nothing
 * else — the surface the link landed on stays where it is.
 */
function Landing({
  children,
  stale = false,
  onDismiss,
}: {
  children: ReactNode;
  stale?: boolean;
  onDismiss: () => void;
}): JSX.Element {
  return (
    <div className={`orrery-banner ${textClass("caption")}${stale ? " orrery-banner--stale" : ""}`} role="status">
      {children}
      <span className="orrery-spacer" />
      <Button size="sm" tone="ghost" onClick={onDismiss}>
        Dismiss
      </Button>
    </div>
  );
}
