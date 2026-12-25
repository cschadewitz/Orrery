/**
 * The route table: one `orrery://` URL in, one object out — and the same object whichever way
 * the URL arrived.
 *
 * `palette/jump.ts` is the recognising half (a bare run id or a pasted URL becomes the
 * canonical URL a person meant); this is the resolving half, and it is deliberately the
 * *only* one. A cold start's command line, macOS's `open-url`, a second launch's
 * `second-instance` and the palette all end here, because three resolvers would be three
 * behaviours and the palette's own entries are required to hand back canonical URLs
 * (docs/design/10-information-architecture.md, #206).
 *
 * A `Route` names a surface and what is selected on it. It does *not* resolve a step run id
 * or an artifact id: those need a `runs.get` that belongs to the surface holding the data,
 * and a route table that read from the daemon would be a second place the app fetches runs.
 *
 * Three things the information architecture's table got wrong, corrected here and in it:
 *
 * - **`orrery://artifact/<name>@v<n>` names no run.** Versions are monotonic per (run, name),
 *   so the bare form addresses nothing — the canonical form carries `?run=`, which is what
 *   **Copy link** emits, and a bare name is a palette *search* rather than a link.
 * - **`orrery://item/…` names a surface that does not exist yet** (Plan is v0.5.0). It
 *   resolves, selects its surface and lands on its unbuilt state with the id shown; it is
 *   not dropped and it is not an error. `orrery://workflow/…` was in the same sentence until
 *   #177 built the viewer: it lands on Config, on the real surface, with `?run=` overlaying
 *   the run — while Config with no workflow named is still the unbuilt state, because
 *   Config's own screen is #180.
 * - **`orrery://agent/<id>`** is added: the Agents surface shipped in v0.4.0 and the palette
 *   lists agents, and every palette entry has to return a canonical URL.
 * - **`orrery://config` and `orrery://config/permissions`** are added with the Config surface
 *   (#175). The surface shows two documents, and a link to "the permission sidecar" is a
 *   link to a different object than "the configuration" — so the document is the path,
 *   defaulting to the YAML. There is no third form: a link to one *field* would be a link
 *   into a file whose keys change, and the palette's config rows name documents.
 *   `orrery://config/settings` (#1365) is the same YAML shown as the settings form, and
 *   `orrery://agent/<id>/permissions` opens that agent's permissions, where they are edited.
 * - **`orrery://config/agents/<id>`** (#1369) is the one exception: the Config form on one
 *   agent's entry, scrolled to its command. An agent id is the key a workflow and a role name
 *   it by, so it is stable where a field path is not. It is where an agent card's "Check its
 *   command" goes.
 * - **`orrery://view/<id>` and `?rev=<n>`** (#1971) are added with the Views surface: one of the
 *   person's own agent-designed views, on the revision they see or on one named. The route
 *   resolves in every app that knows it; whether this daemon has views is the chrome's to say
 *   when the link lands, in words, rather than this table's to guess.
 * - **`?node=<id>` on `orrery://workflow/<id>`** (#2253) opens the viewer with that node selected.
 *   A node id is unique within its workflow's graph and is what an edge names it by. It is where a
 *   node of a graph in an agent-designed view opens. A node that is not there selects nothing.
 * - **`orrery://memory` and `orrery://memory/<id>`** (#1407) are added with the Memory surface: the
 *   notes, or one of them. Like a view's, the link lands only where the daemon keeps memory.
 * - **`orrery://file/…`** (#2541) is not in this table: a file is shown in the docked panel beside
 *   whichever surface is on screen, so `files/file-link.ts` reads it, as `resolveCoordinatorLink`
 *   reads the coordinator's.
 */
import type { ConfigDocument } from "@orrery/protocol";
import type { SurfaceId } from "./chrome/surfaces.js";
import type { Crumb, CrumbType } from "./ui/index.js";

/** The scheme, once. */
export const ORRERY_SCHEME = "orrery:";

