/**
 * CLI command implementations. Each command receives parsed positionals and
 * flags and an output sink; `main.ts` handles argument parsing and errors.
 */
import { funnelWarning, tailnetIngressRequest } from "./tailnet-ingress.js";
import {
  DASHBOARD_SIGN_IN_HINTS,
  dashboardAddresses,
  serveDashboardOption,
  writeDashboardStatus,
} from "../dashboard.js";
import { incubatingHelp } from "../incubating-help.js";
import { dashboardCommand } from "./dashboard.js";
import { proxySocketRequest, startNamespacePreflight } from "./proxy-socket.js";
import { assertNoUnownedFirstRunMutation } from "@orrery/protocol/first-run-fence";
import { firstRunRequiresExplicitContinuationRecovery } from "../first-run-recovery-fence.js";
import { continuationRecoveryLog } from "../continuation-recovery-log.js";
import {
  assertClosedUpdateCommand,
  isClosedUpdateBootstrap,
  configuredUpdateAdmissionOpen,
  configuredUpdateExistingWorkOpen,
  closedUpdateStartupReceipt,
} from "../update-bootstrap.js";
import { TRIGGERS_HELP, TRIGGERS_USAGE, triggersCommand } from "./triggers.js";
import { mcpCommand } from "./mcp.js";
import {
  AdmissionRetryModel,
  ContinuationAdmissionModel,
  DAEMON_OWNER_PERSON,
  OperatorCommandModel,
  memoryPeople,
  neverAttached,
  type PushProvider,
} from "@orrery/daemon";
import { admissionRetryOptions } from "./admission-retry.js";

import { admissionsCommand } from "./admissions.js";
import { revisionsCommand } from "./revisions.js";
import {
  FileContinuationLocatorStore,
  FileFeedbackBindingStore,
  JsonlCoordinatorJournal,
  JsonlExperimentJournal,
  UsageLedger,
  jsonlIntakeJournal,
  ProtectedIntakePayloadStore,
  workspaceIdentity,
} from "@orrery/store";
import { daemonMemoryHome } from "../memory-home.js";
import { feedbackControl } from "../feedback-control.js";
import { startFeedbackTriggers } from "../feedback-pipeline.js";
import { feedbackReads } from "../feedback-reads.js";
import { workspaceProfileCheck } from "../feedback-profile.js";
import { daemonHookTrust } from "../hook-trust-serve.js";
import { serveHookDispatch } from "../hook-dispatch-serve.js";
import { publishDaemonLifecycle } from "../hook-daemon-records.js";
import {
  localSubmissionAuthority,
  localDirectAdmissionAuthority,
  authorityForNewLocalIntent,
} from "../local-submission-authority.js";
import { claudeLaunchesDir, releaseAssets } from "../bootstrap.js";

import { access, mkdtemp, writeFile, mkdir, rm } from "node:fs/promises";
import { fileURLToPath } from "node:url";
import { hostname, tmpdir } from "node:os";
import { isAbsolute, join, resolve as resolvePath } from "node:path";
import {
  agentProfileFindings,
  openAcpSession,
  permissionPolicyPath,
  probeAgentSandbox,
  withProviderGuards,
} from "@orrery/agents";
import {
  AgentModel,
  Authorizer,
  ConfigModel,
  ControlModel,
  PlanControlModel,
  ReadModel,
  delegatedWorkspaces,
  remoteReach,
  Snapshots,
  workspaceCopiesDir,
  answerAndResume,
  startDaemon,
  startDelegationCleanup,
  createDaemonIdentity,
  daemonHostResourceSource,
  daemonExecutionRuntime,
  bootstrapLocalOwner,
  openAuthDirectory,
  DeviceRegistry,
  DEVICES_FILE,
  DEVICE_PUSH_FILE,
  configuredPushProvider,
  orchestratorResolver,
  credentialCapabilityUse,
  credentialSecretUse,
  credentialPeerAuthority,
  loopbackPeerAuthority,
  peerTokenLifecycle,
  sessionTokenAudit,
  SessionTokenStore,
  peerAuditSink,
  peerLiveAuditSink,
  peerShimLauncher,
  peersToolset,
  judgeAgents,
  plainRuleJudgeSource,
  inspectJudgeBudget,
  existingJudgeBudget,
  withPlainRuleJudge,
  loopbackCapabilityUse,
  loopbackSecretUse,
  LOCAL_PRINCIPAL,
  LOCAL_OWNER,
  validateDeployment,
  WorkflowInputsModel,
  orchestratorDefinitionResolver,
  DEFAULT_PURPOSE,
  issuingPrincipal,
} from "@orrery/daemon";
import {
  AGENTS_LIST_METHOD,
  AGENTS_PING_METHOD,
  AGENT_METHODS,
  CONTROL_METHODS,
  HELLO_METHOD,
  PLAN_READ_METHODS,
  PROTOCOL_VERSION,
  helloOffer,
  READ_METHODS,
  SUBSCRIPTION_METHODS,
  AgentsPingResultSchema,
  formatProtocolVersion,
  isProtocolFault,
} from "@orrery/protocol";
import { cliCommand } from "../cli-command.js";
import { runRustDaemon, rustDaemonBinary } from "../rust-daemon.js";
import { portGivenUp, takeLauncher, takeOwner, watchLauncher, watchOwner } from "../launcher-watch.js";
import { launchDeployment } from "../managed-deployment.js";
import {
  succeeded,
  toMermaid,
  validateWorkflow,
  hookLoadIssues,
  parseWorkflow,
  loadTemplates,
  loadWorkflows,
  OrreryError,
  repoIdentity,
  MEMORY_BRIEF_BUDGET_TOKENS,
  featureEnabled,
  oneOffWorkflowsEnabled,
  featureTurnOn,
  EVALS_FLAG,
  TRACKERS_FLAG,
  USAGE_LEDGER_FLAG,
  setProcessOptIns,
  type OrreryConfig,
  type RunState,
  consoleLogger,
  PEER_COLLABORATION_FLAG,
} from "@orrery/core";
import { readFile } from "node:fs/promises";
import { stringify as stringifyYaml } from "yaml";
import {
  PausingHumanInput,
  PlanService,
  bindMemoryConsolidation,
  consolidationPlace,
  consolidationSettings,
  narrowerPromotion,
  createMemoryService,
  MemoryConsolidator,
  briefScope,
  type MemorySearchRun,
  configuredGenerationSecrets,
  autoHumanInput,
  builtinExecutors,
  capabilityChecker,
  createRevisionRuntime,
  createRevisionInputServices,
  readAdmissionExecutionStatus,
  createPeerRuntime,
  directRunPeerRefusal,
} from "@orrery/engine";
import { AgentRegistry, stopLeftClaudeCode } from "@orrery/agents";
import { RequestSubmissionModel } from "@orrery/daemon";
import { serveAcpFacade, inspectKeplerTask } from "@orrery/integrations";
import { memoryStores } from "@orrery/store";
import { scriptedAgentSpec } from "@orrery/testing";
import type { InstalledPluginRelease } from "../plugin-release.js";
import {
  bootstrap,
  loadConfig,
  loadPlugins,
  configuredSecretFiles,
  orreryProtectedPaths,
  savedDashboardMembers,
  workspaceOptIns,
  type OrreryApp,
} from "../bootstrap.js";
import { formatEvent, formatPaused, formatPendingInput, formatRunState, stepAgents } from "../format.js";
import { daemonCall, DaemonRedirectError, isAuthenticationFailure } from "../daemon-client.js";
import { parseVars, workflowGuards } from "./launch-options.js";
import { authCommand } from "./auth.js";
import { remoteCommand } from "./remote.js";
import { claimsCommand } from "./claims.js";
import { leasesCommand } from "./leases.js";
import { diagnosticsCommand } from "./diagnostics.js";
import { recoveryCommand } from "./recovery.js";
import { storeCommand } from "./store.js";
import { judgeCommand } from "./judge.js";
import { planCommand } from "./plan.js";
import { MEMORY_HELP, MEMORY_USAGE, memoryCommand } from "./memory.js";
import { DEVICES_HELP, DEVICES_USAGE, devicesCommand } from "./devices.js";
import { PEERS_HELP, PEERS_USAGE, peersCommand } from "./peers.js";
import { COORDINATOR_HELP, COORDINATOR_USAGE, coordinatorCommand } from "./coordinator.js";
import { EVAL_HELP, EVAL_USAGE, evalCommand } from "./eval.js";
import { TRACKERS_HELP, TRACKERS_USAGE, trackersCommand } from "./trackers.js";
import { USAGE_HELP, USAGE_USAGE, usageCommand } from "./usage.js";
import { UI_HELP, UI_USAGE, uiCommand } from "./ui.js";
import { HOOKS_HELP, HOOKS_USAGE, hooksCommand } from "./hooks.js";
import { requireTemplatePack, selectionOverrides } from "./selection.js";

import { readOrreryVersion } from "../version.js";
export const ORRERY_VERSION = readOrreryVersion();

export interface CommandContext {
  cwd: string;
  configPath?: string | undefined;
  flags: Record<string, string | boolean | string[] | undefined>;
  positionals: string[];
  out: (line: string) => void;
  err: (line: string) => void;
}

/** Print the final state of a followed run and turn it into an exit code: 0 success, 2 failed/rejected, 3 paused at a human gate. */
export async function finish(app: OrreryApp, ctx: CommandContext, state: RunState): Promise<number> {
  ctx.out(formatRunState(state));
  if (state.run.status === "paused") {
    ctx.out("");
    ctx.out(formatPaused(state.run.id, await app.orchestrator.pendingInputs(state.run.id)));
    return 3;
  }
  return succeeded(state) ? 0 : 2;
}

export function attachEventPrinter(app: OrreryApp, ctx: CommandContext, quiet: boolean): () => void {
  if (quiet) return () => {};
  return app.orchestrator.subscribe((e) => ctx.err(formatEvent(e)));
}

/** Where `orrery serve` is expected to be listening: the same defaults `serve` binds to. */
export function daemonAddress(ctx: CommandContext): string {
  if (process.env.ORRERY_DAEMON_URL && ctx.flags.host === undefined && ctx.flags.port === undefined)
    return process.env.ORRERY_DAEMON_URL;
  const host = (ctx.flags.host as string | undefined) ?? "127.0.0.1";
  const port = ctx.flags.port === undefined ? 6722 : Number(ctx.flags.port);
  return `http://${host.includes(":") && !host.startsWith("[") ? `[${host}]` : host}:${port}`;
}

/** The daemon was named (`--host`, `--port`, `ORRERY_DAEMON_URL`) rather than the default local one. */
export function daemonNamed(ctx: CommandContext): boolean {
  return ctx.flags.host !== undefined || ctx.flags.port !== undefined || process.env.ORRERY_DAEMON_URL !== undefined;
}

/**
 * `agents.ping` against a daemon, or `undefined` when none answers. An answered handshake
 * with ping omitted is not permission to run locally: auth filters its method inventory.
 */
async function pingViaDaemon(
  ctx: CommandContext,
  url: string,
  agentId: string,
  cwd: string | undefined,
): Promise<{ ok: boolean; line: string } | undefined> {
  let hello: unknown;
  try {
    hello = await daemonCall(ctx, url, HELLO_METHOD, {
      client: `orrery/${ORRERY_VERSION}`,
      // The client offer (#880), not this build's daemon version: a shipped daemon on an
      // earlier minor of the same major refuses a newer-minor offer.
      ...helloOffer(),
    });
  } catch (e) {
    if (
      e instanceof DaemonRedirectError ||
      isAuthenticationFailure(e) ||
      (e instanceof OrreryError && e.code === "CONFIG_INVALID")
    )
      throw e;
    // A daemon that refuses the handshake - an older protocol, most likely - is a daemon
    // this CLI cannot use. Falling back to the in-process handshake is strictly better than
    // failing: the person asked whether an agent answers, not whether a daemon is current.
    return undefined;
  }
  if (!hello) return undefined;
  const methods = (hello as { methods?: string[] }).methods ?? [];
  if (!methods.includes(AGENTS_PING_METHOD))
    throw new OrreryError("NOT_SUPPORTED", "the daemon does not offer agents.ping to this client");
  const result = AgentsPingResultSchema.safeParse(
    await daemonCall(ctx, url, AGENTS_PING_METHOD, { agentId, ...(cwd ? { cwd } : {}) }),
  );
  if (!result.success) return undefined;
  const { agent, ok, roundTripMs, error } = result.data;
  return {
    ok,
    line: ok
      ? `OK ${agent.id} on ${agent.hostId}: ACP handshake in ${roundTripMs ?? 0}ms, recorded by the daemon at ${url} (state ${agent.state})`
      : `FAIL ${agent.id} on ${agent.hostId}: ${error?.message ?? "handshake failed"}, recorded by the daemon at ${url} (state ${agent.state})`,
  };
}

/**
 * Model ids a running daemon has discovered per agent, from `agents.list`, or `undefined`
 * when no daemon answers. An agent is in the map only when its view carries a `models` list;
 * the rest have not been probed.
 */
async function discoveredModels(ctx: CommandContext, url: string): Promise<Map<string, string[]> | undefined> {
  let hello: unknown;
  try {
    hello = await daemonCall(ctx, url, HELLO_METHOD, {
      client: `orrery/${ORRERY_VERSION}`,
      // The client offer (#880), not this build's daemon version: a shipped daemon on an
      // earlier minor of the same major refuses a newer-minor offer.
      ...helloOffer(),
    });
  } catch (e) {
    if (
      e instanceof DaemonRedirectError ||
      isAuthenticationFailure(e) ||
      (e instanceof OrreryError && e.code === "CONFIG_INVALID")
    )
      throw e;
    return undefined;
  }
  const methods = (hello as { methods?: string[] } | undefined)?.methods ?? [];
  if (!methods.includes(AGENTS_LIST_METHOD)) return undefined;
  let result: unknown;
  try {
    result = await daemonCall(ctx, url, AGENTS_LIST_METHOD, {});
  } catch (e) {
    if (
      e instanceof DaemonRedirectError ||
      isAuthenticationFailure(e) ||
      (e instanceof OrreryError && e.code === "CONFIG_INVALID")
    )
      throw e;
    return undefined;
  }
  const agents = (result as { agents?: unknown } | undefined)?.agents;
  if (!Array.isArray(agents)) return undefined;
  const map = new Map<string, string[]>();
  for (const a of agents as { id?: unknown; models?: unknown }[]) {
    if (typeof a.id !== "string" || !Array.isArray(a.models)) continue;
    map.set(
      a.id,
      (a.models as unknown[]).flatMap((m) =>
        typeof m === "string"
          ? [m]
          : m && typeof (m as { id?: unknown }).id === "string"
            ? [(m as { id: string }).id]
            : [],
      ),
    );
  }
  return map;
}

