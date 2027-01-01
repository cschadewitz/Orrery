/**
 * A deterministic ACP agent for tests and demos. On every prompt it:
 *  1. parses the Orrery deliverables block from the prompt,
 *  2. streams a few session/update notifications (message chunks, tool calls),
 *  3. writes each deliverable from its playbook straight to disk,
 *  4. returns `end_turn` (or `cancelled` when the client cancelled the turn;
 *     deliverables not yet written at that point are skipped).
 * It keeps a small state file so per-kind counters survive across processes
 * (Orrery opens a fresh process per step by default).
 *
 * It speaks the SDK's unstable surface, which `session/new` needs to declare servers over ACP
 * (`{ type: "acp" }`), whether or not the playbook asks for MCP over ACP. The tradeoff: the many
 * e2e tests that use this agent no longer prove Orrery sends only stable shapes to an agent that
 * did not negotiate MCP over ACP. `acp-stable-boundary.test.ts` and the "no capability, no
 * server" case in `scripted-agent-mcp.test.ts` keep that boundary covered.
 */
import { mkdir, readFile, writeFile } from "node:fs/promises";
import { dirname } from "node:path";
import { randomUUID } from "node:crypto";
// The unstable surface: `session/new` may then declare servers over ACP (`{ type: "acp" }`).
import * as acp from "@agentclientprotocol/sdk/unstable";
import { isMcpServerAcp, McpOverAcpCaller } from "@agentclientprotocol/sdk/unstable";
import {
  appendJsonl,
  configOptionValues,
  parseDeliverablesBlock,
  serializeFrontMatter,
  type SessionConfigOption,
} from "@orrery/core";
import { withFileLock } from "@orrery/store";
import type { McpCall, Playbook, PlaybookEntry } from "./playbook.js";
import { StdioMcpClient } from "./stdio-mcp.js";

export interface ScriptedAgentOptions {
  playbook: Playbook;
  /** JSON file holding per-kind counters. */
  stateFile?: string;
  /** JSONL file where every prompt is appended (for test assertions). */
  promptLog?: string;
  /**
   * JSONL file where every `session/new` is appended as `{cwd, mcpServers}`: each server's
   * name, command, args and the names (never the values) of its environment variables.
   */
  sessionLog?: string;
  /** Advertise ACP `promptCapabilities.embeddedContext` (inline `resource` blocks). */
  embeddedContext?: boolean;
  /** Advertise MCP over ACP, whatever the playbook says (`ORRERY_MCP_OVER_ACP=1`). */
  mcpOverAcp?: boolean;
  name?: string;
}

interface State {
  counts: Record<string, number>;
}

interface SessionState {
  cwd: string;
  turns: number;
  /** Set by `session/cancel`; checked before every write so a cancelled turn stops early. */
  cancelled: boolean;
  /** This session's copy of the playbook's config options. */
  configOptions: SessionConfigOption[];
  /** Wakes the sleeping turn so cancellation is honoured promptly. */
  wake?: () => void;
  /** Aborted by `session/cancel`: ends this turn's in-flight MCP call (`$/cancel_request`). */
  abort?: AbortController;
  /** The servers Orrery declared over ACP (`{ type: "acp" }`), by name. */
  acpServers: Map<string, string>;
  /** The stdio servers `session/new` declared and this agent started (`stdioMcp`), by name. */
  stdioServers: Map<string, StdioMcpClient>;
  /** What the last `peers_list` answered: label to id. */
  peers: Map<string, string>;
  /** The message ids the last `inbox_read` answered. */
  received: string[];
  /** The last `inbox_read` answer's receipt, for `inbox_ack`. */
  receipt?: string;
}

/** Every stdio server this process started (`stdioMcp`): stopped when it exits. */
const liveStdioClients = new Set<StdioMcpClient>();
process.once("exit", () => {
  for (const client of liveStdioClients) client.close();
});

/** Sleep that returns early when the session is cancelled. */
const sleep = (ms: number, session: SessionState) =>
  ms > 0 && !session.cancelled
    ? new Promise<void>((resolve) => {
        const timer = setTimeout(done, ms);
        function done() {
          clearTimeout(timer);
          if (session.wake === done) delete session.wake;
          resolve();
        }
        session.wake = done;
      })
    : Promise.resolve();

export class ScriptedAgent {
  private readonly sessions = new Map<string, SessionState>();
  private readonly mcp = new McpOverAcpCaller({ clientInfo: { name: "orrery-scripted-agent", version: "0.1.0" } });
  constructor(private readonly opts: ScriptedAgentOptions) {}

