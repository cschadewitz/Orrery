/**
 * Orrery's exec gate as the Codex app-server thread's only executor (#1171), against a scripted
 * app-server: the gate's environment attached and ready before a thread, the thread started and
 * resumed on it alone, Codex's own environment fenced, the gate's loss ending the session, and
 * the token never anywhere but `environment/add`.
 */
import { PassThrough } from "node:stream";
import { describe, expect, it, vi } from "vitest";
import { AgentSpecSchema, HostSpecSchema, OrreryError, silentLogger } from "@orrery/core";
import {
  attachCodexGateEnvironment,
  CODEX_GATE_ENVIRONMENT,
  codexGateThreadProblem,
  LocalHost,
  openCodexAppServerSession,
  SshHost,
  type AgentHost,
  type AgentProcessHandle,
  type CodexAppServerExecutor,
} from "../src/index.js";
import { CONFIG_ANSWERS, VERIFIED_IMAGE, WRITE_SANDBOX } from "./codex-config-fixture.js";

const CWD = process.cwd();
const TOKEN = "T".repeat(43);
const EXECUTOR: CodexAppServerExecutor = { url: "ws://127.0.0.1:41000/", bearerToken: TOKEN };

type Msg = { id?: number | string; method?: string; params?: Record<string, unknown>; result?: unknown };
type Responder = (msg: Msg, peer: Peer) => unknown;
interface Peer {
  received: Msg[];
  say(message: unknown): void;
  notify(method: string, params: Record<string, unknown>): void;
}

function scriptedHost(answers: Record<string, Responder>) {
  const stdin = new PassThrough();
  const stdout = new PassThrough();
  const received: Msg[] = [];
  const peer: Peer = {
    received,
    say: (m) => stdout.write(JSON.stringify(m) + "\n"),
    notify: (method, params) => peer.say({ method, params }),
  };
  let buffer = "";
  stdin.on("data", (d: Buffer) => {
    buffer += d.toString();
    for (let nl = buffer.indexOf("\n"); nl !== -1; nl = buffer.indexOf("\n")) {
      const msg = JSON.parse(buffer.slice(0, nl)) as Msg;
      buffer = buffer.slice(nl + 1);
      received.push(msg);
      if (msg.method && msg.id !== undefined) {
        const answer = answers[msg.method];
        if (!answer) peer.say({ id: msg.id, error: { code: -32600, message: `unknown variant \`${msg.method}\`` } });
        else peer.say({ id: msg.id, result: answer(msg, peer) });
      }
    }
  });
  let exit!: (e: { code: number | null; signal: NodeJS.Signals | null }) => void;
  const exited = new Promise<{ code: number | null; signal: NodeJS.Signals | null }>((r) => (exit = r));
  const kill = vi.fn(() => exit({ code: null, signal: "SIGTERM" }));
  const handle: AgentProcessHandle = {
    get stream(): never {
      throw new Error("no ACP stream");
    },
    stdio: () => ({ stdin, stdout }),
    pid: 4242,
    exited,
    stderrTail: () => "",
    kill,
  };
  const host = new LocalHost({ id: "local", type: "local" }) as AgentHost;
  const spawned = vi.fn(async () => handle);
  host.spawnAgent = spawned;
  return { host, peer, kill, spawned };
}

const GATE_ENVIRONMENTS = [{ environmentId: CODEX_GATE_ENVIRONMENT, cwd: CWD, runtimeWorkspaceRoots: [CWD] }];
const THREAD = (environments: unknown = GATE_ENVIRONMENTS) => ({
  thread: { id: "thr_1", environments },
  model: "gpt-5.5",
  modelProvider: "openai",
  serviceTier: null,
  disabledPluginIds: [],
  cwd: CWD,
  instructionSources: [],
  approvalPolicy: "on-request",
  approvalsReviewer: "user",
  sandbox: WRITE_SANDBOX,
  reasoningEffort: "low",
});

const BASE: Record<string, Responder> = {
  initialize: () => ({
    userAgent: "orrery/0.171.0 (test)",
    codexHome: "/h/.codex",
    platformFamily: "unix",
    platformOs: "linux",
  }),
  ...CONFIG_ANSWERS,
  "account/read": () => ({ account: { type: "apiKey" }, userId: null, requiresOpenaiAuth: true }),
  "environment/add": () => ({}),
  "environment/status": () => ({ status: "ready" }),
  "thread/start": () => THREAD(),
  "model/list": () => ({ data: [], nextCursor: null }),
  "thread/unsubscribe": () => ({ status: "unsubscribed" }),
};

