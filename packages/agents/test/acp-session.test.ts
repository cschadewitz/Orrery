/**
 * Cancellation is only a notification in ACP. A wedged agent (deadlocked, or
 * behind a stalled transport) never answers it, so the session must stop
 * waiting on its own: after `cancelGraceMs` the prompt fails and the process
 * is killed, escalating to SIGKILL when SIGTERM is ignored.
 *
 * Session config options (#185): what `session/new` advertises is kept and normalised, a
 * `session/set_config_option` replaces it with the full list the agent returns, and an
 * unsolicited `config_option_update` lands in the same cache.
 */
import { mkdtemp, readFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { AgentSpecSchema, OrreryError, silentLogger, type Logger, type SessionConfigOption } from "@orrery/core";
import {
  LocalHost,
  openAcpSession,
  type AgentProcessHandle,
  type AgentSession,
  type OpenSessionOptions,
  type SessionUpdateEvent,
} from "@orrery/agents";
import { scriptedAgentSpec } from "@orrery/testing";

/**
 * A minimal ACP agent over stdio that completes the handshake and then wedges:
 * `session/prompt` is never answered. By default `session/cancel` is ignored;
 * with COOPERATIVE=1 it ends the pending turn with `cancelled`, and with
 * IGNORE_TERM=1 the process also shrugs off SIGTERM.
 */
const wedgedAgent = `
const rl = require("node:readline").createInterface({ input: process.stdin });
const reply = (id, result) => process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id, result }) + "\\n");
let pendingPrompt;
rl.on("line", (line) => {
  const m = JSON.parse(line);
  if (m.method === "initialize") reply(m.id, { protocolVersion: m.params.protocolVersion, agentCapabilities: { loadSession: false }, agentInfo: { name: "wedged", version: "0" } });
  else if (m.method === "session/new") reply(m.id, { sessionId: "s1" });
  else if (m.method === "session/prompt") pendingPrompt = m.id;
  else if (m.method === "session/cancel" && process.env.COOPERATIVE && pendingPrompt !== undefined) reply(pendingPrompt, { stopReason: "cancelled" });
});
if (process.env.IGNORE_TERM) process.on("SIGTERM", () => {});
setInterval(() => {}, 1000);
`;

const pending = Symbol("pending");
const settled = <T>(p: Promise<T>, ms = 100) =>
  Promise.race([p, new Promise<typeof pending>((r) => setTimeout(() => r(pending), ms))]);

const sessions: AgentSession[] = [];
afterEach(async () => {
  for (const s of sessions.splice(0)) await s.close();
});

async function open(env: Record<string, string> = {}, cancelGraceMs = 200, exitGraceMs?: number) {
  const host = new LocalHost({ id: "local", type: "local" });
  let proc: AgentProcessHandle | undefined;
  const spawn = host.spawnAgent.bind(host);
  host.spawnAgent = async (...args) => (proc = await spawn(...args));
  const agent = AgentSpecSchema.parse({
    id: "wedged",
    command: process.execPath,
    args: ["-e", wedgedAgent],
    env,
    cancelGraceMs,
  });
  const session = await openAcpSession({
    host,
    agent,
    cwd: process.cwd(),
    ...(exitGraceMs === undefined ? {} : { exitGraceMs }),
  });
  sessions.push(session);
  return { session, proc: proc! };
}

describe("acp session cancellation", () => {
  it("kills an agent that ignores session/cancel after the turn timeout", async () => {
    const { session, proc } = await open();
    const started = Date.now();
    const err = await session.prompt("go", { timeoutMs: 50 }).then(
      () => undefined,
      (e: unknown) => e,
    );
    expect(err).toBeInstanceOf(OrreryError);
    expect((err as OrreryError).code).toBe("AGENT_TRANSPORT");
    expect((err as OrreryError).message).toMatch(/turn timed out after 50ms/);
    expect(Date.now() - started).toBeLessThan(2000);
    await session.closed;
    expect(await settled(proc.exited, 1000)).not.toBe(pending);
    // The session is unusable afterwards, and says so instead of hanging.
    await expect(session.prompt("again")).rejects.toThrow();
  });

  it("kills an agent that ignores session/cancel after an abort", async () => {
    const { session, proc } = await open();
    const ac = new AbortController();
    const turn = session.prompt("go", { signal: ac.signal });
    await new Promise((r) => setTimeout(r, 30));
    ac.abort("operator cancelled");
    await expect(turn).rejects.toMatchObject({
      code: "AGENT_TRANSPORT",
      message: expect.stringMatching(/aborted: operator cancelled/),
    });
    expect(await settled(proc.exited, 1000)).not.toBe(pending);
    // The failed turn is over: close() must not wait on anything.
    await expect(settled(session.close(), 500)).resolves.not.toBe(pending);
  });

  it("escalates to SIGKILL when the wedged agent ignores SIGTERM too", async () => {
    // The handshake only completes after the agent has run its top level, so its SIGTERM handler
    // is in place by the time the turn times out; the short grace then ends the SIGTERM wait.
    const { session, proc } = await open({ IGNORE_TERM: "1" }, 200, 200);
    await expect(session.prompt("go", { timeoutMs: 20 })).rejects.toMatchObject({ code: "AGENT_TRANSPORT" });
    const exit = await settled(proc.exited, 5000);
    expect(exit).not.toBe(pending);
    // Windows SIGTERM is unconditional termination, even with an installed listener.
    expect((exit as { signal: string | null }).signal).toBe(process.platform === "win32" ? "SIGTERM" : "SIGKILL");
  });

  it("rejects a prompt whose signal is already aborted without sending it", async () => {
    const { session, proc } = await open();
    const ac = new AbortController();
    ac.abort("too late");
    await expect(session.prompt("go", { signal: ac.signal })).rejects.toMatchObject({ code: "CANCELLED" });
    expect(await settled(proc.exited)).toBe(pending); // nothing was killed
  });

  it("leaves a cooperative agent alone once it ends the cancelled turn", async () => {
    const { session, proc } = await open({ COOPERATIVE: "1" });
    const turn = session.prompt("go", { timeoutMs: 20 });
    await expect(turn).resolves.toMatchObject({ stopReason: "cancelled" });
    // Grace timer was cleared: the process is still there well after cancelGraceMs.
    expect(await settled(proc.exited, 400)).toBe(pending);
    expect(await settled(session.closed)).toBe(pending);
  });

  it("cancel() itself is enforced, not just the timeout and the signal", async () => {
    const { session, proc } = await open();
    const turn = session.prompt("go");
    await new Promise((r) => setTimeout(r, 30));
    await session.cancel();
    await expect(turn).rejects.toMatchObject({
      code: "AGENT_TRANSPORT",
      message: expect.stringMatching(/cancel requested/),
    });
    expect(await settled(proc.exited, 1000)).not.toBe(pending);
  });
});

const MODEL_OPTION: SessionConfigOption = {
  type: "select",
  id: "model",
  name: "Model",
  category: "model",
  currentValue: "sonnet",
  options: [
    { value: "sonnet", name: "Sonnet" },
    { value: "opus", name: "Opus", description: "Most capable" },
  ],
};
const THINKING_OPTION: SessionConfigOption = {
  type: "boolean",
  id: "thinking",
  name: "Extended thinking",
  category: "thought_level",
  currentValue: false,
};

/**
 * An agent that advertises what CONFIG / MODES say in `session/new`, and on every prompt sends
 * an unsolicited `config_option_update` carrying UPDATE before ending the turn.
 */
const configAgent = `
const rl = require("node:readline").createInterface({ input: process.stdin });
const send = (m) => process.stdout.write(JSON.stringify({ jsonrpc: "2.0", ...m }) + "\\n");
rl.on("line", (line) => {
  const m = JSON.parse(line);
  if (m.method === "initialize") {
    require("node:fs").writeFileSync(process.env.INIT_LOG, JSON.stringify(m.params));
    send({ id: m.id, result: { protocolVersion: m.params.protocolVersion, agentCapabilities: {}, agentInfo: { name: "cfg", version: "0" } } });
  } else if (m.method === "session/new") {
    const result = { sessionId: "s1" };
    if (process.env.CONFIG) result.configOptions = JSON.parse(process.env.CONFIG);
    if (process.env.MODES) result.modes = JSON.parse(process.env.MODES);
    send({ id: m.id, result });
  } else if (m.method === "session/prompt") {
    send({ method: "session/update", params: { sessionId: "s1", update: { sessionUpdate: "config_option_update", configOptions: JSON.parse(process.env.UPDATE) } } });
    send({ id: m.id, result: { stopReason: "end_turn" } });
  }
});
`;

async function openConfigAgent(env: Record<string, string>) {
  const dir = await mkdtemp(join(tmpdir(), "orrery-cfg-"));
  const host = new LocalHost({ id: "local", type: "local" });
  const agent = AgentSpecSchema.parse({
    id: "cfg",
    command: process.execPath,
    args: ["-e", configAgent],
    env: { INIT_LOG: join(dir, "init.json"), UPDATE: "[]", ...env },
  });
  const session = await openAcpSession({ host, agent, cwd: process.cwd() });
  sessions.push(session);
  return { session, initLog: join(dir, "init.json") };
}

describe("acp session config options", () => {
  it("keeps a model select, sets it, and takes the full list the agent returns", async () => {
    const dir = await mkdtemp(join(tmpdir(), "orrery-cfg-"));
    const promptLog = join(dir, "prompts.jsonl");
    const agent = scriptedAgentSpec({ promptLog, configOptions: [MODEL_OPTION, THINKING_OPTION] });
    const host = new LocalHost({ id: "local", type: "local" });
    const session = await openAcpSession({ host, agent, cwd: dir });
    sessions.push(session);

    expect(session.configOptions).toEqual([MODEL_OPTION, THINKING_OPTION]);
    const model = session.configOptions.find((o) => o.category === "model");
    expect(model).toMatchObject({ type: "select", currentValue: "sonnet" });

    const after = await session.setConfigOption("model", "opus");
    // The full list comes back, not just the option that changed.
    expect(after).toEqual([{ ...MODEL_OPTION, currentValue: "opus" }, THINKING_OPTION]);
    expect(session.configOptions).toEqual(after);

    await session.setConfigOption("thinking", true);
    expect(session.configOptions.find((o) => o.id === "thinking")?.currentValue).toBe(true);

    const log = (await readFile(promptLog, "utf8"))
      .trim()
      .split("\n")
      .map((l) => JSON.parse(l) as Record<string, unknown>);
    expect(log).toEqual([
      { sessionId: session.acpSessionId, configId: "model", value: "opus" },
      { sessionId: session.acpSessionId, configId: "thinking", value: true },
    ]);

    // A value the select does not offer is the agent's to refuse, and the cache is left alone.
    await expect(session.setConfigOption("model", "gpt-9")).rejects.toMatchObject({ code: "AGENT_PROTOCOL" });
    expect(session.configOptions.find((o) => o.id === "model")?.currentValue).toBe("opus");
  });

  it("lands an unsolicited config_option_update in the cache and emits it as an update", async () => {
    const grouped: SessionConfigOption = {
      type: "select",
      id: "model",
      name: "Model",
      category: "model",
      currentValue: "opus",
      options: [{ group: "anthropic", name: "Anthropic", options: [{ value: "opus", name: "Opus" }] }],
    };
    const { session, initLog } = await openConfigAgent({
      CONFIG: JSON.stringify([MODEL_OPTION]),
      UPDATE: JSON.stringify([grouped]),
    });
    expect(session.configOptions).toEqual([MODEL_OPTION]);
    // Orrery says it can set boolean options too.
    const init = JSON.parse(await readFile(initLog, "utf8")) as { clientCapabilities: unknown };
    expect(init.clientCapabilities).toMatchObject({ session: { configOptions: { boolean: {} } } });

    const seen: SessionUpdateEvent[] = [];
    session.onUpdate((e) => seen.push(e));
    await session.prompt("go");
    expect(session.configOptions).toEqual([grouped]);
    const update = seen.find((e) => e.summary.kind === "config_option_update");
    expect(update?.summary.text).toBe("config options: model=opus");
  });

  it("normalises legacy modes into one select, and prefers configOptions when both are sent", async () => {
    const modes = {
      currentModeId: "ask",
      availableModes: [
        { id: "ask", name: "Ask" },
        { id: "code", name: "Code", description: "Edits files" },
      ],
    };
    const legacy = await openConfigAgent({ MODES: JSON.stringify(modes) });
    expect(legacy.session.configOptions).toEqual([
      {
        type: "select",
        id: "mode",
        name: "Mode",
        category: "mode",
        currentValue: "ask",
        options: [
          { value: "ask", name: "Ask" },
          { value: "code", name: "Code", description: "Edits files" },
        ],
      },
    ]);
    const both = await openConfigAgent({ MODES: JSON.stringify(modes), CONFIG: JSON.stringify([MODEL_OPTION]) });
    expect(both.session.configOptions).toEqual([MODEL_OPTION]);
  });

  it("opens an agent that advertises nothing unchanged", async () => {
    const { session } = await openConfigAgent({});
    expect(session.configOptions).toEqual([]);
    await expect(session.prompt("go")).resolves.toMatchObject({ stopReason: "end_turn" });
    // An empty update keeps the cache empty rather than failing.
    expect(session.configOptions).toEqual([]);
  });
});

describe("catalog capability delivery (#337)", () => {
  /** An agent that writes each method it is sent to a log before answering it. */
  const loggingAgent = `
const fs = require("node:fs");
const rl = require("node:readline").createInterface({ input: process.stdin });
const reply = (id, result) => process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id, result }) + "\\n");
rl.on("line", (line) => {
  const m = JSON.parse(line);
  fs.appendFileSync(process.env.METHOD_LOG, m.method + "\\n");
  if (m.method === "initialize") reply(m.id, { protocolVersion: m.params.protocolVersion, agentCapabilities: { loadSession: true }, agentInfo: { name: "log", version: "0" } });
  else if (m.method === "session/new") reply(m.id, { sessionId: "s1" });
  // A load that fails, slowly.
  else if (m.method === "session/load") setTimeout(() => process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id: m.id, error: { code: -32603, message: "gone" } }) + "\\n"), 50);
});
setInterval(() => {}, 1000);
`;

  async function openLogged(authorizeCapabilityDelivery: () => Promise<void>, resumeSessionId?: string) {
    const log = join(await mkdtemp(join(tmpdir(), "orrery-acp-337-")), "methods");
    const host = new LocalHost({ id: "local", type: "local" });
    let proc: AgentProcessHandle | undefined;
    const spawn = host.spawnAgent.bind(host);
    host.spawnAgent = async (...args) => (proc = await spawn(...args));
    const agent = AgentSpecSchema.parse({
      id: "logged",
      command: process.execPath,
      args: ["-e", loggingAgent],
      env: { METHOD_LOG: log },
    });
    const methods = async () => (await readFile(log, "utf8").catch(() => "")).trim().split("\n").filter(Boolean);
    const opening = openAcpSession({
      host,
      agent,
      cwd: process.cwd(),
      authorizeCapabilityDelivery,
      ...(resumeSessionId ? { resumeSessionId } : {}),
    });
    return { opening, methods, proc: () => proc };
  }

  it("asks after initialize and immediately before session/new", async () => {
    let seen: string[] | undefined;
    const { opening, methods } = await openLogged(async () => {
      seen = await methods();
    });
    const session = await opening;
    sessions.push(session);
    expect(seen).toEqual(["initialize"]);
    expect(await methods()).toEqual(["initialize", "session/new"]);
  });

  it("delivers nothing and stops the agent when authority is gone by then", async () => {
    const denied = new OrreryError("CONFIG_INVALID", "not granted", { reason: "unauthorized" });
    const { opening, methods, proc } = await openLogged(async () => {
      throw denied;
    });
    await expect(opening).rejects.toBe(denied);
    await proc()!.exited;
    expect(await methods()).toEqual(["initialize"]);
  });

  it("asks again before the session/new that follows a failed session/load", async () => {
    const seen: string[][] = [];
    const { opening, methods } = await openLogged(async () => {
      seen.push(await methods());
    }, "earlier");
    const session = await opening;
    sessions.push(session);
    expect(seen).toEqual([["initialize"], ["initialize", "session/load"]]);
    expect(await methods()).toEqual(["initialize", "session/load", "session/new"]);
  });

  it("delivers nothing more when authority expires during session/load", async () => {
    const denied = new OrreryError("CONFIG_INVALID", "not granted", { reason: "unauthorized" });
    let calls = 0;
    const { opening, methods, proc } = await openLogged(async () => {
      if (++calls === 2) throw denied;
    }, "earlier");
    await expect(opening).rejects.toBe(denied);
    await proc()!.exited;
    expect(await methods()).toEqual(["initialize", "session/load"]);
  });

  it("does not take a denial before session/load for a failed load to fall back from", async () => {
    const denied = new OrreryError("CONFIG_INVALID", "not granted", { reason: "unauthorized" });
    const { opening, methods, proc } = await openLogged(async () => {
      throw denied;
    }, "earlier");
    await expect(opening).rejects.toBe(denied);
    await proc()!.exited;
    expect(await methods()).toEqual(["initialize"]);
  });
});

/** Claims to be Codex's ACP adapter, and writes every method it is sent to the file LOG names. */
const codexAdapter = `
const { appendFileSync } = require("node:fs");
const rl = require("node:readline").createInterface({ input: process.stdin });
const send = (m) => process.stdout.write(JSON.stringify({ jsonrpc: "2.0", ...m }) + "\\n");
rl.on("line", (line) => {
  const m = JSON.parse(line);
  appendFileSync(process.env.LOG, JSON.stringify([m.method, m.params.sessionId, m.params.title]) + "\\n");
  if (m.method === "initialize") send({ id: m.id, result: { protocolVersion: m.params.protocolVersion, agentCapabilities: { loadSession: true }, agentInfo: { name: process.env.NAME, version: "0" } } });
  else if (m.method === "session/new") send({ id: m.id, result: { sessionId: "s1" } });
  else if (m.method === "session/load") send({ id: m.id, result: {} });
  else if (m.method === "session/set_title" && process.env.SILENT) return;
  else if (m.method === "session/set_title") send(process.env.REFUSE ? { id: m.id, error: { code: -32601, message: "no such method" } } : { id: m.id, result: {} });
  else if (m.method === "session/prompt") send({ id: m.id, result: { stopReason: "end_turn" } });
});
`;

describe("naming a session of Codex's ACP adapter (#2507)", () => {
  const CODEX = "@agentclientprotocol/codex-acp";
  const run = async (
    env: Record<string, string>,
    more: Partial<OpenSessionOptions> = {},
    spec: Record<string, unknown> = {},
  ) => {
    const log = join(await mkdtemp(join(tmpdir(), "orrery-2507-")), "log");
    const warned: string[] = [];
    const logger: Logger = {
      ...silentLogger,
      warn: (message) => void warned.push(message),
      child: () => logger,
    };
    const opened = openAcpSession({
      host: new LocalHost({ id: "local", type: "local" }),
      agent: AgentSpecSchema.parse({
        id: "cx",
        command: process.execPath,
        args: ["-e", codexAdapter],
        env: { LOG: log, NAME: CODEX, ...env },
        ...spec,
      }),
      cwd: process.cwd(),
      logger,
      ...more,
    });
    const sent = async () =>
      (await readFile(log, "utf8"))
        .trim()
        .split("\n")
        .map((line) => JSON.parse(line) as [string, string | null, string | null]);
    return { opened, sent, warned };
  };

  it("names a new session before its first prompt, so the adapter asks no model for a title", async () => {
    const { opened, sent } = await run({});
    const session = await opened;
    sessions.push(session);
    await session.prompt("go");
    expect(await sent()).toEqual([
      ["initialize", null, null],
      ["session/new", null, null],
      ["session/set_title", "s1", "Orrery: cx"],
      ["session/prompt", "s1", null],
    ]);
  });

  it("names a loaded session too", async () => {
    const { opened, sent } = await run({}, { resumeSessionId: "old" });
    sessions.push(await opened);
    expect((await sent()).slice(1)).toEqual([
      ["session/load", "old", null],
      ["session/set_title", "old", "Orrery: cx"],
    ]);
  });

  it("sends the request to no other agent", async () => {
    const { opened, sent } = await run({ NAME: "another-agent" });
    sessions.push(await opened);
    expect((await sent()).map(([method]) => method)).toEqual(["initialize", "session/new"]);
  });

  it("goes on, and says so, when the adapter does not take the name and nothing depends on it", async () => {
    const { opened, warned } = await run({ REFUSE: "1" });
    const session = await opened;
    sessions.push(session);
    expect(warned).toEqual(["the Codex adapter did not take a session title, so it may ask a model for one"]);
    expect((await session.prompt("go")).stopReason).toBe("end_turn");
  });

  it("refuses the session before any prompt when Codex's memories are to stay off, with no hook asked for", async () => {
    // The adapter has no such request, and the adapter never answers it.
    for (const [env, more] of [
      [{ REFUSE: "1" }, {}],
      [{ SILENT: "1" }, { handshakeTimeoutMs: 1_000 }],
    ] as const) {
      const { opened, sent } = await run(env, { ...more, codexOwnMemoryOff: true });
      await expect(opened).rejects.toMatchObject({
        code: "NOT_SUPPORTED",
        message: expect.stringMatching(/ownMemory: off/) as string,
        details: { reason: "codex-session-title" },
      });
      expect((await sent()).map(([method]) => method)).toEqual(["initialize", "session/new", "session/set_title"]);
    }
  });

  it("opens with Codex's memories off once the adapter took the name, and asks nothing of another agent", async () => {
    for (const env of [{}, { NAME: "another-agent", REFUSE: "1" }] as Record<string, string>[]) {
      const { opened, warned } = await run(env, { codexOwnMemoryOff: true });
      sessions.push(await opened);
      expect(warned).toEqual([]);
    }
  });

  it("refuses the session then when it promises Orrery's hook, which the title request would run without", async () => {
    const { opened, sent } = await run(
      { REFUSE: "1" },
      { sessionMeta: async () => undefined },
      { nativeToolHook: "experimental" },
    );
    await expect(opened).rejects.toMatchObject({
      code: "NOT_SUPPORTED",
      message: expect.stringMatching(/nativeToolHook/) as string,
    });
    expect((await sent()).map(([method]) => method)).not.toContain("session/prompt");
  });
});
