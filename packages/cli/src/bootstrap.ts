/**
 * Bootstrap: turn `orrery.config.yaml` into a wired Orchestrator + ProgramService.
 * The CLI, the ACP facade and embedders all go through here.
 */
import { inspect } from "node:util";
import type { StoreStatus } from "@orrery/protocol";
import { claudeSdkFallbackOfferSetting } from "./claude-sdk-fallback-offer.js";
import {
  enterFirstRunWriter,
  firstRunLayout,
  holdsFirstRunOwnership,
  type FirstRunWriterHold,
} from "@orrery/protocol/first-run-fence";
import { assertNoUnownedTypedWorkspace } from "./typed-workspace-gate.js";
import {
  enterConfiguredUpdateBootstrap,
  isClosedUpdateBootstrap,
  closedUpdateOwnsConfiguredRoots,
} from "./update-bootstrap.js";
import { enterClosedFirstRunInspection } from "@orrery/protocol/update-window";
import {
  admissionRetryFaults,
  CONFIG_FILENAMES,
  formatValidationIssues,
  LEGACY_CONFIG_FILENAMES,
  releaseAssets,
  setProcessOptIns,
} from "@orrery/core";
import {
  DIAGNOSTICS_DIR,
  FileRetryClaimStore,
  HOOK_SESSION_DIR,
  STORE_AGENT_AREAS,
  STORE_FORMAT_BACKUP_DIR,
} from "@orrery/store";
import { enterDaemonStoreFormat } from "./desktop-carryover.js";
import {
  desktopSqliteSwitch,
  parseStoreSwitchRequest,
  STORE_SWITCH_ENV,
  type DesktopSqliteSwitchOutcome,
} from "./desktop-sqlite-switch.js";
import { readOrreryVersion } from "./version.js";
import { codexAppServerSessionOptions } from "./codex-app-server-factory.js";
import {
  CheckpointAdmissionService,
  configurationStartProblem,
  RegisteredRetryClaims,
  DirectAdmissionService,
  RetrySafeAdmissionService,
} from "@orrery/engine";

import { createHash, randomUUID } from "node:crypto";