/** A step is addressed by node and attempt — `build.2` — because a step run id is opaque. */
export interface StepAddress {
  nodeId: string;
  /** Absent means "whichever attempt is current", which is what a run's own tree shows. */
  attempt?: number;
}

/**
 * Where a URL leads. Every variant carries the surface, so selecting one is the same line
 * of code for all of them and a new route cannot forget to name where it lives.
 */
export type Route =
  | { kind: "run"; surface: "runs"; runId: string; step?: StepAddress }
  | { kind: "gate"; surface: "attention"; inputId: string }
  | { kind: "item"; surface: "plan"; itemId: string }
  /** `orrery://plan?mode=deps&focus=<id>` (#171): the Plan surface in a mode, something selected. */
  | { kind: "plan"; surface: "plan"; mode?: string; focus?: string }
  | { kind: "artifact"; surface: "runs"; name: string; version?: number; runId?: string }
  /** `?node` selects a node in the viewer (#2253). `?edit` opens the editor on the workflow's draft (#181) rather than the viewer. */
  | { kind: "workflow"; surface: "workflows"; workflowId: string; runId?: string; edit?: boolean; nodeId?: string }
  /** `orrery://workflows?new` (#1373): the Workflows list with the New workflow sheet open. */
  | { kind: "workflows"; surface: "workflows"; create?: boolean }
  /**
   * `orrery://prompts[/<template id>][?workflow=<id>&step=<node>]` (#1380): the Prompts tab of
   * Workflows, a template selected, opened from a step when `fromStep` is set.
   */
  | { kind: "prompts"; surface: "workflows"; templateId?: string; create?: boolean; fromStep?: PromptStep }
  /** `orrery://agent/<id>/permissions` (#1365) opens that agent's permissions, where they are edited. */
  | { kind: "agent"; surface: "agents"; agentId: string; permissions?: boolean }
  /**
   * `orrery://launch?workflow=<id>` (#1373): Launch work with that workflow chosen. On Runs since
   * #1366, where its entry is: starting work is not a setting.
   */
  | { kind: "launch"; surface: "runs"; workflowId?: string }
  /** `orrery://connect` (#1371): the Agents surface with "Connect an agent" open. */
  | { kind: "connect"; surface: "agents" }
  /** `orrery://config/settings` (#1365) is the settings form rather than the YAML. */
  | { kind: "config"; surface: "config"; document: ConfigDocument; form?: boolean }
  /** `orrery://config/agents/<id>` (#1369): the Config form on that agent's entry. */
  | { kind: "agent-settings"; surface: "config"; agentId: string }
  /** `orrery://view/<id>[?rev=<n>]` (#1971): one of the person's views, on a named revision or the one they see. */
  | { kind: "view"; surface: "views"; viewId: string; revision?: number }
  /** `orrery://evals[/<suite id>]` (#2475): the eval suites, one of them chosen when it is named. */
  | { kind: "evals"; surface: "evals"; suiteId?: string }
  /**
   * `orrery://evals?new`, `?edit=<file in evals/>` and `?run=<run id>` (#2476): making a suite,
   * editing one, and choosing which suite a finished run becomes a case of.
   */
  | { kind: "evals"; surface: "evals"; edit: EvalsEdit }
  /** `orrery://eval/<experiment id>` (#2475): one experiment. */
  | { kind: "eval"; surface: "evals"; experimentId: string }
  /** `orrery://memory[/<id>]` (#1407): the notes, one of them selected. */
  | { kind: "memory"; surface: "memory"; entryId?: string };

/** What the suite editor is asked for (#2476). A file, since one that cannot run may have no id. */
export type EvalsEdit = { create: true } | { file: string } | { fromRun: string };

