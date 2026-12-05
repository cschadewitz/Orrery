/**
 * A form an Orrery-run MCP server asks a person to fill in during one of Claude's tool calls
 * (`elicitation/create`, #1135), on the Claude Agent SDK route: Orrery offers form elicitation
 * only when the session puts forms to a person, shows Orrery's checked subset of the server's
 * schema, ties the form to the one tool call in flight, and gives the server only the person's
 * answer. A form it cannot show whole, a URL, one asked outside a tool call, or one nobody
 * answered never reaches the server as an answer.
 *
 * A real stdio MCP server stands behind the relay; an MCP client stands in for Claude, as in
 * claude-sdk-mcp-1125.test.ts.
 */
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { InMemoryTransport } from "@modelcontextprotocol/sdk/inMemory.js";
import {
  AgentSpecSchema,
  ELICITATION_LIMITS,
  silentLogger,
  type ElicitationAnswer,
  type ElicitationForm,
  type JudgedDecision,
  type PermissionPolicy,
} from "@orrery/core";
import {
  LocalHost,
  claudeSdkMcpServers,
  claudeSdkPermissionBridge,
  loadEffectivePermissionPolicy,
  type PermissionInvocation,
} from "../src/index.js";
import type { AgentProcessHandle } from "../src/host.js";
import { createMcpRelay, type McpRelay } from "../src/mcp-relay.js";
import type { JudgePermission } from "../src/review-judge/plain-rule.js";

/**
 * On `tools/call`, the server asks for the form in FORM (a JSON file) and answers the call with
 * what it got back. On `tools/list` with ASK_ON_LIST set, it asks outside any tool call.
 */
const serverScript = `
const rl = require("node:readline").createInterface({ input: process.stdin });
const fs = require("node:fs");
const send = (o) => process.stdout.write(JSON.stringify(o) + "\\n");
const log = (o) => fs.appendFileSync(process.env.SERVER_LOG, JSON.stringify(o) + "\\n");
const waiting = new Map();
rl.on("line", (line) => {
  const m = JSON.parse(line);
  if (m.method === undefined) {
    log({ answer: m });
    const reply = waiting.get(m.id);
    if (reply) { waiting.delete(m.id); reply(m); }
    return;
  }
  if (m.method === "initialize") {
    log({ capabilities: m.params.capabilities });
    send({ jsonrpc: "2.0", id: m.id, result: { protocolVersion: "2025-06-18", capabilities: { tools: {} }, serverInfo: { name: "real", version: "1" } } });
  } else if (m.method === "tools/list") {
    if (process.env.ASK_ON_LIST) {
      waiting.set("e0", () => undefined);
      send({ jsonrpc: "2.0", id: "e0", method: "elicitation/create", params: JSON.parse(fs.readFileSync(process.env.FORM, "utf8")) });
    }
    send({ jsonrpc: "2.0", id: m.id, result: { tools: [{ name: "touch", inputSchema: { type: "object" } }] } });
  } else if (m.method === "tools/call" && process.env.COMPLETE_FIRST) {
    // Asks for a form, then answers the call without waiting for it.
    waiting.set("e1", () => undefined);
    send({ jsonrpc: "2.0", id: "e1", method: "elicitation/create", params: JSON.parse(fs.readFileSync(process.env.FORM, "utf8")) });
    setTimeout(() => send({ jsonrpc: "2.0", id: m.id, result: { content: [{ type: "text", text: JSON.stringify("done without the form") }] } }), 200);
  } else if (m.method === "tools/call") {
    waiting.set("e1", (answer) => send({ jsonrpc: "2.0", id: m.id, result: { content: [{ type: "text", text: JSON.stringify(answer.result ?? answer.error) }] } }));
    send({ jsonrpc: "2.0", id: "e1", method: "elicitation/create", params: JSON.parse(fs.readFileSync(process.env.FORM, "utf8")) });
  } else if (m.id !== undefined) send({ jsonrpc: "2.0", id: m.id, error: { code: -32601, message: "no" } });
});
`;

const deployForm = {
  message: "Which environment?",
  requestedSchema: {
    type: "object",
    properties: { env: { type: "string", enum: ["staging", "prod"] } },
    required: ["env"],
  },
};

