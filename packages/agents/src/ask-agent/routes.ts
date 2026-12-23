/**
 * The three ways Orrery starts an agent to answer one question (`asker.ts`): the Claude Agent SDK,
 * Codex's app-server and ACP, each on the agent's own sign-in.
 *
 * Every session is a new one in an empty directory, with a policy that denies every tool call:
 *
 * - **Claude Agent SDK**: no tools at all (`toolOnly` with no servers, `claude-sdk/tool-only.ts`),
 *   the caller's instructions as the whole system prompt, and no transcript kept.
 * - **Codex app-server**: an ephemeral thread with the caller's instructions, in the read-only
 *   sandbox. Codex's own tools remain, so a turn can still read files before Orrery hears of it.
 * - **ACP**: the agent as it ships. Its tools, its system prompt and its saved history are its own.
 *
 * Only `command`, `args`, literal `env` and the driver of the agent's config are used: none of its
 * permissions, MCP servers, hooks or Claude Code settings reach these sessions.
 */
import { AgentSpecSchema, isSecretRef, LOCAL_HOST_ID, OrreryError, type AgentSpec, type Logger } from "@orrery/core";
import { openAcpSession } from "../acp-session.js";
import { claudeSdkPreflight, isClaudeCredentialVariable } from "../claude-sdk/launch.js";
import { openClaudeSdkSession } from "../claude-sdk/session.js";
import { openCodexAppServerSession, type OpenCodexAppServerSessionOptions } from "../codex-app-server-session.js";
import type { AgentHost, AgentProcessHandle } from "../host.js";
import { LocalHost } from "../hosts/local-host.js";
import type { AgentSession, PromptOptions } from "../session.js";

export type AgentAskRoute = "claude-agent-sdk" | "codex-app-server" | "acp";
/** Whose bill a question goes on: the person's plan, an API key, or not known. */
export type AgentAskAccount = "plan" | "api-key" | "unknown";

export interface AgentAskUsage {
  /** Every input token the model read, cached ones included. */
  inputTokens: number;
  outputTokens: number;
}

export interface AskRouteOptions {
  agent: AgentSpec;
  /** What the model is told, fixed for every question. */
  system: string;
  /** The JSON Schema the answer is asked to match. */
  schema: Record<string, unknown>;
  cwd: string;
  signal: AbortSignal;
  logger: Logger;
  /** Called when the agent does anything but answer. */
  onToolUse: () => void;
}

export interface AskSession {
  session: AgentSession;
  account: AgentAskAccount;
  version?: string | undefined;
  /** The question as this route sends it. */
  prompt(text: string): { text: string; options: PromptOptions };
  /** The model behind the answer and what it cost, once the turn ended, where the route reports them. */
  answered(): { model?: string | undefined; usage?: AgentAskUsage | undefined };
}

/** Test seams: the host processes start on, and the Codex opener's own. */
export interface AskRouteSeams {
  host?: (() => AgentHost) | undefined;
  codex?: Partial<OpenCodexAppServerSessionOptions> | undefined;
}

export function askRoute(agent: Pick<AgentSpec, "driver">): AgentAskRoute {
  return agent.driver ?? "acp";
}

/** The agent as these sessions use it, or the refusal of one that cannot be asked. */
export function askableAgent(agent: AgentSpec): AgentSpec {
  const refuse = (why: string) =>
    new OrreryError("NOT_SUPPORTED", `agent ${agent.id} cannot be asked a question: ${why}`, { agentId: agent.id });
  if (agent.type !== "acp") throw refuse("its steps run on another daemon");
  if (agent.hostId !== LOCAL_HOST_ID) throw refuse("it runs on another machine");
  if (Object.values(agent.env).some((v) => isSecretRef(v))) throw refuse("its env uses secret references");
  return AgentSpecSchema.parse({
    id: agent.id,
    type: agent.type,
    command: agent.command,
    args: agent.args,
    env: agent.env,
    ...(agent.driver ? { driver: agent.driver } : {}),
    permissions: { default: "deny", rules: [] },
    cancelGraceMs: 1_000,
  });
}

/**
 * Variables of Orrery's own environment these agents do not inherit: any API key, and what
 * chooses Claude's account or provider. A question then runs on the agent's own sign-in unless
 * the agent's `env` sets a key itself.
 */
export function withheldFromAsk(name: string): boolean {
  return isClaudeCredentialVariable(name) || /(?:^|_)API_KEY$/i.test(name);
}

const schemaText = (schema: Record<string, unknown>) =>
  `Answer with one JSON value that matches this JSON Schema, and nothing before or after it:\n${JSON.stringify(schema)}`;

/**
 * Opens a session on a local host whose agents do not inherit the withheld variables. The Codex and
 * ACP openers take no signal, so a cancelled start stops the process they started instead.
 */
