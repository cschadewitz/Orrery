/**
 * The process that holds the Claude Agent SDK for the Rust daemon (`src/claude-sdk-adapter.ts`),
 * driven over its frames as the Rust client drives it, with the stand-in `claude`. The Rust
 * client's own tests cover the sessions built on it; these hold the protocol itself.
 */
import { spawn, type ChildProcess } from "node:child_process";
import { randomUUID } from "node:crypto";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { BUILTIN_TOOL_NAMES } from "@anthropic-ai/claude-agent-sdk";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

const ADAPTER = fileURLToPath(new URL("../src/claude-sdk-adapter.ts", import.meta.url));
const STAND_IN = fileURLToPath(new URL("./fixtures/claude-sdk-stand-in.mjs", import.meta.url));

type Message = Record<string, unknown> & { op: string };

/** The daemon's half: frames, the Claude Code process, and an answer for every ask. */
class Host {
  readonly adapter: ChildProcess;
  readonly received: Message[] = [];
  readonly exited: Promise<number | null>;
  claude: ChildProcess | undefined;
  /** Answers an ask; undefined leaves it waiting. */
  onAsk: (ask: Message) => { value?: unknown; error?: unknown } | undefined = () => ({ value: {} });
  private watchers: (() => void)[] = [];
  private nextCall = 0;

  constructor() {
    this.adapter = spawn(process.execPath, [ADAPTER], { stdio: ["pipe", "pipe", "ignore"] });
    this.exited = new Promise((resolve) =>
      this.adapter.once("exit", (code) => {
        this.claude?.stdin?.end();
        resolve(code);
      }),
    );
    let held = Buffer.alloc(0);
    this.adapter.stdout!.on("data", (chunk: Buffer) => {
      held = Buffer.concat([held, chunk]);
      while (held.byteLength >= 5 && held.byteLength >= 5 + held.readUInt32BE(0)) {
        const end = 5 + held.readUInt32BE(0);
        const payload = held.subarray(5, end);
        if (held.readUInt8(4) === 1) this.claude!.stdin!.write(payload, () => this.send({ op: "stdinWritten" }));
        else this.take(JSON.parse(payload.toString("utf8")) as Message);
        held = held.subarray(end);
      }
    });
  }

  send(message: Message): void {
    this.frame(0, Buffer.from(JSON.stringify(message)));
  }

  private frame(kind: number, payload: Buffer): void {
    // Once a test has closed the adapter's input, nothing reads what Claude Code still says as it ends.
    if (this.adapter.stdin!.writableEnded) return;
    const header = Buffer.alloc(5);
    header.writeUInt32BE(payload.byteLength, 0);
    header.writeUInt8(kind, 4);
    this.adapter.stdin!.write(Buffer.concat([header, payload]));
  }

  private take(m: Message): void {
    this.received.push(m);
    if (m.op === "spawn") this.start(m);
    if (m.op === "stdinEnd") this.claude?.stdin?.end();
    if (m.op === "kill") this.claude?.kill(m.signal as NodeJS.Signals);
    if (m.op === "ask") {
      const answer = this.onAsk(m);
      if (answer) this.send({ op: "answer", id: m.id, ...answer });
    }
    for (const w of this.watchers) w();
  }

  private start(m: Message): void {
    const child = spawn(m.command as string, m.args as string[], {
      ...(m.cwd ? { cwd: m.cwd as string } : {}),
      env: m.env as NodeJS.ProcessEnv,
      stdio: ["pipe", "pipe", "ignore"],
    });
    this.claude = child;
    child.stdin.on("error", () => undefined);
    child.stdout.on("data", (chunk: Buffer) => this.frame(1, chunk));
    child.stdout.on("end", () => this.send({ op: "stdoutEnd" }));
    child.on("exit", (code, signal) => this.send({ op: "childExit", code, signal }));
  }

  /** The first message `match` takes, now or later. */
  async until(match: (m: Message) => boolean): Promise<Message> {
    for (;;) {
      const found = this.received.find(match);
      if (found) return found;
      await new Promise<void>((resolve) => this.watchers.push(resolve));
    }
  }