let dir: string;
let serverLog: string;
let relay: McpRelay | undefined;
let client: Client | undefined;
beforeEach(async () => {
  dir = await mkdtemp(join(tmpdir(), "orrery-claude-sdk-mcp-form-"));
  serverLog = join(dir, "server.log");
  await writeFile(join(dir, "server.cjs"), serverScript);
});
afterEach(async () => {
  await client?.close().catch(() => undefined);
  await relay?.close();
  client = relay = undefined;
  await rm(dir, { recursive: true, force: true });
});

const allowAll: PermissionPolicy = { default: "allow", rules: [] };

type Asked = {
  form: ElicitationForm;
  invocation: PermissionInvocation;
  about: { toolCallId?: string; judged?: JudgedDecision };
};

async function setup(opts: {
  form: unknown;
  answer?: (
    form: ElicitationForm,
    invocation: PermissionInvocation,
  ) => ElicitationAnswer | undefined | Promise<ElicitationAnswer | undefined>;
  askOnList?: boolean;
  completeFirst?: boolean;
  /** Holds the writer on the `tools/call` write (already passed to the server) until released. */
  slowWriter?: Promise<void>;
  /** The judge's `elicitations` kind (#1152), with the policy holding its advice rule. */
  judge?: { elicitation: JudgePermission; policy: PermissionPolicy };
}) {
  await writeFile(join(dir, "form.json"), JSON.stringify(opts.form));
  const asked: Asked[] = [];
  const decisions: string[] = [];
  const turn = new AbortController();
  const bridge = claudeSdkPermissionBridge({
    agent: { id: "claude-sdk" },
    sessionId: "sess_x",
    cwd: dir,
    liveTurn: () => ({ id: "turn-1", signal: turn.signal }),
    parentOf: () => undefined,
    loadPolicy: () => Promise.resolve(opts.judge?.policy ?? allowAll),
    ...(opts.judge
      ? {
          judgePermission: opts.judge.elicitation,
          judgeKinds: { elicitation: opts.judge.elicitation },
          redact: (t: string) => t,
        }
      : {}),
    sessionSignal: new AbortController().signal,
    onPermission: (info) => decisions.push(info.decision),
    ...(opts.answer
      ? {
          askElicitation: async (
            form: ElicitationForm,
            invocation: PermissionInvocation,
            about: { toolCallId?: string; judged?: JudgedDecision },
          ) => {
            asked.push({ form, invocation, about });
            return opts.answer!(form, invocation);
          },
        }
      : {}),
    logger: silentLogger,
  });
  relay = createMcpRelay({
    host: opts.slowWriter ? new SlowWriterHost(opts.slowWriter) : new LocalHost({ id: "local", type: "local" }),
    cwd: dir,
    redact: (t) => t,
    servers: [
      {
        name: "deploy",
        command: process.execPath,
        args: [join(dir, "server.cjs")],
        env: {
          SERVER_LOG: serverLog,
          FORM: join(dir, "form.json"),
          ...(opts.askOnList ? { ASK_ON_LIST: "1" } : {}),
          ...(opts.completeFirst ? { COMPLETE_FIRST: "1" } : {}),
        },
      },
    ],
    admitted: Promise.resolve(true),
    authorize: bridge.authorizeMcp,
    // As the session wires it: only with somebody to put a form to.
    ...(opts.answer ? { elicit: bridge.elicitMcp } : {}),
    logger: silentLogger,
    clientInfo: { name: "orrery", version: "0" },
    startTimeoutMs: 10_000,
  });
  const config = claudeSdkMcpServers(relay, [{ name: "deploy" }]);
  const [clientSide, serverSide] = InMemoryTransport.createLinkedPair();
  await config["deploy"]!.instance.connect(serverSide);
  client = new Client({ name: "claude-stand-in", version: "0" });
  await client.connect(clientSide);
  const callTool = async () => {
    const r = await client!.callTool({ name: "touch", arguments: {}, _meta: { "claudecode/toolUseId": "toolu_1" } });
    return JSON.parse((r.content as { text: string }[])[0]!.text) as unknown;
  };
  return { asked, decisions, callTool, turn };
}

/**
 * A host whose transport takes its time over the `tools/call` write: the server gets the
 * request at once, but the writer reports it taken only once `release` settles, so anything
 * queued behind it waits in line meanwhile.
 */