const agent = (more: Record<string, unknown> = {}) =>
  AgentSpecSchema.parse({ id: "codex", command: process.execPath, driver: "codex-app-server", ...more });

const open = (host: AgentHost, more: Partial<Parameters<typeof openCodexAppServerSession>[0]> = {}) =>
  openCodexAppServerSession({
    host,
    agent: agent(),
    cwd: CWD,
    thread: { approvalPolicy: "on-request", sandbox: "workspace-write" },
    logger: silentLogger,
    executor: EXECUTOR,
    executorReadyMs: 200,
    ...VERIFIED_IMAGE,
    ...more,
  });

describe("attaching the gate's environment", () => {
  const client = (answers: Record<string, (params: unknown) => unknown>) => {
    const sent: { method: string; params: unknown }[] = [];
    return {
      sent,
      request: async (method: string, params: unknown) => {
        sent.push({ method, params });
        const answer = answers[method];
        if (!answer) throw new Error(`unexpected ${method}`);
        return answer(params);
      },
    };
  };

  it("adds the gate with its token, then waits until Codex reports it ready", async () => {
    const statuses = ["pending", "disconnected", "ready"];
    const c = client({ "environment/add": () => ({}), "environment/status": () => ({ status: statuses.shift() }) });
    await attachCodexGateEnvironment(c, EXECUTOR, { agentId: "codex", sleep: async () => undefined });
    expect(c.sent[0]).toEqual({
      method: "environment/add",
      params: { environmentId: CODEX_GATE_ENVIRONMENT, execServerUrl: EXECUTOR.url, authBearerToken: TOKEN },
    });
    expect(c.sent.slice(1).map((s) => s.method)).toEqual([
      "environment/status",
      "environment/status",
      "environment/status",
    ]);
  });

  it("refuses when the gate is not ready in time, naming Codex's state and never the token", async () => {
    let t = 0;
    const c = client({
      "environment/add": () => ({}),
      "environment/status": () => ({ status: "disconnected", error: TOKEN }),
    });
    const error = await attachCodexGateEnvironment(c, EXECUTOR, {
      agentId: "codex",
      readyMs: 100,
      now: () => (t += 60),
      sleep: async () => undefined,
    }).catch((e: unknown) => e as OrreryError);
    expect(error).toBeInstanceOf(OrreryError);
    expect((error as OrreryError).message).toMatch(/not ready in time \(Codex reports it disconnected\)/);
    expect(JSON.stringify(error) + (error as Error).message).not.toContain(TOKEN);
  });

  it.each([
    [
      "a failed environment/add",
      { "environment/add": () => Promise.reject(new Error(`bad ${TOKEN}`)) },
      /environment\/add failed/,
    ],
    ["an answer of another shape", { "environment/add": () => ({ ok: true }) }, /shape Orrery does not know/],
    [
      "a state Orrery does not know",
      { "environment/add": () => ({}), "environment/status": () => ({ status: "running" }) },
      /state Orrery does not know/,
    ],
    [
      "a failed environment/status",
      { "environment/add": () => ({}), "environment/status": () => Promise.reject(new Error(TOKEN)) },
      /environment\/status failed/,
    ],
  ])("refuses %s, without Codex's error text", async (_what, answers, message) => {
    const error = await attachCodexGateEnvironment(client(answers), EXECUTOR, { agentId: "codex" }).catch(
      (e: unknown) => e as OrreryError,
    );
    expect((error as OrreryError).code).toBe("NOT_SUPPORTED");
    expect((error as OrreryError).message).toMatch(message);
    expect((error as OrreryError).message).not.toContain(TOKEN);
  });

  it.each([
    ["a token in the path", { url: `ws://127.0.0.1:41000/${TOKEN}`, bearerToken: TOKEN }],
    ["a query", { url: "ws://127.0.0.1:41000/?a=1", bearerToken: TOKEN }],
    ["a host other than loopback", { url: "ws://localhost:41000/", bearerToken: TOKEN }],
    ["a secure scheme", { url: "wss://127.0.0.1:41000/", bearerToken: TOKEN }],
    ["no token", { url: "ws://127.0.0.1:41000/", bearerToken: "" }],
    ["a short token", { url: "ws://127.0.0.1:41000/", bearerToken: "abc" }],
  ])("refuses a gate with %s before sending anything", async (_what, executor) => {
    const c = client({});
    await expect(attachCodexGateEnvironment(c, executor, { agentId: "codex" })).rejects.toMatchObject({
      code: "NOT_SUPPORTED",
    });
    expect(c.sent).toEqual([]);
  });
});

