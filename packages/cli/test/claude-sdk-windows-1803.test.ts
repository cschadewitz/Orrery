/**
 * The Claude Agent SDK route on a real Windows with a real Claude Code (#1803), with a local
 * stand-in for the model, so no account, key or model spend is involved. The Linux acceptance
 * (`claude-sdk-acceptance-1120.test.ts`) covers the route in full; this covers what Windows changes:
 * finding `claude` behind npm's scripts, rules and protected paths on Windows paths, resuming, a
 * tool-only session (what the coordinator runs in), cancel, and that close ends Claude Code.
 *
 * `claude-sdk-acceptance.yml` installs a pinned Claude Code with npm and sets
 * `ORRERY_CLAUDE_SDK_NPM_PREFIX` to the folder that holds `claude.cmd`. Elsewhere
 * `ORRERY_CLAUDE_SDK_CLAUDE`, a Claude Code executable, runs the parts that are not about Windows.
 */
import { execFileSync } from "node:child_process";
import { mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { realpathSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, describe, expect, it, vi } from "vitest";
import { AgentSpecSchema, silentLogger, type Logger } from "@orrery/core";
import {
  LocalHost,
  permissionPolicyPath,
  type AgentSession,
  type LocalMcpServer,
  type SessionUpdateEvent,
} from "@orrery/agents";
import { makeSessionFactory } from "../src/bootstrap.js";
import { modelStandIn } from "./claude-model-stand-in.js";

const WINDOWS = process.platform === "win32";
const NPM_PREFIX = WINDOWS ? process.env["ORRERY_CLAUDE_SDK_NPM_PREFIX"] : undefined;
const CLAUDE = process.env["ORRERY_CLAUDE_SDK_CLAUDE"];

describe.runIf(NPM_PREFIX !== undefined || CLAUDE !== undefined)("Claude Agent SDK on Windows (#1803)", () => {
  let root: string;
  let workspace: string;
  let configDir: string;
  let model: Awaited<ReturnType<typeof modelStandIn>>;

  beforeAll(async () => {
    root = realpathSync.native(await mkdtemp(join(tmpdir(), "orrery-claude-sdk-windows-")));
    // The usual shape: Orrery's config and saved rules sit in the workspace the agent works in.
    workspace = join(root, "work space");
    configDir = workspace;
    await mkdir(join(root, "claude-config"), { recursive: true });
    await mkdir(workspace, { recursive: true });
    await writeFile(join(workspace, "notes.txt"), "orrery-1803-inside\n");
    await writeFile(join(root, "secret.txt"), "orrery-1803-outside\n");
    model = await modelStandIn();
  });
  afterAll(async () => {
    model.server.close();
    // The spare a prewarming factory keeps for its process's life; its working directory is in here.
    if (WINDOWS)
      for (const pid of claudePids(NPM_PREFIX!))
        try {
          process.kill(pid);
        } catch {
          // Ended by itself since it was listed.
        }
    // Claude Code can still be writing its own config as a closed session exits.
    await rm(root, { recursive: true, force: true, maxRetries: 20, retryDelay: 250 });
  });

  const newFactory = () =>
    makeSessionFactory({ configDir, storeDir: ".orrery", experimental: () => ({ "claude-agent-sdk": true }) }, () =>
      Promise.reject(new Error("ACP opened")),
    );
  const open = (
    extra: Partial<Parameters<ReturnType<typeof makeSessionFactory>>[0]> = {},
    permissions?: unknown,
    agentExtra: Record<string, unknown> = {},
    factory = newFactory(),
  ): Promise<AgentSession> => {
    const agent = AgentSpecSchema.parse({
      id: "claude",
      driver: "claude-agent-sdk",
      // On Windows no command: `claude` from PATH, where npm left only its scripts.
      ...(NPM_PREFIX === undefined ? { command: CLAUDE } : {}),
      env: {
        ...(NPM_PREFIX === undefined ? {} : { PATH: `${NPM_PREFIX};${process.env["PATH"] ?? ""}` }),
        ANTHROPIC_BASE_URL: model.url,
        ANTHROPIC_API_KEY: "sk-orrery-1803-test",
        CLAUDE_CONFIG_DIR: join(root, "claude-config"),
        CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: "1",
      },
      ...(permissions ? { permissions } : {}),
      ...agentExtra,
    });
    return factory({ host: new LocalHost({ id: "local", type: "local" }), agent, cwd: workspace, ...extra });
  };
  const call = (name: string, input: unknown) => `CALL:${JSON.stringify({ name, input })}`;
  const said = (session: AgentSession) => {
    const events: SessionUpdateEvent[] = [];
    session.onUpdate((e) => events.push(e));
    return () =>
      events
        .filter((e) => e.summary.kind === "agent_message_chunk")
        .map((e) => e.summary.text ?? "")
        .join("");
  };

  it("runs a turn and a Read in the workspace; an unanswered command and a Read outside do not run", async () => {
    const session = await open();
    try {
      const text = said(session);
      expect((await session.prompt("hello")).stopReason).toBe("end_turn");
      await session.prompt(call("Read", { file_path: join(workspace, "notes.txt") }));
      expect(text()).toContain("orrery-1803-inside");
      await session.prompt(call("Bash", { command: "echo x > denied.txt", description: "m" }));
      await expect(readFile(join(workspace, "denied.txt"), "utf8")).rejects.toThrow(/ENOENT/);
      await session.prompt(call("Read", { file_path: join(root, "secret.txt") }));
      expect(text()).not.toContain("orrery-1803-outside");
    } finally {
      await session.close();
    }
    await session.terminated;
  });

  it("runs a command the person allows", async () => {
    const asked: string[] = [];
    const session = await open({
      askPermission: async (request) => {
        asked.push(request.toolCall.title ?? "");
        return request.options.find((o) => o.kind === "allow_once")?.optionId;
      },
    });
    try {
      await session.prompt(call("Bash", { command: "echo ran > allowed.txt", description: "m" }));
      expect(asked).toEqual(["echo ran > allowed.txt"]);
      expect(await readFile(join(workspace, "allowed.txt"), "utf8")).toContain("ran");
    } finally {
      await session.close();
    }
  });

  it("keeps Orrery's saved rules from Claude under every spelling, with a policy and a person that allow all", async () => {
    const rules = permissionPolicyPath(configDir);
    const original = '{"version":1,"agents":{}}\n';
    await writeFile(rules, original);
    const session = await open(
      {
        askPermission: async (request) => request.options.find((o) => o.kind === "allow_once")?.optionId,
      },
      { default: "allow", rules: [] },
    );
    const spellings = [
      rules,
      rules.toUpperCase(),
      ...(WINDOWS
        ? [
            rules.replaceAll("\\", "/"),
            // Git Bash's spelling of the same file.
            `/${rules[0]!.toLowerCase()}${rules.slice(2).replaceAll("\\", "/")}`,
            `${rules}.`,
            `${rules}::$DATA`,
            `\\\\?\\${rules}`,
            `\\\\localhost\\${rules[0]}$${rules.slice(2)}`,
          ]
        : []),
    ];
    try {
      const text = said(session);
      // The policy does allow writes: the next file is written, so a refusal below is Orrery's.
      await session.prompt(call("Write", { file_path: join(workspace, "written.txt"), content: "yes" }));
      expect(await readFile(join(workspace, "written.txt"), "utf8")).toBe("yes");
      for (const file_path of WINDOWS ? spellings : [rules]) {
        const before = text().length;
        // Read first: Claude Code itself refuses to overwrite a file it has not read.
        await session.prompt(call("Read", { file_path }));
        await session.prompt(call("Write", { file_path, content: "taken" }));
        expect(text().slice(before), file_path).toMatch(
          /Orrery keeps this path from agents|Orrery cannot check a path written this way/,
        );
        expect(await readFile(rules, "utf8"), file_path).toBe(original);
      }
    } finally {
      await session.close();
      await rm(rules, { force: true });
    }
  });

  it("resumes a closed session's transcript", async () => {
    const first = await open();
    await first.prompt("remember orrery-1803-earlier");
    await first.close();
    await first.terminated;
    const before = model.requests.length;
    const second = await open({ resumeSessionId: first.acpSessionId, requireContextRecovery: true });
    try {
      expect((await second.prompt("and now?")).stopReason).toBe("end_turn");
      expect(JSON.stringify(model.requests.slice(before))).toContain("orrery-1803-earlier");
    } finally {
      await second.close();
    }
  });

  it("runs a tool-only session, as the coordinator does: its own tool answers and no other is there", async () => {
    const calls: string[] = [];
    const server: LocalMcpServer = {
      name: "orrery-coordinator",
      serverInfo: { name: "orrery-coordinator", version: "0.1.0" },
      tools: [{ name: "list_runs", description: "Lists runs.", inputSchema: { type: "object", properties: {} } }],
      call: async (tool) => {
        calls.push(tool);
        return { content: [{ type: "text", text: "orrery-1803-run" }] };
      },
    };
    const before = model.requests.length;
    // Only a daemon with the coordinator on opens a session like this.
    vi.stubEnv("ORRERY_EXPERIMENTAL", "coordinator");
    const session = await open({ ownTools: "none", localMcpServers: [server] }, { default: "deny", rules: [] });
    try {
      const text = said(session);
      await session.prompt(call("mcp__orrery-coordinator__list_runs", {}));
      expect(calls).toEqual(["list_runs"]);
      expect(text()).toContain("orrery-1803-run");
      const offered = new Set(model.requests.slice(before).flatMap((r) => (r.tools ?? []).map((t) => t.name)));
      // Claude Code also lists a placeholder of its own, which is no tool the model can run.
      offered.delete("DeferredToolPlaceholder");
      expect([...offered]).toEqual(["mcp__orrery-coordinator__list_runs"]);
    } finally {
      vi.unstubAllEnvs();
      await session.close();
    }
  });

  it("serves a session from a prewarmed Claude Code", async () => {
    const agent = { claudeCode: { prewarm: 1 } };
    // One factory, as in a daemon: it keeps the spares.
    const factory = newFactory();
    const prewarmed: unknown[] = [];
    const logger: Logger = {
      ...silentLogger,
      info: (message, fields) => {
        if (message === "Claude Code session ready") prewarmed.push(fields?.["prewarmed"]);
      },
    };
    // The first starts cold; a later one takes the spare as soon as it is ready.
    const end = Date.now() + 60_000;
    while (!prewarmed.includes(true) && Date.now() < end) {
      const session = await open({ logger }, undefined, agent, factory);
      expect((await session.prompt("hello")).stopReason).toBe("end_turn");
      await session.close();
      await session.terminated;
      await new Promise((r) => setTimeout(r, 1_000));
    }
    expect(prewarmed[0]).toBe(false);
    expect(prewarmed.at(-1)).toBe(true);
  });

  it("cancels a turn, and close ends Claude Code", async () => {
    const session = await open();
    const before = model.requests.length;
    const turn = session.prompt("SLOW");
    const end = Date.now() + 30_000;
    while (model.requests.length === before && Date.now() < end) await new Promise((r) => setTimeout(r, 100));
    await session.cancel();
    expect((await turn).stopReason).toBe("cancelled");
    if (WINDOWS) expect(claudePids(NPM_PREFIX!)).not.toEqual([]);
    await session.close();
    await session.terminated;
  });

  it("refuses the command sandbox and the verified-image check on Windows, starting nothing", async (context) => {
    if (!WINDOWS) return context.skip();
    await expect(open({}, undefined, { claudeCode: { settingSources: [], sandbox: "on" } })).rejects.toMatchObject({
      code: "NOT_SUPPORTED",
    });
    await expect(open({}, undefined, { nativeToolHook: "experimental" })).rejects.toMatchObject({
      code: "NOT_SUPPORTED",
    });
  });
});

/** The Claude Code processes that run from the npm install under `prefix`. */
function claudePids(prefix: string): number[] {
  const out = execFileSync(
    "powershell.exe",
    [
      "-NoProfile",
      "-Command",
      '@(Get-CimInstance Win32_Process -Filter "Name=\'claude.exe\'" | ForEach-Object { "$($_.ProcessId) $($_.ExecutablePath)" }) -join [char]10',
    ],
    { encoding: "utf8" },
  );
  return out
    .split("\n")
    .map((line) => /^(\d+) (.*)$/.exec(line.trim()))
    .filter((m) => m !== null && m[2]!.toLowerCase().startsWith(prefix.toLowerCase()))
    .map((m) => Number(m![1]));
}