interface Command {
  help: string;
  usage?: string;
  run: (ctx: CommandContext) => Promise<number>;
}
/**
 * The folder with the `workflows/` and `templates/` that `orrery demo` runs. A managed release names
 * its own in ORRERY_RELEASE: the prebuilt server bundle is one file at the release root, so no path
 * relative to the module of the source reaches them (#876). The desktop app has them under
 * `starters/`, beside the folder its bundle is in (#2687).
 */
export async function demoAssets(
  here = fileURLToPath(new URL(".", import.meta.url)),
  release = process.env.ORRERY_RELEASE,
): Promise<string> {
  const places = release
    ? [resolvePath(release)]
    : // commands/ -> (src|dist) -> cli -> packages -> repo root.
      [join(here, "..", "..", "..", ".."), join(here, "..", "starters"), here];
  for (const place of places)
    if (
      await access(join(place, "workflows", "program.yaml")).then(
        () => true,
        () => false,
      )
    )
      return place;
  throw new OrreryError(
    "NOT_SUPPORTED",
    "orrery demo needs Orrery's own workflows, and this install does not have them.",
  );
}

export const commands: Record<string, Command> = {
  mcp: {
    help:
      "mcp [--endpoint <url>] [--token-env <name>]" +
      incubatingHelp("peer-collaboration", " [--toolset operator|peers]") +
      "  Serve the daemon's tools to an MCP client over stdio.",
    usage:
      "Connects to a running daemon with a credential you supply; it does not start a daemon.\n--endpoint <url> (or ORRERY_DAEMON_URL) selects the daemon; --token-env <name> names the environment variable holding the credential (default ORRERY_MCP_TOKEN).\n" +
      incubatingHelp(
        "peer-collaboration",
        "--toolset peers (experimental peer-collaboration) is the one Orrery starts beside an agent session itself: it takes a session token from ORRERY_SESSION_TOKEN or ORRERY_SESSION_TOKEN_FD, reaches only a loopback daemon, and serves that session's peer tools.\n",
      ),
    async run(ctx) {
      const ended = new Promise<void>((resolve) => process.stdin.once("end", resolve));
      // The operator tools follow the experimental flags this workspace turns on (`coordinator`,
      // #1908). Never for the peers toolset, which Orrery starts in an agent's own worktree.
      if (ctx.flags.toolset === undefined || ctx.flags.toolset === "operator")
        setProcessOptIns(await workspaceOptIns(ctx.cwd, ctx.configPath));
      const handle = await mcpCommand({
        ...(typeof ctx.flags.endpoint === "string" ? { endpoint: ctx.flags.endpoint } : {}),
        ...(typeof ctx.flags["token-env"] === "string" ? { tokenEnv: ctx.flags["token-env"] } : {}),
        ...(typeof ctx.flags.toolset === "string" ? { toolset: ctx.flags.toolset } : {}),
      });
      await ended;
      await handle.close();
      return 0;
    },
  },
  auth: {
    help: "auth [issue <principal>|list|rotate <credentialId>|revoke <credentialId>]  Manage this workspace's daemon credentials.",
    usage:
      "issue defaults to --preset client (owner, operator, viewer also supported" +
      incubatingHelp(
        "coordinator-remote",
        "; coordinator with the incubating coordinator-remote flag: read runs, artifacts, workflows, plans and agents, nothing else (read-only for now: no start, control or answer), for another workspace's coordinator",
      ) +
      "; --permission may only narrow it; dashboard, the viewer plus host telemetry, with the experimental daemon-dashboard flag).\n--workflow-scope id may be repeated; --runs-scope all|owned selects run scope.\n--plan-scope id-or-key (repeatable) limits the plan methods to those plans and adds plan.read and plan.write; it fits the client preset, since a plan-scoped credential holds no other workspace-wide grant.\n--secret id@host (repeatable) or --secret '*' grants use of secret references and adds secrets.use; the owner preset grants '*'.\n--mcp-server id@host and --skill id (repeatable) let the credential's runs be given those catalog MCP servers (on that host) and skills, and add capabilities.use; '*' alone grants every one; the owner preset grants '*'.\n--judge-disclosure lets the credential's runs send action evidence to the plain-rule judge configured now under review.plainRules.judge (that destination and provider only; never in a preset).\n--judge-disclosure-kind edits|mcp-calls|commands (repeatable, with --judge-disclosure) also lets the judge see that experimental kind, each its own grant.\n" +
      incubatingHelp(
        "peer-collaboration",
        "--peers (experimental, flag peer-collaboration) lets the credential's runs collaborate as peers and adds peers.use; the owner preset grants it while the flag is on.\n",
      ) +
      "--label text names a credential; --expires-at ISO sets an expiry for issue or rotate.\n--json prints structured results. Only issue and rotate print a token, once. Restart serve to rotate its local bootstrap credential.\nLocal clients use ORRERY_DAEMON_TOKEN, ORRERY_DAEMON_TOKEN_FILE, or auth/local-client.token beside the workspace config.\n",
    run: authCommand,
  },
  remote: {
    help: "remote add [user@]host | remote enroll <id>  Make a Linux machine a managed Orrery server over SSH, in one step; or enroll a configured remote daemon for delegated steps.",
    usage:
      "add: --ssh-port N and --identity FILE choose how to reach it; --port N is the daemon's port there (default 6722).\nThe server's host key is pinned on first use under ~/.config/orrery/known_hosts. Re-running verifies and repairs.\nIt refuses a machine with an Orrery installation it did not make. --json prints the typed result.\nenroll: trusts a host key only if it is already pinned in auth/remotes/<id>.known_hosts (.jump for the jump host) or matches a fingerprint you give: --host-key SHA256:... (and --jump-host-key), as ssh-keygen -l prints it on that machine. It refuses an unverified host before sending anything.\nIt then pins the keys, checks the credential in auth/remotes/<id>.token (with no such file, or with --issue, the remote's orrery CLI first issues one over the same ssh: a client credential scoped to the workflows this config's agents delegate there, saved 0600; one it issued before is revoked), and records the route, workspace and principal in auth/remotes/<id>.json. Delegated steps go only to an enrolled remote, over that route and those keys, with that credential. Enroll again after replacing the credential or changing the remote's route.\n" +
      incubatingHelp(
        "coordinator-remote",
        "enroll --coordinator (the experimental coordinator flag, and the incubating coordinator-remote flag here and on the remote): the remote issues this workspace's coordinator its own coordinator-preset credential over the same pinned ssh, kept in auth/remotes/<id>.coordinator.json and its own token file; delegation's enrollment is not touched. --issue replaces it.\nunenroll <id> --coordinator: removes that enrollment and revokes its credential on the remote (or lists it as pending until it can); delegation's enrollment is not touched.\n",
      ) +
      "enroll --dashboard (with the experimental daemon-dashboard flag): enrolls the remote as a member this daemon reads for its dashboard. The remote issues a separate, read-only credential (the dashboard preset) over the same verified ssh, saved 0600 in auth/remotes/<id>.dashboard.<credential id>.token and recorded in auth/remotes/<id>.dashboard.json. It never touches the delegation enrollment, and either credential is revoked without the other. It expires after 90 days, or at --expires-at <date>; enrolling again within 30 days of the expiry renews it, and --issue replaces it at once.\n--json prints the enrollment record.\n",
    run: (ctx) => remoteCommand(ctx),
  },

  validate: {
    help: "validate [files...] [--template-pack name]  Validate workflow definitions (defaults to those in orrery.config.yaml); with a template pack, report which templates it overrides and which it inherits.",
    async run(ctx) {
      let loaded: Awaited<ReturnType<typeof loadConfig>>;
      try {
        loaded = await loadConfig(ctx.cwd, ctx.configPath);
      } catch (error) {
        // An invalid configuration is reported issue by issue, each by its path (#1933).
        const issues = (error as OrreryError).details?.issues;
        if (!(error instanceof OrreryError) || error.code !== "CONFIG_INVALID" || !Array.isArray(issues)) throw error;
        ctx.out("FAIL configuration");
        for (const issue of issues as { path: string; message: string }[])
          ctx.out(`     error   ${issue.path}: ${issue.message}`);
        return 1;
      }
      const { config, configDir } = loaded;
      const assets = await releaseAssets(config);
      const templates = await loadTemplates(assets.templates, configDir);
      const files = ctx.positionals;
      const workflows = files.length
        ? await loadWorkflows(
            files.map((f) => (isAbsolute(f) ? f : join(ctx.cwd, f))),
            configDir,
          )
        : await loadWorkflows(assets.workflows, configDir);
      // Explicit files are the validation targets. Plugins may add workflows to the registry
      // so references resolve, but those additions must not change which files were requested.
      const selectedWorkflows = files.length ? workflows.list() : undefined;
      // The plugins are loaded for their node validators (#308): a `custom:*` node's fields are
      // checked here, by the executor that will run it, rather than when a run reaches it. The
      // stores are in memory because nothing runs; the config's agents are what a plugin's
      // `register` may consult. With no file arguments this command checks the config's own
      // workflow list, which is what `serve` refuses to start with (#1739), so it resolves agent
      // selectors and node capabilities against the config's agents exactly as bootstrap does.
      // Explicit files are validated against their own selectors only, and say so.
      const executors = builtinExecutors();
      const agents = AgentRegistry.fromConfig(config, { configDir: resolvePath(configDir) });
      await loadPlugins(
        config,
        configDir,
        {
          executors,
          templates,
          workflows,
          agents,
          plan: new PlanService({ stores: memoryStores() }),
          setHumanInput() {},
          setWorkspaceProvider() {},
        },
        consoleLogger((ctx.flags["log-level"] as never) ?? "warn"),
      );
      const definitions = selectedWorkflows ?? workflows.list();
      let failed = 0;
      for (const def of definitions) {
        const r = validateWorkflow(def, {
          hasTemplate: (id) => templates.has(id),
          hasWorkflow: (id) => workflows.has(id),
          ...(files.length
            ? {}
            : { hasAgent: (s) => agents.canResolve(s), checkCapabilities: capabilityChecker(agents) }),
          validateCustomNode: (n) => executors.validateNode(n),
        });
        ctx.out(
          `${r.ok ? "OK  " : "FAIL"} ${def.id} (${Object.keys(def.nodes).length} nodes, ${def.edges.length} edges)`,
        );
        for (const e of r.errors) ctx.out(`     error   ${e.path}: ${e.message}`);
        for (const w of r.warnings) ctx.out(`     warning ${w.path}: ${w.message}`);
        if (!r.ok) failed++;
        if (ctx.flags.mermaid) ctx.out("\n" + toMermaid(def, def.name) + "\n");
      }
      // Hooks (#1933): secret references across files and program locations.
      const hookIssues = await hookLoadIssues({ config, workflows: definitions, configDir: resolvePath(configDir) });
      if (hookIssues.length) {
        ctx.out("FAIL hooks");
        for (const issue of hookIssues) ctx.out(`     error   ${issue.path}: ${issue.message}`);
        failed++;
      }
      if (files.length && definitions.some(usesAgent))
        ctx.err(
          "note: agent selectors were not checked against this config's agents; run `orrery validate` with no files to check what `serve` will start with",
        );
      const pack = ctx.flags["template-pack"] as string | undefined;
      if (pack !== undefined) {
        // Throws TEMPLATE_NOT_FOUND for a pack that overrides nothing (#191).
        const overridden = requireTemplatePack(templates, pack);
        const used = new Set(
          definitions
            .flatMap((def) => Object.values(def.nodes))
            .flatMap((n) => {
              const t = (n as { template?: unknown }).template;
              return typeof t === "string" ? [t] : [];
            }),
        );
        const inherited = [...used].filter((id) => !overridden.includes(id)).sort();
        ctx.out(`template pack ${pack}:`);
        ctx.out(`  overrides ${overridden.join(", ")}`);
        ctx.out(`  inherits  ${inherited.length ? inherited.join(", ") : "nothing the validated workflows use"}`);
      }
      return failed ? 1 : 0;
    },
  },

  graph: {
    help: "graph <workflowId|file>  Print a workflow as a Mermaid flowchart.",
    async run(ctx) {
      const target = ctx.positionals[0];
      if (!target) throw new OrreryError("CONFIG_INVALID", "graph needs a workflow id or file");
      if (target.endsWith(".yaml") || target.endsWith(".yml") || target.endsWith(".json")) {
        const def = parseWorkflow(await readFile(join(ctx.cwd, target), "utf8"), target);
        ctx.out(toMermaid(def, def.name));
        return 0;
      }
      const { config, configDir } = await loadConfig(ctx.cwd, ctx.configPath);
      const def = (await loadWorkflows(config.workflows, configDir)).get(target);
      ctx.out(toMermaid(def, def.name));
      return 0;
    },
  },

  agents: {
    help: "agents [--host addr] [--port n]  List configured hosts, agents, their models and roles.",
    async run(ctx) {
      const { config } = await loadConfig(ctx.cwd, ctx.configPath);
      // Discovered models come from a running daemon only; this command never spawns an agent.
      const discovered = await discoveredModels(ctx, daemonAddress(ctx));
      ctx.out("hosts:");
      for (const h of config.hosts)
        ctx.out(
          `  ${h.id.padEnd(14)} ${h.type}${h.type === "ssh" ? ` ${h.user ? h.user + "@" : ""}${h.host}${h.port ? ":" + h.port : ""}` : ""}`,
        );
      ctx.out("agents:");
      for (const a of config.agents) {
        ctx.out(
          `  ${a.id.padEnd(14)} host=${a.hostId.padEnd(10)} roles=[${a.roles.join(", ")}] ${a.command} ${a.args.join(" ")}`,
        );
        const declared = a.models ?? [];
        ctx.out(
          `    models declared: ${
            declared.length
              ? declared.map((m) => `${m.id}${m.id === a.defaultModel ? " (default)" : ""}`).join(", ")
              : "none"
          }`,
        );
        const found = discovered?.get(a.id);
        ctx.out(`    models discovered: ${found ? found.join(", ") || "none" : "not probed"}`);
        // Settings of the agent's own that let tool calls run without asking Orrery (#705).
        if (a.type === "acp")
          for (const f of agentProfileFindings(a))
            ctx.out(`    ${f.effect === "bypass" ? "runs without asking Orrery" : "outside Orrery"}: ${f.message}`);
      }
      if (Object.keys(config.roles).length)
        ctx.out(
          "roles: " +
            Object.entries(config.roles)
              .map(([r, a]) => `${r}→${a}`)
              .join(", "),
        );
      return 0;
    },
  },

  ping: {
    help: "ping <agentId> [--host addr] [--port n]  Handshake with an agent. A daemon answering on the address does it and records the result, so the Agents surface updates; otherwise this process does it and records nothing.",
    async run(ctx) {
      const id = ctx.positionals[0];
      if (!id) throw new OrreryError("CONFIG_INVALID", "ping needs an agent id");

      // Ask the daemon first, when there is one. Health is held in memory per process
      // (`AgentHealthTracker`), so a handshake here would prove the agent is up and leave
      // the daemon - and every screen reading from it - still saying `unknown`. Going
      // through `agents.ping` puts the result where the surfaces can see it (#225).
      const daemon = daemonAddress(ctx);
      const viaDaemon = await pingViaDaemon(ctx, daemon, id, ctx.flags.cwd as string | undefined);
      if (viaDaemon) {
        ctx.out(viaDaemon.line);
        return viaDaemon.ok ? 0 : 1;
      }

      const app = await bootstrap({
        cwd: ctx.cwd,
        ...(ctx.configPath ? { configPath: ctx.configPath } : {}),
        ephemeral: true,
        logger: consoleLogger("debug"),
      });
      const { agent, host } = app.agents.resolve(id);
      const started = Date.now();
      const session = await withProviderGuards(openAcpSession)({
        host,
        agent,
        cwd:
          (ctx.flags.cwd as string | undefined) ??
          host.spec.workspaceRoot ??
          (host.spec.type === "local" ? ctx.cwd : "/tmp"),
        secrets: app.agents.secrets(),
        logger: app.logger,
      });
      ctx.out(`OK ${agent.id} on ${host.id}: ACP session ${session.acpSessionId} in ${Date.now() - started}ms`);
      // Said plainly, because the difference matters to whoever is looking at a screen: this
      // handshake happened in a process that is about to exit, so nothing durable and
      // nothing any daemon can see has changed (#225).
      ctx.out(`  recorded nothing: no daemon answered on ${daemon}, and agent health lives in the daemon's memory`);
      await session.close();
      return 0;
    },
  },

  run: {
    usage:
      "--var key=value may be repeated; values are parsed as JSON when possible, otherwise kept as strings.\n--var-json key=JSON requires valid JSON and overrides --var for the same key. Quote JSON strings to keep numeric-looking text as a string.\n--workflow-version and --expected-workflow-revision pin the version and revision returned by preflight.\n--agent role=agentId and --model agentId=modelId may be repeated; --model modelId alone when the run uses exactly one agent.\n--template-pack name renders prompts from that template pack.\n--cwd dir selects the run workspace. --quiet suppresses event output.\nExit: 0 success, 2 failure or cancellation, 3 paused for input.\n",
    help: "run <workflowId> [--var k=v]... [--agent role=id]... [--model [agent=]model]... [--cwd dir] [--quiet]  Start a workflow run and follow it until it completes or pauses at a human gate.",
    async run(ctx) {
      const workflowId = ctx.positionals[0];
      if (!workflowId) throw new OrreryError("CONFIG_INVALID", "run needs a workflow id");
      const vars = parseVars(ctx.flags.var as string[] | undefined, ctx.flags["var-json"] as string[] | undefined);
      const app = await bootstrap({ cwd: ctx.cwd, ...(ctx.configPath ? { configPath: ctx.configPath } : {}) });
      const definition = app.workflows.get(workflowId);
      // Peer collaboration (#376) needs a daemon to serve its mailbox: refused here, before anything
      // starts, rather than run with its steps quietly not collaborating. Inert with the flag off.
      if (featureEnabled(PEER_COLLABORATION_FLAG)) {
        const refusal = directRunPeerRefusal(
          workflowId,
          Object.entries(definition.nodes).map(([id, node]) => ({
            id,
            ...(node.type === "agent" && node.collaboration ? { collaboration: node.collaboration } : {}),
          })),
        );
        if (refusal) throw refusal;
      }
      const overrides = selectionOverrides(ctx, {
        agents: app.agents,
        workflows: app.workflows,
        templates: app.templates,
        config: app.config,
        workflowIds: [workflowId],
      });
      const detach = attachEventPrinter(app, ctx, Boolean(ctx.flags.quiet));
      try {
        const workspace = ctx.flags.cwd ? { hostId: "local", cwd: String(ctx.flags.cwd) } : undefined;
        if (app.directAdmissions && !workspace && !overrides) {
          const retry = admissionRetryOptions(ctx.flags["idempotency-key"] as string | undefined);
          if (ctx.flags["idempotency-key"] === undefined) ctx.err(`Retry key: ${retry.idempotencyKey}`);
          const authority = await localDirectAdmissionAuthority(app);
          const response = await app.directAdmissions.admitRun(
            { workflowId, vars, ...workflowGuards(ctx) },
            retry,
            authority,
          );
          if (response.state !== "resolved" || response.result.state !== "accepted")
            throw new OrreryError("RUN_STATE", "Run admission requires reconciliation", { ...response });
          await authority.authorize({ workflowId });
          return await finish(app, ctx, await app.orchestrator.run(response.result.runId));
        }
        if (ctx.flags["idempotency-key"] !== undefined)
          throw new OrreryError(
            "NOT_SUPPORTED",
            "Keyed direct admission does not support explicit workspace or selection overrides",
          );
        const state = await app.orchestrator.startAndRun({
          workflowId,
          vars,
          ...workflowGuards(ctx),
          ...(workspace ? { workspace } : {}),
          ...(overrides ? { overrides } : {}),
        });
        return await finish(app, ctx, state);
      } finally {
        detach();
      }
    },
  },

  admissions: {
    help: "admissions [list|inspect <id>|reconcile <id>]  Check on requests this machine submitted, and finish recording one that was interrupted.",
    usage:
      "list shows the requests submitted from this workspace; inspect <id> shows one.\nreconcile <id> finishes recording an interrupted submission. It never starts the run: continue it with resume.\n",
    run: admissionsCommand,
  },

  revisions: {
    help: "revisions <discover <runId>|inspect|submit|replace>  Inspect or record explicit corrective input through an authenticated daemon.",
    usage:
      "--endpoint <url> (or ORRERY_DAEMON_URL) selects the daemon; --token-env <name> defaults to ORRERY_DAEMON_TOKEN.\ninspect reads a PendingRevisionTarget JSON file; submit reads a RevisionCommand; replace reads a ReplacePendingRevisionCommand via --body-file <file>.\nsubmit and replace require an explicit --idempotency-key retained for that exact intent. No credentials are discovered or saved. Execution continuation is separate.\n",
    run: revisionsCommand,
  },

  submit: {
    help: 'submit "<title>" [--body text | --body-file f] [--var k=v] [--item-workflow id] [--agent role=id]... [--model [agent=]model]...  Submit a request to the program workflow and follow it.',
    async run(ctx) {
      const title = ctx.positionals.join(" ");
      if (!title) throw new OrreryError("CONFIG_INVALID", "submit needs a title");
      const body = ctx.flags["body-file"]
        ? await readFile(String(ctx.flags["body-file"]), "utf8")
        : String(ctx.flags.body ?? "");
      const vars = parseVars(ctx.flags.var as string[] | undefined, ctx.flags["var-json"] as string[] | undefined);
      const app = await bootstrap({
        submissionAuthority: localSubmissionAuthority,
        cwd: ctx.cwd,
        ...(ctx.configPath ? { configPath: ctx.configPath } : {}),
      });
      const overrides = selectionOverrides(ctx, {
        agents: app.agents,
        workflows: app.workflows,
        templates: app.templates,
        config: app.config,
        workflowIds: [app.config.program.workflow, app.config.program.itemWorkflow],
      });
      const detach = attachEventPrinter(app, ctx, Boolean(ctx.flags.quiet));
      try {
        const retry = admissionRetryOptions(ctx.flags["idempotency-key"] as string | undefined);
        if (ctx.flags["idempotency-key"] === undefined) ctx.err(`Retry key: ${retry.idempotencyKey}\n`);
        const admitted = await app.program.submit(
          {
            title,
            body,
            vars,
            ...workflowGuards(ctx),
            ...(overrides ? { overrides } : {}),
          },
          retry,
        );
        ctx.out(
          `request ${admitted.request.id}; run ${admitted.runId}${admitted.admissionId ? `; admission ${admitted.admissionId}` : ""}`,
        );
        const state = await app.program.runSubmitted(admitted);
        const request = (await app.program.settle(state)) ?? admitted.request;
        ctx.out(`request ${request.id}: ${request.status}`);
        const code = await finish(app, ctx, state);
        const items = await app.orchestrator.stores.workItems.list((w) => w.requestId === request.id);
        if (items.length) {
          ctx.out("\nwork items:");
          for (const w of items)
            ctx.out(`  ${w.status.padEnd(12)} ${w.slug.padEnd(20)} ${w.title}${w.runId ? `  run=${w.runId}` : ""}`);
        }
        return code;
      } finally {
        detach();
      }
    },
  },

  triggers: {
    help: TRIGGERS_HELP,
    usage: TRIGGERS_USAGE,
    run: (ctx) => triggersCommand(ctx),
  },

  memory: {
    help: MEMORY_HELP,
    usage: MEMORY_USAGE,
    run: (ctx) => memoryCommand(ctx, daemonAddress(ctx)),
  },

  devices: {
    help: DEVICES_HELP,
    usage: DEVICES_USAGE,
    run: (ctx) => devicesCommand(ctx, daemonAddress(ctx), undefined, { explicit: daemonNamed(ctx) }),
  },

  peers: {
    help: PEERS_HELP,
    usage: PEERS_USAGE,
    run: (ctx) => peersCommand(ctx, daemonAddress(ctx)),
  },
  coordinator: {
    help: COORDINATOR_HELP,
    usage: COORDINATOR_USAGE,
    run: (ctx) =>
      coordinatorCommand(ctx, typeof ctx.flags.endpoint === "string" ? ctx.flags.endpoint : daemonAddress(ctx)),
  },

  ui: {
    help: UI_HELP,
    usage: UI_USAGE,
    run: (ctx) => uiCommand(ctx, daemonAddress(ctx)),
  },
  // Absent, not only refused, while `evals` is off: no release build lists or knows it (#2473).
  ...(incubatingHelp(EVALS_FLAG, EVAL_HELP)
    ? { eval: { help: EVAL_HELP, usage: EVAL_USAGE, run: (ctx: CommandContext) => evalCommand(ctx) } }
    : {}),
  // Absent while `planning-trackers` is off, for the same reason (#349).
  ...(incubatingHelp(TRACKERS_FLAG, TRACKERS_HELP)
    ? {
        trackers: { help: TRACKERS_HELP, usage: TRACKERS_USAGE, run: (ctx: CommandContext) => trackersCommand(ctx) },
      }
    : {}),
  // Absent while `usage-ledger` is off, for the same reason (#345).
  ...(incubatingHelp(USAGE_LEDGER_FLAG, USAGE_HELP)
    ? {
        usage: {
          help: USAGE_HELP,
          usage: USAGE_USAGE,
          run: (ctx: CommandContext) => usageCommand(ctx, daemonAddress(ctx)),
        },
      }
    : {}),
  hooks: {
    help: HOOKS_HELP,
    usage: HOOKS_USAGE,
    run: (ctx) =>
      hooksCommand(ctx, {
        url: daemonAddress(ctx),
        explicit: daemonNamed(ctx),
      }),
  },

  plan: {
    usage:
      "Subcommands:\n  list\n  show|schedule|graph|risks|decisions|journal [key]\n  explain <slug> [key]\n  depend <slug> <ref> [key]\n  waive|satisfy <dependencyId> [key] [--rationale text]\n  decide <decisionKey> <option> [key] [--rationale text]\n  risk <riskKey> --status <status> [key]\n  dispatch [key] [--workflow id] [--item-workflow id] [--agent role=id]... [--model [agent=]model]... [--quiet]\n    --workflow picks the program workflow (default plan-resume; it must contain a custom:plan-dispatch node);\n    --item-workflow picks the workflow each dispatched item runs (default program.itemWorkflow).\n--plan key overrides the positional plan. --json prints structured read results.\n",
    help: "plan [list|show|schedule|explain|graph|risks|decisions|journal|depend|waive|satisfy|decide|risk|dispatch] ...  Inspect and steer the long-term plan.",
    run: planCommand,
  },

  claims: {
    help: "claims [list [--run <runId>] | release <workItemId> [--force]]  Show who owns which work item; free a dead run's claim so another dispatcher may launch it.",
    run: claimsCommand,
  },

  leases: {
    help: "leases [list | break <runId> [--force] [--keep]]  Show who is interpreting which run; free a run whose interpreter is gone.",
    run: leasesCommand,
  },

  diagnostics: {
    help: "diagnostics tool-calls (runs | export <runId> [sessionId] | delete <runId> [sessionId] | prune) [--json]  List, export, delete or expire the tool-call records agents with diagnostics.toolCalls: keep reported.",
    run: diagnosticsCommand,
  },

  recovery: {
    help: "recovery <runId> | review <runId> <stepRunId> | start <runId> | restore-files <runId> <stepRunId> | retire <runId> <attemptRunId>  See how a stopped or failed run can be recovered, then recover it.",
    usage:
      "recovery <runId> [--checkpoint <stepRunId|nodeId>] [--json]\n  Show the ways to recover the run and which steps may have had effects. Changes nothing.\nreview <runId> <stepRunId> --run-again|--abandon [--note text]\n  Decide what happens to a step that may have acted but never finished.\nstart <runId> [--checkpoint <stepRunId|nodeId>] [--idempotency-key k] [--quiet]\n  Rerun a failed run from a checkpoint and follow it.\nrestore-files <runId> <stepRunId> --exclusive [--json]\n  Restore the files Claude's edits changed in an interrupted step.\nretire <runId> <attemptRunId>\n  Drop a recovery attempt that was interrupted before it started.\n",
    run: recoveryCommand,
  },

  store: {
    help: "store [format | carry-forward | restore <backup.zip> <new folder> | sqlite convert|switch|import|backup <file>|restore <file>|verify]  Check, upgrade, back up or convert where runs are stored.",
    usage:
      "format shows the store's format and whether this version can open it.\ncarry-forward upgrades a store from an older version. Stop every other daemon and command first.\nrestore puts a Windows backup from format-backups into a new folder, private to you, for an older version to open.\nsqlite convert copies the store into a new SQLite store and uses that; the original is left as it was.\nsqlite import, backup <file>, restore <file> and verify build, copy, restore and check the SQLite data.\n",
    run: storeCommand,
  },

  judge: {
    help: "judge budget [status | init | reset]  Set up the daily spending limit for the plain-language rule judge.",
    usage:
      "status checks that this machine can keep the limit (Linux and macOS; not Windows).\ninit creates it. The current UTC day counts as fully spent, so the judge starts the next day.\nreset replaces a limit that was refused after the store was restored.\n",
    run: judgeCommand,
  },

  runs: {
    help: "runs  List runs in the store.",
    async run(ctx) {
      const app = await bootstrap({ cwd: ctx.cwd, ...(ctx.configPath ? { configPath: ctx.configPath } : {}) });
      let trials = 0;
      for (const r of await app.orchestrator.listRunSummaries()) {
        // An eval trial (#2465) is its experiment's, not work of its own.
        if (r.evalTrial && !ctx.flags["eval-trials"]) {
          trials++;
          continue;
        }
        ctx.out(
          `${r.id}  ${r.workflowId.padEnd(24)} ${r.status.padEnd(10)} ${r.outcome ?? ""}  ${r.createdAt}${r.parentRunId ? `  parent=${r.parentRunId}` : ""}`,
        );
      }
      if (trials)
        ctx.err(`${trials} eval trial ${trials === 1 ? "run" : "runs"} not shown; add --eval-trials to list them`);
      return 0;
    },
  },

  status: {
    help: "status <runId>  Show a run's steps, artifacts and pending questions.",
    async run(ctx) {
      const runId = ctx.positionals[0];
      if (!runId) throw new OrreryError("CONFIG_INVALID", "status needs a run id");
      const app = await bootstrap({ cwd: ctx.cwd, ...(ctx.configPath ? { configPath: ctx.configPath } : {}) });
      const state = await app.orchestrator.getState(runId);
      ctx.out(formatRunState(state, stepAgents(await app.orchestrator.events(runId))));
      if (state.run.status === "paused") {
        ctx.out("");
        ctx.out(formatPaused(runId, await app.orchestrator.pendingInputs(runId)));
      }
      return 0;
    },
  },

  events: {
    help: "events <runId> [--json]  Print a run's event log.",
    async run(ctx) {
      const runId = ctx.positionals[0];
      if (!runId) throw new OrreryError("CONFIG_INVALID", "events needs a run id");
      const app = await bootstrap({ cwd: ctx.cwd, ...(ctx.configPath ? { configPath: ctx.configPath } : {}) });
      for (const e of await app.orchestrator.events(runId))
        ctx.out(ctx.flags.json ? JSON.stringify(e) : formatEvent(e));
      return 0;
    },
  },

  resume: {
    help: "resume <runId>  Resume an interrupted or paused run (and the parents waiting on it) from its event log.",
    async run(ctx) {
      const runId = ctx.positionals[0];
      if (!runId) throw new OrreryError("CONFIG_INVALID", "resume needs a run id");
      const app = await bootstrap({ cwd: ctx.cwd, ...(ctx.configPath ? { configPath: ctx.configPath } : {}) });
      const detach = attachEventPrinter(app, ctx, Boolean(ctx.flags.quiet));
      try {
        return await finish(app, ctx, await app.program.resume(runId));
      } finally {
        detach();
      }
    },
  },

  answer: {
    help: "answer [<requestId> <option> [--note text] [--no-resume]]  Answer a paused run's question and resume it; --note records why in the run's log; without arguments, list open questions.",
    async run(ctx) {
      const app = await bootstrap({ cwd: ctx.cwd, ...(ctx.configPath ? { configPath: ctx.configPath } : {}) });
      const [requestId, ...rest] = ctx.positionals;
      if (!requestId) {
        const orc = app.orchestrator;
        const pending = await orc.pendingInputs(undefined, async (id) => !(await orc.getSummary(id)).evalTrial);
        if (!pending.length) ctx.out("no open questions");
        for (const h of pending) ctx.out(formatPendingInput(h));
        return 0;
      }
      const value = rest.join(" ");
      if (!value)
        throw new OrreryError(
          "CONFIG_INVALID",
          "answer needs a request id and an answer (orrery answer <requestId> <option>)",
        );
      const resume = !ctx.flags["no-resume"];
      // Why, beside what. It goes onto `human.answered` with the answer (#238), so a person
      // reading the run later sees the reasoning where the decision is, rather than in
      // whichever terminal it was typed into. The run itself branches on the option alone.
      const note = ctx.flags.note as string | undefined;
      // Gate hooks this process cannot ask (#2600): refused before the answer is recorded.
      if (resume) {
        const asked = (await app.orchestrator.pendingInputs()).find((input) => input.id === requestId);
        if (asked) await app.orchestrator.assertMayContinue(asked.runId);
      }
      const detach = resume ? attachEventPrinter(app, ctx, Boolean(ctx.flags.quiet)) : () => {};
      try {
        // The same function the daemon's `inputs.answer` calls (`@orrery/daemon`): answer,
        // then continue, with the refusals classified in one place. The continuation is
        // `ProgramService.resume` here so a finished program run still settles onto its
        // Request; the daemon passes the plain orchestrator resume, because mirroring a
        // program run onto a Request is `ProgramService`'s job and not a daemon's.
        const { request, state } = await answerAndResume(app.orchestrator, {
          requestId,
          answer: value,
          ...(note ? { note } : {}),
          resume,
          resumeWith: (id) => app.program.resume(id),
        });
        ctx.out(`answered ${request.id} (run ${request.runId}): ${value}`);
        return state ? await finish(app, ctx, state) : 0;
      } catch (e) {
        // The shared function refuses with the wire's precise codes (`INPUT_ANSWERED`,
        // `INPUT_OPTION_UNKNOWN`, ...). `main.ts` renders an `OrreryError`, so re-raise as one
        // rather than showing a person a stack trace for something they simply got wrong.
        if (isProtocolFault(e)) throw new OrreryError("RUN_STATE", e.message, { code: e.code, ...(e.details ?? {}) });
        throw e;
      } finally {
        detach();
      }
    },
  },

  acp: {
    help: "acp  Serve Orrery as an ACP agent on stdio (register this command in Kepler, Zed, ...).",
    async run(ctx) {
      // stdout is the protocol channel; all logging goes to stderr.
      const app = await bootstrap({
        submissionAuthority: localSubmissionAuthority,
        cwd: ctx.cwd,
        ...(ctx.configPath ? { configPath: ctx.configPath } : {}),
        logger: consoleLogger((ctx.flags["log-level"] as never) ?? "info"),
      });
      await serveAcpFacade({
        orchestrator: app.orchestrator,
        program: app.program,
        ...(app.submissionAuthority
          ? {
              submissionAuthority: app.submissionAuthority,
              authorityForNewIntent: authorityForNewLocalIntent(app, app.submissionAuthority),
            }
          : {}),
      });
      return 0;
    },
  },

  serve: {
    help:
      "serve [--host addr] [--port n] [--read-only] [--unauthenticated-loopback] [--tailnet-ingress socket" +
      incubatingHelp("docker-images", " | --proxy-socket socket") +
      "]  Run the authenticated Orrery daemon until interrupted. Default 127.0.0.1:6722; --read-only omits run controls.",
    usage:
      "Token authentication is on by default; the local credential is stored in auth/local-client.token beside the workspace config.\n--unauthenticated-loopback explicitly permits unauthenticated local access.\nRemote binds require --trusted-proxy IP (repeatable) behind a TLS-terminating proxy.\n--tailnet-ingress <socket> [--tailnet-app-capability <domain/name>] opens a second listener for 'tailscale serve' (Linux, 'tailnet-https' flag, vetted Tailscale release only); the socket's directory must already exist with mode 0700.\n" +
      incubatingHelp(
        "docker-images",
        "--proxy-socket <socket> opens the same listener for a TLS sidecar in front of a containerized daemon (Linux, incubating 'docker-images' flag; no Tailscale check).\n",
      ) +
      "--allow-origin origin permits a browser origin (repeatable; none by default).\n--dashboard serves the daemon dashboard (experimental flag 'daemon-dashboard'; token authentication only) on the loopback listener and, with --tailnet-ingress, at the tailnet's HTTPS name. It prints the addresses; sign in with a viewer credential ('orrery auth issue <name> --preset viewer'), or '--preset dashboard' for the host panel (viewer plus host telemetry; a bearer token on every daemon API).\n--dashboard-lan <address>:<port> (with --dashboard) also serves it on the local network: a separate TLS listener, dashboard routes only, bound to one private address of this machine (10/8, 172.16/12, 192.168/16, 169.254/16, fc00::/7, fe80::/10; never 0.0.0.0, ::, public or tailnet addresses). Peers must be on that interface's subnet; --dashboard-allow <cidr> (repeatable, private ranges only) adds more. --dashboard-name <name> (repeatable) adds a host name browsers may use. --dashboard-tls-cert <file> --dashboard-tls-key <file> name your own certificate; otherwise the daemon makes one in auth/ (key created owner-only and checked owner-only on every reuse; on Windows kept in auth\\dashboard-lan through the protected-storage layer, or in memory for that start only where that folder cannot be made private) and prints its SHA-256 fingerprint to compare with the browser's warning.\n",
    run: (ctx) => {
      const rust = rustDaemonBinary();
      return rust ? runRustDaemon(rust, ctx) : serveDaemon(ctx);
    },
  },

  dashboard: {
    help: "dashboard status|sessions [revoke <id>]|pending|approve <code>|deny <code> [--json]  Say whether a daemon in this workspace serves the dashboard, where, and in what role; list or revoke its browser sessions; approve or deny a browser waiting to sign in. Prints no credential.",
    usage:
      "Turn the dashboard on with 'orrery serve --dashboard' (experimental flag 'daemon-dashboard').\nsessions lists the open browser sessions by public id (needs config.read); sessions revoke <id> ends one (needs config.write) and leaves its credential working: revoke the credential with 'orrery auth revoke' to stop new sign-ins too.\npending lists the browsers waiting for approval, with the code each shows (needs config.read); approve <code> [--preset dashboard|viewer] [--expires-at <time>] signs that browser in with a fresh read-only credential, 7 days unless --expires-at says otherwise, whose token nobody sees (needs the owner's authority: permissions.grant and config.write, and every grant the preset gives); deny <code> refuses it (needs config.write).\n",
    run: (ctx) => dashboardCommand(ctx),
  },

  kepler: {
    help: "kepler [taskDir]  Inspect a Kepler task directory (worktrees, task context) as Orrery sees it.",
    async run(ctx) {
      const info = await inspectKeplerTask(ctx.positionals[0] ?? process.env.KEPLER_TASK_DIR ?? ctx.cwd);
      ctx.out(JSON.stringify(info, null, 2));
      return 0;
    },
  },

  demo: {
    usage:
      "--dir path retains the chosen workspace. --keep retains an automatically created workspace.\nWithout either option the temporary workspace is removed after the demo. --quiet suppresses events.\n",
    help: "demo [--dir path] [--keep]  Run the program workflow end-to-end with scripted agents (no LLM needed). Without --dir the workspace is a temp dir, removed afterwards unless --keep.",
    async run(ctx) {
      // A --dir workspace belongs to the user and always survives; a temp
      // workspace is removed after the run unless --keep asks for it.
      const dir = ctx.flags.dir ? String(ctx.flags.dir) : await mkdtemp(join(tmpdir(), "orrery-demo-"));
      const keep = Boolean(ctx.flags.dir) || Boolean(ctx.flags.keep);
      assertNoUnownedFirstRunMutation(resolvePath(dir));
      await mkdir(dir, { recursive: true });
      const assets = await demoAssets();
      const playbook = {
        greeting: "Scripted demo agent reporting for duty.",
        kinds: {
          decomposition: [
            {
              data: {
                items: [
                  {
                    slug: "schema",
                    title: "Database schema",
                    kind: "task",
                    description: "Add users table",
                    estimate: "S",
                    dependsOn: [],
                    risks: ["migration-downtime"],
                  },
                  {
                    slug: "login-api",
                    title: "Login API",
                    kind: "feature",
                    description: "POST /login",
                    estimate: "M",
                    priority: "high",
                    dependsOn: ["schema", "decision:session-store"],
                  },
                  {
                    slug: "docs",
                    title: "Docs",
                    kind: "task",
                    description: "Document auth",
                    estimate: "XS",
                    dependsOn: ["informs:login-api@spec"],
                  },
                ],
                risks: [
                  {
                    key: "migration-downtime",
                    title: "Schema migration locks the users table",
                    category: "operational",
                    likelihood: 2,
                    impact: 4,
                    mitigation: "Run the migration online",
                    affects: ["schema"],
                  },
                ],
                decisions: [
                  {
                    key: "session-store",
                    title: "Where do sessions live?",
                    question: "Signed cookies or a server-side store?",
                    options: [
                      { key: "cookie", name: "Signed cookie" },
                      { key: "redis", name: "Redis session store" },
                    ],
                    blocks: ["login-api"],
                  },
                ],
                rationale: "Vertical slices with one shared prerequisite and one architectural decision.",
              },
              body: "Demo breakdown.",
            },
          ],
          "risk-register": [
            {
              data: {
                status: "done",
                risks: [
                  {
                    key: "token-leak",
                    title: "Tokens logged in plaintext",
                    category: "security",
                    likelihood: 2,
                    impact: 5,
                    mitigation: "Redact in logger",
                    affects: ["login-api"],
                  },
                ],
                summary: "Two open risks, none critical.",
              },
              body: "Risk narrative.",
            },
          ],
          "decision-matrix": [
            {
              data: {
                key: "session-store",
                title: "Where do sessions live?",
                scale: 10,
                criteria: [
                  { key: "simplicity", name: "Simplicity", weight: 3 },
                  { key: "revocation", name: "Revocation support", weight: 1 },
                ],
                options: [
                  { key: "cookie", name: "Signed cookie", scores: { simplicity: 9, revocation: 3 } },
                  { key: "redis", name: "Redis", scores: { simplicity: 5, revocation: 9 } },
                ],
                rationale: "Simplicity wins for v1.",
              },
              body: "Matrix reasoning.",
            },
          ],
          spec: [
            {
              data: { status: "ready", risk: "low" },
              body: "# Spec\n\nDemo specification with enough prose to pass the design step's minimum body length validation rule.",
            },
          ],
          implementation: [{ data: { status: "done", branch: "orrery/demo" }, body: "Demo implementation." }],
          "test-report": [
            { data: { status: "done", passed: false, failures: 1 }, body: "First run fails." },
            { data: { status: "done", passed: true, failures: 0 }, body: "All green." },
          ],
          review: [{ data: { status: "done", verdict: "approve" }, body: "LGTM" }],
        },
      };
      const playbookFile = join(dir, "demo-playbook.yaml");
      const config: OrreryConfig = {
        version: 1,
        storeDir: join(dir, ".orrery"),
        hosts: [{ id: "local", type: "local" }],
        agents: [
          scriptedAgentSpec({
            playbookFile,
            stateFile: join(dir, ".orrery-demo", "state.json"),
            promptLog: join(dir, ".orrery-demo", "prompts.jsonl"),
          }),
        ],
        remotes: [],
        pools: [],
        roles: {},
        workflows: [join(assets, "workflows", "*.yaml").replaceAll("\\", "/")],
        templates: [join(assets, "templates", "**", "*.md").replaceAll("\\", "/")],
        program: { workflow: "program", itemWorkflow: "ai-sdlc" },
        planning: { plan: "demo", planName: "Demo plan", policy: {}, riskMatrix: {} },
        workspace: { provider: "local", root: dir, hostId: "local" },
        humanInput: { mode: "auto", option: "approve" },
        plugins: [],
      };
      await writeFile(join(dir, "README.md"), "# Orrery demo workspace\n", "utf8");
      await writeFile(playbookFile, stringifyYaml(playbook), "utf8");
      // Every path in the config is absolute, so the demo workspace doubles as a
      // working Orrery setup: `orrery --config <dir>/orrery.config.yaml <cmd>` (or any
      // orrery command run from <dir>) drives the same scripted agents afterwards.
      await writeFile(join(dir, "orrery.config.yaml"), stringifyYaml(config), "utf8");
      const app = await bootstrap({
        submissionAuthority: localSubmissionAuthority,
        config,
        configDir: dir,
        cwd: dir,
        humanInput: autoHumanInput("approve"),
        logLevel: ctx.flags.quiet ? "warn" : "info",
      });
      ctx.err(`demo workspace: ${dir}`);
      const detach = attachEventPrinter(app, ctx, Boolean(ctx.flags.quiet));
      try {
        const { request, state } = await app.program.submitAndRun({
          title: "Add authentication",
          body: "Users must be able to log in with email and password.",
        });
        ctx.out("");
        const code = await finish(app, ctx, state);
        const items = await app.orchestrator.stores.workItems.list((w) => w.requestId === request.id);
        ctx.out("\nwork items:");
        for (const w of items) ctx.out(`  ${w.status.padEnd(8)} ${w.slug.padEnd(12)} run=${w.runId ?? "-"}`);
        const plan = await app.plan.getPlan("demo");
        if (plan) {
          const snap = await app.plan.snapshot(plan.id);
          ctx.out(
            `\nplan '${plan.key}': ${snap.dependencies.length} dependencies, ${snap.risks.length} risks, ${snap.decisions.length} decisions (${snap.decisions
              .filter((d) => d.status === "decided")
              .map((d) => `${d.key}=${d.chosen}`)
              .join(", ")})`,
          );
          for (const line of await app.plan.explain(plan.id, "login-api")) ctx.out(`  ${line}`);
        }
        if (keep) {
          ctx.out(
            `\nartifacts and event logs are under ${join(dir, ".orrery")}; inspect with: orrery runs / orrery status <runId> / orrery events <runId> / orrery plan show demo / orrery plan journal demo  (run from ${dir})`,
          );
          ctx.out(
            `the workspace also holds a ready-to-use ${join(dir, "orrery.config.yaml")} (scripted agents, playbook in demo-playbook.yaml); e.g.`,
          );
          ctx.out(
            `  orrery --config ${join(dir, "orrery.config.yaml")} run ai-sdlc --var 'workItem={"slug":"x","title":"X"}'`,
          );
        } else {
          ctx.out(`\nremoving demo workspace ${dir} (pass --keep or --dir <path> to inspect it afterwards)`);
        }
        return code;
      } finally {
        detach();
        if (!keep) await rm(dir, { recursive: true, force: true });
      }
    },
  },
};

