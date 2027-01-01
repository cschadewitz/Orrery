/**
 * The session factory's mapping for an agent with `driver: codex-app-server` (#1154): the
 * options Orrery's runs give every session, as `openCodexAppServerSession` takes them, and a
 * refusal, never a silent drop, for each one the driver does not carry yet.
 *
 * The factory routes every local session for the driver here (#1154); it is experimental and
 * not qualified (#1165).
 */
import { featureEnabled, OrreryError, PEER_COLLABORATION_FLAG, systemClock } from "@orrery/core";
import {
  codexAgentUsageLimits,
  codexLimitBucket,
  ENV_SECRET_DELIVERY,
  inProcessMemoryServer,
  ORRERY_PEERS_SERVER,
  type CodexRateLimits,
  type OpenCodexAppServerSessionOptions,
  type OpenSessionOptions,
} from "@orrery/agents";

/** The thread policy every factory session runs with: Codex asks before acting outside a workspace-write sandbox. */
export const CODEX_FACTORY_THREAD = { approvalPolicy: "on-request", sandbox: "workspace-write" } as const;

/**
 * `openCodexAppServerSession`'s options for a session the factory opens, with Orrery's own files
 * bound (`permissionFiles`, `protectedPaths`), or a refusal naming the first option the driver
 * cannot carry.
 */