/** `build.2` — the node, and the attempt when one is named. */
function parseStep(segment: string): StepAddress {
  const dot = segment.lastIndexOf(".");
  const attempt = dot === -1 ? Number.NaN : Number(segment.slice(dot + 1));
  // A node id may contain dots of its own, so a trailing number is an attempt and anything
  // else is part of the name: `deploy.eu-west` is one node, `deploy.eu-west.2` is its
  // second attempt.
  return Number.isInteger(attempt) && attempt > 0 ? { nodeId: segment.slice(0, dot), attempt } : { nodeId: segment };
}

/** `spec.md@v3` — the name, and the version when one is pinned. */
function parseArtifact(segment: string): { name: string; version?: number } {
  const at = segment.lastIndexOf("@v");
  if (at === -1) return { name: segment };
  const version = Number(segment.slice(at + 2));
  return Number.isInteger(version) && version > 0 ? { name: segment.slice(0, at), version } : { name: segment };
}

/**
 * The object a URL names, or undefined when it names none.
 *
 * Undefined is not an error state a screen has to render as a failure: a URL this version
 * does not know is a newer app's, and the honest answer is to say so where the person can
 * see it rather than to open something that was not asked for.
 */
export function resolveRoute(url: string): Route | undefined {
  let parsed: URL;
  try {
    parsed = new URL(url);
  } catch {
    return undefined;
  }
  const scheme = parsed.protocol.toLowerCase();
  if (scheme !== ORRERY_SCHEME) return undefined;

  // The object *type* is the URL's host, which the parser has already lower-cased for us;
  // the id is the path, which it has left exactly as it was written.
  const segments = parsed.pathname.split("/").filter((segment) => segment !== "");
  const [first, second, third] = segments.map(decodeURIComponent);
  const run = parsed.searchParams.get("run") ?? undefined;

  switch (parsed.host) {
    case "run": {
      if (first === undefined) return undefined;
      if (second === "step" && third !== undefined) {
        return { kind: "run", surface: "runs", runId: first, step: parseStep(third) };
      }
      return { kind: "run", surface: "runs", runId: first };
    }
    case "gate":
      return first === undefined ? undefined : { kind: "gate", surface: "attention", inputId: first };
    case "item":
      return first === undefined ? undefined : { kind: "item", surface: "plan", itemId: first };
    case "plan": {
      /* The plan is the surface's object, so the host names it and the query says how it is
         shown. A path after it is a link this version does not know. */
      if (first !== undefined) return undefined;
      const mode = parsed.searchParams.get("mode") ?? undefined;
      const focus = parsed.searchParams.get("focus") ?? undefined;
      return {
        kind: "plan",
        surface: "plan",
        ...(mode !== undefined ? { mode } : {}),
        ...(focus !== undefined ? { focus } : {}),
      };
    }
    case "artifact": {
      if (first === undefined) return undefined;
      const { name, version } = parseArtifact(first);
      return {
        kind: "artifact",
        surface: "runs",
        name,
        ...(version !== undefined ? { version } : {}),
        ...(run !== undefined ? { runId: run } : {}),
      };
    }
    case "workflow":
      return first === undefined
        ? undefined
        : {
            kind: "workflow",
            surface: "workflows",
            workflowId: first,
            ...(run !== undefined ? { runId: run } : {}),
            ...(parsed.searchParams.has("edit") ? { edit: true } : {}),
            ...(parsed.searchParams.get("node") ? { nodeId: parsed.searchParams.get("node")! } : {}),
          };
    case "agent":
      if (first === undefined) return undefined;
      if (second === undefined) return { kind: "agent", surface: "agents", agentId: first };
      return second === "permissions" && third === undefined
        ? { kind: "agent", surface: "agents", agentId: first, permissions: true }
        : undefined;
    case "workflows":
      return first === undefined
        ? { kind: "workflows", surface: "workflows", ...(parsed.searchParams.has("new") ? { create: true } : {}) }
        : undefined;
    case "prompts": {
      // A template id may hold a slash (`sdlc/review`, a pack variant `team/review`).
      const templateId = segments.map(decodeURIComponent).join("/");
      const workflowId = parsed.searchParams.get("workflow");
      const nodeId = parsed.searchParams.get("step");
      const fromStep =
        workflowId && nodeId && /^[a-z0-9][a-z0-9-]*$/.test(workflowId) && /^[A-Za-z0-9_-]+$/.test(nodeId)
          ? { workflowId, nodeId }
          : undefined;
      return {
        kind: "prompts",
        surface: "workflows",
        ...(templateId !== "" ? { templateId } : {}),
        // `orrery://prompts?new` opens the New template sheet (#1379).
        ...(templateId === "" && parsed.searchParams.has("new") ? { create: true } : {}),
        // Opened from a step (#1380): Insert variable also offers that step's own context.
        ...(templateId !== "" && fromStep ? { fromStep } : {}),
      };
    }
    case "launch": {
      if (first !== undefined) return undefined;
      const workflowId = parsed.searchParams.get("workflow") ?? undefined;
      return { kind: "launch", surface: "runs", ...(workflowId ? { workflowId } : {}) };
    }
    case "connect":
      return first === undefined ? { kind: "connect", surface: "agents" } : undefined;
    case "view": {
      if (first === undefined || second !== undefined) return undefined;
      /* A revision is a whole number from 1. Anything else in `rev` is a link this version does
         not understand, and opening the current revision in its place would be answering with
         something that was not asked for. */
      const rev = parsed.searchParams.get("rev");
      if (rev === null) return { kind: "view", surface: "views", viewId: first };
      return /^[1-9]\d{0,8}$/.test(rev)
        ? { kind: "view", surface: "views", viewId: first, revision: Number(rev) }
        : undefined;
    }
    case "evals":
      if (second !== undefined) return undefined;
      if (first === undefined) {
        const file = parsed.searchParams.get("edit");
        const edit: EvalsEdit | undefined = parsed.searchParams.has("new")
          ? { create: true }
          : file
            ? { file }
            : run
              ? { fromRun: run }
              : undefined;
        if (edit !== undefined) return { kind: "evals", surface: "evals", edit };
      }
      return { kind: "evals", surface: "evals", ...(first === undefined ? {} : { suiteId: first }) };
    case "eval":
      return first === undefined || second !== undefined
        ? undefined
        : { kind: "eval", surface: "evals", experimentId: first };

    case "memory":
      if (second !== undefined) return undefined;
      return { kind: "memory", surface: "memory", ...(first === undefined ? {} : { entryId: first }) };
    case "config":
      /* The bare URL is the YAML, which is what "the configuration" means to everybody who
         is not thinking about ADR 0009. An unrecognised second segment resolves to nothing
         rather than silently landing on the YAML: `orrery://config/agents` is somebody
         expecting a link this app does not have. */
      if (first === undefined) return { kind: "config", surface: "config", document: "config" };
      // The settings form (#1365): where a link that means "change this setting" lands.
      if (first === "settings" && second === undefined)
        return { kind: "config", surface: "config", document: "config", form: true };
      if (first === "agents")
        return second === undefined || third !== undefined
          ? undefined
          : { kind: "agent-settings", surface: "config", agentId: second };
      return first === "permissions" || first === "config"
        ? { kind: "config", surface: "config", document: first }
        : undefined;
    default:
      return undefined;
  }
}