/** Trusted operator composition only; no CLI flag, config, RPC or environment supplies this reference. */
export async function serveWithInstalledPluginRelease(
  ctx: CommandContext,
  installedPluginRelease: InstalledPluginRelease,
): Promise<number> {
  if (!installedPluginRelease || ctx.flags["unauthenticated-loopback"])
    throw new OrreryError("CONFIG_INVALID", "Installed plugin serve requires authenticated trusted composition");
  const rust = rustDaemonBinary();
  if (rust) {
    const code = await runRustDaemon(rust, ctx, installedPluginRelease);
    // A launcher that catches what `serveDaemon` throws learns of a daemon that failed the same way.
    if (code !== 0) throw new OrreryError("RUN_STATE", `the Rust daemon ended with code ${code}, and said why`);
    return code;
  }
  // Snapshot the caller's reference and command context before asynchronous startup.
  return serveDaemon(
    { ...ctx, flags: { ...ctx.flags }, positionals: [...ctx.positionals] },
    Object.freeze({ ...installedPluginRelease }),
  );
}

const unreadOutput = () => {};

/**
 * The daemon can outlive whoever reads its output: `orrery serve | head`, or an app that crashed,
 * whose daemon has yet to close (`watchOwner`). Every write then fails, and an `error` nobody listens
 * for ends the bundled daemon, or, where `installProcessErrorHandlers` reports it, is another write
 * that fails, without end. Here and not in an entry point, because `main.ts` and the bundle
 * (build-daemon.js) differ.
 */