  private get mcpOverAcp(): boolean {
    return this.opts.mcpOverAcp === true || this.opts.playbook.mcpOverAcp;
  }

  register(app: acp.AgentApp): acp.AgentApp {
    return app
      .onRequest(acp.methods.agent.initialize, () => ({
        protocolVersion: acp.PROTOCOL_VERSION,
        agentCapabilities: {
          loadSession: false,
          ...(this.mcpOverAcp ? { mcpCapabilities: { acp: true } } : {}),
          ...(this.opts.embeddedContext ? { promptCapabilities: { embeddedContext: true } } : {}),
        },
        agentInfo: { name: this.opts.name ?? "orrery-scripted-agent", version: "0.1.0" },
      }))
      .onRequest(acp.methods.agent.authenticate, () => ({}))
      .onRequest(acp.methods.agent.session.new, async (ctx) => {
        const stdio = this.opts.playbook.stdioMcp ? await this.startStdioServers(ctx.params.mcpServers) : undefined;
        if (this.opts.sessionLog) {
          await mkdir(dirname(this.opts.sessionLog), { recursive: true });
          await appendJsonl(this.opts.sessionLog, {
            cwd: ctx.params.cwd,
            mcpServers: ctx.params.mcpServers.map((m) => ({
              name: m.name,
              ...(isMcpServerAcp(m) ? { type: "acp" } : {}),
              ...("command" in m ? { command: m.command, args: m.args, env: (m.env ?? []).map((e) => e.name) } : {}),
            })),
            // With `stdioMcp`: how starting each stdio server went (`started`, or why not).
            ...(stdio ? { stdio: stdio.outcomes } : {}),
          });
        }
        const sessionId = randomUUID();
        const advertised = this.opts.playbook.configOptions;
        const configOptions = advertised ? structuredClone(advertised) : [];
        const acpServers = new Map<string, string>();
        for (const m of ctx.params.mcpServers) if (isMcpServerAcp(m)) acpServers.set(m.name, m.serverId);
        const stdioServers = stdio?.started ?? new Map<string, StdioMcpClient>();
        this.sessions.set(sessionId, {
          cwd: ctx.params.cwd,
          turns: 0,
          cancelled: false,
          configOptions,
          acpServers,
          stdioServers,
          peers: new Map(),
          received: [],
        });
        return advertised ? { sessionId, configOptions: toWire(configOptions) } : { sessionId };
      })
      .onRequest(acp.methods.agent.session.setConfigOption, (ctx) => this.setConfigOption(ctx.params))
      .onNotification(acp.methods.agent.session.cancel, (ctx) => {
        const session = this.sessions.get(ctx.params.sessionId);
        if (!session) return;
        session.cancelled = true;
        session.wake?.();
        session.abort?.abort();
      })
      .onNotification(acp.methods.agent.mcp.message, this.mcp.handleNotification)
      .onRequest(acp.methods.agent.session.prompt, (ctx) => this.prompt(ctx));
  }

  /**
   * Makes `calls` in order over MCP over ACP, logging each with what came back. A call to a
   * server Orrery did not declare is logged as `{ error: "not-declared" }` and sends nothing.
   * Returns false when a call that says `stopOnError` failed, or when the turn was cancelled
   * (which also aborts the call in flight).
   */
  private async mcpCalls(
    ctx: acp.AgentRequestContext<acp.PromptRequest>,
    sessionId: string,
    session: SessionState,
    calls: readonly McpCall[],
  ): Promise<boolean> {
    for (const call of calls) {
      if (session.cancelled) return false;
      const serverId = session.acpServers.get(call.server);
      const stdio = serverId ? undefined : session.stdioServers.get(call.server);
      const unresolved: string[] = [];
      const args = resolveArgs(call.arguments, session, this.opts.playbook.vars, unresolved) as Record<string, unknown>;
      const once = async (): Promise<McpCallOutcome> => {
        if (stdio) {
          try {
            return toolOutcome(await stdio.callTool(call.tool, args, session.abort?.signal));
          } catch (error) {
            return { error: describe(error) };
          }
        }
        if (!serverId) return { error: "not-declared" };
        try {
          const answer = await this.mcp.request(
            ctx.client,
            serverId,
            "tools/call",
            { name: call.tool, arguments: args },
            session.abort ? { signal: session.abort.signal } : undefined,
          );
          return "error" in answer ? { error: answer.error } : toolOutcome(answer.result);
        } catch (error) {
          return { error: describe(error) };
        }
      };
      let outcome = await once();
      remember(call.tool, outcome, session);
      // `untilPeer` (and `untilPresence`): ask again until that peer has registered (and has that
      // presence), within a bound.
      for (let waited = 0; call.untilPeer && !peerFound(call, outcome) && waited < 30_000; waited += 100) {
        if ("error" in outcome || session.cancelled) break;
        await sleep(100, session);
        outcome = await once();
        remember(call.tool, outcome, session);
      }
      if (this.opts.promptLog) {
        await mkdir(dirname(this.opts.promptLog), { recursive: true });
        await appendJsonl(this.opts.promptLog, {
          sessionId,
          turn: session.turns,
          mcpCall: {
            ...(this.opts.playbook.mcpTrace === "full"
              ? { server: call.server, tool: call.tool, arguments: args, ...outcome }
              : traceMetadata(call, args, outcome)),
            // Placeholders that found nothing (`peer:<label>`, `var:NAME`): a fixture error to
            // fix, not a value worth hiding. Logged in both modes.
            ...(unresolved.length ? { unresolved } : {}),
          },
        });
      }
      if (session.cancelled) return false;
      const failed = "error" in outcome || outcome.isError === true;
      if (failed && call.stopOnError) return false;
    }
    return true;
  }