/**
 * `orrery://coordinator[/<thread id>]` (#1883): the coordinator in the docked panel, on one thread
 * when one is named. Not a `Route`, because it names no surface: the panel stands beside whichever
 * surface is on screen, so following it opens the dock and leaves the surface where it is.
 * `resolveRoute` answers undefined for it; `App` asks this first.
 */
export interface CoordinatorLink {
  kind: "coordinator";
  threadId?: string;
}

export function resolveCoordinatorLink(url: string): CoordinatorLink | undefined {
  let parsed: URL;
  try {
    parsed = new URL(url);
  } catch {
    return undefined;
  }
  const scheme = parsed.protocol.toLowerCase();
  if (scheme !== ORRERY_SCHEME || parsed.host !== "coordinator") return undefined;
  const segments = parsed.pathname.split("/").filter((segment) => segment !== "");
  if (segments.length > 1) return undefined;
  return segments[0] === undefined
    ? { kind: "coordinator" }
    : { kind: "coordinator", threadId: decodeURIComponent(segments[0]) };
}

/** The coordinator panel, on `threadId` when given (#1883). */
export const coordinatorUrl = (threadId?: string): string =>
  threadId === undefined ? "orrery://coordinator" : `orrery://coordinator/${encodeURIComponent(threadId)}`;