export function codexAppServerSessionOptions(
  options: OpenSessionOptions,
  orreryVersion: string,
): OpenCodexAppServerSessionOptions {
  const agent = options.agent;
  // The peer tools (#376; experimental `peer-collaboration`), when the step's participant was offered them.
  const peers = featureEnabled(PEER_COLLABORATION_FLAG)
    ? options.localMcpServers?.find((server) => server.name === ORRERY_PEERS_SERVER)
    : undefined;
  // The project memory tools (#1815) the owner opted in to, when the engine offers the run any.
  const memory = inProcessMemoryServer(options.localMcpServers, agent.mcpServers);
  const refuse = (what: string, issue?: string) =>
    new OrreryError(
      "NOT_SUPPORTED",
      `agent ${agent.id} has driver: codex-app-server, which does not carry ${what} yet${issue ? ` (${issue})` : ""}. ` +
        `Orrery refuses the session rather than run it without; remove driver to run Codex through its ACP adapter.`,
      { agentId: agent.id, option: what },
    );
  // Directories Orrery's checks would treat as the agent's that Codex's sandbox would not.
  if (options.additionalDirectories?.length) throw refuse("additional directories");
  // The agent's own MCP servers are carried (#1163): Codex runs them for the thread, each call
  // asked about through Orrery's policy. Orrery's relay is the ACP route's, and refused below.
  if (options.secretDelivery && options.secretDelivery !== ENV_SECRET_DELIVERY)
    throw refuse("a secret delivery other than environment variables");
  // The ACP and hook routes' own: nothing on this route would honour them.
  if (options.sessionMeta !== undefined) throw refuse("ACP session metadata");
  if (options.admission !== undefined) throw refuse("a runtime admission");
  if (options.relayMcpServers !== undefined && options.relayMcpServers !== false) throw refuse("relayed MCP servers");
  if (options.requireEmbeddedContext !== undefined) throw refuse("embedded context");
  // `recordFsOperation` is the durable record of Orrery's own file executor, which every run
  // supplies. Orrery's read for Codex (#1173) would use it, but that read runs on Orrery's host,
  // outside Codex's sandbox, so it is not admitted for a step: nothing on this route invokes
  // the callback, and it is not carried. Codex's own reads and writes run inside its sandbox.
  if (options.authorizeCapabilityDelivery !== undefined) throw refuse("capability delivery");
  // The driver's judge advises on commands, on network access (#1184), on an MCP server's form and on a delegated
  // task (#1187). Edit advice is for writes Orrery performs itself, which this route has none of; MCP calls are #1185
  // (parked); outside paths and plans have no ask on this route a person is shown.
  if (options.judgeKinds?.edit || options.judgeKinds?.mcp) throw refuse("a judge for edits or MCP calls", "#1185");
  if (options.judgeKinds?.outsidePath || options.judgeKinds?.plan)
    throw refuse("a judge for outside paths or plans", "#1187");
  const protectedPaths = options.protectedPaths;
  return {
    host: options.host,
    // A code review step's session starts no MCP server (#1176): neither Codex's read-only
    // sandbox nor an ask covers what a server or its tools do, so the agent's servers, and the
    // secrets only they use, are left out of it. An ordinary session keeps them.
    agent: options.readOnly ? { ...agent, mcpServers: [] } : agent,
    cwd: options.cwd,
    // A code review step's session cannot write (#1176): Codex's sandbox is read-only.
    thread: options.readOnly ? { ...CODEX_FACTORY_THREAD, sandbox: "read-only" } : { ...CODEX_FACTORY_THREAD },
    orreryVersion,
    ...(options.env ? { env: options.env } : {}),
    ...(options.logger ? { logger: options.logger } : {}),
    ...(options.clock ? { clock: options.clock } : {}),
    ...(options.secrets !== undefined ? { secrets: options.secrets } : {}),
    ...(options.authorizeSecretUse ? { authorizeSecretUse: options.authorizeSecretUse } : {}),
    ...(options.askPermission ? { askPermission: options.askPermission } : {}),
    // Codex's questions and MCP servers' forms go to a person, as on the ACP route (#1170).
    ...(options.askElicitation ? { askElicitation: options.askElicitation } : {}),
    ...(options.permissionFiles ? { permissionFiles: options.permissionFiles } : {}),
    // The asks are checked against all of them; no writable root of the thread may overlap one
    // the agent may not write.
    ...(protectedPaths
      ? {
          policyProtectedPaths: protectedPaths,
          protectedPaths: [...protectedPaths.readOnly, ...protectedPaths.noAccess],
        }
      : {}),
    ...(options.judgePermission ? { judgePermission: options.judgePermission } : {}),
    ...(options.judgeKinds?.command ||
    options.judgeKinds?.network ||
    options.judgeKinds?.elicitation ||
    options.judgeKinds?.prompt
      ? {
          judgeKinds: {
            ...(options.judgeKinds.command ? { command: options.judgeKinds.command } : {}),
            // Advice on the network access a command ask carries, by host (#1184).
            ...(options.judgeKinds.network ? { network: options.judgeKinds.network } : {}),
            // Advice on an MCP server's form and on a delegated task (#1187).
            ...(options.judgeKinds.elicitation ? { elicitation: options.judgeKinds.elicitation } : {}),
            ...(options.judgeKinds.prompt ? { prompt: options.judgeKinds.prompt } : {}),
          },
        }
      : {}),
    ...(options.onPermission ? { onPermission: options.onPermission } : {}),
    // The owner's `tool.pre` and `permission.request` hooks (#1939), when the engine was given any.
    ...(options.toolHooks ? { toolHooks: options.toolHooks } : {}),
    // Orrery's own step tools (#1173) in an ordinary session: the step's plan and its
    // deliverables. Not Orrery's read, which is admitted explicitly only (#1638 review). A code
    // review's session gets none (#1176).
    // The peer tools (#376; experimental `peer-collaboration`) join them in the `orrery` namespace when
    // the step's participant was offered them, and so do the project memory tools (#1815).
    ...(options.readOnly
      ? {}
      : {
          orreryTools: { ...(peers ? { peers } : {}), ...(memory ? { memory } : {}) },
        }),
    // Run-level redaction: every secret value the app-server is given, before it says anything.
    ...(options.onSecretValues ? { onSecretValues: options.onSecretValues } : {}),
    ...(options.resumeSessionId ? { resumeThreadId: options.resumeSessionId } : {}),
    ...(options.requireContextRecovery !== undefined ? { requireContextRecovery: options.requireContextRecovery } : {}),
    ...(options.onSessionContinuity ? { onSessionContinuity: options.onSessionContinuity } : {}),
    ...(options.exitGraceMs !== undefined ? { exitGraceMs: options.exitGraceMs } : {}),
    ...(options.cancelGraceMs !== undefined ? { cancelGraceMs: options.cancelGraceMs } : {}),
    ...(options.onUsageLimits ? { onRateLimits: usageLimitsReporter(options.onUsageLimits, options.clock) } : {}),
  };
}

/**
 * The session's usage-limit reports, one bucket at a time, as the agent's usage limits (#1179):
 * every bucket known so far, and `null` once Codex's reports no longer hold.
 */
function usageLimitsReporter(
  report: NonNullable<OpenSessionOptions["onUsageLimits"]>,
  clock: OpenSessionOptions["clock"],
): NonNullable<OpenCodexAppServerSessionOptions["onRateLimits"]> {
  const buckets = new Map<string, CodexRateLimits>();
  return (limits) => {
    if (limits === null) {
      buckets.clear();
      report(null);
      return;
    }
    buckets.set(codexLimitBucket(limits), limits);
    report(codexAgentUsageLimits([...buckets.values()], (clock ?? systemClock).isoNow()));
  };
}