import { readFile, stat } from "node:fs/promises";
import { dirname, isAbsolute, join, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { parse as parseYaml } from "yaml";
import {
  AgentRegistry,
  admitCodexExecGateSession,
  claudePreToolHookScript,
  codexAppServerRefused,
  codexAppServerRequested,
  codexAppServerNotEnabled,
  CODEX_APP_SERVER_FLAG,
  openCodexAppServerSession,
  codexExecGateRequested,
  hostIpcCaveat,
  hostIpcInventory,
  CLAUDE_ADAPTER_NAMES,
  ORRERY_PEERS_SERVER,
  claudeModePin,
  claudeCodeSessionMeta,
  nativeToolHookNotQualified,
  requireVerifiedClaudeSdkInstall,
  nativeToolHookRequested,
  nativeToolHookSession,
  sweepHookTelemetrySpools,
  openAcpSession,
  toolOnlyRefusal,
  claudeSdkRequested,
  claudeSdkNotEnabled,
  CLAUDE_SDK_FLAG,
  claudeSdkPreflight,
  claudeSdkSecrets,
  claudeSdkSshPreflight,
  claudeSdkSshLaunch,
  SshHost,
  redactError,
  claudeSdkSshFromWindowsUnsupported,
  ClaudeSdkSparePool,
  openClaudeSdkSession,
  ownMemoryLaunch,
  withProviderGuards,
  assertOneSidecar,
  permissionPolicyPath,
  permissionPolicyPaths,
  type AgentSession,
  type CodexExecGateAdmission,
  type HostIpcInventory,
  type OpenSessionOptions,
  type ProtectedPaths,
  inProcessMemoryServer,
  offeredOrreryMemoryTools,
  offeredOrreryPeerTools,
} from "@orrery/agents";
import {
  consoleLogger,
  silentLogger,
  experimentalOptIns,
  featureEnabled,
  PEER_COLLABORATION_FLAG,
  featuresAt,
  featureWarning,
  literalEnv,
  loadTemplates,
  loadWorkflows,
  OrreryError,
  parseOrreryConfig,
  validateWorkflow,
  type Logger,
  type OrreryConfig,
  type SubmissionAuthority,
  type RetryClaimStore,
  type TemplateRegistry,
  type WorkflowRegistry,
} from "@orrery/core";
import {
  ConfigurationGenerations,
  capabilityChecker,
  FileAdmissionStore,
  MemoryAdmissionStore,
  autoHumanInput,
  builtinExecutors,
  GitWorktreeProvider,
  LocalWorkspaceProvider,
  Orchestrator,
  PausingHumanInput,
  PlanService,
  type MemoryService,
  type PeerRuntime,
  ProgramService,
  type HumanInputPort,
  type OrreryPlugin,
  type PluginApi,
  type RunLeaseOptions,
  type OrchestratorOptions,
  type SessionFactory,
  type WorkspaceProvider,
  type RequestSubmissionOptions,
  pluginRestorationRefusal,
  type PluginRestorationIdentityVerifier,
  LifecycleBus,
  LifecycleRegistry,
  directRunHookRefusal,
} from "@orrery/engine";
import { KeplerTaskWorkspaceProvider } from "@orrery/integrations";
import {
  delegatingSessionFactory,
  receiptMember,
  RemoteCapacity,
  validateRemotes,
  type RemoteChange,
  type SessionTokenStore,
} from "@orrery/daemon";
import { remoteChangedRecord } from "./hook-daemon-records.js";
import {
  adoptLegacyStoreDir,
  fileStores,
  holdStoreWriter,
  memoryStores,
  recordedStoreBackend,
  sqliteStores,
  workspaceIdentity,
  type StoreBackend,
  type StoreWriterHold,
  type Stores,
} from "@orrery/store";
import { bindLocalAdmissionExecution } from "./admission-execution-authority.js";
import { cliHumanInput } from "./human-input-cli.js";
import { localCapabilityUse, localSecretUse } from "./local-secret-use.js";
import {
  captureRuntimeObjects,
  capturePluginRestoration,
  restorePluginExecutors,
  type LoadedRestorationPlugin,
} from "./plugin-runtime.js";

import {
  loadInstalledPluginRelease,
  type InstalledPluginRelease,
  type VerifiedPluginRelease,
} from "./plugin-release.js";

/** The config names discovery looks for, and those from before the rename to Orrery, which it refuses. */
export { CONFIG_FILENAMES, LEGACY_CONFIG_FILENAMES };

export interface BootstrapOptions {
  /** Trusted composition supplies an independently approved closed-bundle release pin; never read from config/RPC/env. */
  installedPluginRelease?: InstalledPluginRelease;
  /** Required for plugin restart opt-in. Verify full code/dependency identities using trusted installed release evidence. */
  verifyPluginRestorationIdentity?: PluginRestorationIdentityVerifier;
  /** Trusted production composition, created over these exact stores before any interpreter runs. */
  revisionRuntime?: (stores: Stores) => NonNullable<OrchestratorOptions["revisionRuntime"]>;
  /** Bound by integration to #332 CaptureLaunch, durable admissions and verified local authority. */
  submissionAuthority?: (app: {
    config: OrreryConfig;
    configDir: string;
    orchestrator: Orchestrator;
  }) => Promise<SubmissionAuthority>;
  requestSubmission?: (app: {
    orchestrator: Orchestrator;
    config: OrreryConfig;
    configDir: string;
  }) => Promise<Omit<RequestSubmissionOptions, "orchestrator"> & { authority?: SubmissionAuthority }>;
  cwd?: string;
  configPath?: string;
  /** Use in-memory stores (demo/tests). */
  ephemeral?: boolean;
  logger?: Logger;
  logLevel?: "debug" | "info" | "warn" | "error";
  humanInput?: HumanInputPort;
  /** Programmatic config (skips file discovery). */
  config?: OrreryConfig;
  configDir?: string;
  /**
   * Who this orchestrator is to the lease store. Omitted gives it a fresh id per instance,
   * which is right for a one-shot CLI invocation - nothing it leaves behind is worth
   * reclaiming. `orrery serve` passes a stable one, so a lease in `orrery leases list` names a
   * daemon somebody can go and look at.
   */
  lease?: RunLeaseOptions;
}

export interface OrreryApp {
  config: OrreryConfig;
  generations: ConfigurationGenerations;
  configDir: string;
  /**
   * The file `config` was read from, when it was read from one. Absent means discovery found
   * nothing and the schema's defaults are the whole configuration - which is a real state
   * (`orrery serve` in a bare directory), not a failure.
   *
   * It is kept rather than discarded because the daemon serves the *file* as well as what it
   * parsed to: `config.get` returns its bytes and its path, and `config.set` writes it
   * (#174). Nothing else needs it, and nothing should read it in place of `config`.
   */
  configFile?: string | undefined;
  orchestrator: Orchestrator;
  program: ProgramService;
  retrySafeAdmissions?: RetrySafeAdmissionService | undefined;
  retryClaims?: RegisteredRetryClaims | undefined;
  retryClaimStore?: RetryClaimStore | undefined;
  directAdmissions?: DirectAdmissionService | undefined;
  /** Retry-safe checkpoint attempts of failed runs (#357). */
  checkpointAdmissions?: CheckpointAdmissionService | undefined;
  submissionAuthority?: SubmissionAuthority | undefined;
  plan: PlanService;
  /** Project memory's one writer (#1395); set by `orrery serve`, and only with `project-memory` on. */
  memory?: MemoryService | undefined;
  /** Peer collaboration's service, step seam and sweeper (#373); set by `orrery serve`, and only with `peer-collaboration` on. */
  peers?: PeerRuntime | undefined;
  /** Session capability tokens for the stdio shim (#1855); set by `orrery serve`. */
  sessionTokens?: SessionTokenStore | undefined;
  workflows: WorkflowRegistry;
  templates: TemplateRegistry;
  agents: AgentRegistry;
  logger: Logger;
  /** Existing store owners, read-only and conservative; no retry cursor or reconciliation. */
  closedWorkState(): Promise<"empty" | "parked" | "unsupported-generation">;
  /** How the switch to SQLite the desktop app asked for on this launch ended (#339). */
  storeSwitch?: DesktopSqliteSwitchOutcome | undefined;
  /** The store's backend and whether the app may switch it to SQLite (#339), for `hello`. */
  storeStatus?: StoreStatus | undefined;
  /**
   * This process's hold on a first-run workspace's writer fence, when the desktop app launched it
   * for one (checks only, no release). Writes the daemon makes to such a workspace on a client's
   * behalf, such as enrolling a remote (#1206), require it to be still held.
   */
  firstRunWriter?: FirstRunWriterHold | undefined;
  /** What this daemon has learned of each remote's session cap (#884), for `agents.list`'s pools (#1237). */
  remoteCapacity?: RemoteCapacity | undefined;
  /**
   * The lifecycle bus (#1932, docs/hooks.md): started only with the experimental flag `hooks` on,
   * for the consumers that read Orrery's lifecycle. Absent with the flag off.
   */
  lifecycle?: LifecycleBus | undefined;
}

/**
 * The nearest config upwards from `cwd`. A directory whose only config has a name from before the
 * rename to Orrery is `CONFIG_INVALID`: passing it by would start with another config, or with
 * none, and look like an empty workspace. Only a workspace the desktop app set up keeps such a name.
 */
export async function findConfig(cwd: string): Promise<string | undefined> {
  let dir = resolve(cwd);
  for (;;) {
    for (const name of [...CONFIG_FILENAMES, ...LEGACY_CONFIG_FILENAMES]) {
      const p = join(dir, name);
      if (
        await stat(p).then(
          (s) => s.isFile(),
          () => false,
        )
      ) {
        // An app workspace set up on 0.8 keeps its names: its receipt and fence hold it to them.
        const appOwned = holdsFirstRunOwnership(dir) && firstRunLayout(dir).config === p;
        if (!CONFIG_FILENAMES.includes(name) && !appOwned)
          throw new OrreryError(
            "CONFIG_INVALID",
            `${p} is named as before the rename to Orrery, which is not read since 0.10; rename it to ${name.replace(/^[^.]+/, "orrery")}, or name it with --config`,
            { path: p },
          );
        return p;
      }
    }
    const parent = dirname(dir);
    if (parent === dir) return undefined;
    dir = parent;
  }
}

export async function loadConfig(
  cwd: string,
  configPath?: string,
  options: { adoptStoreDir?: boolean } = {},
): Promise<{ config: OrreryConfig; configDir: string; configFile?: string }> {
  assertNoUnownedTypedWorkspace([cwd, ...(configPath ? [dirname(resolve(configPath))] : [])]);
  const file = configPath ?? (await findConfig(cwd));
  if (!file) {
    const configDir = resolve(cwd);
    const config = await withAdoptedStoreDir(parseOrreryConfig({}), configDir, options.adoptStoreDir);
    await enterConfiguredUpdateBootstrap(configDir, resolve(configDir, config.storeDir));
    return { config, configDir };
  }
  const text = await readFile(file, "utf8");
  const raw = parseConfigFile(file, text);
  let parsed: OrreryConfig;
  try {
    parsed = parseOrreryConfig(raw);
  } catch (e) {
    // Each issue by its path and message (`orrery validate` prints them, #1933); zod reports no input values.
    const issues = formatValidationIssues(e);
    throw new OrreryError("CONFIG_INVALID", `${file}: ${(e as Error).message}`, issues ? { issues } : {}, {
      cause: e,
    });
  }
  // The path travels with the parsed config: `config.get`/`config.set` serve the file
  // itself, and rediscovering it in the daemon could find a different one (#174).
  const configDir = dirname(resolve(file));
  const config = await withAdoptedStoreDir(parsed, configDir, options.adoptStoreDir);
  await enterConfiguredUpdateBootstrap(configDir, resolve(configDir, config.storeDir));
  // A command runs with the experimental features its workspace turned on (#1225).
  setProcessOptIns(experimentalOptIns(config));
  return { config, configDir, configFile: resolve(file) };
}

/**
 * Before anything opens or fences the store: a workspace from before the rename to Orrery has
 * its store under the old default name, which `adoptLegacyStoreDir` moves to the new one once
 * (0.8 workspaces updating straight to this release too). When it cannot, the store is opened
 * where it is, so `storeDir` names that directory and every `resolve(configDir, config.storeDir)`
 * after this reaches it. Not on a closed update start, which only checks, and not when `adopt` is
 * false (an ephemeral start).
 */
async function withAdoptedStoreDir(config: OrreryConfig, configDir: string, adopt = true): Promise<OrreryConfig> {
  if (!adopt || isClosedUpdateBootstrap()) return config;
  const storeDir = resolve(configDir, config.storeDir);
  const opened = await adoptLegacyStoreDir(storeDir, { appVersion: storeWriterVersion() });
  return opened === storeDir ? config : { ...config, storeDir: opened };
}

/**
 * The `experimental:` opt-ins of the workspace configuration `cwd` (or `configPath`) names, for a
 * command that does not otherwise load it (`orrery remote add` outside `--pool`, say). None when
 * there is no configuration or it cannot be read: such a command then runs with the features the
 * environment turns on (`ORRERY_EXPERIMENTAL`), and a workspace it cannot read turns nothing on.
 */
export async function workspaceOptIns(cwd: string, configPath?: string): Promise<Record<string, boolean>> {
  try {
    const file = configPath ?? (await findConfig(cwd));
    if (!file) return {};
    return experimentalOptIns(parseConfigFile(file, await readFile(file, "utf8")));
  } catch {
    return {};
  }
}

/** Match the initial loader when checking startup bytes too (JSON permits duplicate keys). */
export function parseConfigFile(file: string, text: string): unknown {
  return file.endsWith(".json") ? JSON.parse(text) : parseYaml(text);
}

export function makeWorkspaceProvider(
  config: OrreryConfig,
  configDir: string,
  agents: AgentRegistry,
  keplerTaskDir?: string,
): WorkspaceProvider {
  const ws = config.workspace;
  switch (ws.provider) {
    case "local":
      return new LocalWorkspaceProvider(resolve(configDir, ws.root ?? "."), ws.hostId);
    case "git-worktree":
      return new GitWorktreeProvider({
        host: agents.host(ws.hostId),
        repo: isAbsolute(ws.repo) ? ws.repo : resolve(configDir, ws.repo),
        baseBranch: ws.baseBranch,
        branchPrefix: ws.branchPrefix,
        ...(ws.isolateRoots !== undefined ? { isolateRoots: ws.isolateRoots } : {}),
        ...(ws.fetchRemote !== undefined ? { fetchRemote: ws.fetchRemote } : {}),
        ...(ws.allowedRefs !== undefined ? { allowedRefs: ws.allowedRefs } : {}),
        ...(ws.worktreeRoot
          ? { worktreeRoot: isAbsolute(ws.worktreeRoot) ? ws.worktreeRoot : resolve(configDir, ws.worktreeRoot) }
          : {}),
      });
    case "kepler":
      return new KeplerTaskWorkspaceProvider({
        taskDir: keplerTaskDir ?? ws.taskDir ?? process.env.KEPLER_TASK_DIR ?? configDir,
        hostId: ws.hostId,
      });
  }
}

/**
 * `openAcpSession` with the workspace permission sidecar bound to it (#271).
 *
 * This is the whole of the plumbing ADR 0009 was missing: the file the daemon's
 * `ControlModel` appends an "always" answer to is `permissionPolicyPath(configDir)`, and it
 * has to be the *same* path the session evaluating the next ask reads, or a recorded grant
 * never applies. Binding it here rather than on `OrchestratorOptions` keeps the knowledge in
 * one place — the engine has no config directory and should not learn about one — and it
 * covers every caller of `bootstrap` at once: `orrery run`, `orrery resume`, `orrery serve` and
 * the ACP facade all get their sessions through the orchestrator this returns, including the
 * daemon's `agents.ping`, which goes through `Orchestrator.sessionFactory` too.
 *
 * It binds Orrery's own files beside the sidecar, for the same reason and in the same place:
 * the config directory is the default workspace, so every session has to know what in it is
 * not the agent's to touch (`orreryProtectedPaths`, C4-01).
 *
 * `open` exists so a test can read the options this builds without spawning an agent; it is
 * `openAcpSession` everywhere else.
 */
/**
 * What every hooked session logs when it opens. No agent is guard-qualified (the support
 * matrix gives every one tier none), and the checks Orrery makes are made when the session opens.
 */
export const NATIVE_TOOL_HOOK_EXPERIMENTAL =
  "nativeToolHook: experimental is not guard-qualified: Orrery checked the agent's runtime and hook when " +
  "this session opened, not afterwards, and the calls outside the hook are listed in docs/agent-hook-coverage.md";

/** The experimental flag that turns the peer tools' stdio shim on (#1855). */
export const PEER_STDIO_SHIM_FLAG = "peer-stdio-shim";

/**
 * Whether this daemon offers the peer tools' stdio shim (#1855): only where the owner opted in to
 * `peer-stdio-shim` (`experimental:` in the config, or `ORRERY_EXPERIMENTAL`) and the experimental
 * `peer-collaboration` flag is on too. Off by default, and off with either one missing.
 */
export function peerStdioShimOptedIn(
  optIns: Readonly<Record<string, boolean>> | undefined,
  env?: Readonly<Record<string, string | undefined>>,
): boolean {
  const context = { ...(env ? { env } : {}), optIns: optIns ?? {} };
  return featureEnabled(PEER_COLLABORATION_FLAG, context) && featureEnabled(PEER_STDIO_SHIM_FLAG, context);
}

export function makeSessionFactory(
  layout: OrreryFileLayout & {
    /**
     * The owner's experimental opt-ins (`experimental:` in the config), read from the active
     * generation at each open. `experimental` is not a reloadable field, so an edit to it applies
     * only when the daemon restarts. Absent: none, so every experimental route is off unless
     * `ORRERY_EXPERIMENTAL` names it.
     */
    experimental?: (() => Readonly<Record<string, boolean>> | undefined) | undefined;
    /**
     * Offer the peer tools' stdio shim (#1855, `orrery mcp --toolset peers`) to an ACP agent without
     * MCP over ACP on a local host (`relayLocalOnly.stdioFallback`). Off unless this answers true.
     * `bootstrap` sets it to `peerStdioShimOptedIn`: on only where the owner names the experimental
     * `peer-stdio-shim` flag and `peer-collaboration` is on, because the shim's session token is
     * visible to the agent process (the boundary in docs/peer-collaboration.md). Only `orrery serve`
     * has a shim to offer; elsewhere the peer server names none and this changes nothing.
     */
    peerStdioFallback?: (() => boolean) | undefined;
  },
  open: SessionFactory = openAcpSession,
  hook: {
    runtime: string;
    script: string | undefined;
    platform?: NodeJS.Platform | undefined;
    arch?: string | undefined;
    imageDigest?:
      ((pid: number, agentPid: number | undefined) => Promise<{ sha256: string } | { error: string }>) | undefined;
    codexProcess?: ((agentPid: number | undefined) => Promise<{ pid: number } | { error: string }>) | undefined;
    codexEnvironment?: ((pid: number) => Promise<NodeJS.ProcessEnv | { error: string }>) | undefined;
    codexShell?: (() => { program: string; args: string[] } | { error: string }) | undefined;
    /** The single deadline for a Codex session's admission checks (`CODEX_ADMISSION_DEADLINE_MS`). */
    codexAdmissionDeadlineMs?: number | undefined;
    /** Potential host communication endpoints, for the Codex IPC caveat; `hostIpcInventory` unless given. */
    ipcInventory?:
      | ((env: Readonly<Record<string, string | undefined>>, signal: AbortSignal) => Promise<HostIpcInventory>)
      | undefined;
  } = {
    runtime: process.execPath,
    script: claudePreToolHookScript(),
  },
  /** For tests: the host and path resolution the Codex gate route reads. */
  gate?: Pick<CodexExecGateAdmission, "host" | "real">,
): SessionFactory {
  const permissionFiles = [permissionPolicyPath(layout.configDir)];
  const protectedPaths = orreryProtectedPaths(layout);
  // Provider-specific launch checks and session guards (#709, #710, #711): Copilot CLI, OpenCode, Cline.
  const guarded = withProviderGuards(open);
  // Prewarmed Claude Code processes for agents that ask for them (#1143), kept for the daemon's
  // life and ended with it.
  const claudeSpares = new ClaudeSdkSparePool();
  // Left out of every store copy (backups, carryover, conversion): see HOOK_SESSION_DIR.
  const contextDir = join(resolve(layout.configDir, layout.storeDir), ...HOOK_SESSION_DIR.split("/"));
  // Telemetry spools a stopped process left behind (#1000) are discarded, never ingested,
  // once, before the first hooked session.
  let swept: Promise<void> | undefined;
  const sweep = () =>
    (swept ??= sweepHookTelemetrySpools({ dir: contextDir, protectedPaths }).then(
      () => undefined,
      () => undefined,
    ));
  return async (options: Parameters<SessionFactory>[0]) => {
    // A tool-only session (#1881, `tool-only.ts`): only the Claude Agent SDK route can take an
    // agent's own tools away (#1904), and only with the coordinator flag and that route's own
    // experimental setting on, on this machine. Any other is refused here, before anything starts.
    const toolOnly = options.ownTools === "none";
    if (toolOnly) {
      const refused = toolOnlyRefusal(options.agent, {
        coordinator: featureEnabled("coordinator"),
        claudeSdk: featureEnabled(CLAUDE_SDK_FLAG, { optIns: layout.experimental?.() ?? {} }),
        local: options.host.spec.type === "local",
      });
      if (refused) throw refused;
    }
    // The Codex app-server route is experimental and off by default (#1168): refused before
    // anything about the agent is looked up or started unless the owner turned it on.
    if (
      codexAppServerRequested(options.agent) &&
      !featureEnabled(CODEX_APP_SERVER_FLAG, { optIns: layout.experimental?.() ?? {} })
    )
      throw codexAppServerNotEnabled(options.agent.id);
    // The Codex app-server driver (#1154): its own route, experimental and not qualified (#1165).
    // The factory opens it on Orrery's own machine; on an SSH host (#1166) it stays refused until the
    // route is qualified, and on any other host it is refused. Nothing falls back to ACP. A local
    // session opens with `codexAppServerSessionOptions(bound, …)` below.
    if (options.host.spec.type !== "local") {
      const refused =
        options.host.spec.type === "ssh"
          ? codexAppServerRefused(options.agent, "session-factory")
          : codexAppServerRefused(options.agent, "non-local-host", options.host.spec);
      if (refused) throw refused;
    }
    // A read-only session runs the agent's own code review (#1176); only the Codex app-server
    // driver opens one, and every other route is refused rather than opened writable.
    if (options.readOnly && options.agent.driver !== "codex-app-server")
      throw new OrreryError(
        "NOT_SUPPORTED",
        `agent ${options.agent.id} cannot run a code review step: only an agent with driver: codex-app-server runs one, read-only`,
        { agentId: options.agent.id },
      );
    // The agent's own memory (#1399): set only with project memory on, and only in an agent
    // Orrery starts itself. Its variables go on the session's overrides, so Orrery's hook below
    // builds on them.
    const memory =
      options.agent.type === "acp" && featureEnabled("project-memory")
        ? ownMemoryLaunch({
            agent: options.agent,
            mode: options.agent.ownMemory ?? "off",
            local: options.host.spec.type === "local",
            env: options.env,
            daemonEnv: process.env,
          })
        : undefined;
    // Orrery's peer tools (#376, experimental `peer-collaboration`): served over the relay to any agent
    // that offers MCP over ACP, not only Claude's adapter, while the configured servers keep going to
    // `session/new` as before. An agent without MCP over ACP goes without them: its participant is
    // then checkpoint-only (`servedLocalMcpServers`). The plan's "and whose provider profile allows
    // it" has nothing to read yet: Orrery has no per-provider profile, so the agent's own MCP over
    // ACP capability is the whole gate until one exists.
    const peersOffered =
      featureEnabled(PEER_COLLABORATION_FLAG) &&
      options.relayMcpServers === undefined &&
      (options.localMcpServers ?? []).some((server) => server.name === ORRERY_PEERS_SERVER);
    const bound = {
      ...options,
      ...(peersOffered
        ? {
            relayLocalOnly: {
              servers: [ORRERY_PEERS_SERVER],
              agent: () => true,
              ...(layout.peerStdioFallback?.() === true ? { stdioFallback: true } : {}),
            },
          }
        : {}),
      permissionFiles,
      protectedPaths,
      ...(memory && Object.keys(memory.env).length > 0 ? { env: { ...(options.env ?? {}), ...memory.env } } : {}),
      // Off is a promise only when Codex's switch could be set; `on` promises nothing to keep out.
      ...(memory?.env["CODEX_CONFIG"] !== undefined && (options.agent.ownMemory ?? "off") === "off"
        ? { codexOwnMemoryOff: true }
        : {}),
    };
    const memoryMeta = (inner: OpenSessionOptions["sessionMeta"]) => (memory ? memory.sessionMeta(inner) : inner);
    const recorded = (session: AgentSession): AgentSession =>
      memory ? Object.assign(session, { ownMemory: memory.record() }) : session;
    // Claude through the Claude Agent SDK (#1118, held on feature/claude-agent-sdk): the
    // person's own `claude` and login, checked before anything starts, then a session over
    // one streaming `query()` (#1120).
    // Only the Claude Agent SDK route can fork a session (#1140); any other refuses before it starts.
    // The Claude Agent SDK route is experimental and off by default (#1132): refused before anything
    // about the agent is looked up or started unless the owner turned it on.
    if (
      claudeSdkRequested(options.agent) &&
      !featureEnabled(CLAUDE_SDK_FLAG, { optIns: layout.experimental?.() ?? {} })
    )
      throw claudeSdkNotEnabled(options.agent.id);
    if (options.fork && !claudeSdkRequested(options.agent))
      throw new OrreryError(
        "NOT_SUPPORTED",
        `agent ${options.agent.id} cannot fork a session: only an agent with driver: claude-agent-sdk can`,
        { agentId: options.agent.id },
      );
    // Only the Claude Agent SDK route runs Orrery roles as subagents (#1141).
    if (options.subagents?.length && !claudeSdkRequested(options.agent))
      throw new OrreryError(
        "NOT_SUPPORTED",
        `agent ${options.agent.id} cannot run roles as subagents: only an agent with driver: claude-agent-sdk can`,
        { agentId: options.agent.id },
      );
    if (claudeSdkRequested(options.agent)) {
      // Orrery's own machine, or an SSH host where only `claude` runs (#1130): the SDK and the
      // permission bridge stay here.
      const sshHost = options.host instanceof SshHost ? options.host : undefined;
      if (options.host.spec.type !== "local" && !sshHost)
        throw new OrreryError(
          "NOT_SUPPORTED",
          `agent ${options.agent.id} has driver: claude-agent-sdk, but it runs on ${options.host.spec.type} host ${options.host.spec.id}; ` +
            `the Claude Agent SDK driver runs on Orrery's own machine or an SSH host.`,
          { agentId: options.agent.id, host: options.host.spec.id },
        );
      // The pinned image is attested only on Orrery's own machine, as on the ACP route.
      if (sshHost && options.agent.nativeToolHook === "experimental")
        throw new OrreryError(
          "NOT_SUPPORTED",
          `agent ${options.agent.id} has nativeToolHook: experimental, which Orrery applies only to agents on its own machine; ` +
            `it runs on ssh host ${sshHost.id}. Remove nativeToolHook to run it there.`,
          { agentId: options.agent.id, host: sshHost.id },
        );
      // Refused before anything runs: an SSH host from a Windows daemon is not tested yet (#1803).
      if (sshHost && process.platform === "win32")
        throw claudeSdkSshFromWindowsUnsupported(options.agent.id, sshHost.id);
      // Orrery's hook runs in process on this route (#1123); `on` waits for a qualified hook here too.
      const unqualifiedHook = nativeToolHookNotQualified(options.agent);
      if (unqualifiedHook) throw unqualifiedHook;
      // Secret references (#1126) are planned, checked and read as on the ACP route, then given
      // to Claude only in the variables the agent's env names; the values are redacted from
      // everything after this, the run's events included.
      const secrets = await claudeSdkSecrets({
        host: options.host,
        agent: options.agent,
        secrets: options.secrets,
        authorizeSecretUse: options.authorizeSecretUse,
        delivery: options.secretDelivery,
      });
      if (secrets.values.length) options.onSecretValues?.([...secrets.values]);
      // Skills reach a session as embedded prompt context, which this route does not take yet:
      // a step that delivers skills is refused rather than run without them.
      if (options.requireEmbeddedContext) throw options.requireEmbeddedContext();
      const preflight = await (
        sshHost
          ? // Asked on that machine, with its own Claude Code and sign-in.
            claudeSdkSshPreflight({
              host: sshHost,
              agent: options.agent,
              cwd: options.cwd,
              orreryEnv: options.env ?? {},
              withheldEnv: secrets.withheld,
              signal: options.origin?.signal,
            })
          : claudeSdkPreflight({
              agent: options.agent,
              cwd: options.cwd,
              orreryEnv: options.env ?? {},
              secrets,
              signal: options.origin?.signal,
              // With the hook opted into, the file is checked against the pins before anything is
              // run, and what runs is Orrery's own copy of the bytes it checked (#1124).
              ...(options.agent.nativeToolHook === "experimental"
                ? { verifyInstall: requireVerifiedClaudeSdkInstall(options.agent.id) }
                : {}),
            })
      ).catch((error: unknown) => {
        throw redactError(error, secrets.values);
      });
      if (sshHost && (options.agent.claudeCode?.prewarm ?? 0) > 0)
        options.logger?.warn("claudeCode.prewarm has no effect on an SSH host; this session starts cold", {
          agentId: options.agent.id,
        });
      // Asked last, immediately before Claude starts and is handed its servers (#337, #1125).
      await options.authorizeCapabilityDelivery?.();
      // The project memory tools (#1815) the owner opted in to, in process like the peer tools below.
      const memoryTools = toolOnly
        ? undefined
        : inProcessMemoryServer(options.localMcpServers, options.agent.mcpServers);
      return openClaudeSdkSession({
        ...(memoryTools ? { memoryTools } : {}),
        // Orrery's peer tools (#376), in process on this route, local or SSH host alike.
        ...(peersOffered
          ? { peerTools: options.localMcpServers!.find((server) => server.name === ORRERY_PEERS_SERVER) }
          : {}),
        // In-turn steering (#1854), only for a node that opted in: it costs the session a spare.
        ...(featureEnabled(PEER_COLLABORATION_FLAG) && options.liveSteer === true ? { liveSteer: true } : {}),
        agent: options.agent,
        hostId: options.host.id,
        cwd: options.cwd,
        preflight,
        protectedPaths,
        permissionFiles,
        ...(options.askPermission ? { askPermission: options.askPermission } : {}),
        // Claude's questions go to a person, as an agent's form does on the ACP route (#1135).
        ...(options.askElicitation ? { askElicitation: options.askElicitation } : {}),
        ...(options.onPermission ? { onPermission: options.onPermission } : {}),
        // The owner's `tool.pre` and `permission.request` hooks (#1939), when the engine was given any.
        ...(options.toolHooks ? { toolHooks: options.toolHooks } : {}),
        // The plain-language rule judge the daemon prepared for this session (#701, #1146); it also
        // judges the reads Orrery performs itself (#1148).
        ...(options.judgePermission
          ? {
              judgePermission: options.judgePermission,
              judgeKinds: options.judgeKinds,
              // A delegated run's prompts come from another daemon (#1152).
              ...(options.origin?.incoming ? { incomingPrompts: options.origin.incoming } : {}),
            }
          : {}),
        // The agent's own memory (#1399) is switched in the same settings layer as on the ACP
        // route, and the session records it (#1585).
        // Not in a tool-only session (#1904): Claude Code would keep its memory with tools it does not have.
        ...(memory && !toolOnly ? { ownMemory: options.agent.ownMemory ?? "off" } : {}),
        // Claude Code's offers to retry a flagged turn on another model (#1135): off unless the
        // agent's setting, or a person's answer the first time one comes, turns them on.
        modelFallbackOffer: claudeSdkFallbackOfferSetting({
          agentId: options.agent.id,
          configured: options.agent.claudeCode?.modelFallbackOffer,
          storeDir: resolve(layout.configDir, layout.storeDir),
        }),
        // Copies of the files Claude's edit tools change, for an operator's restore (#1139). A
        // tool-only session has no edit tools to copy for.
        fileCheckpoints: !toolOnly && options.agent.claudeCode?.fileCheckpoints === "on",
        // A typed step result (#1137): Claude Code takes the schema only when it starts.
        ...(options.outputSchema ? { outputSchema: options.outputSchema } : {}),
        resumeSessionId: options.resumeSessionId,
        requireContextRecovery: options.requireContextRecovery,
        ...(options.fork ? { fork: options.fork } : {}),
        ...(options.subagents?.length ? { subagents: options.subagents } : {}),
        onSessionContinuity: options.onSessionContinuity,
        signal: options.origin?.signal,
        logger: options.logger,
        clock: options.clock,
        cancelGraceMs: options.cancelGraceMs,
        additionalDirectories: options.additionalDirectories,
        secretValues: secrets.values,
        // Orrery runs the agent's MCP servers itself and serves them to Claude in process (#1125).
        host: options.host,
        // Orrery reads Claude's files itself when the agent says so (#1142), recorded as on the ACP route.
        ...(!toolOnly && options.agent.claudeCode?.read === "orrery" ? { orreryRead: true } : {}),
        ...(options.recordFsOperation ? { recordFsOperation: options.recordFsOperation } : {}),
        mcpServers: secrets.mcpServers,
        withheldEnv: secrets.withheld,
        // The in-process hook's lines (#1123), stored by the engine as a native hook's are.
        toolCallTelemetry: options.agent.diagnostics?.toolCalls,
        // The Claude Code Orrery started, attested from its own side (#1124): with the hook opted
        // into (`experimental`) an unverified one is refused; otherwise it is logged.
        runtimeAttestation: { required: options.agent.nativeToolHook === "experimental" },
        // On an SSH host, `claude` is started there over the host's SSH configuration (#1130).
        ...(sshHost ? { remote: claudeSdkSshLaunch(sshHost, options.agent.id, secrets.withheld) } : {}),
        // A tool-only session (#1904): Claude Code with no built-in tools, and the caller's
        // in-process servers as its only ones. No credential is in its environment: the servers
        // are answered in this process.
        ...(toolOnly ? { toolOnly: { servers: options.localMcpServers ?? [] } } : {}),
        // Spare Claude Code processes (#1143), opt-in per agent; never on an SSH host or tool-only.
        ...(!sshHost && !toolOnly && (options.agent.claudeCode?.prewarm ?? 0) > 0
          ? { spares: { pool: claudeSpares, count: options.agent.claudeCode!.prewarm! } }
          : {}),
      });
    }
    if (options.agent.driver === "codex-app-server") {
      // With the gate it is the exec gate route (#1171), admitted like the gate's ACP route:
      // refused, with every reason, until the closed executor has none left.
      if (codexExecGateRequested(options.agent))
        admitCodexExecGateSession({
          agentId: options.agent.id,
          layout: {
            configDir: layout.configDir,
            storeDir: layout.storeDir,
            configFile: layout.configFile,
            workspace: options.cwd,
            additionalDirectories: options.additionalDirectories,
          },
          ...(gate ?? {}),
        });
      (options.logger ?? silentLogger).warn(
        "agent runs on the experimental Codex app-server driver, which is not qualified as a guard (#1165)",
        { agentId: options.agent.id },
      );
      return openCodexAppServerSession({
        ...codexAppServerSessionOptions(bound, readOrreryVersion()),
        // A delegated run's prompts come from another daemon (#1187): the judge may advise on its task.
        ...(options.judgePermission && options.origin?.incoming ? { incomingPrompts: options.origin.incoming } : {}),
      });
    }
    // Orrery's gate in Codex's executor path (#1026): its own route, which refuses every session
    // for now, with the reasons. Nothing falls back to the hook or to no gate.
    if (codexExecGateRequested(options.agent)) {
      if (nativeToolHookRequested(options.agent))
        throw new OrreryError(
          "NOT_SUPPORTED",
          `agent ${options.agent.id} has both codexExecGate and nativeToolHook; they are separate routes, and an agent takes one of them.`,
          { agentId: options.agent.id },
        );
      if (options.host.spec.type !== "local")
        throw new OrreryError(
          "NOT_SUPPORTED",
          `agent ${options.agent.id} has codexExecGate: experimental, but it runs on ${options.host.spec.type} host ${options.host.spec.id}; ` +
            `the gate route applies only to agents on Orrery's own machine. Remove codexExecGate to run it without the gate.`,
          { agentId: options.agent.id, host: options.host.spec.id },
        );
      return admitCodexExecGateSession({
        agentId: options.agent.id,
        layout: {
          configDir: layout.configDir,
          storeDir: layout.storeDir,
          configFile: layout.configFile,
          workspace: options.cwd,
          additionalDirectories: options.additionalDirectories,
        },
        ...(gate ?? {}),
      });
    }
    // Orrery's pre-tool hook (#704, #705): prepared before the agent starts, decided once it
    // says who it is, and the session refused wherever it cannot be put in force.
    // Claude runs in Manual mode, where its calls reach Orrery's policy (see claude-mode.ts).
    const modePin = claudeModePin();
    if (!nativeToolHookRequested(options.agent)) {
      // Claude Code's settings sources and sandbox (#1134), when the agent asks for them.
      const sessionMeta = modePin.sessionMeta(
        memoryMeta(
          claudeCodeSessionMeta(options.agent.id, options.agent.claudeCode, protectedPaths, bound.sessionMeta),
        ),
      );
      return recorded(await modePin.guard(await guarded({ ...bound, sessionMeta })));
    }
    // `on` waits for a guard-qualified hook; only the explicit `experimental` installs this one.
    const unqualified = nativeToolHookNotQualified(options.agent);
    if (unqualified) throw unqualified;
    await sweep();
    // The hook runs where the agent does; Orrery installs it only on its own host.
    if (options.host.spec.type !== "local")
      throw new OrreryError(
        "NOT_SUPPORTED",
        `agent ${options.agent.id} has nativeToolHook: experimental, but it runs on ${options.host.spec.type} host ${options.host.spec.id}, where Orrery cannot install its hook. ` +
          `Orrery refuses the session rather than run it unguarded; remove nativeToolHook to run it without the hook.`,
        { agentId: options.agent.id, host: options.host.spec.id },
      );
    const agentEnv = { ...process.env, ...literalEnv(options.agent.env), ...(bound.env ?? {}) };
    const installed = nativeToolHookSession({
      agentId: options.agent.id,
      permissions: options.agent.permissions,
      permissionFiles,
      workspaceCwd: options.cwd,
      additionalDirectories: options.additionalDirectories,
      protectedPaths,
      memoryTools: offeredOrreryMemoryTools(options.localMcpServers),
      peerTools: offeredOrreryPeerTools(options.localMcpServers),
      contextDir,
      runtime: hook.runtime,
      script: hook.script,
      platform: hook.platform,
      arch: hook.arch,
      imageDigest: hook.imageDigest,
      codexProcess: hook.codexProcess,
      codexEnvironment: hook.codexEnvironment,
      codexShell: hook.codexShell,
      codexAdmissionDeadlineMs: hook.codexAdmissionDeadlineMs,
      // A cancelled run stops the hook's admission checks too.
      signal: options.origin?.signal,
      agentEnv,
      toolCallTelemetry: options.agent.diagnostics?.toolCalls,
      // In the desktop app Orrery's runtime is the Electron binary, which runs a script as Node
      // only with this set; the hooks the agent starts inherit it from the agent.
      runtimeEnv: process.versions["electron"] !== undefined ? { ELECTRON_RUN_AS_NODE: "1" } : undefined,
    });
    // Orrery's own memory tools (#1398, #1401) in the model's tool list from the start: Claude Code
    // otherwise defers MCP tools behind its ToolSearch tool, a call Orrery's default policy would
    // ask a person about before the model could even see what the memory tools take.
    const memoryToolsEnv: Record<string, string> = offeredOrreryMemoryTools(options.localMcpServers).length
      ? { ENABLE_TOOL_SEARCH: "false" }
      : {};
    let hookEnv: Record<string, string>;
    try {
      ({ env: hookEnv } = await installed.prepare());
    } catch (error) {
      await installed.cleanup();
      throw error;
    }
    // Orrery's host services wait for this: settled once the session's runtime is admitted,
    // and rejected, so that each held request is refused, on every way the open fails.
    let admit!: () => void;
    let refuseAdmission!: (reason: unknown) => void;
    const admission = new Promise<void>((resolve, reject) => {
      admit = resolve;
      refuseAdmission = reject;
    });
    // A refusal is an answer to whoever waits on it; with nobody waiting it is not an error.
    admission.catch(() => undefined);
    let session: AgentSession;
    try {
      session = await guarded({
        ...bound,
        env: { ...(bound.env ?? {}), ...hookEnv, ...memoryToolsEnv },
        sessionMeta: modePin.sessionMeta(
          memoryMeta(
            claudeCodeSessionMeta(options.agent.id, options.agent.claudeCode, protectedPaths, installed.sessionMeta),
          ),
        ),
        admission,
        // Claude Code would start its MCP servers itself, before Orrery has admitted the runtime
        // it runs, and would hold their secrets; Orrery runs them instead and serves them over
        // ACP. Codex keeps its servers: its runtime is admitted before `session/new` hands
        // them over.
        relayMcpServers: (agentInfo) => agentInfo !== undefined && CLAUDE_ADAPTER_NAMES.includes(agentInfo.name),
      });
    } catch (error) {
      refuseAdmission(error);
      await installed.cleanup();
      throw error;
    }
    // The session has started but has no work yet: the Claude Code it runs must be verified.
    try {
      await installed.verifyRuntime();
    } catch (error) {
      refuseAdmission(error);
      await session.close().catch(() => undefined);
      await installed.cleanup();
      throw error;
    }
    admit();
    // Said on every hooked session: the hook is an experimental, unqualified layer (#704 review).
    options.logger?.warn(NATIVE_TOOL_HOOK_EXPERIMENTAL, { agent: options.agent.id });
    void session.closed.then(installed.cleanup, installed.cleanup);
    const close = session.close.bind(session);
    session.close = async (...args: Parameters<AgentSession["close"]>) => {
      try {
        return await close(...args);
      } finally {
        await installed.cleanup();
      }
    };
    // The Codex IPC caveat (#1026): potential host communication endpoints, observed from the
    // daemon once the session's cleanup is in place. Off the open's path: nothing waits on it, it
    // stops at its own deadline or when the session ends, and a failure is an incomplete result.
    // Only where the warning has somewhere to go; it grants and takes away nothing.
    const logger = options.logger;
    if (installed.status() === "codex" && logger !== undefined) {
      const ended = new AbortController();
      void session.closed.then(
        () => ended.abort(),
        () => ended.abort(),
      );
      void (hook.ipcInventory ?? ((env, signal) => hostIpcInventory(env, { signal })))(agentEnv, ended.signal)
        .catch((error: unknown): HostIpcInventory => ({
          endpoints: [],
          pipesSearched: [],
          incomplete: [`the inventory failed (${error instanceof Error ? error.message : String(error)})`],
        }))
        .then((inventory) =>
          logger.warn(hostIpcCaveat(inventory), {
            agent: options.agent.id,
            ipcEndpoints: inventory.endpoints.length,
            ipcIncomplete: inventory.incomplete.length,
          }),
        )
        .catch(() => undefined);
    }
    // The engine drains it while the session runs (#1000); `cleanup` reads it a last time.
    const telemetry = installed.telemetry();
    if (telemetry !== undefined) Object.defineProperty(session, "hookTelemetry", { value: telemetry });
    return recorded(await modePin.guard(session));
  };
}

/** Where one config directory keeps Orrery's own files. */
export interface OrreryFileLayout {
  configDir: string;
  /** The store; relative to `configDir` when it is not absolute, as `storeDir` in the config is. */
  storeDir: string;
  /** The config file that was loaded, which `--config` can put outside `configDir`. */
  configFile?: string | undefined;
}

/**
 * Orrery's own files in a config directory, as every session refuses them to its agent (C4-01).
 *
 * Read-only to an agent: every config filename Orrery would load from `configDir` — not just the
 * one there now, since an agent that could create `orrery.config.yaml` beside a project with
 * none would choose the next start's policy, and the names from before the rename too, which the
 * app still opens in a workspace set up under them — the file actually loaded, the permission sidecar under either name, and the store — all of it but `work/` and `program/`, where the shipped `ai-sdlc`
 * and `program` workflows have agents write their deliverables (`.orrery/work/…`,
 * `.orrery/program/…` from the workspace, which is the store when the workspace is the config
 * directory). Not even readable: `auth/`, where `orrery serve` keeps the local owner token, and
 * the store's two private directories, which hold its encryption keys and the payloads they
 * protect (`private-execution` and `private-workflows` in `@orrery/store`), and the whole-store
 * format backups, which copy them (`format-backups`), and the tool-call diagnostics Orrery keeps
 * about the agent's own calls (`diagnostics`, #1000).
 */
export function orreryProtectedPaths(layout: OrreryFileLayout): ProtectedPaths {
  const configDir = resolve(layout.configDir);
  const storeDir = resolve(configDir, layout.storeDir);
  return {
    readOnly: [
      ...[...new Set([...CONFIG_FILENAMES, ...LEGACY_CONFIG_FILENAMES])].map((name) => join(configDir, name)),
      ...(layout.configFile ? [resolve(layout.configFile)] : []),
      ...permissionPolicyPaths(configDir),
      storeDir,
    ],
    noAccess: [
      join(configDir, "auth"),
      join(storeDir, "private-execution"),
      join(storeDir, "private-workflows"),
      // Whole-store copies (#566), private directories included.
      join(storeDir, STORE_FORMAT_BACKUP_DIR),
      // Tool-call telemetry (#1000): what hooks reported about the agent's own calls.
      join(storeDir, DIAGNOSTICS_DIR),
    ],
    agentAreas: STORE_AGENT_AREAS.map((area) => join(storeDir, area)),
  };
}

export function makeHumanInput(config: OrreryConfig): HumanInputPort {
  switch (config.humanInput.mode) {
    case "auto":
      return autoHumanInput(config.humanInput.option);
    case "cli":
      return cliHumanInput();
    case "pause":
      return new PausingHumanInput();
  }
}

/** The version recorded in the store marker; a bundle without the root manifest records "unknown". */
function storeWriterVersion(): string {
  try {
    return readOrreryVersion();
  } catch {
    return "unknown";
  }
}

/**
 * The stores, holding `hold` (this process's writer registration) until they are closed or the
 * process exits; released at once when they cannot be opened.
 */
function registeredUntilClosed(hold: StoreWriterHold | undefined, open: () => Stores): Stores {
  if (!hold) return open();
  let stores: Stores;
  try {
    stores = open();
  } catch (error) {
    hold.release();
    throw error;
  }
  return {
    ...stores,
    close: () => {
      try {
        stores.close?.();
      } finally {
        hold.release();
      }
    },
  };
}

export async function bootstrap(opts: BootstrapOptions = {}): Promise<OrreryApp> {
  const cwd = opts.cwd ?? process.cwd();
  const { config, configDir, configFile } = opts.config
    ? {
        config: await withAdoptedStoreDir(opts.config, opts.configDir ?? cwd, !opts.ephemeral),
        configDir: opts.configDir ?? cwd,
        configFile: undefined,
      }
    : await loadConfig(cwd, opts.configPath, { adoptStoreDir: !opts.ephemeral });
  // The experimental features this daemon runs with (#1225): `experimental:` waits for a restart.
  setProcessOptIns(experimentalOptIns(config));
  const firstRunLaunch = process.env.ORRERY_FIRST_RUN_LAUNCH;
  delete process.env.ORRERY_FIRST_RUN_LAUNCH;
  // The desktop app asks for its store's switch to SQLite on one launch (#339); never inherited.
  const storeSwitch = parseStoreSwitchRequest(process.env[STORE_SWITCH_ENV]);
  delete process.env[STORE_SWITCH_ENV];
  await assertOneSidecar(resolve(configDir));
  await enterConfiguredUpdateBootstrap(resolve(configDir), resolve(configDir, config.storeDir));
  if (isClosedUpdateBootstrap() && config.plugins.length)
    throw new OrreryError("CONFIG_INVALID", "Closed replacement cannot execute uncertified plugin initialization");
  if (isClosedUpdateBootstrap())
    await enterClosedFirstRunInspection(resolve(configDir), resolve(configDir, config.storeDir), () =>
      closedUpdateOwnsConfiguredRoots(configDir, resolve(configDir, config.storeDir)),
    );
  const writer = isClosedUpdateBootstrap()
    ? undefined
    : await enterFirstRunWriter(resolve(configDir), resolve(configDir, config.storeDir), firstRunLaunch);
  // Before any store reader or writer (#566): refuse a store this build cannot open, including
  // an older format, which only `orrery store carry-forward` converts, or the desktop app's daemon
  // on the first start after an update while it holds the store's writer fence (#897). Closed
  // update validation only checks; an ephemeral bootstrap never opens the store at all.
  let backend: StoreBackend = "file";
  // A writer registers for as long as it has the store open (#339, store-writers.ts), so a
  // switch of the store's metadata backend never runs beside it, idle or not. Registered after
  // the format check, then the backend is read again: a switch that finished in between is seen
  // in the marker, one still running in its announcement.
  let writerHold: StoreWriterHold | undefined;
  let storeSwitchOutcome: DesktopSqliteSwitchOutcome | undefined;
  if (!opts.ephemeral) {
    const storeDir = resolve(configDir, config.storeDir);
    ({ backend } = await enterDaemonStoreFormat(
      storeDir,
      writer,
      storeWriterVersion(),
      isClosedUpdateBootstrap() ? "read" : "write",
    ));
    // Before this process registers as a writer: the switch refuses while any writer is alive.
    // Only from the backend the store is on: a request for where it already is changes nothing.
    if (storeSwitch && !isClosedUpdateBootstrap() && backend === (storeSwitch.to === "sqlite" ? "file" : "sqlite")) {
      storeSwitchOutcome = await desktopSqliteSwitch(storeDir, writer, storeWriterVersion(), storeSwitch);
      backend = recordedStoreBackend(storeDir) ?? "file";
    }
    if (!isClosedUpdateBootstrap()) {
      writerHold = holdStoreWriter(storeDir, { appVersion: storeWriterVersion(), purpose: "orrery" });
      if ((recordedStoreBackend(storeDir) ?? "file") !== backend) {
        writerHold.release();
        throw new OrreryError(
          "STORE_FORMAT",
          `${storeDir} was switched to another metadata backend while Orrery was starting; start again.`,
          { reason: "OTHER_BACKEND", storeDir },
        );
      }
    }
  }
  // Only the app's own workspace (its writer fence held) may be switched in place, never on
  // Windows (#947): to SQLite while it is on files, back to files while it is on SQLite.
  const switchable = Boolean(writer) && process.platform !== "win32";
  const storeStatus: StoreStatus | undefined =
    opts.ephemeral || isClosedUpdateBootstrap()
      ? undefined
      : {
          backend,
          sqliteSwitch: switchable && backend === "file" ? "available" : "unavailable",
          filesSwitch: switchable && backend === "sqlite" ? "available" : "unavailable",
          ...(storeSwitchOutcome ? { lastSwitch: storeSwitchOutcome } : {}),
        };
  const logger = opts.logger ?? consoleLogger(opts.logLevel ?? "info");
  if (storeSwitchOutcome?.status === "refused")
    logger.warn(
      storeSwitchOutcome.to === "sqlite"
        ? `store stays on files, not switched to SQLite (${storeSwitchOutcome.reason}): ${storeSwitchOutcome.message}`
        : `store stays on SQLite, not switched back to files (${storeSwitchOutcome.reason}): ${storeSwitchOutcome.message}`,
    );
  else if (storeSwitchOutcome?.status === "switched")
    logger.info(
      storeSwitchOutcome.to === "sqlite" ? "store switched to SQLite metadata" : "store switched back to files",
    );
  const agents = AgentRegistry.fromConfig(config, { configDir: resolve(configDir) });
  const assets = await releaseAssets(config);
  const templates = await loadTemplates(assets.templates, configDir);
  const workflows = await loadWorkflows(assets.workflows, configDir);
  const executors = builtinExecutors();
  // Built-ins are module-level objects. Give plugins bootstrap-local registrations so an
  // in-place callback replacement cannot contaminate another app in this same process.
  for (const type of executors.types()) executors.register({ ...executors.get(type)! });
  let humanInput = opts.humanInput ?? makeHumanInput(config);
  let explicitHumanInput = opts.humanInput !== undefined;
  const workspaceInputs = {
    configDir: resolve(configDir),
    ...(config.workspace.provider === "kepler"
      ? {
          keplerTaskDir: resolve(configDir, config.workspace.taskDir ?? process.env.KEPLER_TASK_DIR ?? configDir),
        }
      : {}),
  };
  let workspaceProvider = makeWorkspaceProvider(
    config,
    workspaceInputs.configDir,
    agents,
    workspaceInputs.keplerTaskDir,
  );
  let pluginWorkspaceProvider = false;
  let pluginHumanInput = false;
  // The store's own marker says which metadata backend it runs on (#339, store-backend.ts):
  // files, or SQLite once `orrery store sqlite switch` has moved it. Closed update validation
  // opens a SQLite store read-only, as it opens everything else.
  const stores = registeredUntilClosed(writerHold, () =>
    opts.ephemeral
      ? memoryStores()
      : backend === "sqlite"
        ? sqliteStores(resolve(configDir, config.storeDir), {
            logger: logger.child({ component: "store" }),
            ...(isClosedUpdateBootstrap() ? { readOnly: true } : {}),
          })
        : fileStores(resolve(configDir, config.storeDir), undefined, logger.child({ component: "store" })),
  );
  const plan = new PlanService({
    stores,
    logger: logger.child({ component: "plan" }),
    defaults: {
      planKey: config.planning.plan,
      planName: config.planning.planName,
      policy: stripUndefined(config.planning.policy),
      riskMatrix: stripUndefined(config.planning.riskMatrix),
    },
  });

  // Hooks (#1932, experimental flag `hooks`): plugins' `api.lifecycle`, only with the flag on. With it
  // off a plugin sees no `lifecycle`, no gate is asked and no bus is started.
  const lifecycle = featureEnabled("hooks")
    ? new LifecycleRegistry({
        gateFailed: (failure) => logger.warn("lifecycle gate failed", { ...failure }),
        observerFailed: (failure) => logger.warn("lifecycle observer failed", { ...failure }),
      })
    : undefined;
  const api: PluginApi = {
    ...(lifecycle ? { lifecycle: lifecycle.api } : {}),
    executors,
    templates,
    workflows,
    agents,
    plan,
    setHumanInput: (p) => {
      pluginHumanInput = true;
      explicitHumanInput = true;
      humanInput = p;
    },
    setWorkspaceProvider: (p) => {
      pluginWorkspaceProvider = true;
      workspaceProvider = p;
    },
  };
  const configuredHosts = new Map(agents.listHosts().map((host) => [host.id, host]));
  const configuredExecutors = new Map(executors.types().map((type) => [type, executors.get(type)]));
  let pluginPlanCallbacks = false;
  const addSignalExtractor = plan.addSignalExtractor.bind(plan);
  plan.addSignalExtractor = (extractor) => {
    pluginPlanCallbacks = true;
    addSignalExtractor(extractor);
  };
  // Include the planning service's behavior graph after installing our own tracking wrapper.
  // Direct method/prototype/nested replacements are unsupported even without extractor registration.
  const runtimeMutated = captureRuntimeObjects([...agents.listHosts(), ...configuredExecutors.values(), plan]);
  const pluginEntries = await pluginEntryDigests(config, configDir);
  if (opts.installedPluginRelease && opts.verifyPluginRestorationIdentity)
    throw pluginRestorationRefusal("identity_unverified");
  const installedRelease = opts.installedPluginRelease
    ? await loadInstalledPluginRelease(opts.installedPluginRelease, pluginEntries ?? [])
    : undefined;
  const verifyPluginIdentity = installedRelease?.verify ?? opts.verifyPluginRestorationIdentity;
  const loadedPlugins = await loadPlugins(config, configDir, api, logger, installedRelease, pluginEntries);
  lifecycle?.seal();
  // A plugin's gate decides whether steps run, like any other executable callback: it ties
  // admitted work to this boot and is not restorable (restoration v1 restores executors only).
  const pluginLifecycleGates = lifecycle?.gating ?? false;
  for (const loaded of loadedPlugins) {
    const entry = pluginEntries?.find((entry) => entry.spec === loaded.spec);
    if (entry) loaded.entry = entry;
  }
  // Declarative agents/roles are restored from the encrypted snapshot. Arbitrary executable
  // hosts/providers may close over configuration or unrecorded ambient state, so they are
  // bootstrap-bound until plugins offer a restoration contract. No-op/declarative plugins
  // retain verified-entry restart compatibility. This digest stays private, with no raw secrets.
  const pluginHosts = agents
    .listHosts()
    .filter((host) => configuredHosts.get(host.id) !== host)
    .map((host) => host.id)
    .sort();
  const pluginExecutors = executors.types().filter((type) => configuredExecutors.get(type) !== executors.get(type));
  const bootstrapBound =
    pluginWorkspaceProvider ||
    pluginHumanInput ||
    pluginHosts.length > 0 ||
    pluginExecutors.length > 0 ||
    pluginPlanCallbacks ||
    pluginLifecycleGates ||
    runtimeMutated();
  const unsupportedRestoration =
    pluginLifecycleGates ||
    pluginWorkspaceProvider ||
    pluginHosts.length > 0 ||
    pluginPlanCallbacks ||
    runtimeMutated() ||
    pluginHumanInput ||
    pluginExecutors.some((type) => !type.startsWith("custom:"));
  const pluginRestoration = await capturePluginRestoration(loadedPlugins, unsupportedRestoration, verifyPluginIdentity);
  const runtimeFingerprint = pluginEntries
    ? createHash("sha256")
        .update(
          JSON.stringify({
            plugins: pluginEntries,
            workspaceProvider: pluginWorkspaceProvider,
            pluginHosts,
            ...(bootstrapBound ? { runtimeLifetime: randomUUID() } : {}),
          }),
        )
        .digest("hex")
    : undefined;

  const problems: string[] = [];
  for (const def of workflows.list()) {
    const r = validateWorkflow(def, {
      hasTemplate: (id) => templates.has(id),
      hasWorkflow: (id) => workflows.has(id),
      hasAgent: (s) => agents.canResolve(s),
      checkCapabilities: capabilityChecker(agents),
      validateCustomNode: (n) => executors.validateNode(n),
    });
    for (const e of r.errors) problems.push(`${def.id}: ${e.path}: ${e.message}`);
    for (const w of r.warnings) logger.warn(`workflow ${def.id}: ${w.path}: ${w.message}`);
  }
  if (problems.length)
    throw new OrreryError(
      "WORKFLOW_INVALID",
      `workflow validation failed:\n${problems.map((p) => "  - " + p).join("\n")}`,
      { problems },
    );

  for (const problem of validateRemotes(config)) problems.push(problem);
  if (problems.length)
    throw new OrreryError(
      "CONFIG_INVALID",
      `remote validation failed:\n${problems.map((p) => "  - " + p).join("\n")}`,
      {
        problems,
      },
    );
  // `type: orrery-daemon` agents open a session on their remote daemon (#883); every other agent
  // goes to the ACP factory unchanged. The remotes are read at each open, so an applied config
  // edit reaches the next session.
  let currentRemotes = () => config.remotes;
  // Each remote daemon's session cap, as its hello reports it (#884), for the slot queue.
  const remoteCapacity = new RemoteCapacity();
  // Hooks (#1947, experimental flag `hooks`): a remote's reachability and refused steps as the daemon's
  // `remote.changed` record, published on the lifecycle bus once there is one (only with the flag on).
  const remoteChanges: { publish?: ((change: RemoteChange) => void) | undefined } = {};
  const bootstrapped: { app?: OrreryApp } = {};
  const delegating = (base: SessionFactory): SessionFactory =>
    delegatingSessionFactory(base, {
      remotes: () => currentRemotes(),
      configDir,
      receiptsDir: resolve(configDir, config.storeDir, "delegations"),
      workspaceId: () => workspaceIdentity(resolve(configDir, config.storeDir)),
      capacity: remoteCapacity,
      onRemoteChanged: (change) => remoteChanges.publish?.(change),
      // A delegated step in a collaboration group bridges into this daemon's peer service (#376),
      // which `orrery serve` sets on the app once it is built (only with peer-collaboration on).
      peers: () => bootstrapped.app?.peers?.service,
    });
  // Experimental opt-ins (`experimental:`), read at each open like the remotes above.
  let currentExperimental = () => experimentalOptIns(config);
  const openSession = delegating(
    makeSessionFactory({
      configDir,
      storeDir: config.storeDir,
      configFile,
      experimental: () => currentExperimental(),
      // The peer tools' stdio shim (#1855): only on the owner's explicit opt-in, read like the rest.
      peerStdioFallback: () => peerStdioShimOptedIn(currentExperimental()),
    }),
  );
  const orchestrator = new Orchestrator({
    stores,
    ...(opts.revisionRuntime ? { revisionRuntime: opts.revisionRuntime(stores) } : {}),
    agents,
    workflows,
    templates,
    executors,
    humanInput,
    workspaceProvider,
    plan,
    logger,
    remoteSessionCap: (remoteId) => remoteCapacity.cap(remoteId),
    // A pool step's earlier attempt went to one member; its receipt says which (#1237).
    delegatedMember: receiptMember(resolve(configDir, config.storeDir, "delegations")),
    // An ephemeral bootstrap deliberately gets none: it is a one-shot over in-memory stores
    // (`orrery agent ping`), and standing grants a workspace recorded for its real runs are
    // durable workspace state of exactly the kind `ephemeral` means to leave alone.
    ...(opts.ephemeral
      ? // The bare ACP factory, no sidecar; delegating only when there is a remote to go to.
        config.remotes.length
        ? { sessionFactory: delegating(openAcpSession) }
        : {}
      : {
          sessionFactory: (options: OpenSessionOptions) => {
            const current = agents.resolve(options.agent.id).agent;
            return openSession({
              ...options,
              agent: { ...options.agent, permissions: current.permissions },
            });
          },
        }),
    ...(opts.lease ? { lease: opts.lease } : {}),
  });
  remoteCapacity.onChange(() => orchestrator.sessionSlots.pump());
  // Only `orrery serve` asks an owner's gate hooks, and lifts this once it does (#2600).
  if (featureEnabled("hooks"))
    orchestrator.refuseRun = (workflow, generation) =>
      directRunHookRefusal(generation?.snapshot.config ?? config, workflow);
  // The lifecycle bus over the public run log and the plan journal, after durability (#1932).
  let lifecycleBus: LifecycleBus | undefined;
  if (lifecycle) {
    orchestrator.lifecycleGates = lifecycle;
    lifecycleBus = new LifecycleBus({
      events: orchestrator.stores.events,
      plans: stores.plan.journal,
      problem: (problem) =>
        logger.warn("lifecycle bus", {
          message: problem.message,
          ...(problem.log ? { source: problem.log.source, key: problem.log.key } : {}),
          ...(problem.cause === undefined
            ? {}
            : { cause: problem.cause instanceof Error ? problem.cause.message : inspect(problem.cause) }),
        }),
    }).start();
    if (lifecycle.observing) lifecycleBus.subscribe(lifecycle.consumer());
    const bus = lifecycleBus;
    remoteChanges.publish = (change) => bus.publishDaemon(remoteChangedRecord(change));
  }
  // What a start with another configuration would run a workflow with: no plugin's executor.
  const startExecutors = builtinExecutors();
  const generations = new ConfigurationGenerations({
    store: stores.execution,
    workflows: stores.workflows,
    loadAssets: async (candidate) => {
      if (candidate.plugins.length) throw new OrreryError("NOT_SUPPORTED", "plugin asset refresh requires restart");
      const paths = await releaseAssets(candidate);
      const loadedWorkflows = await loadWorkflows(paths.workflows, configDir);
      const loadedTemplates = await loadTemplates(paths.templates, configDir);
      return { workflows: loadedWorkflows.list(), templates: loadedTemplates.list(), workspaceInputs };
    },
    admission: {
      validateStartRun: (options, generation) => orchestrator.validateStartRun(options, generation),
      startRun: (options, generation) => orchestrator.startRun(options, generation),
    },
    validateCustomNode: (node) => executors.validateNode(node),
    nodeTypes: () => executors.types(),
    startProblem: (candidate) =>
      configurationStartProblem(candidate, {
        configDir: resolve(configDir),
        ...(candidate.workspace.provider === "kepler"
          ? {
              keplerTaskDir: resolve(
                configDir,
                candidate.workspace.taskDir ?? process.env.KEPLER_TASK_DIR ?? configDir,
              ),
            }
          : {}),
        validateRemotes,
        validateCustomNode: (node) => startExecutors.validateNode(node),
      }),
    restorePluginExecutors: (snapshot) => {
      if (unsupportedRestoration) throw pluginRestorationRefusal("unsupported_registration");
      return restorePluginExecutors(snapshot.pluginRestoration, loadedPlugins, verifyPluginIdentity);
    },
  });
  // Verify bytes still represent the config bootstrap loaded before labelling them active.
  const saved = configFile ? await readFile(configFile, "utf8") : "";
  if (configFile && JSON.stringify(parseOrreryConfig(parseConfigFile(configFile, saved))) !== JSON.stringify(config))
    throw new OrreryError("CONFIG_STALE", "configuration changed during startup; restart bootstrap");
  await generations.initialize(config, configFile ? createHash("sha256").update(saved).digest("hex") : "", {
    workflows: workflows.list(),
    templates: templates.list(),
    workspaceInputs,
    ...(config.plugins.length ? { agents, executors } : {}),
    ...(pluginRestoration ? { pluginRestoration } : {}),
    ...(config.plugins.length && runtimeFingerprint ? { runtimeFingerprint } : {}),
    ...(bootstrapBound ? { runtimeBootstrapBound: true } : {}),
  });
  orchestrator.generations = generations;
  currentRemotes = () => generations.current.snapshot.config.remotes;
  currentExperimental = () => experimentalOptIns(generations.current.snapshot.config);
  // A flag that carries a warning (the Claude Agent SDK route) is named in the log whenever a
  // configuration with it on becomes active, at start and after an applied edit.
  let warned = new Set<string>();
  const warnExperimental = () => {
    const on = new Set(
      featuresAt("experimental")
        .filter((flag) => flag.warning && featureEnabled(flag.name, { optIns: currentExperimental() }))
        .map((flag) => flag.name),
    );
    for (const name of on) if (!warned.has(name)) logger.warn(featureWarning(name), { feature: name });
    warned = on;
  };
  warnExperimental();
  generations.onChange(warnExperimental);
  // Session caps are read from the current generation (#873): an applied edit that raises
  // one lets the steps queued for it go now rather than at the next release.
  generations.onChange(() => orchestrator.sessionSlots.pump());
  // Explicit embedder/plugin ports and later facade replacements stay live. Only the
  // configured gate policy is restored; permission requests still use the live port.
  orchestrator.generationHumanInput = (generation) =>
    explicitHumanInput || orchestrator.humanInput !== humanInput
      ? orchestrator.humanInput
      : makeHumanInput(generation.snapshot.config);
  const bootGeneration = generations.current.snapshot.id;
  orchestrator.generationWorkspaceProvider = (generation) => {
    if (pluginWorkspaceProvider) {
      // Restoring a plugin-bound generation already matched this boot's runtime fingerprint,
      // which includes the non-restorable executable provider lifetime.
      const sameRuntime =
        runtimeFingerprint !== undefined && generation.snapshot.runtimeFingerprint === runtimeFingerprint;
      if (generation.snapshot.id !== bootGeneration && !sameRuntime)
        throw new OrreryError(
          "RUN_STATE",
          "plugin workspace provider cannot be restored for a different plugin runtime",
        );
      return workspaceProvider;
    }
    const inputs = generation.snapshot.workspaceInputs;
    if (!inputs?.configDir)
      throw new OrreryError("RUN_STATE", "recorded workspace configuration directory is unavailable");
    if (generation.snapshot.config.workspace.provider === "kepler" && !inputs.keplerTaskDir)
      throw new OrreryError("RUN_STATE", "recorded Kepler workspace inputs are unavailable");
    return makeWorkspaceProvider(
      generation.snapshot.config,
      inputs.configDir,
      generation.agents,
      inputs?.keplerTaskDir,
    );
  };
  // Secret references (#336): every local path - run, submit, resume, answer - decides from
  // the root owner's durable record and current credentials. `orrery serve` replaces it with
  // the daemon's own. An ephemeral orchestrator (`orrery agent ping`) has none: it never delivers.
  // Catalog MCP servers (#337) are decided the same way, from the same files.
  if (!opts.ephemeral) {
    const local = { configDir, storeDir: resolve(configDir, config.storeDir), orchestrator };
    orchestrator.secretUse = localSecretUse(local);
    orchestrator.capabilityUse = localCapabilityUse(local);
  }
  const provided = await opts.requestSubmission?.({ orchestrator, config, configDir });
  const authority = provided?.authority ?? (await opts.submissionAuthority?.({ orchestrator, config, configDir }));
  if (authority) bindLocalAdmissionExecution(orchestrator, "request", authority);
  const retryClaimStore = opts.ephemeral
    ? undefined
    : new FileRetryClaimStore({
        storeDir: resolve(configDir, config.storeDir),
        execution: orchestrator.stores.execution,
        faults: admissionRetryFaults,
        limits: config.admissionRetry ?? {},
      });
  const retryClaims = retryClaimStore ? new RegisteredRetryClaims(retryClaimStore, admissionRetryFaults) : undefined;
  const directAdmissions = retryClaims
    ? new DirectAdmissionService({
        orchestrator,
        retries: retryClaims,
        captureLaunch: generations.captureLaunch,
        restoreLaunch: generations.restoreDirectLaunch,
      })
    : undefined;
  const checkpointAdmissions = retryClaims
    ? new CheckpointAdmissionService({ orchestrator, retries: retryClaims })
    : undefined;
  const submission = {
    ...(retryClaims ? { retries: retryClaims } : {}),
    admissions: opts.ephemeral
      ? new MemoryAdmissionStore()
      : new FileAdmissionStore(resolve(configDir, config.storeDir)),
    captureLaunch: generations.captureLaunch.bind(generations),
    restoreLaunch: generations.restoreLaunch.bind(generations),
    ...provided,
    ...(authority ? { authority } : {}),
  };
  const program = new ProgramService(orchestrator, config.program.workflow, config.program.itemWorkflow, submission);
  const app: OrreryApp = {
    config,
    generations,
    remoteCapacity,
    ...(lifecycleBus ? { lifecycle: lifecycleBus } : {}),
    submissionAuthority: submission?.authority,
    retryClaims,
    retryClaimStore,
    async closedWorkState() {
      try {
        const retry = retryClaimStore ? await retryClaimStore.closedWorkState() : "unsupported-generation";
        if (retry !== "empty") return retry;
        const admissions = await submission.admissions.records.list();
        if (admissions.length) return "parked";
        const ids = await orchestrator.listRuns();
        // Retained runs may carry generations, continuations or protected input.
        // This initial native binding supports empty work only, without replay/restoration.
        return ids.length ? "parked" : "empty";
      } catch {
        return "unsupported-generation";
      }
    },
    directAdmissions,
    checkpointAdmissions,
    retrySafeAdmissions:
      directAdmissions && program.submissions
        ? new RetrySafeAdmissionService({ requests: program.submissions, direct: directAdmissions })
        : undefined,
    configDir,
    ...(configFile ? { configFile } : {}),
    ...(storeSwitchOutcome ? { storeSwitch: storeSwitchOutcome } : {}),
    ...(storeStatus ? { storeStatus } : {}),
    ...(writer ? { firstRunWriter: writer } : {}),
    orchestrator,
    program,
    plan,
    workflows,
    templates,
    agents,
    logger,
  };
  // The delegating factory reads the peer service `orrery serve` sets on the app (#376).
  bootstrapped.app = app;
  return app;
}

/**
 * Import and register `config.plugins`, in order. A relative or absolute spec is a file next
 * to the config; anything else is a package specifier. Shared by `bootstrap` and
 * `orrery validate`, which loads them so a plugin's node validators are registered (#308).
 */
export async function loadPlugins(
  config: OrreryConfig,
  configDir: string,
  api: PluginApi,
  logger: Logger,
  installedRelease?: VerifiedPluginRelease,
  entries?: readonly { spec: string; url: string; digest: string }[],
): Promise<LoadedRestorationPlugin[]> {
  const loaded: LoadedRestorationPlugin[] = [];
  for (const spec of config.plugins) {
    const identity = installedRelease?.identityFor(spec);
    const entry = entries?.find((candidate) => candidate.spec === spec);
    if (installedRelease && (!identity || !entry)) throw pluginRestorationRefusal("identity_unverified");
    // A digest-qualified URL cannot adopt an earlier module-cache entry after bytes change at the same path.
    const importUrl =
      installedRelease && entry
        ? `${entry.url}?orrery-plugin-release=${entry.digest}`
        : pluginSpecifier(spec, configDir);
    const mod = (await import(importUrl)) as { default?: OrreryPlugin };
    if (!mod.default?.register)
      throw new OrreryError("CONFIG_INVALID", `plugin ${spec} has no default OrreryPlugin export`);
    const before = new Map(api.executors.types().map((type) => [type, api.executors.get(type)]));
    const pluginApi = installedRelease ? { ...api } : api;
    if (identity) Object.defineProperty(pluginApi, "restorationIdentity", { value: identity, enumerable: true });
    await mod.default.register(pluginApi);
    loaded.push({
      spec,
      plugin: mod.default,
      executors: api.executors.types().filter((type) => before.get(type) !== api.executors.get(type)),
    });
    logger.debug("plugin loaded", { plugin: mod.default.name });
  }
  return loaded;
}

function pluginSpecifier(spec: string, configDir: string): string {
  return spec.startsWith(".") || isAbsolute(spec) ? pathToFileURL(resolve(configDir, spec)).href : spec;
}

/**
 * The resolved entry module and its SHA-256 for each plugin, read before import. Plugin code
 * is not snapshotted; this only lets a later bootstrap prove it loads the same entry bytes.
 * A plugin that does not resolve to a local file yields none, so its generations stay
 * bound to the bootstrap that admitted them.
 */
async function pluginEntryDigests(
  config: OrreryConfig,
  configDir: string,
): Promise<{ spec: string; url: string; digest: string }[] | undefined> {
  const entries: { spec: string; url: string; digest: string }[] = [];
  for (const spec of config.plugins) {
    let url: URL;
    try {
      url = new URL(import.meta.resolve(pluginSpecifier(spec, configDir)));
    } catch {
      return undefined;
    }
    if (url.protocol !== "file:") return undefined;
    const bytes = await readFile(url).catch(() => undefined);
    if (!bytes) return undefined;
    entries.push({ spec, url: url.href, digest: createHash("sha256").update(bytes).digest("hex") });
  }
  return entries;
}

function stripUndefined<T extends object>(o: T): { [K in keyof T]?: Exclude<T[K], undefined> } {
  return Object.fromEntries(Object.entries(o).filter(([, v]) => v !== undefined)) as {
    [K in keyof T]?: Exclude<T[K], undefined>;
  };
}

/** Shipped asset paths, resolved against the concrete release; shared with the daemon (`@orrery/core`). */
export { releaseAssets };
