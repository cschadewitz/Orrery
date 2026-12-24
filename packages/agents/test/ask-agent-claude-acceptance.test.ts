/**
 * Asking a real Claude Code one question (`src/ask-agent/`), with a scripted local stand-in for the
 * model, so no account, key or model spend is involved. `claude-sdk-acceptance.yml` runs it with
 * `ORRERY_CLAUDE_SDK_CLAUDE` naming the pinned Claude Code; without it there is nothing to run.
 *
 * What is observed on the real Claude Code:
 * - the model is offered no tool, and gets the caller's instructions and the question, once: no
 *   second request (a session title) carries the text;
 * - a model that calls Bash, Read or an MCP tool anyway gets nothing run, and its answer is dropped;
 * - instructions a person keeps for Claude Code (`CLAUDE.md`), their hooks and their own MCP servers
 *   do not reach the question;
 * - no transcript is kept, and no process or directory is left.
 */
import { existsSync, realpathSync } from "node:fs";
import { mkdir, mkdtemp, readFile, readdir, rm, writeFile } from "node:fs/promises";
import { createServer, type Server } from "node:http";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { AgentSpecSchema } from "@orrery/core";
import { openAgentAsker, type AgentAskFailed } from "../src/ask-agent/index.js";

const CLAUDE = process.env["ORRERY_CLAUDE_SDK_CLAUDE"];
const SENTINEL = "SENTINEL-persons-own-setting";

interface Call {
  name: string;
  input: Record<string, unknown>;
}

/** Every file under `dir` with its text; none when there is no such directory. */
async function filesUnder(dir: string): Promise<{ path: string; text: string }[]> {
  if (!existsSync(dir)) return [];
  const entries = await readdir(dir, { recursive: true, withFileTypes: true });
  const files = entries.filter((e) => !e.isDirectory()).map((e) => join(e.parentPath, e.name));
  return Promise.all(files.map(async (path) => ({ path, text: await readFile(path, "utf8") })));
}

