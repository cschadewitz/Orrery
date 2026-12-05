/**
 * Orrery's exec gate as the only executor of a real Codex app-server thread (#1171), against the
 * pinned `codex app-server` and the shared model stand-in, when ORRERY_CODEX_BIN names the
 * pinned Codex (skipped otherwise). The gate runs in bearer mode in front of a real `codex
 * exec-server`; the executor's isolation is the exec gate acceptance workflow's, not this one's.
 *
 * - a connection to the gate without the session's token, or with another, is turned away and
 *   starts no executor;
 * - a command the model runs goes through the gate, which records it;
 * - a command naming Codex's own `local` environment runs nowhere;
 * - with the gate gone, the next command runs nowhere, and the session ends: at once on Orrery's
 *   word, or at the turn's answer deadline without it.
 */
import { access, mkdir, mkdtemp, readFile, realpath, rm, writeFile } from "node:fs/promises";
import { request as httpRequest } from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, beforeEach, describe, expect, it, onTestFailed } from "vitest";
import { AgentSpecSchema, silentLogger } from "@orrery/core";
import {
  LocalHost,
  openCodexAppServerSession,
  openCodexExecGate,
  spawnCodexExecServer,
  type CodexExecGate,
  type CodexExecGateCall,
  type CodexExecGateRecord,
} from "@orrery/agents";
import { modelStandIn, script, shell, type ModelStandIn, type Step } from "./codex-model-stand-in.js";

const CODEX = process.env.ORRERY_CODEX_BIN;
const host = () => new LocalHost({ id: "local", type: "local" });

const exists = (path: string) =>
  access(path).then(
    () => true,
    () => false,
  );

/** The status a websocket upgrade to `url` gets, with `headers`. */
const upgrade = (url: string, headers: Record<string, string> = {}): Promise<number> =>
  new Promise((resolve, reject) => {
    const target = new URL(url.replace("ws://", "http://"));
    const req = httpRequest({
      host: target.hostname,
      port: target.port,
      path: target.pathname,
      headers: {
        Connection: "Upgrade",
        Upgrade: "websocket",
        "Sec-WebSocket-Version": "13",
        "Sec-WebSocket-Key": "h6A7t6LIWBFhpizIKH+CDA==",
        ...headers,
      },
    });
    req.on("response", (res) => resolve(res.statusCode ?? 0));
    req.on("upgrade", (res, socket) => {
      socket.destroy();
      resolve(res.statusCode ?? 0);
    });
    req.on("error", reject);
    req.end();
  });

