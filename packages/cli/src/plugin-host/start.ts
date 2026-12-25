/** Loads the plugins over registries like the Rust daemon's, reports what they registered, and serves it. */
import { resolve } from "node:path";
import { AgentRegistry } from "@orrery/agents";
import {
  experimentalOptIns,
  setProcessOptIns,
  TemplateRegistry,
  WorkflowRegistry,
  type AgentSpec,
  type CapabilitiesConfig,
  type HostSpec,
  type NodeDef,
  type OrreryConfig,
  type PromptTemplate,
  type RunOverrides,
  type SecretsConfig,
  type SignalExtractor,
  type WorkflowDefinition,
  type Workspace,
} from "@orrery/core";
import {
  builtinExecutors,
  NodeExecutorRegistry,
  type HumanInputPort,
  type HumanInputQuery,
  type NodeExecutor,
  type PlanDefaults,
  type PluginRestorationRecord,
  type WorkspaceProvider,
} from "@orrery/engine";
import { loadPluginRuntime } from "../plugin-loading.js";
import type { InstalledPluginRelease } from "../plugin-release.js";
import { changesOf, hostChanged, refuseFromNow } from "./changes.js";
import { Steps, type StepView } from "./context.js";
import { serveHosts } from "./hosts.js";
import { LifecycleHost, type RegisteredLifecycle } from "./lifecycle.js";
import { planClient } from "./plan.js";
import { daemonLogger, notSupported, type DaemonLink, type ServedCall } from "./rpc.js";

/** What the daemon starts with, before a plugin has changed any of it. */
interface StartParams {
  config: OrreryConfig;
  configDir: string;
  /** Whether plugins get `api.lifecycle` (the experimental flag `hooks`). */
  lifecycle: boolean;
  /** The loaded definitions, in registry order. */
  workflows: WorkflowDefinition[];
  templates: PromptTemplate[];
  /** The node types the daemon has executors for, in registry order. */
  executors: string[];
  planDefaults: PlanDefaults;
  /** The pinned release the plugins must be from, in a composition that names one. */
  installedRelease?: InstalledPluginRelease;
}

/** The answer to `start`: what the plugins changed, in the order they did, for the daemon to do the same. */
interface Registered {
  /** Every node type the plugins registered or replaced, a changed built-in too, in registry order. */
  executors: RegisteredExecutor[];
  /** New, replaced or changed, as in `agents`. */
  templates: PromptTemplate[];
  workflows: WorkflowDefinition[];
  agents: {
    hosts: { id: string; spec: HostSpec; execStatus: boolean; deliversSecrets: boolean }[];
    agents: AgentSpec[];
    roles: Record<string, string>;
    capabilities?: { catalog: CapabilitiesConfig; baseDir: string | undefined };
    secrets?: SecretsConfig;
  };
  humanInput?: { recordsAnswer: boolean };
  workspaceProvider?: { name: string } & Record<(typeof OPTIONAL_WORKSPACE_METHODS)[number], boolean>;
  /** How many: their ids count from 0. */
  signalExtractors: number;
  lifecycle: RegisteredLifecycle[];
  /** From here on as in `PluginRuntime`. */
  bootstrapBound: boolean;
  unsupportedRestoration: boolean;
  pluginRestoration: PluginRestorationRecord[] | undefined;
  runtimeFingerprint: string | undefined;
}

interface RegisteredExecutor {
  /** Names it in calls to this process. */
  executor: number;
  type: string;
  validates: boolean;
}

/** The registries of a run whose generation is not the one the daemon started with. */
interface RunRegistries {
  agents: AgentSpec[];
  roles: Record<string, string>;
  workflows: WorkflowDefinition[];
  templates: PromptTemplate[];
}

const OPTIONAL_WORKSPACE_METHODS = ["checkRef", "forkWorkspace", "validate", "release"] as const;

/** Answer the daemon's `start`, once, and everything that follows from it. */
export function servePlugins(link: DaemonLink): void {
  link.answer("start", (params: StartParams) => start(link, params));
}