describe("the thread's environments", () => {
  const roots = [CWD];
  it.each([
    ["no environments", { id: "t" }, /lists no environments/],
    [
      "two environments",
      { environments: [...GATE_ENVIRONMENTS, { ...GATE_ENVIRONMENTS[0], environmentId: "local" }] },
      /other environments/,
    ],
    ["Codex's own", { environments: [{ ...GATE_ENVIRONMENTS[0], environmentId: "local" }] }, /not the gate's/],
    ["another directory", { environments: [{ ...GATE_ENVIRONMENTS[0], cwd: "/elsewhere" }] }, /session's directory/],
    [
      "a root outside the writable roots",
      { environments: [{ ...GATE_ENVIRONMENTS[0], runtimeWorkspaceRoots: [CWD, "/etc"] }] },
      /outside the session's writable roots/,
    ],
    [
      "a root that only shares a prefix",
      { environments: [{ ...GATE_ENVIRONMENTS[0], runtimeWorkspaceRoots: [`${CWD}2`] }] },
      /outside/,
    ],
    ["unreadable roots", { environments: [{ ...GATE_ENVIRONMENTS[0], runtimeWorkspaceRoots: [7] }] }, /no readable/],
  ])("refuses %s", (_what, thread, problem) => {
    expect(codexGateThreadProblem(thread, CWD, roots)).toMatch(problem);
  });

  it("takes the gate's alone, in the session's directory", () => {
    expect(codexGateThreadProblem({ environments: GATE_ENVIRONMENTS }, CWD, roots)).toBeUndefined();
  });
});

describe("a session on the gate", () => {
  it("asks for the experimental API, attaches the gate before the thread, and starts the thread on it alone", async () => {
    const s = scriptedHost(BASE);
    const session = await open(s.host);
    const methods = s.peer.received.filter((m) => m.method).map((m) => m.method);
    expect(methods.indexOf("environment/add")).toBeGreaterThan(methods.indexOf("account/read"));
    expect(methods.indexOf("environment/status")).toBeLessThan(methods.indexOf("thread/start"));
    const init = s.peer.received.find((m) => m.method === "initialize")!;
    expect(init.params).toMatchObject({ capabilities: { experimentalApi: true } });
    const start = s.peer.received.find((m) => m.method === "thread/start")!;
    expect(start.params).toMatchObject({ environments: [{ environmentId: CODEX_GATE_ENVIRONMENT, cwd: CWD }] });
    expect(start.params).not.toHaveProperty("cwd");
    // The token is in environment/add and nowhere else Orrery sent.
    const carrying = s.peer.received.filter((m) => JSON.stringify(m).includes(TOKEN)).map((m) => m.method);
    expect(carrying).toEqual(["environment/add"]);
    await session.close();
  });

  it("does not ask for the experimental API or attach anything without the gate", async () => {
    const s = scriptedHost({ ...BASE, "thread/start": () => THREAD(undefined) });
    const { executor: _none, ...noGate } = { executor: undefined };
    void _none;
    const session = await openCodexAppServerSession({
      host: s.host,
      agent: agent(),
      cwd: CWD,
      thread: { approvalPolicy: "on-request", sandbox: "workspace-write" },
      logger: silentLogger,
      ...VERIFIED_IMAGE,
      ...noGate,
    });
    const init = s.peer.received.find((m) => m.method === "initialize")!;
    expect(init.params).toMatchObject({ capabilities: { experimentalApi: false } });
    expect(s.peer.received.map((m) => m.method)).not.toContain("environment/add");
    expect(s.peer.received.find((m) => m.method === "thread/start")!.params).not.toHaveProperty("environments");
    await session.close();
  });

  it("refuses a thread Codex did not start on the gate alone, and stops the app-server", async () => {
    const s = scriptedHost({
      ...BASE,
      "thread/start": () => THREAD([{ ...GATE_ENVIRONMENTS[0], environmentId: "local" }]),
    });
    await expect(open(s.host)).rejects.toMatchObject({ details: { reason: "codex-gate-environment" } });
    expect(s.peer.received.map((m) => m.method)).not.toContain("turn/start");
    expect(s.kill).toHaveBeenCalled();
  });

  it("refuses when the gate never becomes ready, before any thread", async () => {
    const s = scriptedHost({ ...BASE, "environment/status": () => ({ status: "disconnected", error: "refused" }) });
    await expect(open(s.host)).rejects.toThrow(/not ready in time/);
    expect(s.peer.received.map((m) => m.method)).not.toContain("thread/start");
    expect(s.kill).toHaveBeenCalled();
  });

  it("ends the session when Codex connects the thread to its own environment", async () => {
    const s = scriptedHost({
      ...BASE,
      "turn/start": (_msg, peer) => {
        setImmediate(() => peer.notify("thread/environment/connected", { threadId: "thr_1", environmentId: "local" }));
        return { turn: { id: "turn_1", status: "inProgress" } };
      },
    });
    const session = await open(s.host);
    await expect(session.prompt("go")).rejects.toMatchObject({ details: { reason: "codex-foreign-environment" } });
    await vi.waitFor(() => expect(s.kill).toHaveBeenCalled());
  });

  it("keeps going when Codex reports the gate's environment connected", async () => {
    const s = scriptedHost({
      ...BASE,
      "turn/start": (_msg, peer) => {
        setImmediate(() => {
          peer.notify("thread/environment/connected", { threadId: "thr_1", environmentId: CODEX_GATE_ENVIRONMENT });
          peer.notify("turn/completed", {
            threadId: "thr_1",
            turn: { id: "turn_1", status: "completed", error: null },
          });
        });
        return { turn: { id: "turn_1", status: "inProgress" } };
      },
    });
    const session = await open(s.host);
    await expect(session.prompt("go")).resolves.toMatchObject({ stopReason: "end_turn" });
    await session.close();
  });

  it("fails the turn and ends the session when the gate disconnects", async () => {
    const s = scriptedHost({
      ...BASE,
      "turn/start": (_msg, peer) => {
        setImmediate(() =>
          peer.notify("thread/environment/disconnected", { threadId: "thr_1", environmentId: CODEX_GATE_ENVIRONMENT }),
        );
        return { turn: { id: "turn_1", status: "inProgress" } };
      },
    });
    const session = await open(s.host);
    await expect(session.prompt("go")).rejects.toMatchObject({ details: { reason: "codex-executor-lost" } });
    await vi.waitFor(() => expect(s.kill).toHaveBeenCalled());
    await expect(session.prompt("again")).rejects.toThrow(/lost its connection to Orrery's gate/);
  });

  it("ends the session at once on the caller's word that the gate is gone, failing the turn", async () => {
    const lost = new AbortController();
    const s = scriptedHost({ ...BASE, "turn/start": () => ({ turn: { id: "turn_1", status: "inProgress" } }) });
    const session = await open(s.host, { executor: { ...EXECUTOR, lost: lost.signal } });
    const turn = session.prompt("go");
    await vi.waitFor(() => expect(s.peer.received.map((m) => m.method)).toContain("turn/start"));
    lost.abort();
    await expect(turn).rejects.toMatchObject({ details: { reason: "codex-executor-lost" } });
    await vi.waitFor(() => expect(s.kill).toHaveBeenCalled());
    await expect(session.prompt("again")).rejects.toThrow(/lost its connection to Orrery's gate/);
  });

  it("refuses to open on a gate already gone, starting no thread", async () => {
    const lost = new AbortController();
    lost.abort();
    const s = scriptedHost(BASE);
    await expect(open(s.host, { executor: { ...EXECUTOR, lost: lost.signal } })).rejects.toThrow(
      /Orrery's gate is gone/,
    );
    expect(s.peer.received.map((m) => m.method)).not.toContain("environment/add");
    expect(s.peer.received.map((m) => m.method)).not.toContain("thread/start");
  });

  it("stops listening for the gate's loss once closed", async () => {
    const lost = new AbortController();
    const s = scriptedHost(BASE);
    const session = await open(s.host, { executor: { ...EXECUTOR, lost: lost.signal } });
    await session.close();
    const kills = s.kill.mock.calls.length;
    lost.abort();
    await new Promise((r) => setTimeout(r, 20));
    expect(s.kill.mock.calls.length).toBe(kills);
  });

  it("decides a command ask in the gate's environment, and declines one in Codex's own unasked", async () => {
    const asks = [CODEX_GATE_ENVIRONMENT, "local"].map((environmentId, i) => ({
      kind: "command",
      threadId: "thr_1",
      turnId: "turn_1",
      itemId: `call_${i}`,
      startedAtMs: 1,
      environmentId,
      command: "/bin/bash -lc 'ls'",
      cwd: CWD,
      reason: "to list",
      commandActions: [],
    }));
    const answers: unknown[] = [];
    const s = scriptedHost({
      ...BASE,
      "turn/start": (_msg, peer) => {
        void (async () => {
          for (const [i, params] of asks.entries()) {
            peer.say({ id: `ask_${i}`, method: "item/commandExecution/requestApproval", params });
            await vi.waitFor(() => expect(peer.received.find((m) => m.id === `ask_${i}` && !m.method)).toBeDefined());
            answers.push((peer.received.find((m) => m.id === `ask_${i}` && !m.method) as { result: unknown }).result);
          }
          peer.notify("turn/completed", {
            threadId: "thr_1",
            turn: { id: "turn_1", status: "completed", error: null },
          });
        })();
        return { turn: { id: "turn_1", status: "inProgress" } };
      },
    });
    const askPermission = vi.fn(async () => "accept");
    const session = await open(s.host, { agent: agent({ permissions: { default: "ask" } }), askPermission });
    await session.prompt("go");
    expect(answers).toEqual([{ decision: "accept" }, { decision: "decline" }]);
    expect(askPermission).toHaveBeenCalledTimes(1);
    await session.close();
  });

  it("refuses MCP servers and CODEX_EXEC_SERVER_URL before anything starts", async () => {
    const s = scriptedHost(BASE);
    await expect(
      open(s.host, { agent: agent({ mcpServers: [{ name: "x", command: "/bin/true", args: [] }] }) }),
    ).rejects.toMatchObject({ details: { reason: "codex-gate-mcp" } });
    await expect(open(s.host, { agent: agent({ env: { CODEX_EXEC_SERVER_URL: "ws://x/" } }) })).rejects.toMatchObject({
      details: { reason: "codex-exec-server-override" },
    });
    await expect(open(s.host, { env: { codex_exec_server_url: "ws://x/" } })).rejects.toMatchObject({
      details: { reason: "codex-exec-server-override" },
    });
    expect(s.spawned).not.toHaveBeenCalled();
  });

  it("refuses a fork (#1175): thread/fork cannot name the gate's environment", async () => {
    const s = scriptedHost(BASE);
    await expect(open(s.host, { fork: { sessionId: "thr_src", at: "turn_1" } } as never)).rejects.toMatchObject({
      details: { reason: "codex-gate-fork" },
    });
    expect(s.spawned).not.toHaveBeenCalled();
  });

  it("refuses a command step (#1180): command/exec would run on Codex's own executor, not the gate", async () => {
    const s = scriptedHost({ ...BASE, "command/exec": () => ({ exitCode: 0, stdout: "", stderr: "" }) });
    const askPermission = vi.fn(async () => "accept");
    const session = await open(s.host, { askPermission });
    await expect(session.runCommand!(["true"])).rejects.toMatchObject({
      code: "NOT_SUPPORTED",
      details: { reason: "codex-gate-command" },
    });
    // Refused before Orrery's policy is asked and before anything reaches Codex.
    expect(askPermission).not.toHaveBeenCalled();
    expect(s.peer.received.some((m) => m.method === "command/exec")).toBe(false);
    await session.close();
  });

  it("refuses the route on an SSH host (#1166): the gate listens on this machine's loopback", async () => {
    const ssh = new SshHost(
      HostSpecSchema.parse({
        id: "build-box",
        type: "ssh",
        host: "build-box.invalid",
        sshBinary: "/bin/false",
      }) as never,
    );
    const spawn = vi.spyOn(ssh, "spawnAgent");
    await expect(open(ssh)).rejects.toMatchObject({ details: { reason: "codex-gate-remote", host: "build-box" } });
    expect(spawn).not.toHaveBeenCalled();
  });
});