/** The surface a route lands on — `App` selects it whether or not the object resolves. */
export const surfaceFor = (route: Route): SurfaceId => route.surface;

/* ---------- the canonical URLs, which are what Copy link and the palette emit ---------- */

const path = (type: string, id: string): string => `orrery://${type}/${encodeURIComponent(id)}`;

export const launchUrl = (workflowId?: string): string =>
  workflowId === undefined ? "orrery://launch" : `orrery://launch?workflow=${encodeURIComponent(workflowId)}`;

/** The Workflows list; `create` opens the New workflow sheet on it (#1373). */
export const workflowsUrl = (create = false): string => (create ? "orrery://workflows?new" : "orrery://workflows");

/** The Prompts tab of Workflows with its New template sheet open (#1379). */
export const newPromptUrl = (): string => "orrery://prompts?new";

/** A step a prompt template is opened from (#1380): a top-level node of a workflow. */
export interface PromptStep {
  workflowId: string;
  nodeId: string;
}

/**
 * The Prompts tab of Workflows (#1380), on one prompt template when `templateId` is given, and
 * opened from `fromStep` when given.
 */
export const promptsUrl = (templateId?: string, fromStep?: PromptStep): string =>
  templateId === undefined
    ? "orrery://prompts"
    : `orrery://prompts/${templateId.split("/").map(encodeURIComponent).join("/")}${
        fromStep
          ? `?workflow=${encodeURIComponent(fromStep.workflowId)}&step=${encodeURIComponent(fromStep.nodeId)}`
          : ""
      }`;

/** "Connect an agent" on the Agents surface (#1371). */
export const connectAgentUrl = (): string => "orrery://connect";

export const runUrl = (runId: string): string => path("run", runId);

export const stepUrl = (runId: string, nodeId: string, attempt?: number): string =>
  `${runUrl(runId)}/step/${encodeURIComponent(attempt === undefined ? nodeId : `${nodeId}.${attempt}`)}`;

export const gateUrl = (inputId: string): string => path("gate", inputId);

export const itemUrl = (itemId: string): string => path("item", itemId);

/** The Plan surface in a mode, optionally focused on an item or a node (#171). */
export function planUrl(mode?: string, focus?: string): string {
  const query = new URLSearchParams();
  if (mode !== undefined) query.set("mode", mode);
  if (focus !== undefined) query.set("focus", focus);
  const text = query.toString();
  return text === "" ? "orrery://plan" : `orrery://plan?${text}`;
}

export const agentUrl = (agentId: string): string => path("agent", agentId);

/** One agent's permissions on the Agents surface, the one place they are edited (#1365). */
export const agentPermissionsUrl = (agentId: string): string => `${agentUrl(agentId)}/permissions`;

/** The settings form on Config, rather than the YAML the bare config URL opens (#1365). */
export const settingsUrl = (): string => "orrery://config/settings";
/** The Config form on one agent's entry (#1369). */
export const agentSettingsUrl = (agentId: string): string => `orrery://config/agents/${encodeURIComponent(agentId)}`;

/** The Config surface. The YAML is the bare URL; the ADR 0009 sidecar names itself. */
export const configUrl = (document: ConfigDocument = "config"): string =>
  document === "config" ? "orrery://config" : path("config", document);

/**
 * An artifact always carries its run. A version is monotonic per (run, name), so
 * `spec.md@v3` on its own names as many artifacts as there are runs that produced one.
 */