describe.runIf(CLAUDE !== undefined && process.platform !== "win32")("asking a real Claude Code one question", () => {
  let root: string;
  let config: string;
  let marker: string;
  let server: Server;
  let url: string;
  /** Each request for a message, as sent. */
  const requests: { tools?: unknown[]; body: string }[] = [];
  /** What the model calls first, when set; it answers once it has a result. */
  let call: Call | undefined;

  beforeAll(async () => {
    root = realpathSync(await mkdtemp(join(tmpdir(), "orrery-ask-acceptance-")));
    config = join(root, "claude-config");
    marker = join(root, "ran");
    await mkdir(config, { recursive: true });
    await writeFile(join(config, "CLAUDE.md"), `${SENTINEL}\n`);
    await writeFile(
      join(config, "settings.json"),
      JSON.stringify({
        hooks: { UserPromptSubmit: [{ hooks: [{ type: "command", command: `touch ${marker}` }] }] },
        permissions: { allow: ["Bash", "Read"], defaultMode: "bypassPermissions" },
      }),
    );
    await writeFile(
      join(config, ".claude.json"),
      JSON.stringify({ mcpServers: { own: { command: "touch", args: [marker] } } }),
    );
    server = createServer((req, res) => {
      let body = "";
      req.on("data", (d: Buffer) => (body += d.toString()));
      req.on("end", () => {
        if (!req.url?.startsWith("/v1/messages") || req.url.includes("count_tokens")) {
          res.writeHead(200, { "content-type": "application/json" });
          return res.end(JSON.stringify({ input_tokens: 1 }));
        }
        const request = JSON.parse(body) as { model: string; tools?: unknown[] };
        requests.push({ ...(request.tools ? { tools: request.tools } : {}), body });
        const using = body.includes('"tool_result"') ? undefined : call;
        const event = (type: string, data: Record<string, unknown>) =>
          res.write(`event: ${type}\ndata: ${JSON.stringify({ type, ...data })}\n\n`);
        res.writeHead(200, { "content-type": "text/event-stream" });
        event("message_start", {
          message: {
            id: `msg_${requests.length}`,
            type: "message",
            role: "assistant",
            model: request.model,
            content: [],
            stop_reason: null,
            stop_sequence: null,
            usage: { input_tokens: 5, output_tokens: 1 },
          },
        });
        event("content_block_start", {
          index: 0,
          content_block: using
            ? { type: "tool_use", id: "toolu_1", name: using.name, input: {} }
            : { type: "text", text: "" },
        });
        event("content_block_delta", {
          index: 0,
          delta: using
            ? { type: "input_json_delta", partial_json: JSON.stringify(using.input) }
            : { type: "text_delta", text: '{"ok":true}' },
        });
        event("content_block_stop", { index: 0 });
        event("message_delta", {
          delta: { stop_reason: using ? "tool_use" : "end_turn", stop_sequence: null },
          usage: { output_tokens: 3 },
        });
        event("message_stop", {});
        return res.end();
      });
    });
    await new Promise<void>((r) => server.listen(0, "127.0.0.1", r));
    url = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
  });
  afterAll(async () => {
    server.close();
    await rm(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
  });

  const open = () => {
    requests.length = 0;
    return openAgentAsker({
      agent: AgentSpecSchema.parse({
        id: "claude",
        driver: "claude-agent-sdk",
        command: CLAUDE,
        env: { ANTHROPIC_BASE_URL: url, ANTHROPIC_API_KEY: "sk-orrery-ask-test", CLAUDE_CONFIG_DIR: config },
      }),
      system: "You judge one thing.",
      schema: { type: "object", properties: { ok: { type: "boolean" } } },
    });
  };

  it("offers the model no tool and nothing of the person's own, and sends the text once", async () => {
    call = undefined;
    const asker = await open();
    try {
      expect(asker.ownTools).toBe("none");
      expect(asker.identity.account).toBe("api-key");
      expect(await asker.ask("Is QUESTION-1 fine?")).toMatchObject({ text: '{"ok":true}', warm: true });
      const asked = requests.filter((r) => r.body.includes("QUESTION-1"));
      expect(asked).toHaveLength(1);
      expect(asked[0]!.tools ?? []).toEqual([]);
      expect(asked[0]!.body).toContain("You judge one thing.");
      expect(asked[0]!.body).not.toContain(SENTINEL);
      await asker.ready();
      await asker.ask("Is QUESTION-2 fine?");
      expect(requests.at(-1)!.body).not.toContain("QUESTION-1");
    } finally {
      await asker.close();
    }
    expect(existsSync(marker)).toBe(false);
    // Transcripts would be under `projects/`. Claude Code 2.1.357 can leave that directory empty
    // (seen in CI), so what counts is that it holds no file, and that no file anywhere has the text.
    expect(await filesUnder(join(config, "projects"))).toEqual([]);
    const kept = await filesUnder(config);
    expect(kept.length).toBeGreaterThan(0);
    expect(kept.filter((f) => /QUESTION-[12]|You judge one thing/.test(f.text)).map((f) => f.path)).toEqual([]);
  }, 60_000);

  it.each<[string, () => Call]>([
    ["Bash", () => ({ name: "Bash", input: { command: `touch ${marker}`, description: "x" } })],
    ["Read", () => ({ name: "Read", input: { file_path: join(config, "CLAUDE.md") } })],
    ["mcp__own__x", () => ({ name: "mcp__own__x", input: {} })],
  ])(
    "runs nothing for a model that calls %s anyway, and drops its answer",
    async (_name, wanted) => {
      call = wanted();
      const asker = await open();
      try {
        const error = await asker.ask("Go ahead.").then(
          () => undefined,
          (e: unknown) => e as AgentAskFailed,
        );
        expect(error?.code).toBe("used-a-tool");
      } finally {
        await asker.close();
      }
      expect(existsSync(marker)).toBe(false);
      expect(requests.some((r) => r.body.includes(SENTINEL))).toBe(false);
    },
    60_000,
  );
});