async function onAskHost(
  o: AskRouteOptions,
  seams: AskRouteSeams,
  open: (host: AgentHost) => Promise<AgentSession>,
): Promise<AgentSession> {
  const host = seams.host?.() ?? new LocalHost({ id: LOCAL_HOST_ID, type: "local" });
  const spawnAgent = host.spawnAgent.bind(host);
  let started: AgentProcessHandle | undefined;
  const stop = () => started?.kill();
  host.spawnAgent = async (agent, options) => {
    started = await spawnAgent(agent, {
      ...options,
      withheldEnv: [...(options.withheldEnv ?? []), ...Object.keys(process.env).filter(withheldFromAsk)],
    });
    if (o.signal.aborted) stop();
    return started;
  };
  o.signal.addEventListener("abort", stop, { once: true });
  try {
    return await open(host);
  } finally {
    o.signal.removeEventListener("abort", stop);
  }
}

export function openAskSession(o: AskRouteOptions, seams: AskRouteSeams = {}): Promise<AskSession> {
  switch (askRoute(o.agent)) {
    case "claude-agent-sdk":
      return openClaude(o);
    case "codex-app-server":
      return openCodex(o, seams);
    case "acp":
      return openAcp(o, seams);
  }
}

/** Notes a decision on any call, and answers nobody: the policy has already denied it. */
const denied = (o: AskRouteOptions) => ({
  onPermission: () => o.onToolUse(),
  askPermission: async () => {
    o.onToolUse();
    return undefined;
  },
});

async function openClaude(o: AskRouteOptions): Promise<AskSession> {
  const { agent, cwd, signal, logger } = o;
  const baseEnv = Object.fromEntries(Object.entries(process.env).filter(([name]) => !withheldFromAsk(name)));
  // Checked for every session, so a sign-out or another account is noticed at the next one.
  const preflight = await claudeSdkPreflight({ agent, cwd, baseEnv, signal });
  let model: string | undefined;
  let usage: AgentAskUsage | undefined;
  const session = await openClaudeSdkSession({
    agent,
    hostId: LOCAL_HOST_ID,
    cwd,
    preflight,
    toolOnly: { servers: [] },
    // The schema goes in as words: Claude Code's typed result is a tool of its own.
    oneQuestion: { systemPrompt: `${o.system}\n\n${schemaText(o.schema)}`, onModel: (m) => (model = m) },
    ...denied(o),
    signal,
    logger,
  });
  session.onUpdate(({ raw }) => {
    if (raw.sessionUpdate !== "usage_update") return;
    const t = (raw._meta as { orrery?: { tokens?: Record<string, number> } } | undefined)?.orrery?.tokens;
    if (t)
      usage = {
        inputTokens: (t["input"] ?? 0) + (t["cacheRead"] ?? 0) + (t["cacheCreation"] ?? 0),
        outputTokens: t["output"] ?? 0,
      };
  });
  const account =
    preflight.authMethod === "claude.ai" || preflight.authMethod === "oauth_token"
      ? "plan"
      : preflight.authMethod === "api_key" || preflight.authMethod === "api_key_helper"
        ? "api-key"
        : "unknown";
  return {
    session,
    account,
    version: preflight.version,
    prompt: (text) => ({ text, options: {} }),
    answered: () => ({ model, usage }),
  };
}

async function openCodex(o: AskRouteOptions, seams: AskRouteSeams): Promise<AskSession> {
  let account: AgentAskAccount = "unknown";
  let version: string | undefined;
  let usage: AgentAskUsage | undefined;
  const session = await onAskHost(o, seams, (host) =>
    openCodexAppServerSession({
      ...seams.codex,
      host,
      agent: o.agent,
      cwd: o.cwd,
      thread: { approvalPolicy: "on-request", sandbox: "read-only" },
      oneQuestion: { instructions: o.system },
      ...denied(o),
      onAccount: ({ kind }) => (account = kind === "chatgpt" ? "plan" : kind === "apiKey" ? "api-key" : "unknown"),
      onCodexVersion: (v) => (version = v),
      onTokenUsage: ({ total }) => (usage = { inputTokens: total.inputTokens, outputTokens: total.outputTokens }),
      // One question never outlives its app-server.
      recovery: { crashLimit: 0 },
      logger: o.logger,
    }),
  );
  return {
    session,
    get account() {
      return account;
    },
    version,
    prompt: (text) => ({ text, options: { outputSchema: o.schema } }),
    answered: () => ({ usage }),
  };
}

async function openAcp(o: AskRouteOptions, seams: AskRouteSeams): Promise<AskSession> {
  let version: string | undefined;
  const session = await onAskHost(o, seams, (host) =>
    openAcpSession({
      host,
      agent: o.agent,
      cwd: o.cwd,
      ...denied(o),
      sessionMeta: async (info) => {
        version = info ? `${info.name} ${info.version}` : undefined;
        return undefined;
      },
      logger: o.logger,
    }),
  );
  return {
    session,
    // ACP does not say whose account an agent runs on.
    account: "unknown",
    version,
    prompt: (text) => ({ text: `${o.system}\n\n${schemaText(o.schema)}\n\n${text}`, options: {} }),
    answered: () => ({}),
  };
}