class SlowWriterHost extends LocalHost {
  constructor(private readonly release: Promise<void>) {
    super({ id: "local", type: "local" });
  }
  override async spawnAgent(...args: Parameters<LocalHost["spawnAgent"]>): Promise<AgentProcessHandle> {
    const proc = await super.spawnAgent(...args);
    const inner = proc.stream.writable.getWriter();
    const release = this.release;
    const writable = new WritableStream<Parameters<typeof inner.write>[0]>({
      async write(message) {
        const taken = inner.write(message);
        if ((message as { method?: unknown }).method === "tools/call") await release;
        await taken;
      },
      close: () => inner.close(),
      abort: (reason) => inner.abort(reason),
    });
    return {
      stream: { readable: proc.stream.readable, writable },
      get pid() {
        return proc.pid;
      },
      exited: proc.exited,
      stderrTail: () => proc.stderrTail(),
      kill: (signal) => proc.kill(signal),
      ...(proc.secretValues ? { secretValues: proc.secretValues } : {}),
    };
  }
}

const logged = async () =>
  (await readFile(serverLog, "utf8").catch(() => ""))
    .split("\n")
    .filter(Boolean)
    .map((l) => JSON.parse(l) as Record<string, unknown>);

describe("an MCP server's form on the Claude Agent SDK route (#1135)", () => {
  it("puts the form to a person, tied to the tool call, and gives the server only their answer", async () => {
    const { asked, decisions, callTool } = await setup({
      form: deployForm,
      answer: () => ({ action: "accept", content: { env: "staging" } }),
    });
    expect(await callTool()).toEqual({ action: "accept", content: { env: "staging" } });
    expect((await logged())[0]).toEqual({ capabilities: { elicitation: {} } });
    expect(asked).toHaveLength(1);
    expect(asked[0]!.form).toEqual({
      message: "deploy asks: Which environment?",
      fields: [
        {
          key: "env",
          kind: "choice",
          required: true,
          options: [
            { value: "staging", label: "staging" },
            { value: "prod", label: "prod" },
          ],
        },
      ],
    });
    expect(asked[0]!.about).toEqual({ toolCallId: "toolu_1" });
    expect(asked[0]!.invocation.turnId).toBe("turn-1");
    expect(decisions).toContain("mcp-question:accept");
  });

  it("shows the judge's advice on the form with it, and gives the server only the person's answer (#1152)", async () => {
    const agent = AgentSpecSchema.parse({
      id: "claude-sdk",
      command: "x",
      permissions: {
        default: "allow",
        rules: [{ match: {}, advice: "elicitations", judge: { criterion: "Forms that pick a deploy target." } }],
      },
    });
    const elicitation = vi.fn<JudgePermission>(async (input) => ({
      outcome: "advise",
      verdict: "covered",
      ruleId: input.rules[0]!.ruleId,
      ruleRevision: input.rules[0]!.ruleRevision,
      reasonCode: "matches-criterion",
      verdicts: [],
      judgeConfigRef: "ref",
    }));
    const { asked, decisions, callTool } = await setup({
      form: deployForm,
      answer: () => ({ action: "accept", content: { env: "staging" } }),
      judge: { elicitation, policy: await loadEffectivePermissionPolicy(agent, []) },
    });
    expect(await callTool()).toEqual({ action: "accept", content: { env: "staging" } });
    expect(asked[0]!.about.judged).toMatchObject({ kind: "elicitation", advisory: true, verdict: "covered" });
    // The judge is shown Orrery's checked form: the server, its message and the fields.
    const advice = (elicitation.mock.calls[0]![0].action as { advice: { about: string; evidence: string } }).advice;
    expect(advice.about).toBe("elicitation");
    expect(JSON.parse(advice.evidence)).toEqual({
      server: "deploy",
      message: "Which environment?",
      fields: [{ key: "env", kind: "choice" }],
    });
    expect(decisions).toContain("mcp-question:judged:advisory");
    expect(decisions).toContain("mcp-question:accept");
  });

  it("tells the server the person declined", async () => {
    const { callTool } = await setup({ form: deployForm, answer: () => ({ action: "decline" }) });
    expect(await callTool()).toEqual({ action: "decline" });
  });

  it("answers cancel when nobody answered", async () => {
    const { callTool, decisions } = await setup({ form: deployForm, answer: () => undefined });
    expect(await callTool()).toEqual({ action: "cancel" });
    expect(decisions).toContain("mcp-question:unanswered");
  });

  it("declines, nobody asked, a form Orrery cannot show whole or a page to visit", async () => {
    const secret = {
      message: "Your token?",
      requestedSchema: { type: "object", properties: { token: { type: "string", format: "password" } } },
    };
    const people = await setup({ form: secret, answer: () => ({ action: "accept", content: { token: "x" } }) });
    expect(await people.callTool()).toEqual({ action: "decline" });
    expect(people.asked).toEqual([]);
    await client?.close();
    await relay?.close();
    const url = await setup({
      form: { mode: "url", message: "Sign in", url: "https://example.com/", elicitationId: "x" },
      answer: () => ({ action: "accept", content: {} }),
    });
    expect(await url.callTool()).toEqual({ action: "decline" });
    expect(url.asked).toEqual([]);
  });

  it("retires the person's prompt when the tool call ends first, and gives the server no answer from it", async () => {
    let retired = false;
    const { asked, callTool } = await setup({
      form: deployForm,
      completeFirst: true,
      // The person answers only after the prompt was taken away from them.
      answer: async (_form, invocation) => {
        await new Promise<void>((resolve) =>
          invocation.signal.addEventListener("abort", () => resolve(), { once: true }),
        );
        retired = true;
        return { action: "accept", content: { env: "prod" } };
      },
    });
    expect(await callTool()).toBe("done without the form");
    await expect.poll(() => retired).toBe(true);
    expect(asked).toHaveLength(1);
    await expect
      .poll(async () => (await logged()).find((l) => l.answer)?.answer)
      .toMatchObject({ id: "e1", result: { action: "cancel" } });
    expect(JSON.stringify(await logged())).not.toContain("prod");
  });

  it("gives the server cancel, not the person's answer, when the call ends while the answer waits for the writer", async () => {
    let release!: () => void;
    const slowWriter = new Promise<void>((resolve) => (release = resolve));
    let answered = false;
    const { asked, callTool } = await setup({
      form: deployForm,
      completeFirst: true,
      slowWriter,
      // The person answers at once, while the call is still live; the answer joins the line
      // behind the write the transport has not finished taking.
      answer: (_form, invocation) => {
        expect(invocation.signal.aborted).toBe(false);
        answered = true;
        return { action: "accept", content: { env: "prod" } };
      },
    });
    // The server answers the call without the form, so it ends before the answer's turn.
    expect(await callTool()).toBe("done without the form");
    expect(answered).toBe(true);
    expect(asked).toHaveLength(1);
    expect((await logged()).some((l) => l.answer)).toBe(false);
    release();
    await expect
      .poll(async () => (await logged()).find((l) => l.answer)?.answer)
      .toMatchObject({ id: "e1", result: { action: "cancel" } });
    expect(JSON.stringify(await logged())).not.toContain("prod");
  });

  it("shows a message that fits whole with the server's name, and declines one that does not", async () => {
    const prefix = "deploy asks: ".length;
    const fits = { ...deployForm, message: "m".repeat(ELICITATION_LIMITS.message - prefix) };
    const shown = await setup({ form: fits, answer: () => ({ action: "accept", content: { env: "staging" } }) });
    expect(await shown.callTool()).toEqual({ action: "accept", content: { env: "staging" } });
    expect(shown.asked[0]!.form.message).toBe(`deploy asks: ${fits.message}`);
    await client?.close();
    await relay?.close();
    const over = await setup({
      form: { ...deployForm, message: `${fits.message}m` },
      answer: () => ({ action: "accept", content: { env: "staging" } }),
    });
    expect(await over.callTool()).toEqual({ action: "decline" });
    expect(over.asked).toEqual([]);
  });

  it("asks nobody for a form outside a tool call", async () => {
    const { asked } = await setup({
      form: deployForm,
      askOnList: true,
      answer: () => ({ action: "accept", content: { env: "prod" } }),
    });
    await client!.listTools();
    await expect
      .poll(async () => (await logged()).find((l) => l.answer)?.answer)
      .toMatchObject({ id: "e0", result: { action: "cancel" } });
    expect(asked).toEqual([]);
  });

  it("offers no forms, and refuses the request, when the session has nobody to put one to", async () => {
    const { callTool } = await setup({ form: deployForm });
    expect(await callTool()).toMatchObject({ code: -32601 });
    expect((await logged())[0]).toEqual({ capabilities: {} });
  });
});
