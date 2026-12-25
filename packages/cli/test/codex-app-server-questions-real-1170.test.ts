/**
 * Codex's questions and MCP servers' forms on the app-server route (#1170), against the real
 * pinned `codex app-server` and the shared model stand-in, when ORRERY_CODEX_BIN names the pinned
 * Codex (skipped otherwise):
 *
 * - a question a person answers reaches the model in Codex's shape; a declined one sends
 *   nothing; with nobody to ask, Codex's question tool stays off (Codex refuses it);
 * - an MCP server's form during a tool call is put to a person and the person's answer is
 *   what the server receives; with nobody to ask, the form is cancelled even though Orrery's
 *   policy allows every call (no automated answer path).
 */
import { mkdir, mkdtemp, readFile, realpath, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, beforeEach, describe, expect, it, onTestFailed } from "vitest";
import { AgentSpecSchema, silentLogger, type ElicitationAnswer, type ElicitationForm } from "@orrery/core";
import { LocalHost, openCodexAppServerSession, type OpenCodexAppServerSessionOptions } from "@orrery/agents";
import { modelStandIn, script, type ModelStandIn, type Step } from "./codex-model-stand-in.js";

const CODEX = process.env.ORRERY_CODEX_BIN;

/**
 * A stdio MCP server with one tool, `form`, that asks its client for a form during the call and
 * writes what it got back to the file the call names.
 */
const SERVER = `import { createInterface } from "node:readline";
import { writeFileSync } from "node:fs";
const out = (m) => process.stdout.write(JSON.stringify(m) + "\\n");
let pending;
createInterface({ input: process.stdin }).on("line", (l) => {
  const m = JSON.parse(l);
  if (m.method === "initialize")
    out({ jsonrpc: "2.0", id: m.id, result: { protocolVersion: m.params.protocolVersion, capabilities: { tools: {} }, serverInfo: { name: "form", version: "1" } } });
  else if (m.method === "tools/list")
    out({ jsonrpc: "2.0", id: m.id, result: { tools: [{ name: "form", description: "ask for a colour", inputSchema: { type: "object", properties: { file: { type: "string" } }, required: ["file"] } }] } });
  else if (m.method === "tools/call") {
    pending = { id: m.id, file: m.params.arguments.file };
    out({ jsonrpc: "2.0", id: "elicit-1", method: "elicitation/create", params: { mode: "form", message: "Pick a colour", requestedSchema: { type: "object", properties: { colour: { type: "string", enum: ["red", "blue"] } }, required: ["colour"] } } });
  } else if (m.id === "elicit-1" && pending) {
    writeFileSync(pending.file, JSON.stringify(m.result ?? m.error));
    out({ jsonrpc: "2.0", id: pending.id, result: { content: [{ type: "text", text: "ok" }] } });
    pending = undefined;
  } else if (m.id !== undefined && m.method) out({ jsonrpc: "2.0", id: m.id, result: {} });
});
`;

type Ask = { form: ElicitationForm; about: { toolCallId?: string } };