export const artifactUrl = (runId: string, name: string, version?: number): string =>
  `orrery://artifact/${encodeURIComponent(version === undefined ? name : `${name}@v${version}`)}?run=${encodeURIComponent(runId)}`;

export const workflowUrl = (workflowId: string, runId?: string): string =>
  runId === undefined
    ? path("workflow", workflowId)
    : `${path("workflow", workflowId)}?run=${encodeURIComponent(runId)}`;

/** The workflow viewer with one node of its graph selected (#2253). */
export const workflowNodeUrl = (workflowId: string, nodeId: string): string =>
  `${path("workflow", workflowId)}?node=${encodeURIComponent(nodeId)}`;

/** One of the person's views (#1971): the revision they see, or the one named. */
export const viewUrl = (viewId: string, revision?: number): string =>
  revision === undefined ? path("view", viewId) : `${path("view", viewId)}?rev=${revision}`;

/** The eval suites (#2475), or one of them with its experiments. */
export const evalsUrl = (suiteId?: string): string =>
  suiteId === undefined ? "orrery://evals" : path("evals", suiteId);

/** Making a suite, editing one, or a case from a run (#2476). */
export const evalsEditUrl = (edit: EvalsEdit): string =>
  "create" in edit
    ? "orrery://evals?new"
    : "file" in edit
      ? `orrery://evals?edit=${encodeURIComponent(edit.file)}`
      : `orrery://evals?run=${encodeURIComponent(edit.fromRun)}`;

/** One experiment (#2475). */
export const evalUrl = (experimentId: string): string => path("eval", experimentId);

/** One note on the Memory surface (#1407), or the surface. */
export const memoryUrl = (entryId?: string): string =>
  entryId === undefined ? "orrery://memory" : path("memory", entryId);

/** The workflow editor on `workflowId`'s draft (#181): the viewer's route, with `?edit`. */
export const workflowEditUrl = (workflowId: string): string => `${path("workflow", workflowId)}?edit`;

/**
 * The URL for a crumb in the object header, which is what **Copy link** copies and what
 * clicking a crumb opens.
 *
 * A step crumb is the one that cannot be written as a link from the crumb alone: its id is
 * a step *run* id and the canonical form is node-and-attempt within a run, so the run's
 * crumb has to be in hand — which it always is, because the trail is request ▸ item ▸ run ▸
 * step and a step crumb never appears without the run above it. A crumb type with no
 * canonical URL answers undefined, which is what leaves it plain text rather than a link
 * that goes nowhere — `request` is the only one left, because nothing addresses a request.
 */
export function urlForCrumb(crumbs: readonly Crumb[], crumb: Crumb): string | undefined {
  const runId = crumbs.find((c) => c.type === "run")?.id;
  const forType: Partial<Record<CrumbType, () => string | undefined>> = {
    run: () => runUrl(crumb.id),
    item: () => itemUrl(crumb.id),
    workflow: () => workflowUrl(crumb.id),
    agent: () => agentUrl(crumb.id),
    // The view itself, never a revision: a copied link opens whichever one the person then sees.
    view: () => viewUrl(crumb.id),
    suite: () => evalsUrl(crumb.id),
    experiment: () => evalUrl(crumb.id),
    memory: () => memoryUrl(crumb.id),
    /* The Config surface's crumb is one of its two documents, and the crumb's label is the
       file name — which is how the sidecar is told from the YAML without putting an
       absolute path in a URL that would then differ between two checkouts of one repo. */
    config: () => configUrl(crumb.label.endsWith(".json") ? "permissions" : "config"),
    // The label is the node id (`runs-surface.tsx` builds the crumb from `StepView.nodeId`),
    // and the attempt is already part of that label where there is more than one.
    step: () => (runId === undefined ? undefined : stepUrl(runId, crumb.label)),
  };
  return forType[crumb.type]?.();
}