  /**
   * Start each stdio server `session/new` declared, initialize it and list its tools, as an agent
   * without MCP over ACP does when a session starts (`stdioMcp`). One that fails to start is left
   * out: a call to it is then `not-declared`. Every one is stopped when this process exits.
   */
  private async startStdioServers(
    servers: readonly acp.McpServer[],
  ): Promise<{ started: Map<string, StdioMcpClient>; outcomes: Record<string, string> }> {
    const started = new Map<string, StdioMcpClient>();
    const outcomes: Record<string, string> = {};
    for (const m of servers) {
      if (isMcpServerAcp(m) || !("command" in m) || typeof m.command !== "string") continue;
      const env = Object.fromEntries((m.env ?? []).map((e) => [e.name, e.value]));
      const client = new StdioMcpClient({ command: m.command, args: m.args ?? [], env });
      liveStdioClients.add(client);
      try {
        const tools = await client.start(AbortSignal.timeout(20_000));
        started.set(m.name, client);
        outcomes[m.name] = `started: ${tools.length} tools`;
      } catch (error) {
        outcomes[m.name] = `failed: ${describe(error)}`;
        client.close();
        liveStdioClients.delete(client);
      }
    }
    return { started, outcomes };
  }

  /**
   * Update one option's `currentValue` and answer with the full list, as ACP requires. The set
   * is appended to the prompt log as `{sessionId, configId, value}` so a test can assert it
   * arrived. An unknown option, a value the select does not offer, or a type mismatch is refused.
   */
  private async setConfigOption(
    params: acp.SetSessionConfigOptionRequest,
  ): Promise<acp.SetSessionConfigOptionResponse> {
    const { sessionId, configId, value } = params;
    const session = this.sessions.get(sessionId);
    if (!session) throw acp.RequestError.invalidParams({ sessionId, reason: "unknown session" });
    const option = session.configOptions.find((o) => o.id === configId);
    if (!option) throw acp.RequestError.invalidParams({ configId, reason: "unknown config option" });
    if (option.type === "boolean") {
      if (typeof value !== "boolean") throw acp.RequestError.invalidParams({ configId, reason: "expected a boolean" });
      option.currentValue = value;
    } else {
      if (typeof value !== "string" || !configOptionValues(option).some((o) => o.value === value)) {
        throw acp.RequestError.invalidParams({ configId, value, reason: "value not offered" });
      }
      option.currentValue = value;
    }
    if (this.opts.promptLog) {
      await mkdir(dirname(this.opts.promptLog), { recursive: true });
      await appendJsonl(this.opts.promptLog, { sessionId, configId, value });
    }
    return { configOptions: toWire(session.configOptions) };
  }

  private async loadState(): Promise<State> {
    if (!this.opts.stateFile) return { counts: {} };
    try {
      return JSON.parse(await readFile(this.opts.stateFile, "utf8")) as State;
    } catch {
      return { counts: {} };
    }
  }
  private async saveState(s: State): Promise<void> {
    if (!this.opts.stateFile) return;
    await mkdir(dirname(this.opts.stateFile), { recursive: true });
    await writeFile(this.opts.stateFile, JSON.stringify(s), "utf8");
  }