describe.skipIf(!CODEX)("Codex's questions and MCP forms against the real pinned Codex", () => {
  let model: ModelStandIn;
  let root: string;
  let workspace: string;
  let codexHome: string;
  let server: string;
  beforeAll(async () => {
    model = await modelStandIn();
  });
  afterAll(() => model?.server.close());
  beforeEach(async () => {
    // Under $HOME, not /tmp: Codex's workspace-write sandbox can always write /tmp (#1160).
    root = await realpath(await mkdtemp(join(process.env.HOME ?? tmpdir(), ".orrery-1170-")));
    workspace = join(root, "work");
    codexHome = join(root, "codex-home");
    server = join(root, "mcp-form.mjs");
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
        `env_key = "ORRERY_1170_KEY"`,
      ].join("\n") + "\n",
    );
    await writeFile(server, SERVER);
    model.outputs.length = 0;
    model.tools.clear();
    onTestFailed(() => console.error(`tool outputs Codex sent the model:\n${model.outputs.join("\n")}`));
    return () => rm(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
  });

  const open = (
    answer: ((ask: Ask) => ElicitationAnswer | undefined) | undefined,
    more: Partial<OpenCodexAppServerSessionOptions> = {},
    permissions: "ask" | "allow" = "ask",
  ) => {
    const asked: Ask[] = [];
    const opened = openCodexAppServerSession({
      host: new LocalHost({ id: "local", type: "local" }),
      agent: AgentSpecSchema.parse({
        id: "codex",
        command: CODEX,
        driver: "codex-app-server",
        env: {
          CODEX_HOME: codexHome,
          ORRERY_1170_KEY: "sk-orrery-1170-test",
          NO_PROXY: "127.0.0.1",
          no_proxy: "127.0.0.1",
        },
        permissions: { default: permissions },
        mcpServers: [{ name: "f", command: process.execPath, args: [server] }],
      }),
      cwd: workspace,
      thread: { approvalPolicy: "on-request", sandbox: "workspace-write" },
      logger: silentLogger,
      askPermission: async () => "accept",
      ...(answer
        ? {
            askElicitation: async (form: ElicitationForm, _i: unknown, about: Ask["about"]) => (
              asked.push({ form, about }),
              answer({ form, about })
            ),
          }
        : {}),
      ...more,
    });
    return { opened, asked };
  };

  const question: Step = {
    tool: "request_user_input",
    // Since Codex 0.180.0 the tool is in a namespace of its own, which the model finds with
    // tool_search: the request does not list it (a plain, listed function before).
    namespace: "message_user",
    args: {
      questions: [
        {
          id: "colour",
          header: "Colour",
          question: "Which colour?",
          options: [
            { label: "Red (Recommended)", description: "warm" },
            { label: "Blue", description: "cool" },
          ],
        },
      ],
    },
  };

  it("puts Codex's question to a person and hands the model the answer", async () => {
    const s = open(() => ({ action: "accept", content: { question_0: "Blue", question_0_note: "navy please" } }));
    const session = await s.opened;
    try {
      const turn = await session.prompt(script(question), { timeoutMs: 60_000 });
      expect(turn.stopReason).toBe("end_turn");
    } finally {
      await session.close();
    }
    expect(model.tools).toContain("tool_search");
    expect(s.asked).toHaveLength(1);
    expect(s.asked[0]!.form.message).toBe("Which colour?");
    expect(s.asked[0]!.form.fields.map((f) => [f.key, f.kind])).toEqual([
      ["question_0", "choice"],
      ["question_0_note", "text"],
    ]);
    expect(s.asked[0]!.about.toolCallId).toEqual(expect.any(String));
    const out = model.outputs.at(-1)!;
    expect(out).toContain("Blue");
    expect(out).toContain("user_note: navy please");
  });

  it("sends nothing for a question the person declines", async () => {
    const s = open(() => ({ action: "decline" }));
    const session = await s.opened;
    try {
      expect((await session.prompt(script(question), { timeoutMs: 60_000 })).stopReason).toBe("end_turn");
    } finally {
      await session.close();
    }
    expect(s.asked).toHaveLength(1);
    const out = model.outputs.at(-1)!;
    expect(out).not.toContain("Blue");
    expect(out).not.toContain("Red");
    expect(out).not.toContain("user_note");
  });

  it("leaves Codex's question tool off where nobody can be asked", async () => {
    const s = open(undefined);
    const session = await s.opened;
    try {
      expect((await session.prompt(script(question), { timeoutMs: 60_000 })).stopReason).toBe("end_turn");
    } finally {
      await session.close();
    }
    // Codex lists the tool, but outside Plan mode refuses it unless Orrery turns it on.
    expect(model.outputs.at(-1)).toContain("request_user_input is unavailable in Default mode");
  });

  const formCall = (file: string): Step => ({ tool: "form", namespace: "mcp__f", args: { file } });

  it("puts an MCP server's form to a person; the server gets the person's answer", async () => {
    const file = join(workspace, "answer.json");
    const s = open(() => ({ action: "accept", content: { colour: "blue" } }));
    const session = await s.opened;
    try {
      expect((await session.prompt(script(formCall(file)), { timeoutMs: 60_000 })).stopReason).toBe("end_turn");
    } finally {
      await session.close();
    }
    expect(s.asked).toHaveLength(1);
    expect(s.asked[0]!.form.message).toBe("f asks: Pick a colour");
    expect(s.asked[0]!.form.fields).toMatchObject([{ key: "colour", kind: "choice", required: true }]);
    expect(JSON.parse(await readFile(file, "utf8"))).toMatchObject({ action: "accept", content: { colour: "blue" } });
  });

  it("answers no MCP form without a person, whatever Orrery's policy allows", async () => {
    const file = join(workspace, "answer.json");
    const s = open(undefined, {}, "allow");
    const session = await s.opened;
    try {
      expect((await session.prompt(script(formCall(file)), { timeoutMs: 60_000 })).stopReason).toBe("end_turn");
    } finally {
      await session.close();
    }
    const got = JSON.parse(await readFile(file, "utf8")) as { action: string; content?: unknown };
    expect(got.action).toBe("cancel");
    expect(got.content ?? null).toBeNull();
  });
});