describe.skipIf(!CODEX)("the exec gate as the only executor of a real Codex thread", () => {
  let model: ModelStandIn;
  let root: string;
  let workspace: string;
  let codexHome: string;
  let gate: CodexExecGate | undefined;
  let executors = 0;
  const calls: CodexExecGateCall[] = [];
  const records: CodexExecGateRecord[] = [];
  beforeAll(async () => {
    model = await modelStandIn();
  });
  afterAll(() => model?.server.close());
  beforeEach(async () => {
    root = await realpath(await mkdtemp(join(tmpdir(), "orrery-1171-")));
    workspace = join(root, "work");
    codexHome = join(root, "codex-home");
    await mkdir(workspace);
    await mkdir(codexHome);
    await writeFile(
      join(codexHome, "config.toml"),
      [
        `model = "gpt-5.5"`,
        `model_provider = "standin"`,
        `[model_providers.standin]`,
        `name = "standin"`,
        `base_url = "${model.url}"`,
        `wire_api = "responses"`,
        `env_key = "ORRERY_1171_KEY"`,
      ].join("\n") + "\n",
    );
    model.outputs.length = 0;
    calls.length = 0;
    records.length = 0;
    executors = 0;
    gate = await openCodexExecGate({
      auth: "bearer",
      decide: async (call) => (calls.push(call), { allow: true, basis: "test" }),
      onRecord: (record) => records.push(record),
    });
    gate.admit(({ budget }) => {
      executors++;
      return spawnCodexExecServer({ program: CODEX!, env: process.env, cwd: workspace, budget });
    });
    onTestFailed(() => {
      console.error(`tool outputs Codex sent the model:\n${model.outputs.join("\n")}`);
      console.error(`gate records:\n${JSON.stringify(records, null, 1)}`);
    });
    return async () => {
      await gate?.close();
      gate = undefined;
      await rm(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
    };
  });

  const open = (lost?: AbortSignal) =>
    openCodexAppServerSession({
      host: host(),
      agent: AgentSpecSchema.parse({
        id: "codex",
        command: CODEX,
        driver: "codex-app-server",
        env: {
          CODEX_HOME: codexHome,
          ORRERY_1171_KEY: "sk-orrery-1171-test",
          NO_PROXY: "127.0.0.1",
          no_proxy: "127.0.0.1",
        },
        permissions: { default: "allow" },
      }),
      cwd: workspace,
      thread: { approvalPolicy: "on-request", sandbox: "workspace-write" },
      logger: silentLogger,
      executor: { url: gate!.url, bearerToken: gate!.bearerToken!, lost },
    });

  it("turns away a connection without the session's token, and starts no executor for it", async () => {
    expect(await upgrade(gate!.url)).toBe(401);
    expect(await upgrade(gate!.url, { Authorization: "Bearer not-the-token" })).toBe(401);
    expect(await upgrade(`${gate!.url}${gate!.bearerToken!}`)).toBe(404);
    expect(executors).toBe(0);
  });

  it("runs a command through the gate, and leaves the user's Codex config as it was", async () => {
    const before = await readFile(join(codexHome, "config.toml"), "utf8");
    const s = await open();
    try {
      const turn = await s.prompt(script(shell("touch through-gate.txt")), { timeoutMs: 60_000 });
      expect(turn.stopReason).toBe("end_turn");
    } finally {
      await s.close();
    }
    expect(await exists(join(workspace, "through-gate.txt"))).toBe(true);
    expect(executors).toBeGreaterThanOrEqual(1);
    const started = records.filter(
      (r) => r.method === "process/start" && r.outcome === "forwarded" && r.basis === "test",
    );
    expect(started.length).toBeGreaterThanOrEqual(1);
    expect(calls.some((c) => JSON.stringify(c).includes("touch through-gate.txt"))).toBe(true);
    // The thread's environment names the workspace without naming it as the thread's cwd: no
    // trust entry is written into the user's config (#1160).
    expect(await readFile(join(codexHome, "config.toml"), "utf8")).toBe(before);
  });

  it("runs nothing for a command that names Codex's own environment", async () => {
    const local: Step = { tool: "exec_command", args: { cmd: "touch local-env.txt", environment_id: "local" } };
    const s = await open();
    try {
      await s.prompt(script(local), { timeoutMs: 60_000 }).catch(() => undefined);
    } finally {
      await s.close();
    }
    expect(await exists(join(workspace, "local-env.txt"))).toBe(false);
    expect(calls.some((c) => JSON.stringify(c).includes("local-env.txt"))).toBe(false);
    // Codex told the model the environment is not the thread's.
    expect(model.outputs.join("\n")).toMatch(/local/);
  });

  it("ends the session at once when Orrery's gate is gone, and runs nothing", async () => {
    const lost = new AbortController();
    const s = await open(lost.signal);
    try {
      await gate!.close();
      lost.abort();
      await expect(s.prompt(script(shell("touch after-gate.txt")), { timeoutMs: 60_000 })).rejects.toMatchObject({
        details: { reason: "codex-executor-lost" },
      });
    } finally {
      await s.close();
    }
    expect(await exists(join(workspace, "after-gate.txt"))).toBe(false);
  });

  it(
    "runs nothing when the gate is gone without Orrery's word, and stops the session",
    { timeout: 120_000 },
    async () => {
      const s = await open();
      try {
        await gate!.close();
        // Codex holds turn/start while it retries the gate; Orrery's answer deadline then stops
        // the session, the turn's outcome unknown.
        await expect(s.prompt(script(shell("touch after-gate.txt")), { timeoutMs: 60_000 })).rejects.toThrow(
          /Orrery stops the session/,
        );
      } finally {
        await s.close();
      }
      expect(await exists(join(workspace, "after-gate.txt"))).toBe(false);
    },
  );
});