  private pick(kind: string, n: number): PlaybookEntry {
    const list = this.opts.playbook.kinds[kind];
    if (!list || list.length === 0) return this.opts.playbook.default;
    return list[Math.min(n - 1, list.length - 1)]!;
  }

  private async prompt(ctx: acp.AgentRequestContext<acp.PromptRequest>): Promise<acp.PromptResponse> {
    const { sessionId, prompt } = ctx.params;
    const session = this.sessions.get(sessionId);
    if (!session) throw acp.RequestError.invalidParams({ sessionId, reason: "unknown session" });
    session.turns++;
    session.cancelled = false;
    session.abort = new AbortController();
    const text = prompt.map((b) => (b.type === "text" ? b.text : `[${b.type}]`)).join("\n");
    if (this.opts.promptLog) {
      await mkdir(dirname(this.opts.promptLog), { recursive: true });
      const resources = prompt.flatMap((b) =>
        b.type === "resource"
          ? [{ uri: b.resource.uri, ...("text" in b.resource ? { text: b.resource.text } : {}) }]
          : [],
      );
      await appendJsonl(this.opts.promptLog, {
        sessionId,
        turn: session.turns,
        cwd: session.cwd,
        text,
        ...(resources.length ? { resources } : {}),
      });
    }
    const say = (t: string) =>
      ctx.client.notify(acp.methods.client.session.update, {
        sessionId,
        update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: t } },
      });
    const delay = this.opts.playbook.delayMs;

    await say(this.opts.playbook.greeting + "\n");
    const turnCalls = this.opts.playbook.turnCalls[session.turns - 1];
    // A failed `stopOnError` call ends the turn here: no deliverable is written after it.
    if (turnCalls?.length && !(await this.mcpCalls(ctx, sessionId, session, turnCalls))) {
      if (session.cancelled) {
        await say("Turn cancelled by the client during a tool call.\n");
        return { stopReason: "cancelled" };
      }
      await say("A turn-level tool call failed; stopping this turn.\n");
      return { stopReason: "end_turn" };
    }
    const deliverables = parseDeliverablesBlock(text);
    if (deliverables.length === 0) {
      await say("No deliverables block found; nothing to do.\n");
      return { stopReason: "end_turn" };
    }
    const deliver = async (): Promise<acp.PromptResponse> => {
      const state = await this.loadState();
      let stopReason: acp.StopReason = "end_turn";

      for (const d of deliverables) {
        const n = (state.counts[d.kind] ?? 0) + 1;
        const entry = this.pick(d.kind, n);
        if (entry.hang) {
          // A deadlocked agent: no response, no reaction to session/cancel. Only a kill ends this.
          await say(`Hanging on ${d.kind} (playbook says hang).\n`);
          await new Promise<never>(() => {});
        }
        if (entry.setConfig) {
          const option = session.configOptions.find((o) => o.id === entry.setConfig!.configId);
          const value = entry.setConfig.value;
          if (option) {
            if (option.type === "boolean" && typeof value === "boolean") option.currentValue = value;
            if (option.type === "select" && typeof value === "string") option.currentValue = value;
            await ctx.client.notify(acp.methods.client.session.update, {
              sessionId,
              update: { sessionUpdate: "config_option_update", configOptions: toWire(session.configOptions) },
            });
          }
        }
        await sleep(entry.delayMs ?? delay, session);
        const callsOk = entry.mcpCalls?.length ? await this.mcpCalls(ctx, sessionId, session, entry.mcpCalls) : true;
        if (session.cancelled) {
          // Leave the counter alone: the entry was never consumed, so a follow-up turn replays it.
          await say(`Turn cancelled by the client before writing ${d.kind}.\n`);
          stopReason = "cancelled";
          break;
        }
        state.counts[d.kind] = n;
        if (!callsOk) {
          await say(`A tool call for ${d.kind} failed; not writing it.\n`);
          continue;
        }
        if (entry.say) await say(substitute(entry.say, { kind: d.kind, path: d.path, n, prompt: text }, entry) + "\n");
        if (entry.skip) {
          await say(`Skipping ${d.kind} (playbook says skip).\n`);
          continue;
        }
        const toolCallId = `write-${d.kind}-${n}`;
        await ctx.client.notify(acp.methods.client.session.update, {
          sessionId,
          update: {
            sessionUpdate: "tool_call",
            toolCallId,
            title: `Write ${d.kind} to ${d.path}`,
            kind: "edit",
            status: "in_progress",
            locations: [{ path: d.path }],
          },
        });
        if (entry.returns) {
          const pictures = await Promise.all(entry.returns.map((file) => readFile(file, "base64")));
          await ctx.client.notify(acp.methods.client.session.update, {
            sessionId,
            update: {
              sessionUpdate: "tool_call_update",
              toolCallId,
              content: pictures.map((data) => ({
                type: "content",
                content: { type: "image", data, mimeType: "image/png" },
              })),
            },
          });
        }
        let answer = "";
        if (entry.elicit) {
          const { mode = "form", ...rest } = entry.elicit;
          try {
            const res = await ctx.client.request(acp.methods.client.elicitation.create, {
              sessionId,
              toolCallId,
              mode,
              ...rest,
            } as acp.CreateElicitationRequest);
            answer = JSON.stringify(res);
          } catch (error) {
            const code = (error as { code?: unknown }).code;
            answer = `error:${typeof code === "number" ? code : "unknown"}`;
          }
        }
        if (entry.askPermission) {
          const permissionPath = entry.permissionPath ?? d.path;
          const res = await ctx.client.request(acp.methods.client.session.requestPermission, {
            sessionId,
            toolCall: {
              toolCallId,
              title: `Write ${permissionPath}`,
              kind: "edit",
              locations: [{ path: permissionPath }],
            },
            options: [
              { optionId: "allow", name: "Allow", kind: "allow_once" },
              { optionId: "deny", name: "Deny", kind: "reject_once" },
            ],
          });
          if (res.outcome.outcome !== "selected" || res.outcome.optionId !== "allow") {
            await ctx.client.notify(acp.methods.client.session.update, {
              sessionId,
              update: { sessionUpdate: "tool_call_update", toolCallId, status: "failed" },
            });
            await say(`Permission denied for ${d.path}.\n`);
            continue;
          }
        }
        const content =
          entry.file === undefined
            ? renderEntry(entry, { kind: d.kind, path: d.path, n, prompt: text, answer })
            : await readFile(entry.file);
        await mkdir(dirname(d.path), { recursive: true });
        await writeFile(d.path, content);
        await ctx.client.notify(acp.methods.client.session.update, {
          sessionId,
          update: { sessionUpdate: "tool_call_update", toolCallId, status: "completed" },
        });
        await say(
          `Wrote ${d.kind} (${content.length} ${typeof content === "string" ? "chars" : "bytes"}) to ${d.path}\n`,
        );
        if (entry.stopReason) stopReason = entry.stopReason;
      }
      await this.saveState(state);
      return { stopReason };
    };
    if (!this.opts.stateFile) return deliver();
    // Keep read, selection, awaited deliverable work and commit in one transaction.
    // Reserving counts before the work would consume entries on errors/cancellation.
    // The store mutex awaits the callback and releases on return or throw; its owner
    // checks never evict a live/unknown process merely because a turn takes time.
    await mkdir(dirname(this.opts.stateFile), { recursive: true });
    return withFileLock(`${this.opts.stateFile}.lock`, deliver);
  }
}