async function start(link: DaemonLink, params: StartParams): Promise<Registered> {
  const { config, configDir } = params;
  // The experimental features the daemon runs with, for what asks `featureEnabled` here.
  setProcessOptIns(experimentalOptIns(config));
  const logger = daemonLogger(link);
  const steps = new Steps(link);
  const agents = AgentRegistry.fromConfig(config, { configDir: resolve(configDir) });
  const templates = registryOf(new TemplateRegistry(), params.templates);
  const workflows = registryOf(new WorkflowRegistry(), params.workflows);
  const plan = planClient(link, params.planDefaults, logger.child({ component: "plan" }));
  const lifecycle = params.lifecycle ? new LifecycleHost(link) : undefined;
  let humanInput: HumanInputPort | undefined;
  let workspaceProvider: WorkspaceProvider | undefined;
  let started = false;
  const whileStarting = (what: string) => {
    if (started) throw notSupported(`${what} after the daemon has started`);
  };

  const own = builtinExecutors();
  const executors = registryOf(
    new NodeExecutorRegistry(),
    // The TypeScript's own checks of a node, and the daemon's own executor behind them.
    params.executors.map((type) => ({ ...own.get(type), type, execute: steps.builtin(type) }) as NodeExecutor),
  );

  const changedExecutors = changesOf(() => executors.types().map((type) => [type, executors.get(type)!]));
  const changedTemplates = changesOf(() => templates.list().map((template) => [template.id, template]));
  const changedWorkflows = changesOf(() => workflows.list().map((workflow) => [workflow.id, workflow]));
  const changedHosts = changesOf(() => agents.listHosts().map((host) => [host.id, host]), hostChanged);
  const changedAgents = changesOf(() => agents.listAgents().map((agent) => [agent.id, agent]));
  const roles = agents.listRoles();
  const capabilities = JSON.stringify(agents.capabilities());
  const secrets = JSON.stringify(agents.secrets());

  const runtime = await loadPluginRuntime({
    config,
    configDir,
    api: {
      ...(lifecycle ? { lifecycle: lifecycle.api } : {}),
      executors,
      templates,
      workflows,
      agents,
      plan: plan.service,
      setHumanInput: (port) => {
        whileStarting("api.setHumanInput");
        humanInput = port;
      },
      setWorkspaceProvider: (provider) => {
        whileStarting("api.setWorkspaceProvider");
        workspaceProvider = provider;
      },
    },
    lifecycle: lifecycle?.registry,
    logger,
    installedPluginRelease: params.installedRelease,
  });

  started = true;
  plan.seal();
  refuseFromNow(executors, "api.executors", ["register"]);
  sealRegistries({ templates, workflows, agents }, "api");

  // By number, those of `start` and those of every `restore`: a run keeps the executors it began with.
  const served: NodeExecutor[] = [];
  const serve = (executor: NodeExecutor): RegisteredExecutor => ({
    executor: served.push(executor) - 1,
    type: executor.type,
    validates: typeof executor.validate === "function",
  });
  serveExecutors(link, steps, served, (view) => {
    const now = view.registries ? registriesOf(view.registries, agents) : { agents, templates, workflows };
    return { ...now, agents: now.agents.withOverrides(view.overrides), plan: plan.service, humanInput };
  });
  link.answer("restore", async ({ records }: { records?: unknown }) => {
    const restored = await runtime.restoreExecutors(records);
    const types = (records as PluginRestorationRecord[]).flatMap((record) => record.executors);
    return { executors: types.map((type) => serve(restored.get(type)!)) };
  });
  serveHosts(link, (id) => agents.host(id));
  if (humanInput) serveHumanInput(link, humanInput);
  if (workspaceProvider) serveWorkspaces(link, workspaceProvider);
  link.answerNow(
    "signals.extract",
    ({ extractor, artifact }: { extractor: number; artifact: Parameters<SignalExtractor>[0] }) =>
      plan.extractors[extractor]!(artifact),
  );

  return {
    executors: changedExecutors().map(serve),
    templates: changedTemplates(),
    workflows: changedWorkflows(),
    agents: {
      hosts: changedHosts().map((host) => ({
        id: host.id,
        spec: host.spec,
        execStatus: typeof host.execStatus === "function",
        deliversSecrets: host.deliversSecrets === true,
      })),
      agents: changedAgents(),
      roles: Object.fromEntries(Object.entries(agents.listRoles()).filter(([role, id]) => roles[role] !== id)),
      ...(JSON.stringify(agents.capabilities()) === capabilities ? {} : { capabilities: agents.capabilities() }),
      ...(JSON.stringify(agents.secrets()) === secrets ? {} : { secrets: agents.secrets() }),
    },
    ...(humanInput ? { humanInput: { recordsAnswer: typeof humanInput.recordsAnswer === "function" } } : {}),
    ...(workspaceProvider ? { workspaceProvider: describeProvider(workspaceProvider) } : {}),
    signalExtractors: plan.extractors.length,
    lifecycle: lifecycle?.report() ?? [],
    bootstrapBound: runtime.bootstrapBound,
    unsupportedRestoration: runtime.unsupportedRestoration,
    pluginRestoration: runtime.restoration,
    runtimeFingerprint: runtime.fingerprint,
  };
}

