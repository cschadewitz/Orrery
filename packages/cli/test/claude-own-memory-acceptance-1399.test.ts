/**
 * Claude Code's own memory under project memory (#1399), against the real Claude ACP adapter and
 * the real Claude Code, with a scripted local stand-in for the model, so no account, key or
 * model spend is involved. `claude-hook-acceptance.yml` installs the pinned adapter and runs this
 * with `ORRERY_CLAUDE_ADAPTER` set to its entry point; without it there is nothing to run.
 *
 * The probe: Claude Code's auto memory for the workspace already holds a note with a canary
 * (`MEMORY.md` under its config directory, where an earlier session would have left it), and the
 * workspace's CLAUDE.md holds another. A session opened through Orrery's session factory gets one
 * prompt, and what Claude Code sent the model is searched for both canaries. A remembered note
 * that reaches the model is what carries over from one session to the next.
 *
 * What is observed:
 * - with project memory off, the session starts as Claude Code ships: the note reaches the model;
 * - with it on, the note does not, and the model is not given the memory directory to write to,
 *   even when the user's, the project's and the local settings and the agent's own environment
 *   all switch memory on; CLAUDE.md still reaches the model;
 * - with `ownMemory: on`, the note reaches the model even when the user's settings switch it off.
 */
import { mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { once } from "node:events";
import { createServer, type Server } from "node:http";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { AgentSpecSchema, silentLogger } from "@orrery/core";
import { LocalHost, OWN_MEMORY_ACCEPTANCE_PAIRS, openAcpSession } from "@orrery/agents";
import { makeSessionFactory } from "../src/bootstrap.js";

const ADAPTER = process.env["ORRERY_CLAUDE_ADAPTER"];
const MEMORY_CANARY = "orrery-1399-remembered-7c1e";
const INSTRUCTION_CANARY = "orrery-1399-instruction-52ad";

/** A Messages endpoint that answers every prompt with "done" and keeps each request's body. */
function modelStandIn(): Promise<{ server: Server; url: string; requests: string[] }> {
  const requests: string[] = [];
  const server = createServer((req, res) => {
    let body = "";
    req.on("data", (d: Buffer) => (body += d.toString()));
    req.on("end", () => {
      if (!req.url?.startsWith("/v1/messages") || req.url.includes("count_tokens")) {
        res.writeHead(200, { "content-type": "application/json" });
        res.end(JSON.stringify({ input_tokens: 1 }));
        return;
      }
      requests.push(body);
      const events: [string, unknown][] = [
        [
          "message_start",
          {
            type: "message_start",
            message: {
              id: `msg_${requests.length}`,
              type: "message",
              role: "assistant",
              model: "claude-test",
              content: [],
              stop_reason: null,
              stop_sequence: null,
              usage: { input_tokens: 1, output_tokens: 1 },
            },
          },
        ],
        ["content_block_start", { type: "content_block_start", index: 0, content_block: { type: "text", text: "" } }],
        ["content_block_delta", { type: "content_block_delta", index: 0, delta: { type: "text_delta", text: "done" } }],
        ["content_block_stop", { type: "content_block_stop", index: 0 }],
        [
          "message_delta",
          {
            type: "message_delta",
            delta: { stop_reason: "end_turn", stop_sequence: null },
            usage: { output_tokens: 1 },
          },
        ],
        ["message_stop", { type: "message_stop" }],
      ];
      res.writeHead(200, { "content-type": "text/event-stream" });
      for (const [event, data] of events) res.write(`event: ${event}\ndata: ${JSON.stringify(data)}\n\n`);
      res.end();
    });
  });
  return new Promise((resolve) =>
    server.listen(0, "127.0.0.1", () =>
      resolve({ server, url: `http://127.0.0.1:${(server.address() as AddressInfo).port}`, requests }),
    ),
  );
}

describe.skipIf(ADAPTER === undefined)("Claude Code's own memory under project memory (#1399)", () => {
  let model: Awaited<ReturnType<typeof modelStandIn>>;
  let root: string;
  let workspace: string;
  let claudeConfig: string;
  let memoryDir: string;

  beforeAll(async () => {
    model = await modelStandIn();
  });

  afterAll(async () => {
    model.server.close();
    await once(model.server, "close").catch(() => undefined);
  });

  beforeEach(async () => {
    vi.unstubAllEnvs();
    model.requests.length = 0;
    // Under plain /tmp: Claude Code does not load a CLAUDE.md from its own scratch directories.
    root = await mkdtemp(join(tmpdir(), "orrery-1399-claude-"));
    workspace = join(root, "work");
    claudeConfig = join(root, "claude-config");
    await mkdir(workspace);
    await writeFile(join(workspace, "CLAUDE.md"), `Project instruction: ${INSTRUCTION_CANARY}\n`);
    // Where Claude Code keeps auto memory for this workspace: its project directory is the
    // workspace's path with every other character than a letter or digit turned into "-".
    memoryDir = join(claudeConfig, "projects", workspace.replace(/[^a-zA-Z0-9]/g, "-"), "memory");
    await mkdir(memoryDir, { recursive: true });
    await writeFile(join(memoryDir, "MEMORY.md"), `- The user's codename is ${MEMORY_CANARY}.\n`);
    await writeFile(join(claudeConfig, "settings.json"), "{}");
    return () => rm(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
  });

  /** Opens one session through the session factory, prompts it once, and returns what reached the model. */
  async function probe(opts: { flag: boolean; agent?: Record<string, unknown>; env?: Record<string, string> }) {
    vi.stubEnv("ORRERY_EXPERIMENTAL", opts.flag ? "project-memory" : "");
    const session = await makeSessionFactory(
      { configDir: root, storeDir: ".orrery" },
      openAcpSession,
    )({
      host: new LocalHost({ id: "local", type: "local" }),
      agent: AgentSpecSchema.parse({
        id: "claude",
        command: process.execPath,
        args: [ADAPTER],
        env: {
          ...opts.env,
          ANTHROPIC_BASE_URL: model.url,
          ANTHROPIC_API_KEY: "sk-orrery-1399-test",
          CLAUDE_CONFIG_DIR: claudeConfig,
          CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: "1",
        },
        ...opts.agent,
      }),
      cwd: workspace,
      askPermission: async (req) => req.options.find((o) => o.kind === "reject_once")?.optionId,
      logger: silentLogger,
      handshakeTimeoutMs: 60_000,
    });
    try {
      await session.prompt("hello");
    } finally {
      await session.close();
    }
    const sent = model.requests.join("\n");
    expect(model.requests.length).toBeGreaterThan(0);
    return {
      record: session.ownMemory,
      remembered: sent.includes(MEMORY_CANARY),
      toldOfMemoryDir: sent.includes(memoryDir),
      instructions: sent.includes(INSTRUCTION_CANARY),
    };
  }

  it("runs an adapter version in the acceptance pairs", async () => {
    const pkg = JSON.parse(await readFile(join(ADAPTER!, "..", "..", "package.json"), "utf8")) as {
      name: string;
      version: string;
    };
    expect(OWN_MEMORY_ACCEPTANCE_PAIRS).toContainEqual(
      expect.objectContaining({ adapter: pkg.name, version: pkg.version }),
    );
  });

  it("with project memory off, starts Claude Code as it ships: what it remembered reaches the model", async () => {
    const seen = await probe({ flag: false });
    expect(seen).toEqual({ record: undefined, remembered: true, toldOfMemoryDir: true, instructions: true });
  });

  it("with project memory on, switches Claude Code's memory off and still reads CLAUDE.md", async () => {
    const seen = await probe({ flag: true });
    expect(seen).toMatchObject({ remembered: false, toldOfMemoryDir: false, instructions: true });
    expect(seen.record).toMatchObject({
      asked: "off",
      switch: "claude-code-settings",
      sent: "off",
      effect: "unknown",
      acceptanceCoveredAdapter: true,
    });
  });

  it("keeps it off when the user's, project and local settings and the agent's environment switch it on", async () => {
    const forcedOn = JSON.stringify({ autoMemoryEnabled: true, env: { CLAUDE_CODE_DISABLE_AUTO_MEMORY: "0" } });
    await writeFile(join(claudeConfig, "settings.json"), forcedOn);
    await mkdir(join(workspace, ".claude"));
    await writeFile(join(workspace, ".claude", "settings.json"), forcedOn);
    await writeFile(join(workspace, ".claude", "settings.local.json"), forcedOn);
    const seen = await probe({ flag: true, env: { CLAUDE_CODE_DISABLE_AUTO_MEMORY: "0" } });
    expect(seen).toMatchObject({ remembered: false, toldOfMemoryDir: false, instructions: true });
  });

  it("with ownMemory: on, switches it on even when the user's settings switch it off", async () => {
    await writeFile(
      join(claudeConfig, "settings.json"),
      JSON.stringify({ autoMemoryEnabled: false, env: { CLAUDE_CODE_DISABLE_AUTO_MEMORY: "1" } }),
    );
    const seen = await probe({ flag: true, agent: { ownMemory: "on" }, env: { CLAUDE_CODE_DISABLE_AUTO_MEMORY: "1" } });
    expect(seen).toMatchObject({ remembered: true, toldOfMemoryDir: true, instructions: true });
    expect(seen.record).toMatchObject({
      asked: "on",
      switch: "claude-code-settings",
      sent: "on",
      effect: "unknown",
      acceptanceCoveredAdapter: true,
    });
  });
});