/** What one MCP tool call answered: its text content and error flag, or a transport-level error. */
type McpCallOutcome = { text: string; isError?: boolean; json?: unknown } | { error: unknown };

function toolOutcome(result: unknown): McpCallOutcome {
  const r = (result ?? {}) as { content?: { type?: string; text?: string }[]; isError?: boolean };
  const text = (r.content ?? [])
    .filter((c) => c.type === "text" && typeof c.text === "string")
    .map((c) => c.text)
    .join("\n");
  let json: unknown;
  try {
    json = JSON.parse(text);
  } catch {
    json = undefined;
  }
  return { text, ...(r.isError ? { isError: true } : {}), ...(json !== undefined ? { json } : {}) };
}

function describe(error: unknown): string {
  if (error && typeof error === "object" && "code" in error) return `code:${String(error.code)}`;
  return error instanceof Error ? error.message : String(error);
}

/** Whether a `peers_list` answer has the peer `call` waits for, in the presence it waits for. */
function peerFound(call: McpCall, outcome: McpCallOutcome): boolean {
  if (!("json" in outcome) || outcome.isError) return false;
  const peers = (outcome.json as { peers?: unknown } | undefined)?.peers;
  return (
    Array.isArray(peers) &&
    (peers as { label?: unknown; presence?: unknown }[]).some(
      (p) => p.label === call.untilPeer && (!call.untilPresence || p.presence === call.untilPresence),
    )
  );
}