function registryOf<T, R extends { register(item: T): unknown }>(registry: R, items: readonly T[]): R {
  for (const item of items) registry.register(item);
  return registry;
}

type Registries = { agents: AgentRegistry; templates: TemplateRegistry; workflows: WorkflowRegistry };

/** The daemon has registries of its own, which a later change of these would not reach. */
function sealRegistries(registries: Registries, owner: string): Registries {
  refuseFromNow(registries.templates, `${owner}.templates`, ["register", "registerSource"]);
  refuseFromNow(registries.workflows, `${owner}.workflows`, ["register"]);
  refuseFromNow(registries.agents, `${owner}.agents`, [
    "addHost",
    "addAgent",
    "mapRole",
    "setCapabilities",
    "setSecrets",
  ]);
  return registries;
}

/** What a run of another generation uses, on the hosts of `booted`. */
function registriesOf(from: RunRegistries, booted: AgentRegistry): Registries {
  const agents = new AgentRegistry();
  const { catalog, baseDir } = booted.capabilities();
  agents.setCapabilities(catalog, baseDir).setSecrets(booted.secrets());
  for (const host of booted.listHosts()) agents.addHost(host);
  for (const agent of from.agents) agents.addAgent(agent);
  for (const [role, id] of Object.entries(from.roles)) agents.mapRole(role, id);
  const templates = registryOf(new TemplateRegistry(), from.templates);
  const workflows = registryOf(new WorkflowRegistry(), from.workflows);
  return sealRegistries({ agents, templates, workflows }, "ctx");
}

type ExecutedStep = StepView & { overrides?: RunOverrides; registries?: RunRegistries };

function serveExecutors(
  link: DaemonLink,
  steps: Steps,
  executors: readonly NodeExecutor[],
  surroundings: (step: ExecutedStep) => Parameters<Steps["context"]>[1],
): void {
  link.answerNow("executor.validate", ({ executor, node }: { executor: number; node: NodeDef }) =>
    executors[executor]!.validate?.(node),
  );
  link.answer("executor.execute", async ({ executor, step }: { executor: number; step: ExecutedStep }, { signal }) =>
    executors[executor]!.execute(steps.context(step, surroundings(step), signal)),
  );
}

function serveHumanInput(link: DaemonLink, port: HumanInputPort): void {
  type Asked = { query: HumanInputQuery; takesNote?: boolean };
  /** The query as the port knows it: with a signal, and telling the daemon at once of a note with the answer. */
  const live = ({ query, takesNote }: Asked, { id: call, signal }: ServedCall): HumanInputQuery => {
    let { answerNote } = query;
    return Object.defineProperty(
      { ...query, signal, ...(takesNote && { onNote: (note: string) => link.notify("query.note", { call, note }) }) },
      "answerNote",
      {
        enumerable: true,
        configurable: true,
        get: () => answerNote,
        set: (note: string) => {
          answerNote = note;
          link.notify("query.answerNote", { call, note });
        },
      },
    );
  };
  link.answer("humanInput.ask", async (asked: Asked, call) => port.ask(live(asked, call)));
  link.answerNow("humanInput.recordsAnswer", (asked: Asked, call) => port.recordsAnswer?.(live(asked, call)) ?? false);
}

function describeProvider(provider: WorkspaceProvider): NonNullable<Registered["workspaceProvider"]> {
  const has = OPTIONAL_WORKSPACE_METHODS.map((method) => [method, typeof provider[method] === "function"]);
  return {
    name: provider.name,
    ...(Object.fromEntries(has) as Record<(typeof OPTIONAL_WORKSPACE_METHODS)[number], boolean>),
  };
}

function serveWorkspaces(link: DaemonLink, provider: WorkspaceProvider): void {
  type Provider = Required<WorkspaceProvider>;
  // The daemon asks only for the methods it was told of.
  const all = provider as Provider;
  link.answer("workspace.provision", async (p: { input: Parameters<Provider["provision"]>[0] }) =>
    all.provision(p.input),
  );
  link.answer("workspace.forkWorkspace", async (p: { input: Parameters<Provider["forkWorkspace"]>[0] }) =>
    all.forkWorkspace(p.input),
  );
  link.answer("workspace.checkRef", async (p: { ref: string; allowed?: Parameters<Provider["checkRef"]>[1] }) =>
    all.checkRef(p.ref, p.allowed),
  );
  link.answer("workspace.validate", async (p: { workspace: Workspace }) => all.validate(p.workspace));
  link.answer("workspace.release", async (p: { workspace: Workspace }) => all.release(p.workspace));
}