  async call(method: string, ...args: unknown[]): Promise<Message> {
    const id = this.nextCall++;
    this.send({ op: "call", id, method, args });
    return this.until((m) => m.op === "result" && m.id === id);
  }

  prompt(text: string): void {
    this.send({
      op: "prompt",
      message: { type: "user", parent_tool_use_id: null, message: { role: "user", content: text } },
    });
  }

  /** The turn's result, and the text Claude ended it with. */
  async turn(): Promise<{ result: Record<string, unknown>; text: string }> {
    const isResult = (m: Message) => (m.message as { type?: string } | undefined)?.type === "result";
    const { message } = await this.until((m) => m.op === "message" && isResult(m));
    const texts = this.received.flatMap((m) => {
      const said = m.message as { type?: string; message?: { content?: { type: string; text?: string }[] } };
      return m.op === "message" && said.type === "assistant" ? (said.message?.content ?? []) : [];
    });
    return { result: message as Record<string, unknown>, text: texts.findLast((c) => c.type === "text")?.text ?? "" };
  }
}

const HOOKS = { PreToolUse: [{ onFailure: "block", hooks: ["decide"] }] };

describe("the Claude Agent SDK adapter process", () => {
  let cwd: string;
  let host: Host;

  beforeEach(async () => {
    cwd = await mkdtemp(join(tmpdir(), "claude-sdk-adapter-"));
    host = new Host();
  });
  afterEach(async () => {
    host.adapter.stdin?.end();
    await host.exited;
    host.claude?.kill("SIGKILL");
    await rm(cwd, { recursive: true, force: true });
  });

  const options = (env: Record<string, string> = {}) => ({
    pathToClaudeCodeExecutable: STAND_IN,
    env: { PATH: process.env.PATH ?? "", ...env },
    permissionMode: "default",
    settingSources: [],
    settings: {},
    settingsDelivery: "argv",
    systemPrompt: { type: "preset", preset: "claude_code" },
    strictMcpConfig: true,
  });
  const query = (o: { env?: Record<string, string>; callbacks?: Record<string, unknown> } = {}) =>
    host.send({
      op: "query",
      options: { ...options(o.env), cwd, sessionId: randomUUID() },
      callbacks: { hooks: HOOKS, ...o.callbacks },
    });

  it("says what it speaks before anything else", async () => {
    expect(await host.until(() => true)).toEqual({ op: "ready", protocol: 1, builtinTools: [...BUILTIN_TOOL_NAMES] });
  });

  it("carries a turn, and asks the daemon for the hook's and the permission's answer", async () => {
    host.onAsk = (ask) =>
      ask.kind === "hook" ? { value: {} } : { value: { behavior: "deny", message: "not this one" } };
    query();
    expect(await host.call("initializationResult")).toMatchObject({ value: { models: expect.any(Array) } });
    host.prompt('call {"name":"Read","input":{"file_path":"/etc/hostname"},"asks":true}');
    const { result, text } = await host.turn();
    expect(result).toMatchObject({ subtype: "success" });
    expect(JSON.parse(text)).toEqual({
      ran: "deny",
      answer: { hook: null, behavior: "deny", message: "not this one", toolUseID: expect.any(String) },
    });
    const asks = host.received.filter((m) => m.op === "ask");
    expect(asks).toEqual([
      expect.objectContaining({ kind: "hook", hook: "decide", input: expect.objectContaining({ tool_name: "Read" }) }),
      expect.objectContaining({
        kind: "canUseTool",
        toolName: "Read",
        input: { file_path: "/etc/hostname" },
        context: expect.objectContaining({ toolUseID: expect.any(String) }),
      }),
    ]);
    host.send({ op: "promptEnd" });
    await host.until((m) => m.op === "end");
  });

  it("fails a hook the daemon cannot answer, which Claude Code then blocks", async () => {
    host.onAsk = () => ({ error: {} });
    const log = join(cwd, "log");
    query({ env: { STAND_IN_LOG: log } });
    host.prompt('call {"name":"Bash","input":{"command":"true"}}');
    await host.turn();
    const lines = (await readFile(log, "utf8")).trim().split("\n");
    const answers = lines.flatMap((l) => {
      const { in: line } = JSON.parse(l) as { in?: { type: string; response: Record<string, unknown> } };
      return line?.type === "control_response" ? [line.response] : [];
    });
    expect(answers).toEqual([expect.objectContaining({ subtype: "error", error: "the daemon could not answer" })]);
  });

  it("relays an in-process MCP server's requests, errors included", async () => {
    host.onAsk = (ask) => {
      if (ask.kind !== "mcp") return { value: { hookSpecificOutput: { permissionDecision: "allow" } } };
      if (ask.method === "tools/list") return { value: { tools: [] } };
      return (ask.params as { name: string }).name === "bad"
        ? { error: { code: -32001, message: "refused here", data: { why: "a test" } } }
        : { value: { content: [{ type: "text", text: "from the daemon" }] } };
    };
    query({ callbacks: { mcpServers: { notes: { name: "notes", version: "0" } } } });
    host.prompt('mcpcall {"server":"notes","name":"add","arguments":{"n":1}}');
    expect(JSON.parse((await host.turn()).text)).toEqual({
      result: { content: [{ type: "text", text: "from the daemon" }] },
    });
    expect(host.received.find((m) => m.method === "tools/call")).toMatchObject({
      server: "notes",
      params: { name: "add", arguments: { n: 1 } },
    });
    host.received.length = 0;
    host.prompt('mcpcall {"server":"notes","name":"bad"}');
    expect(JSON.parse((await host.turn()).text)).toMatchObject({
      result: {
        mcp_response: { error: { code: -32001, message: "refused here", data: { why: "a test" } } },
      },
    });
  });

  it("carries more output than one pipe holds, paced by what the SDK took", async () => {
    query();
    const long = "x".repeat(400_000);
    host.prompt(`hello ${long}`);
    expect((await host.turn()).text).toBe(`you said: hello ${long}`);
    const taken = host.received.filter((m) => m.op === "stdoutTaken").reduce((sum, m) => sum + (m.bytes as number), 0);
    expect(taken).toBeGreaterThan(400_000);
  });

  it("parks a spare and binds it to a session", async () => {
    host.send({
      op: "prewarm",
      options: options(),
      callbacks: { hooks: HOOKS },
      initializeTimeoutMs: 20_000,
    });
    await host.until((m) => m.op === "parked");
    host.send({ op: "claim", options: { cwd, permissionMode: "default" } });
    expect(await host.until((m) => m.op === "claimed")).toMatchObject({ sessionId: expect.any(String) });
    host.prompt("hello");
    expect((await host.turn()).text).toBe("you said: hello");
  });

  it("names why a claim was refused, and only that", async () => {
    host.send({
      op: "prewarm",
      options: options({ STAND_IN_REFUSE_CLAIM: "cwd_not_found" }),
      callbacks: { hooks: HOOKS },
      initializeTimeoutMs: 20_000,
    });
    await host.until((m) => m.op === "parked");
    host.send({ op: "claim", options: { cwd, permissionMode: "default" } });
    expect(await host.until((m) => m.op === "claimFailed")).toEqual({
      op: "claimFailed",
      error: { name: expect.any(String), code: "cwd_not_found" },
    });
  });

  // A terminal, and systemd for a service, send them to every process of theirs, and Claude Code gets its own.
  it.skipIf(process.platform === "win32")("leaves a signal that every process got to the daemon", async () => {
    query();
    host.prompt("hello");
    await host.turn();
    host.received.length = 0;
    for (const signal of ["SIGINT", "SIGTERM"] as const) host.adapter.kill(signal);
    host.prompt("hello again");
    expect((await host.turn()).text).toBe("you said: hello again");
  });

  it("ends with the daemon, leaving nothing it was asked unanswered but refused", async () => {
    host.onAsk = () => undefined;
    query();
    host.prompt('call {"name":"Bash","input":{"command":"true"}}');
    await host.until((m) => m.op === "ask");
    host.adapter.stdin!.end();
    expect(await host.exited).toBe(0);
  });
});