/** Keeps what later placeholders resolve from: the peers by label, the ids last received. */
function remember(tool: string, outcome: McpCallOutcome, session: SessionState): void {
  if (!("json" in outcome) || outcome.isError) return;
  const json = outcome.json as Record<string, unknown> | undefined;
  if (tool === "peers_list" && Array.isArray(json?.["peers"])) {
    session.peers.clear();
    for (const p of json["peers"] as { id?: unknown; label?: unknown }[])
      if (typeof p.id === "string" && typeof p.label === "string") session.peers.set(p.label, p.id);
  }
  if (tool === "inbox_read" && Array.isArray(json?.["messages"])) {
    session.received = (json["messages"] as { message_id?: unknown }[])
      .map((m) => m.message_id)
      .filter((id): id is string => typeof id === "string");
    const receipt = json["receipt"];
    if (typeof receipt === "string") session.receipt = receipt;
    else delete session.receipt;
  }
}

/**
 * The call's arguments with `{peer:<label>}`, `"{received}"`, `"{receipt}"` and `{var:NAME}` filled in. A
 * placeholder that finds nothing becomes `unknown-peer:<label>` / `unknown-var:NAME` (sent as is,
 * so the call stays deterministic) and is added to `unresolved` for the log.
 */
function resolveArgs(
  value: unknown,
  session: SessionState,
  vars: Readonly<Record<string, string>>,
  unresolved: string[],
): unknown {
  if (typeof value === "string") {
    if (value === "{received}") return [...session.received];
    if (value === "{receipt}") {
      if (session.receipt === undefined) unresolved.push("receipt");
      return session.receipt ?? "unknown-receipt";
    }
    return value
      .replace(/\{peer:([^}]+)\}/g, (_, label: string) => {
        const id = session.peers.get(label);
        if (id === undefined) unresolved.push(`peer:${label}`);
        return id ?? `unknown-peer:${label}`;
      })
      .replace(/\{var:([A-Za-z_][A-Za-z0-9_]*)\}/g, (_, name: string) => {
        if (Object.hasOwn(vars, name)) return vars[name]!;
        unresolved.push(`var:${name}`);
        return `unknown-var:${name}`;
      });
  }
  if (Array.isArray(value))
    return value.flatMap((item) =>
      item === "{received}" ? [...session.received] : [resolveArgs(item, session, vars, unresolved)],
    );
  if (value && typeof value === "object")
    return Object.fromEntries(Object.entries(value).map(([k, v]) => [k, resolveArgs(v, session, vars, unresolved)]));
  return value;
}

/** What the prompt log keeps of a call by default: no argument values, no answer content. */
function traceMetadata(call: McpCall, args: Record<string, unknown>, outcome: McpCallOutcome) {
  const failed = "error" in outcome;
  return {
    server: call.server,
    tool: call.tool,
    argumentNames: Object.keys(args).sort(),
    outcome: failed ? ("error" as const) : outcome.isError === true ? ("is-error" as const) : ("ok" as const),
    ...(failed && outcome.error === "not-declared" ? { notDeclared: true } : {}),
    answerBytes: failed ? 0 : Buffer.byteLength(JSON.stringify(outcome), "utf8"),
  };
}

/** A copy in the SDK's wire shape; the JSON round trip drops the keys zod leaves `undefined`. */
function toWire(options: SessionConfigOption[]): acp.SessionConfigOption[] {
  return JSON.parse(JSON.stringify(options)) as acp.SessionConfigOption[];
}

type EntryVars = { kind: string; path: string; n: number; prompt: string; answer?: string };

function substitute(s: string, vars: EntryVars, entry: PlaybookEntry): string {
  const extract = entry.extract === undefined ? "" : (new RegExp(entry.extract).exec(vars.prompt)?.[1] ?? "");
  return s
    .replace(/\{(kind|path|n|prompt|extract|answer)\}/g, (_, k: keyof EntryVars | "extract") =>
      k === "extract" ? extract : String(vars[k] ?? ""),
    )
    .replace(/\{env:([A-Za-z_][A-Za-z0-9_]*)\}/g, (_, name: string) => process.env[name] ?? "");
}

function renderEntry(entry: PlaybookEntry, vars: EntryVars): string {
  const sub = (s: string) => substitute(s, vars, entry);
  if (entry.content !== undefined) return sub(entry.content);
  const body = sub(entry.body ?? `# ${vars.kind}\n\nGenerated by the scripted agent (occurrence ${vars.n}).\n`);
  return serializeFrontMatter({ data: { status: "done", ...(entry.data ?? {}) }, body });
}