function serveWithoutReader(): void {
  for (const stream of [process.stdout, process.stderr])
    if (!stream.listeners("error").includes(unreadOutput)) stream.on("error", unreadOutput);
}

async function serveDaemon(ctx: CommandContext, installedPluginRelease?: InstalledPluginRelease): Promise<number> {
  serveWithoutReader();
  assertClosedUpdateCommand("serve", ctx.flags);
  const port = ctx.flags.port === undefined ? 6722 : Number(ctx.flags.port);
  if (!Number.isInteger(port) || port < 0 || port > 65535) {
    throw new OrreryError("CONFIG_INVALID", `--port must be a port number, got '${String(ctx.flags.port)}'`);
  }
  const readOnly = Boolean(ctx.flags["read-only"]);
  // The desktop app's own daemon ends with the app, so a reopened app is the only one on the store.
  const owner = takeOwner();
  const ownerWatch = owner && watchOwner(owner);
  // A managed Windows daemon ends with its scheduled task, and starts once the one before it has.
  const launcher = takeLauncher();
  const launcherWatch = launcher === undefined ? undefined : watchLauncher(launcher);
  if (launcherWatch) {
    await portGivenUp((ctx.flags.host as string | undefined) ?? "127.0.0.1", port, {
      waiting: () => ctx.out(`port ${port} is in use; waiting for the daemon before this one to give it up`),
    });
    launcherWatch.look();
  }
  let revisionRuntime: ReturnType<typeof createRevisionRuntime> | undefined;
  const executionBinding: { current?: ReturnType<typeof daemonExecutionRuntime> } = {};
  const app = await bootstrap({
    ...(installedPluginRelease ? { installedPluginRelease } : {}),
    ...(!readOnly && !ctx.flags["unauthenticated-loopback"]
      ? {
          revisionRuntime: (stores) => {
            revisionRuntime = createRevisionRuntime({
              stores,
              authorizeExecution: async (runId) => {
                const current = executionBinding.current;
                if (!current) throw new OrreryError("RUN_STATE", "Revision execution authority is unavailable");
                await current.authorizeExecution(runId);
              },
            });
            return revisionRuntime.runtime;
          },
        }
      : {}),
    cwd: ctx.cwd,
    ...(ctx.configPath ? { configPath: ctx.configPath } : {}),
    // Every gate parks to the log, whatever `humanInput.mode` says in the config. A
    // daemon that prompted on a terminal nobody is watching, or auto-answered on a
    // person's behalf, would fail worse than pausing does: parked, the question is on
    // `inputs.list` and `inputs.answer` settles it, from this process or the next one.
    ...(readOnly ? {} : { humanInput: new PausingHumanInput() }),
    // A stable holder, so a run this daemon is already driving is re-acquired rather
    // than blocked on, and so a lease in `orrery leases list` names a process to go and
    // look at instead of an opaque id.
    lease: { holder: `orrery-serve@${hostname()}:${process.pid}` },
  });
  const storeDir = resolvePath(app.configDir, app.config.storeDir);
  // The plan travels with the read model (#169): `bootstrap` always builds a
  // `PlanService`, so a daemon over a real workspace answers the nine plan reads too.
  const own = orreryProtectedPaths({ configDir: app.configDir, storeDir, configFile: app.configFile });
  const tlsKey = ctx.flags["dashboard-tls-key"];
  // What an earlier daemon left of the workspace files it sent goes now, whatever the flag is (#2539).
  const copies = new Snapshots(workspaceCopiesDir(storeDir));
  void copies.empty();
  // The files of a step another daemon ran are read from that daemon (#2543).
  const delegated = delegatedWorkspaces({
    ...remoteReach({ remotes: () => app.generations.current.snapshot.config.remotes, configDir: app.configDir }),
    receiptsDir: resolvePath(storeDir, "delegations"),
  });
  const reads = new ReadModel({
    orchestrator: app.orchestrator,
    plan: app.plan,
    workspaceFiles: {
      refuse: [...own.readOnly, ...own.noAccess, ...(typeof tlsKey === "string" ? [resolvePath(tlsKey)] : [])],
      named: () => configuredSecretFiles(app.generations.current.snapshot.config, app.configDir),
      copies,
      delegated,
    },
  });
  // Agents regardless of `--read-only`: listing health reads memory, and a ping spawns
  // an agent, shakes hands and closes without touching a run, a lease or a log.
  const remoteCapacity = app.remoteCapacity;
  const agents = new AgentModel({
    orchestrator: app.orchestrator,
    reads,
    // The pools as the active configuration has them, so an applied edit (a member set
    // draining) shows on the next read (#1237).
    pools: () => app.generations.current.snapshot.config,
    ...(remoteCapacity ? { remoteCap: (id: string) => remoteCapacity.learned(id) } : {}),
  });
  // The two configuration documents, `--read-only` or not: `config.get` is a read, and
  // `config.set` is kept out by being in the control half of the table (#174, #266).
  // Hooks (#1934, experimental flag `hooks`): untrusted-hook attention. Applying never trusts.
  const hookTrust = daemonHookTrust(app, storeDir);
  const config = new ConfigModel({
    generations: app.generations,
    configDir: app.configDir,
    ...(app.configFile ? { configFile: app.configFile } : {}),
    permissionsFile: permissionPolicyPath(app.configDir),
  });
  const control = readOnly
    ? undefined
    : new ControlModel({
        orchestrator: app.orchestrator,
        reads,
        permissionsFile: permissionPolicyPath(app.configDir),
        // So an "always" answer's sidecar write pushes `config.changed` like any other.
        config,
      });
  // A dry run left unfinished by a previous daemon can never finish (#183): end it, in the
  // background, so it never counts as unfinished work.
  void control?.settleInterruptedDryRuns().catch(() => undefined);
  // The plan's writes ride the same switch: `--read-only` omits them with the run
  // controls, and they are present together or not at all.
  const planControl =
    readOnly || !reads.plans
      ? undefined
      : new PlanControlModel({
          plan: app.plan,
          orchestrator: app.orchestrator,
          plans: reads.plans,
          reads,
        });
  const authDir = ctx.flags["unauthenticated-loopback"]
    ? undefined
    : openAuthDirectory(resolvePath(app.configDir, "auth"));
  const auth = authDir
    ? {
        mode: "token" as const,
        credentials: authDir.credentials,
        ownership: authDir.ownership,
        resolver: orchestratorResolver(app.orchestrator),
        audit: authDir.audit,
        trustedProxies: ctx.flags["trusted-proxy"] as string[] | undefined,
        allowedOrigins: ctx.flags["allow-origin"] as string[] | undefined,
      }
    : {
        mode: "loopback-unauthenticated" as const,
        allowedOrigins: ctx.flags["allow-origin"] as string[] | undefined,
      };
  hookTrust?.start();
  // Refuse an unsafe bind before rotating the credential local clients already use.
  validateDeployment(auth, (ctx.flags.host as string | undefined) ?? "127.0.0.1");
  // The tailnet ingress (#1645): refused here, before anything starts, unless it may be enabled.
  // The proxy socket (#1863) first: it refuses being combined with --tailnet-ingress before
  // the tailnet ingress would read the local Tailscale.
  const proxySocket = proxySocketRequest(ctx.flags);
  const tailnetIngress = await tailnetIngressRequest(ctx.flags);
  // The agent namespace preflight (#1862), started now so its deadline overlaps start-up.
  const namespacePreflight = startNamespacePreflight({ probe: () => probeAgentSandbox() });
  // The daemon dashboard (#2010): only with --dashboard, which is refused without the experimental
  // flag or token authentication. On loopback and, when it is open, the tailnet ingress, whose
  // browser origin is the tailnet HTTPS name serve answers on. Resolved before anything starts.
  // With --dashboard-lan, the local network listener too (#2015), its certificate made or reused
  // in the auth directory unless the owner names one.
  const dashboard = await serveDashboardOption(ctx.flags, tailnetIngress, {}, undefined, { authDir: authDir?.dir });
  // Secret references are delivered only under the run owner's current grant (#336).
  app.orchestrator.secretUse = authDir
    ? credentialSecretUse({
        resolver: orchestratorResolver(app.orchestrator),
        ownership: authDir.ownership,
        credentials: authDir.credentials,
        audit: authDir.audit,
      })
    : loopbackSecretUse(LOCAL_PRINCIPAL);
  // So are catalog MCP servers, under the owner's `capabilities` grant (#337).
  app.orchestrator.capabilityUse = authDir
    ? credentialCapabilityUse({
        resolver: orchestratorResolver(app.orchestrator),
        ownership: authDir.ownership,
        credentials: authDir.credentials,
        audit: authDir.audit,
      })
    : loopbackCapabilityUse(LOCAL_PRINCIPAL);
  const workspaceId = await workspaceIdentity(storeDir);
  // The coordinator's remote use (#1908): linked daemons stay incubating until #1902 passes. A
  // configuration that names some with the flag off starts with this daemon alone, and says so.
  const coordinatorRemoteOn = featureEnabled("coordinator") && featureEnabled("coordinator-remote");
  if (featureEnabled("coordinator") && !coordinatorRemoteOn && app.config.coordinator?.linkedDaemons?.length)
    app.logger.warn(
      `coordinator.linkedDaemons is set, but linked daemons need ${featureTurnOn("coordinator-remote")}; the coordinator reaches this daemon only`,
      { feature: "coordinator-remote" },
    );
  // Project memory (#1395, experimental flag `project-memory`): its one writer, constructed only
  // with the flag on. The daemon owner's user-memory home is opened on first use; on Windows
  // through the native boundary that makes it private and checks it (ADR 0012).
  const memoryHome = daemonMemoryHome(DAEMON_OWNER_PERSON);
  app.memory = createMemoryService({
    journal: app.orchestrator.stores.memory,
    events: app.orchestrator.stores.events,
    execution: app.orchestrator.stores.execution,
    workspace: workspaceId,
    // The repository only as the owner's configuration names it (ADR 0012), never the checkout's remote.
    repo: () => repoIdentity(app.generations.effectiveConfig().memory?.repo),
    people: memoryPeople(authDir?.credentials),
    ...(memoryHome ? { home: memoryHome } : {}),
  });
  // The lifecycle bus (#1932, experimental flag `hooks`) reads project memory's journals when memory
  // says one changed; both exist only with their flags on.
  const memoryJournal = app.orchestrator.stores.memory;
  const changes = app.memory;
  if (app.lifecycle && changes && memoryJournal)
    void app.lifecycle
      .attachMemory({ journal: memoryJournal, onChange: (listener) => changes.onChange(() => listener()) })
      .catch((error: unknown) =>
        app.logger.warn("lifecycle bus: project memory not attached", {
          error: error instanceof Error ? error.message : String(error),
        }),
      );
  // Each agent step's brief (#1396): the workspace identity, and the repo only as the owner
  // configured it, never the checkout's remote; scoped by the run's admitted settings and the
  // live ones together.
  const memoryService = app.memory;
  app.orchestrator.memoryBrief = memoryService
    ? (step) => {
        // Never wider than the run was admitted with, nor than the workspace allows now.
        const scope = briefScope(
          workspaceId,
          step.run,
          app.generations.effectiveConfig().memory,
          MEMORY_BRIEF_BUDGET_TOKENS,
        );
        return memoryService.briefForRun(step.runId, scope.place, {
          allowPrivate: scope.allowPrivate,
          budgetTokens: scope.budgetTokens,
        });
      }
    : undefined;
  // A step's `memory_search` (#1398): over exactly what its brief could draw on, scoped the same way.
  const memoryScope = (run: MemorySearchRun) =>
    briefScope(workspaceId, run, app.generations.effectiveConfig().memory, MEMORY_BRIEF_BUDGET_TOKENS);
  // A step's project memory tools (#1398, #1401): each opted in by both the run's admitted settings
  // and the live ones, or not at all; checked at the session's open and at every call.
  app.orchestrator.memoryTools = memoryService
    ? {
        offered: (run) => {
          const scope = memoryScope(run);
          return { search: scope.search, marks: scope.marks };
        },
        search: (call) => {
          const scope = memoryScope(call.run);
          if (!scope.search) return Promise.resolve(undefined);
          return memoryService.searchForRun(call.runId, scope.place, {
            query: call.query,
            allowPrivate: scope.allowPrivate,
            ...(call.limit !== undefined ? { limit: call.limit } : {}),
          });
        },
        propose: async (call) => {
          const scope = memoryScope(call.run);
          if (!scope.marks) return undefined;
          try {
            const entry = await memoryService.proposeFromRun(call.runId, call.agentId, scope.place, call.note, {
              guard: call.guard,
            });
            return { id: entry.id };
          } catch (error) {
            if (error instanceof OrreryError && error.details?.["reason"] === "not-a-person")
              return { refused: "only a run working for a person may propose a note" };
            throw error;
          }
        },
      }
    : undefined;
  // Claude Code a crashed daemon left running on the Claude Agent SDK route (#1953) is stopped before any
  // run is driven again, so a step that starts over does not share its workspace with it.
  if (!readOnly) await stopLeftClaudeCode(claudeLaunchesDir({ configDir: app.configDir, storeDir }), app.logger);
  // Peer collaboration (#373, #375; experimental flag `peer-collaboration`): the one peer service over
  // the store's mailbox journal, under each run owner's live `peers.use`, recovered before any run
  // is driven again. Not built with the flag off or on a read-only daemon; refused on a store that
  // cannot keep a mailbox durably.
  // Session capability tokens for the stdio shim (#1855): in memory, digests only; a participant's
  // new generation or close revokes its tokens. Served on /session-rpc beside the peer tools. Each
  // token's issue, binding and end is audited (`session.token`), by id, never its secret.
  const sessionTokens = new SessionTokenStore(authDir ? sessionTokenAudit(authDir.audit) : {});
  app.sessionTokens = sessionTokens;
  /** This daemon's loopback URL once it listens, for the shim; set below, after `startDaemon`. */
  const shimAddress: { endpoint?: string | undefined } = {};
  app.peers = readOnly
    ? undefined
    : createPeerRuntime({
        onLifecycle: peerTokenLifecycle(sessionTokens),
        // The stdio shim (#1855): `orrery mcp --toolset peers` with a session token for the step's
        // participant, for an ACP agent without MCP over ACP. Offered to such an agent only where
        // the session factory opts in (`peerStdioFallback`): only on the owner's explicit
        // `experimental: { peer-stdio-shim: true }`, because the agent can read the token
        // (docs/peer-collaboration.md, "The stdio shim's credential boundary").
        shim: peerShimLauncher({
          tokens: sessionTokens,
          endpoint: () => shimAddress.endpoint,
          ...cliCommand(),
          // The shim checks the flag itself and reads no configuration (it starts in the agent's
          // worktree), so it is told the one feature it serves: this runtime exists only with it on.
          env: { ORRERY_EXPERIMENTAL: PEER_COLLABORATION_FLAG },
        }),
        // A message's artifact reference is handed over only to a run that may read it (#375).
        artifactVisible: (ref, viewer) => app.orchestrator.peerArtifactVisible(ref, viewer),
        stores: app.orchestrator.stores,
        orchestrator: app.orchestrator,
        collaboration: () => app.generations.effectiveConfig().collaboration,
        authorize: authDir
          ? credentialPeerAuthority({
              resolver: orchestratorResolver(app.orchestrator),
              ownership: authDir.ownership,
              credentials: authDir.credentials,
              audit: authDir.audit,
            })
          : loopbackPeerAuthority(LOCAL_PRINCIPAL),
        ...(authDir ? { audit: peerAuditSink(authDir.audit) } : {}),
        onError: (error, scopeId) =>
          app.logger.warn("peer sweep failed", {
            ...(scopeId ? { scopeId } : {}),
            error: error instanceof Error ? error.message : String(error),
          }),
      });
  if (app.peers) {
    const recovered = await app.peers.start();
    if (recovered.swept || recovered.closed) app.logger.info("peer mailboxes recovered", { ...recovered });
    // Every attempt to reach a running turn, by a peer's steer or an operator's guidance (#1854).
    if (authDir) app.orchestrator.peerLiveAudit = peerLiveAuditSink(authDir.audit);
  }
  const peerRuntime = app.peers;
  // The plain-rule review judge (#701): prepared per session from the judge config, the run
  // owner's key and disclosure grants and the qualified budget, from each run's pinned judge
  // settings while they match the active generation's. Token mode only: loopback keeps no
  // grants, so a loopback session never gets a judge.
  const judgeAgentPool = judgeAgents({ logger: app.logger });
  if (authDir)
    app.orchestrator.sessionFactory = withPlainRuleJudge(
      app.orchestrator.sessionFactory,
      plainRuleJudgeSource({
        // The active generation's, which each run's pinned judge settings must still match.
        config: () => app.generations.effectiveConfig(),
        agents: judgeAgentPool,
        // Never creates budget state: only `orrery judge budget init` does (#701 activation review).
        budget: () => existingJudgeBudget({ storeDir, workspaceId }),
        resolver: orchestratorResolver(app.orchestrator),
        ownership: authDir.ownership,
        credentials: authDir.credentials,
        audit: authDir.audit,
      }),
      (info) => app.logger.warn("plain-language rules are not judged in this session", info),
    );
  const identity = createDaemonIdentity(workspaceId);
  // Hooks (#1950, experimental flag `hooks`): live dispatch and the hook gates, over the trust store
  // and journal above, only with the flag on and only where this daemon drives runs (never
  // --read-only). Constructed after the judge's wrapper, so every session it opens is registered for
  // the writable-roots check; the dispatcher takes live events once `start` has recovered the journal.
  const hookDispatch =
    hookTrust && !readOnly
      ? serveHookDispatch({
          app,
          storeDir,
          trust: hookTrust.store,
          journal: hookTrust.journal,
          daemon: {
            instanceId: identity.instanceId,
            workspaceId,
            orreryVersion: ORRERY_VERSION,
            protocol: formatProtocolVersion(PROTOCOL_VERSION),
          },
          owner: authDir
            ? {
                id: LOCAL_OWNER,
                principals: (id) => authDir.credentials.currentForPrincipal(id),
                audit: authDir.audit,
              }
            : { id: LOCAL_PRINCIPAL.id, principals: () => [LOCAL_PRINCIPAL] },
        })
      : undefined;
  // Advisory daemon-machine resources (#490): sampled only when a credential holding
  // `host.telemetry.read` asks, never on a timer. Token daemons only; the read refuses others.
  const hostResources = authDir
    ? daemonHostResourceSource({
        daemonInstanceId: identity.instanceId,
        storeDir,
        workspaceDir: app.configDir,
        tempDir: tmpdir(),
      })
    : undefined;
  const liveRuntime =
    !readOnly && authDir
      ? daemonExecutionRuntime({
          instanceId: identity.instanceId,
          workspaceId,
          orchestrator: app.orchestrator,
          credentials: authDir.credentials,
          ownership: authDir.ownership,
        })
      : undefined;
  if (liveRuntime) {
    executionBinding.current = liveRuntime;
    app.orchestrator.liveInput = liveRuntime;
    app.orchestrator.runtimeActivity = liveRuntime.activity;
    app.orchestrator.admissionExecution = {
      authorize: (policy) => liveRuntime.authorizeAdmissionExecution(policy),
    };
  }
  const requestSubmissions =
    !readOnly && authDir && app.program.submissions
      ? new RequestSubmissionModel({
          runtimeActivity: liveRuntime?.activity,
          orchestrator: app.orchestrator,
          service: app.program.submissions,
          shouldDispatch: (id) => neverAttached(app.orchestrator, id),
          checkResumeAuthority: async (id, authority) => liveRuntime?.checkResumeAuthority(id, authority),
          execute: async (id, authority) => {
            const state = liveRuntime
              ? await liveRuntime.withResumeAuthority(id, authority, () => app.orchestrator.run(id))
              : await app.orchestrator.run(id);
            await app.program.settle(state);
          },
          executionFailed: (id) => app.logger.error("Request execution requires recovery", { runId: id }),
        })
      : undefined;
  const admissionRetries =
    !readOnly && authDir && app.retryClaims && app.directAdmissions && app.program.submissions
      ? new AdmissionRetryModel({
          runtimeActivity: liveRuntime?.activity,
          claims: app.retryClaims,
          direct: app.directAdmissions,
          requests: app.program.submissions,
          checkpoints: app.checkpointAdmissions,
          orchestrator: app.orchestrator,
          checkResumeAuthority: async (id, authority) => liveRuntime?.checkResumeAuthority(id, authority),
          execute: async (id, authority) => {
            if (liveRuntime) await liveRuntime.withResumeAuthority(id, authority, () => app.orchestrator.run(id));
            else await app.orchestrator.run(id);
          },
          executionFailed: (id) => app.logger.error("Run admission requires recovery", { runId: id }),
        })
      : undefined;
  const continuationAdmissions =
    !readOnly && liveRuntime && app.retryClaims && app.retryClaimStore
      ? new ContinuationAdmissionModel({
          runtimeActivity: liveRuntime.activity,
          claims: app.retryClaims,
          orchestrator: app.orchestrator,
          locators: new FileContinuationLocatorStore({
            storeDir,
            execution: app.orchestrator.stores.execution,
            retries: app.retryClaimStore,
          }),
          executionRuntime: liveRuntime,
        })
      : undefined;
  // Keyed answers and cancels (#474) share the retry journal; their effects are the guarded
  // legacy methods, so a read-only daemon, which has neither, gets none.
  const operatorCommands =
    !readOnly && app.retryClaims
      ? new OperatorCommandModel({
          claims: app.retryClaims,
          runs: {
            getState: (runId) => app.orchestrator.getState(runId),
            events: (runId) => app.orchestrator.stores.events.read(runId),
          },
        })
      : undefined;
  const revisionServices =
    revisionRuntime && app.retryClaims && liveRuntime
      ? createRevisionInputServices({
          journal: revisionRuntime.journal,
          readJournal: revisionRuntime.readJournal,
          retries: revisionRuntime.fenceRetries(app.retryClaims),
          assertRetryFence: revisionRuntime.assertRetryFence,
          stale: () => new OrreryError("REVISION_STALE", "Revision destination is no longer available"),
        })
      : undefined;
  if (revisionServices && app.retryClaims) revisionServices.register(app.retryClaims);
  // The push provider attention alerts go through (#475), from `mobile.push`. One that cannot
  // be built is reported and left out: phones still register, and nothing is sent.
  let pushProvider: PushProvider | undefined;
  if (authDir && featureEnabled("mobile-companion")) {
    try {
      pushProvider = configuredPushProvider(app.generations.effectiveConfig().mobile?.push, app.configDir);
    } catch (err) {
      app.logger.warn("mobile alerts are off: the push provider could not be set up", {
        error: err instanceof Error ? err.message : String(err),
      });
    }
  }
  // Feedback triggers' reads (#1852, #2152; experimental flag `feedback-triggers`): over the stores the
  // pipeline below writes, only where it runs. Reads only; the poller and pipeline fill in health
  // and changes once they start. Beside them, pause, resume and cancel over the same stores (#454).
  const feedbackTriggerReads =
    !readOnly && authDir && featureEnabled("feedback-triggers")
      ? feedbackReads({
          storeDir,
          workspaceId,
          bindings: FileFeedbackBindingStore.forConfigDir(app.configDir),
          journal: jsonlIntakeJournal(storeDir, { logger: app.logger }),
          payloads: new ProtectedIntakePayloadStore(storeDir),
        })
      : undefined;
  const feedbackTriggerControl =
    feedbackTriggerReads && authDir
      ? feedbackControl({
          workspaceId,
          bindings: FileFeedbackBindingStore.forConfigDir(app.configDir),
          credentials: authDir.credentials,
          orchestrator: app.orchestrator,
          reads: feedbackTriggerReads,
        })
      : undefined;
  // Whether a parent run may still use its delegations: an ended run is never taken up again (#2606).
  const parentActive = async (runId: string) => (await app.orchestrator.peerRunStatus(runId)) === "live";
  // Work that had not ended is taken up again by itself, except where a person has to ask for it.
  const explicitRecovery = isClosedUpdateBootstrap() || firstRunRequiresExplicitContinuationRecovery(app.configDir);
  // Start-up may have kept the watch's timer from running: a stopped task's daemon never listens.
  launcherWatch?.look();
  const daemon = await startDaemon({
    // Peer collaboration (#373, #377, #1854, #1855; experimental `peer-collaboration`): the operator
    // reads and cancel, `peers.steer`, and the stdio shim's toolset on /session-rpc. Only with the
    // runtime, which exists only with the flag on and a writable daemon.
    ...(peerRuntime
      ? {
          peersSource: {
            service: peerRuntime.service,
            warn: (message: string) => app.logger.warn(message),
          },
          // A coordinator thread as a principal participant (#1890): the daemon mounts it only with
          // both flags on and a coordinator service; a group's bound is the live configuration's.
          peerPrincipalSource: {
            groupBound: (group: string) =>
              app.generations.effectiveConfig().collaboration?.groups[group]?.maxParticipants,
          },
          peerSteer: async (params, principalId) => {
            const outcome = await app.orchestrator.peerOperatorSteer({ ...params, principalId });
            switch (outcome.outcome) {
              case "steered":
                return { outcome: "steered", ...(outcome.uncertain ? { uncertain: outcome.uncertain } : {}) };
              case "queued-for-checkpoint":
                return { outcome: "queued-for-checkpoint", reason: outcome.reason };
              case "refused":
                return { outcome: "refused", code: outcome.code, reason: outcome.reason };
            }
          },
          sessionTools: {
            tokens: sessionTokens,
            ...(authDir ? { audit: authDir.audit } : {}),
            toolsets: {
              peers: peersToolset({
                // The step session's own handlers, so a shim call is held to the node's limits and
                // its receipts settle at that session's turn end.
                handlers: (binding) => peerRuntime.seam.handlersOf(binding),
                turnId: (binding) => peerRuntime.seam.turnOf(binding),
              }),
            },
          },
        }
      : {}),
    runtimeIdle: liveRuntime,
    ...(feedbackTriggerReads
      ? { triggersSource: feedbackTriggerReads.source, intakeSource: feedbackTriggerReads.intake }
      : {}),
    ...(feedbackTriggerControl ? { triggersControlSource: feedbackTriggerControl } : {}),
    // Secret reference metadata from the current configuration generation (#336).
    secretsSource: () => app.orchestrator.generations?.current.agents ?? app.agents,
    // Where the plain-language rule judge's setup stands (#701): the active generation's
    // settings and a read-only look at its budget.
    judgeStatusSource: {
      config: () => app.generations.effectiveConfig(),
      budget: () => inspectJudgeBudget({ storeDir, workspaceId }),
    },
    // Delegation remotes enrolled by this daemon (#1206): the route a workspace the desktop app
    // set up in first-run admits, since its fence refuses `orrery remote enroll`. Only a daemon
    // that may write its workspace offers it, and only while it holds that workspace's fence.
    ...(readOnly
      ? {}
      : {
          remotesSource: {
            configDir: app.configDir,
            config: () => app.generations.current.snapshot.config,
            receiptsDir: resolvePath(storeDir, "delegations"),
            parentActive,
            principal: async (purpose = DEFAULT_PURPOSE) =>
              issuingPrincipal(purpose, { workspaceId, machineName: hostname() }),
            admitted: () => app.firstRunWriter?.check() ?? true,
          },
        }),
    // Device pairing, inventory and revocation (#472), only with the `mobile-companion` flag on
    // and only on a token daemon: a pairing is a credential.
    ...(authDir && featureEnabled("mobile-companion")
      ? {
          devicesSource: {
            registry: new DeviceRegistry({ file: resolvePath(authDir.dir, DEVICES_FILE) }),
            pushFile: resolvePath(authDir.dir, DEVICE_PUSH_FILE),
            ...(pushProvider ? { push: { provider: pushProvider } } : {}),
          },
        }
      : {}),
    // The dashboard hub (#2012): the members this daemon reads for `dashboard.fleet`, read at
    // start. Used only where the dashboard's reads are mounted (the experimental flag on); each
    // member's route is read again at every read, so a changed route is refused, not followed.
    ...(app.generations.current.snapshot.config.dashboard?.members.length
      ? {
          dashboardHub: {
            configDir: app.configDir,
            remotes: () => app.generations.current.snapshot.config.remotes,
            members: app.generations.current.snapshot.config.dashboard.members,
            // The file as it is now, only to say that a restart is pending (#2331).
            ...(app.configFile ? { configured: () => savedDashboardMembers(app.configFile!) } : {}),
          },
        }
      : {}),
    // Project memory's methods (#1397), only when the flag constructed its service. The repo is
    // the one the owner's configuration names; writes are redacted with the configured secrets.
    ...(app.memory
      ? {
          memorySource: {
            service: app.memory,
            workspace: workspaceId,
            repo: () => repoIdentity(app.generations.effectiveConfig().memory?.repo),
            secrets: () => configuredGenerationSecrets(app.generations.current),
            // The pin suggestions a digest lists (#1404 part 2), under the live rules.
            promotion: () => {
              const live = app.generations.effectiveConfig().memory?.promotion;
              return narrowerPromotion(live, live);
            },
          },
        }
      : {}),
    ...(featureEnabled(USAGE_LEDGER_FLAG)
      ? {
          usageSource: {
            orchestrator: app.orchestrator,
            ledger: new UsageLedger(storeDir, { logger: app.logger }),
            logger: app.logger,
            readOnly,
          },
        }
      : {}),
    // The coordinator (#1880, #1881), only with the `coordinator` flag on: the thread journal under
    // the store, and the host session opened through the engine's session factory in a slot reserved
    // for it. `coordinator:` is restart-required, so the active generation's section holds.
    ...(featureEnabled("coordinator")
      ? {
          coordinatorSource: {
            service: {
              journal: new JsonlCoordinatorJournal(storeDir),
              config: () => app.generations.effectiveConfig().coordinator,
              host: {
                sessionFactory: app.orchestrator.sessionFactory,
                agents: () => app.generations.current.agents,
                slots: app.orchestrator.sessionSlots,
                scratchRoot: join(storeDir, "private-execution", "coordinator-scratch"),
              },
              // A `--read-only` daemon never purges a closed thread past retention (#1906).
              retention: !readOnly,
              // Nor runs watches or the turns they start (#1895): a read-only daemon writes nothing.
              watches: !readOnly,
              // Linked daemons (#1898): the remotes enrolled for the coordinator that its
              // configuration names, read with the credential each remote issued. Remote use stays
              // behind the incubating `coordinator-remote` flag (#1908) until #1902 passes.
              ...(coordinatorRemoteOn
                ? {
                    linkedDaemons: {
                      configDir: app.configDir,
                      config: () => ({
                        linked: app.generations.effectiveConfig().coordinator?.linkedDaemons ?? [],
                        remotes: app.generations.current.snapshot.config.remotes,
                      }),
                      workspaceId: async () => workspaceId,
                    },
                  }
                : {}),
              // One-off workflows (#2440), checked against the generation in force. A `--read-only`
              // daemon starts nothing, so it checks none either.
              ...(!readOnly && oneOffWorkflowsEnabled()
                ? {
                    oneOff: {
                      material: () => app.generations.current,
                      context: () => app.generations.validationContext(),
                      permissionFiles: [permissionPolicyPath(app.configDir)],
                      launch: { generations: app.generations, workflows: app.orchestrator.stores.workflows },
                    },
                  }
                : {}),
              // Project memory for the coordinator (#1905): this daemon's own memory service, only
              // when the `project-memory` flag constructed it.
              ...(app.memory
                ? {
                    memory: {
                      service: app.memory,
                      workspace: workspaceId,
                      settings: () => app.generations.effectiveConfig().memory,
                      secrets: () => configuredGenerationSecrets(app.generations.current),
                    },
                  }
                : {}),
            },
          },
        }
      : {}),
    // Experiments (#2474), used only with the `evals` flag on; a `--read-only` daemon reads them.
    evalsSource: {
      orchestrator: app.orchestrator,
      generations: app.generations,
      journal: new JsonlExperimentJournal(storeDir, { logger: app.logger }),
      configDir: app.configDir,
      pickUp: !explicitRecovery,
    },
    // The hook reads (#1938), only when the flag constructed the trust store; the owner's acts
    // (#1944) beside them, which the daemon keeps only when it has `control` (never --read-only).
    // `hooks.test` (#1944) only where live dispatch is wired: its writable-roots resolver.
    // An `orrery` hook's calls (#1943) go through the daemon's own guarded table, handed back here.
    ...(hookTrust
      ? {
          hooksSource: {
            ...hookTrust.hooksSource(hookDispatch?.test),
            ...(hookDispatch ? { onOperator: hookDispatch.operator } : {}),
          },
        }
      : {}),
    admissionExecutionSource: async (runId) => {
      const status = await readAdmissionExecutionStatus(app.orchestrator.stores, runId);
      switch (status.state) {
        case "ordinary":
          return undefined;
        case "ready":
          return { state: "pending" };
        case "started":
          return { state: "started" };
        case "unknown":
          return { state: "uncertain", reason: "legacy-evidence" };
        case "blocked":
          return { state: "uncertain", reason: "evidence-unavailable" };
      }
    },
    ...(revisionServices && revisionRuntime
      ? { revisionSources: { services: revisionServices, readBoundaries: revisionRuntime.readBoundaries } }
      : {}),
    operatorSources: {
      ...(liveRuntime
        ? {
            liveState: (target) => liveRuntime.port.inspect(target),
            liveRevision: () => liveRuntime.port.observationRevision,
          }
        : {}),
      events: app.orchestrator.stores.events,
      leases: app.orchestrator.stores.leases,
      generations: app.generations,
      documents: {
        events: app.orchestrator.stores.events,
        requests: app.orchestrator.stores.requests,
        items: app.orchestrator.stores.workItems,
      },
      definitionFor: (id, version, stored) => app.orchestrator.definitionFor(id, version, stored),
      // The workspace reads a coordinator needs (#1882); the daemon pages them only with the
      // incubating `coordinator` flag on.
      agents,
      ...(reads.plans ? { plans: reads.plans } : {}),
      configStatus: () => config.operatorStatus(),
      artifactRun: async (id) => (await app.orchestrator.stores.artifacts.get(id))?.producedBy.runId,
      artifact: (_runId, artifactId, maxBytes) => reads.artifactsGet({ artifactId, maxBytes }),
    },

    admissionRetries,
    continuationAdmissions,
    operatorCommands,
    requestSubmissions,
    submissionWorkspaceId: workspaceId,
    identity,
    ...(hostResources ? { hostResourceSource: hostResources.source } : {}),
    liveInputs: liveRuntime?.port,
    workspaceId,
    auth,
    maintenanceToken: process.env.ORRERY_MAINTENANCE_TOKEN,
    admissionFile: process.env.ORRERY_ADMISSION_FILE,
    newAdmissionOpen: configuredUpdateAdmissionOpen,
    existingWorkOpen: configuredUpdateExistingWorkOpen,
    host: ctx.flags.host as string | undefined,
    ...(tailnetIngress
      ? { tailnetIngress: { socketPath: tailnetIngress.socketPath, appCapability: tailnetIngress.appCapability } }
      : {}),
    ...(proxySocket ? { proxySocket: { socketPath: proxySocket.socketPath } } : {}),
    ...(dashboard ? { dashboard: dashboard.option } : {}),
    port,
    orreryVersion: ORRERY_VERSION,
    storeDir,
    deployment: launchDeployment(process.env),
    store: app.storeStatus,
    // With control on - the default - this process is one of the store's writers. It
    // takes each run's single-writer lease before it appends, exactly as a CLI does, and
    // refuses a run another live process holds (ADR 0008, #101). `--read-only` gives
    // back the daemon v0.3.0 shipped: projections and nothing else.
    //
    // `runs.subscribe` is a read either way: the socket fans out this process's own
    // event store, so a client sees what runs *this* daemon drives or observes. A run
    // appended by a separate CLI process lands in that store's files, not in this
    // orchestrator's listeners, and still shows up on the next read - which is a
    // property of an in-memory listener list, not of the store (#196 made the store
    // multi-process safe). `plan.changed` has the same boundary, for the same reason.
    //
    // Derived, never asserted: `plan.read` is exactly "this read model has a plan" and
    // `plan.write` exactly "a PlanControlModel was built", which are the same two facts
    // `methodsFor` puts the plan methods in the table on. Hardcoding them meant a daemon
    // over a store with no plan advertised a capability whose nine methods `hello` did
    // not list, and a client hid nothing on the strength of it.
    capabilities: [
      ...(admissionRetries ? (["runs.admit", "admissions.get", "admissions.reconcile"] as const) : []),
      "runs.read",
      "runs.subscribe",
      "workflows.validateInputs",
      ...(control ? (["runs.control"] as const) : []),
      ...(reads.plans ? (["plan.read"] as const) : []),
      ...(planControl ? (["plan.write"] as const) : []),
    ],
    reads,
    ...(isClosedUpdateBootstrap() ? {} : { agents }),
    config,
    workflowInputs: new WorkflowInputsModel({ resolve: orchestratorDefinitionResolver(app.orchestrator) }),
    ...(control ? { control } : {}),
    ...(planControl ? { planControl } : {}),
    source: app.orchestrator,
    // `plan.changed` is folded from this process's plan journal - the store's own
    // listener seam. A plan a CLI beside this daemon changes lands on the next read,
    // the same boundary the run feed has just above.
    planSource: app.orchestrator.stores.plan.journal,
  });
  // The shim reaches this daemon on loopback only (#1855): a listener bound elsewhere gets none.
  shimAddress.endpoint = loopbackEndpoint(daemon.host, daemon.port);
  try {
    if (authDir && !isClosedUpdateBootstrap()) await bootstrapLocalOwner(authDir);
  } catch (error) {
    liveRuntime?.close();
    hostResources?.close();
    await daemon.close();
    throw error;
  }
  let recoveringContinuations: Promise<void> | undefined;
  // One line per change of state, never one per 5 s tick (#1197): the first failure says
  // why, the same failure again says nothing, and a pass after a failure says it cleared.
  const recoveryLog = continuationRecoveryLog(app.logger);
  const recoverContinuations = () => {
    if (!daemon.recoverContinuations || recoveringContinuations) return;
    recoveringContinuations = daemon
      .recoverContinuations()
      .then(
        () => recoveryLog.passed(),
        (error: unknown) => recoveryLog.failed(error),
      )
      .finally(() => {
        recoveringContinuations = undefined;
      });
  };
  if (!explicitRecovery) recoverContinuations();
  const continuationTimer =
    daemon.recoverContinuations && !explicitRecovery ? setInterval(recoverContinuations, 5_000) : undefined;
  continuationTimer?.unref();
  // Consolidation (#1402): after each request ends, and at start for those that ended while this
  // daemon was down or whose consolidation did not finish. Only a daemon that may write its store
  // and keeps project memory; only while the owner has opted in (`memory.consolidate.enabled`).
  const consolidator =
    memoryService && !readOnly
      ? new MemoryConsolidator({
          memory: memoryService,
          stores: app.orchestrator.stores,
          logger: app.logger,
          // The live configuration, and for a running consolidation the one it was admitted under too.
          place: (admitted) => consolidationPlace(workspaceId, app.generations.effectiveConfig().memory, admitted),
          settings: (admitted) => consolidationSettings(app.generations.effectiveConfig().memory, admitted),
          // `memory.admitting` (#1941): the hook gates, only where live hook dispatch is wired.
          ...(hookDispatch ? { admissionGates: () => hookDispatch.admissionGates } : {}),
          // A run nobody started by hand, admitted under the active configuration like `runs.start`.
          launch: async ({ workflowId, vars, overrides }) => {
            const release = app.orchestrator.runtimeActivity?.enter("dispatch", true);
            try {
              const captured = await app.orchestrator.generations?.captureLaunch({ purpose: "workflow", workflowId });
              const start = captured
                ? captured.startRun.bind(captured)
                : app.orchestrator.startRun.bind(app.orchestrator);
              const runId = await start({ workflowId, vars, ...(overrides ? { overrides } : {}) });
              const state = await app.orchestrator.run(runId);
              return { runId, status: state.run.status };
            } finally {
              release?.();
            }
          },
        })
      : undefined;
  if (consolidator) {
    bindMemoryConsolidation(app.orchestrator.executors, consolidator.source, app.logger);
    // The per-request spend cap (`memory.consolidate.maxBudgetUsd`) on each agent step of a consolidation.
    app.orchestrator.consolidationBudget = consolidator.budget;
    app.program.onSettled = (request) => consolidator.settled(request);
    void consolidator.catchUp().catch((error: unknown) =>
      app.logger.warn("memory consolidation could not catch up", {
        error: error instanceof Error ? error.message : String(error),
      }),
    );
  }
  // Feedback triggers (#1852, #2152; experimental flag `feedback-triggers`): off unless the flag is on.
  // The intake poller and the stages after it (batching, dispatch, recovery, publication), which
  // hold no lease and do nothing while no repository is enrolled. A push needs
  // `feedbackTriggers.verifyIsolation` set: the host is asked once here for sealed verify.
  const feedbackProfile = workspaceProfileCheck(ctx.cwd, ctx.configPath);
  const feedbackTriggers =
    !readOnly && authDir
      ? await startFeedbackTriggers({
          configDir: app.configDir,
          storeDir,
          workspaceId,
          config: () => app.generations.effectiveConfig(),
          credentials: authDir.credentials,
          audit: authDir.audit,
          leases: app.orchestrator.stores.leases,
          holder: `orrery-serve@${hostname()}:${process.pid}`,
          logger: app.logger,
          orchestrator: app.orchestrator,
          admissions: admissionRetries,
          ...(feedbackTriggerReads ? { reads: feedbackTriggerReads } : {}),
          ...(feedbackTriggerControl ? { control: feedbackTriggerControl } : {}),
          authorizer: new Authorizer({
            ownership: authDir.ownership,
            resolver: orchestratorResolver(app.orchestrator),
            audit: authDir.audit,
          }),
          // Recomputed from the configuration as it reads now; a profile it refuses is not current.
          profileDigest: async (binding) =>
            (
              await feedbackProfile({
                workflowId: binding.workflowId,
                agentId: binding.agentId,
                ...(binding.prepare ? { prepare: binding.prepare } : {}),
                verify: binding.verify,
              }).catch(() => undefined)
            )?.profileDigest,
        })
      : undefined;
  // What ended runs left going on a remote that could not be reached then (#2606).
  const delegationCleanup =
    !readOnly && !explicitRecovery
      ? startDelegationCleanup({
          remotes: () => app.generations.current.snapshot.config.remotes,
          configDir: app.configDir,
          receiptsDir: resolvePath(storeDir, "delegations"),
          parentActive,
          activity: app.delegationActivity,
          logger: app.logger.child({ component: "delegation" }),
        })
      : undefined;
  // Hooks (#1937, experimental flag `hooks`): the daemon's own records on the lifecycle bus, which
  // exists only with the flag on.
  // Live dispatch subscribes before `daemon.started` is published, and delivers nothing live until
  // the journal's recovery is done.
  void hookDispatch?.start();
  const daemonRecords = publishDaemonLifecycle(app);
  ctx.out(
    `orrery daemon ${ORRERY_VERSION} listening on ${daemon.url} (protocol ${formatProtocolVersion(PROTOCOL_VERSION)})`,
  );
  if (tailnetIngress && daemon.ingressSocket) {
    ctx.out(`tailnet ingress listening on ${daemon.ingressSocket}`);
    ctx.out(`point tailscale serve at it once, as root: ${tailnetIngress.serveCommand}`);
    if (tailnetIngress.httpsWarning) ctx.err(`warning: ${tailnetIngress.httpsWarning}`);
  }
  if (proxySocket && daemon.ingressSocket)
    ctx.out(`proxy socket listening on ${daemon.ingressSocket}; a TLS sidecar sharing its directory fronts it`);
  // The agent namespace preflight (#1862): whether the namespaces agents' sandboxes start from
  // can be made here, so a container whose seccomp or AppArmor profile forbids them says so at
  // start. Advisory only: each route still checks its own sandbox when a session starts and
  // refuses without it.
  if (namespacePreflight) {
    const { line, warning } = await namespacePreflight;
    if (warning) ctx.err(`warning: ${line}`);
    else ctx.out(line);
  }
  let clearDashboardStatus: (() => void) | undefined;
  if (dashboard && authDir) {
    const addresses = dashboardAddresses(daemon.url, dashboard, daemon.dashboardLan);
    for (const { listener, url } of addresses) ctx.out(`dashboard (${listener}): ${url}`);
    if (daemon.dashboardLan) {
      ctx.out(`dashboard (lan): certificate SHA-256 ${daemon.dashboardLan.fingerprint}`);
      if (dashboard.lan?.generated)
        ctx.out(
          "dashboard (lan): the daemon made this certificate itself; compare the fingerprint with the one your browser shows before you accept it",
        );
      if (dashboard.lan?.inMemory)
        ctx.out(
          "dashboard (lan): its key is kept in memory only, because it cannot be kept private here, so the fingerprint changes on every restart; name your own with --dashboard-tls-cert and --dashboard-tls-key to keep one",
        );
      ctx.out(`dashboard (lan): peers allowed from ${daemon.dashboardLan.peers.join(", ")}`);
    }
    for (const line of DASHBOARD_SIGN_IN_HINTS) ctx.out(line);
    if (dashboard.certDomain) {
      const funnel = await funnelWarning(dashboard.certDomain);
      if (funnel) ctx.err(`warning: ${funnel}`);
    }
    clearDashboardStatus = writeDashboardStatus(authDir.dir, {
      pid: process.pid,
      startedAt: new Date().toISOString(),
      daemonUrl: daemon.url,
      listeners: addresses,
    });
  }
  ctx.out(`serving ${storeDir}: ${READ_METHODS.join(", ")}, ${AGENT_METHODS.join(", ")}`);
  if (reads.plans) ctx.out(`serving the plan: ${PLAN_READ_METHODS.join(", ")}`);
  if (control) {
    ctx.out(`driving runs: ${CONTROL_METHODS.join(", ")}`);
  } else {
    ctx.out("read-only: no 'runs.control' capability, and the control methods are absent from this daemon");
  }
  ctx.out(
    authDir
      ? `authentication: token; local token file: ${authDir.tokenFile}`
      : "authentication: explicit unauthenticated loopback compatibility mode; any local process may call this daemon",
  );
  if (isClosedUpdateBootstrap()) {
    const receipt = await closedUpdateStartupReceipt(
      app.configDir,
      storeDir,
      { ...identity, processId: process.pid },
      () => app.closedWorkState(),
    );
    ctx.out("closed update validation: " + JSON.stringify(receipt));
  }
  if (daemon.socketUrl) ctx.out(`notifications on ${daemon.socketUrl}: ${SUBSCRIPTION_METHODS.join(", ")}`);
  await new Promise<void>((resolve) => {
    const stop = () => {
      process.off("SIGINT", stop);
      process.off("SIGTERM", stop);
      resolve();
    };
    process.once("SIGINT", stop);
    process.once("SIGTERM", stop);
    launcherWatch?.serving(stop);
    ownerWatch?.serving(stop);
  });
  daemonRecords?.stopping();
  // Let running deliveries finish (bounded), then stop: what is pending stays in the journal.
  await hookDispatch?.close();
  clearDashboardStatus?.();
  if (continuationTimer) clearInterval(continuationTimer);
  await feedbackTriggers?.close();
  await delegationCleanup?.close();
  consolidator?.close();
  await app.peers?.stop();
  await judgeAgentPool.close();
  app.sessionTokens?.revokeAll();
  await recoveringContinuations;
  await daemon.stopEvals?.();
  liveRuntime?.close();
  hostResources?.close();
  await daemon.close();
  await continuationAdmissions?.drain();
  return 0;
}

/** Whether a workflow names an agent anywhere, nested bodies included (#1739). */
function usesAgent(def: unknown): boolean {
  if (Array.isArray(def)) return def.some(usesAgent);
  if (!def || typeof def !== "object") return false;
  return Object.entries(def).some(([key, value]) => (key === "agent" && value !== undefined) || usesAgent(value));
}

/** The loopback URL of a listener on `host`, or undefined when it does not listen on loopback. */
export function loopbackEndpoint(host: string, port: number): string | undefined {
  const bare = host.replace(/^\[|\]$/g, "");
  if (bare === "127.0.0.1" || bare === "localhost" || bare === "0.0.0.0") return `http://127.0.0.1:${port}`;
  if (bare === "::1" || bare === "::") return `http://[::1]:${port}`;
  return undefined;
}