/**
 * The URL behind a crumb's counterpart, or undefined when the app cannot name the object
 * from what the header holds.
 *
 * Two of the four the spec lists are addressable now, by two different routes, and the
 * difference is worth keeping straight:
 *
 * - **the work item a run claims** is the crumb above it, because the trail *is* request ▸
 *   work item ▸ run ▸ step. Nothing has to be carried for it.
 * - **the workflow a run executes** is not in the trail — a `RunSummaryView` has a
 *   `workflowId` and the breadcrumb does not — so the surface that built the crumb puts it
 *   in `counterpartIds` and this reads it back (#177). The run is carried through as `?run=`,
 *   which is what makes the menu item open the viewer *with the run overlaid* rather than
 *   the bare definition.
 *
 * The other two — the runs that attempted a work item, a work item's dependencies — are
 * queries over data no crumb holds, and they belong to the Plan surface that will answer
 * them. Undefined is what makes those items say so rather than silently doing nothing.
 */
export function counterpartUrl(
  crumbs: readonly Crumb[],
  crumb: Crumb,
  counterpart: { id: string },
): string | undefined {
  /* A work item's dependencies are the graph mode focused on it (#171). */
  if (crumb.type === "item" && counterpart.id === "dependencies") return planUrl("deps", crumb.id);
  if (crumb.type !== "run") return undefined;
  if (counterpart.id === "claimed-item") {
    const item = crumbs.find((c) => c.type === "item");
    return item ? itemUrl(item.id) : undefined;
  }
  if (counterpart.id === "workflow") {
    const workflowId = crumb.counterpartIds?.["workflow"];
    return workflowId === undefined ? undefined : workflowUrl(workflowId, crumb.id);
  }
  return undefined;
}

/**
 * What the disconnected landing says it is holding. A deep link to an object the daemon
 * cannot currently produce "lands on the object's screen in its disconnected state with the
 * id shown, never on a blank window or a generic error"
 * (docs/design/10-information-architecture.md), and this is the id and the word for it.
 */
export function describeRoute(route: Route): { type: string; id: string } {
  switch (route.kind) {
    case "run":
      return route.step
        ? {
            type: "step",
            id: route.step.attempt === undefined ? route.step.nodeId : `${route.step.nodeId}.${route.step.attempt}`,
          }
        : { type: "run", id: route.runId };
    case "gate":
      return { type: "gate", id: route.inputId };
    case "item":
      return { type: "work item", id: route.itemId };
    case "plan":
      return route.focus !== undefined
        ? { type: route.mode === "deps" ? "dependencies of" : "plan item", id: route.focus }
        : { type: "plan view", id: route.mode ?? "schedule" };
    case "artifact":
      return { type: "artifact", id: route.version === undefined ? route.name : `${route.name}@v${route.version}` };
    case "workflow":
      return { type: "workflow", id: route.workflowId };
    case "agent":
      return { type: "agent", id: route.agentId };
    case "workflows":
      return { type: "workflows", id: route.create ? "new workflow" : "list" };
    case "prompts":
      return { type: "prompt template", id: route.templateId ?? (route.create ? "new prompt template" : "list") };
    case "launch":
      return { type: "launch", id: route.workflowId ?? "guided launch" };
    case "connect":
      return { type: "agent", id: "connect an agent" };
    case "agent-settings":
      return { type: "agent settings", id: route.agentId };
    case "view":
      return { type: "view", id: route.viewId };
    case "evals":
      if (!("edit" in route)) return { type: "eval suite", id: route.suiteId ?? "list" };
      return "create" in route.edit
        ? { type: "eval suite", id: "new suite" }
        : "file" in route.edit
          ? { type: "eval suite", id: route.edit.file }
          : { type: "run", id: route.edit.fromRun };
    case "eval":
      return { type: "experiment", id: route.experimentId };
    case "memory":
      return { type: "note", id: route.entryId ?? "memory" };
    case "config":
      return route.document === "permissions"
        ? { type: "document", id: "orrery.permissions.json" }
        : { type: "document", id: "orrery.config.yaml" };
  }
}
