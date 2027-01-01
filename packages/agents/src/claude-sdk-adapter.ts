/**
 * The process that holds the Claude Agent SDK for the Rust daemon (rust/PORTING.md, "What stays in
 * Node"). It is a program, not a module of the agents package: nothing imports it, and the
 * TypeScript daemon does not use it.
 *
 * It decides nothing. The SDK needs a JavaScript host for its iterators and callbacks; everything
 * the SDK asks of that host is passed to the Rust daemon and answered there: whether a tool may
 * run, what a hook says, what an MCP server answers, and starting Claude Code itself. The Rust
 * daemon owns the `claude` process (its group, its attestation, every signal); this process only
 * carries the bytes between it and the SDK. One adapter serves one session, or one prewarmed spare
 * and then the session that claims it.
 *
 * It fails closed. When the daemon goes away this process exits, and with it every hook and ask
 * still waiting; the daemon treats an adapter that ends as a Claude Code that ended.
 *
 * ## Frames
 *
 * Both directions of stdio carry frames: a big-endian `u32` payload length, one byte for the kind,
 * then the payload. Kind 0 is a JSON message with an `op`. Kind 1 is raw bytes: to the adapter,
 * Claude Code's stdout; from the adapter, its stdin. Frames are handled in order. Standard error
 * is not part of the protocol, and the daemon does not read it.
 *
 * ## From the daemon (`HostMessage`)
 *
 * | op | meaning |
 * | --- | --- |
 * | `query` | Start a session: the SDK's `query()` with these options. |
 * | `prewarm` | Start a parked spare: the SDK's `prewarm()`. Answered by `parked` or `prewarmFailed`. |
 * | `claim` | Bind the spare to a session. Answered by `claimed` or `claimFailed`. |
 * | `prompt`, `promptEnd` | One user message for the session's input, and the input's end. |
 * | `call` | Call a method of the SDK's `Query`. Answered by `result` with the same `id`. |
 * | `answer` | The answer to an `ask` with the same `id`. |
 * | `abort`, `close` | Fire the SDK's abort controller; close the query or the spare. |
 * | `stdinWritten`, `stdinFailed` | The oldest unanswered stdin frame reached Claude Code, or could not. |
 * | `stdoutEnd`, `childExit`, `spawnFailed` | What became of the Claude Code process. |
 *
 * ## From the adapter (`AdapterMessage`)
 *
 * | op | meaning |
 * | --- | --- |
 * | `ready` | First of all: the protocol and SDK versions, and Claude Code's built-in tool names. |
 * | `spawn` | Start Claude Code. Asked once. |
 * | `stdinEnd`, `kill`, `sdkAbort` | End its input; signal it; the SDK's own signal fired. |
 * | `stdoutTaken` | The SDK took this many bytes of stdout: how the daemon paces what it sends. |
 * | `message`, `end`, `failed` | What the query yielded, and how it ended. |
 * | `ask` | A callback the daemon must answer: a hook, a permission, a dialog or an MCP request. |
 * | `cancel` | The signal of an `ask` fired. It is still answered. |
 *
 * An error crosses as its class name only (and, for a claim, the SDK's own fixed code): its text
 * can hold what Claude Code printed, which Orrery never keeps.
 */
import { Console } from "node:console";
import { EventEmitter } from "node:events";
import { Readable, Writable } from "node:stream";
import {
  BUILTIN_TOOL_NAMES,
  prewarm,
  query,
  type ClaimOptions,
  type HookCallback,
  type HookCallbackMatcher,
  type HookEvent,
  type HookJSONOutput,
  type McpSdkServerConfigWithInstance,
  type Options,
  type PermissionResult,
  type Query,
  type SDKUserMessage,
  type SpareProcess,
  type SpawnedProcess,
  type SpawnOptions,
  type UserDialogResult,
} from "@anthropic-ai/claude-agent-sdk";
import { McpServer } from "@modelcontextprotocol/sdk/server/mcp.js";
import {
  CallToolRequestSchema,
  ListToolsRequestSchema,
  type CallToolResult,
  type ListToolsResult,
} from "@modelcontextprotocol/sdk/types.js";

/** Changes with any change to the messages below that an older daemon would misread. */
const PROTOCOL = 1;
const JSON_FRAME = 0;
const BYTES_FRAME = 1;
const HEADER_BYTES = 5;

/** The methods of the SDK's `Query` the daemon may call. */
const QUERY_METHODS = [
  "initializationResult",
  "interrupt",
  "setModel",
  "applyFlagSettings",
  "setPermissionMode",
  "stopTask",
  "reconnectMcpServer",
  "toggleMcpServer",
  "supportedCommands",
  "getContextUsage",
  "mcpServerStatus",
  "rewindFiles",
] as const satisfies readonly (keyof Query)[];

/** The callbacks to register, each answered through an `ask` that names it. */
interface Callbacks {
  /** Per event, the matchers in order; `hooks` are the daemon's own names for each callback. */
  hooks: Partial<Record<HookEvent, { matcher?: string; onFailure?: "continue" | "block"; hooks: string[] }[]>>;
  /** The dialog kinds the daemon answers. Left out: the SDK is told of none. */
  dialogs?: string[];
  /** In-process MCP servers, by the name Claude knows them under. */
  mcpServers?: Record<string, { name: string; version: string; instructions?: string }>;
}

/** The SDK's options, without what cannot cross a pipe: that is `callbacks`, or made here. */
type PlainOptions = Omit<
  Options,
  | "abortController"
  | "canUseTool"
  | "hooks"
  | "mcpServers"
  | "onUserDialog"
  | "spawnClaudeCodeProcess"
  | "supportedDialogKinds"
>;

type HostMessage =
  | { op: "query"; options: PlainOptions; callbacks: Callbacks }
  | { op: "prewarm"; options: PlainOptions; callbacks: Callbacks; initializeTimeoutMs: number }
  | { op: "claim"; options: ClaimOptions }
  | { op: "prompt"; message: SDKUserMessage }
  | { op: "promptEnd" }
  | { op: "call"; id: number; method: string; args: unknown[] }
  | { op: "answer"; id: number; value?: unknown; error?: { code?: number; message?: string; data?: unknown } }
  | { op: "abort" }
  | { op: "close" }
  | { op: "stdinWritten" }
  | { op: "stdinFailed" }
  | { op: "stdoutEnd" }
  | { op: "childExit"; code: number | null; signal: NodeJS.Signals | null }
  | { op: "spawnFailed"; code: string };

interface PlainError {
  name: string;
  code?: string;
}

type AdapterMessage =
  | { op: "ready"; protocol: number; builtinTools: readonly string[] }
  | { op: "spawn"; command: string; args: string[]; cwd?: string; env: Record<string, string> }
  | { op: "stdinEnd" }
  | { op: "kill"; signal: NodeJS.Signals }
  | { op: "sdkAbort" }
  | { op: "stdoutTaken"; bytes: number }
  | { op: "message"; message: unknown }
  | { op: "end" }
  | { op: "failed"; error: PlainError }
  | { op: "parked" }
  | { op: "prewarmFailed"; error: PlainError }
  | { op: "claimed"; sessionId: string; cwd: string; parkedMs?: number }
  | { op: "claimFailed"; error: PlainError }
  | { op: "result"; id: number; value?: unknown }
  | { op: "result"; id: number; error: PlainError }
  | { op: "ask"; id: number; kind: "hook"; hook: string; input: unknown; toolUseId?: string }
  | { op: "ask"; id: number; kind: "canUseTool"; toolName: string; input: unknown; context: unknown }
  | { op: "ask"; id: number; kind: "dialog"; request: unknown }
  | { op: "ask"; id: number; kind: "mcp"; server: string; method: "tools/list" | "tools/call"; params: unknown }
  | { op: "cancel"; id: number };

/** `ask` without its `id`, for each kind. */
type Asked = AdapterMessage extends infer M ? (M extends { op: "ask" } ? Omit<M, "op" | "id"> : never) : never;

function sendFrame(kind: number, payload: Uint8Array): void {
  const frame = Buffer.allocUnsafe(HEADER_BYTES + payload.byteLength);
  frame.writeUInt32BE(payload.byteLength, 0);
  frame.writeUInt8(kind, 4);
  frame.set(payload, HEADER_BYTES);
  process.stdout.write(frame);
}

function send(message: AdapterMessage): void {
  sendFrame(JSON_FRAME, Buffer.from(JSON.stringify(message), "utf8"));
}

/** An error's class name; its text stays here (see the module comment). */
function plainError(error: unknown): PlainError {
  return { name: error instanceof Error ? error.name : typeof error };
}

/** The same for a claim, with the fixed code the SDK starts such a message with. */
function claimError(error: unknown): PlainError {
  const code = error instanceof Error ? /^[a-z_]{1,64}(?=:|$)/.exec(error.message) : null;
  return { ...plainError(error), ...(code ? { code: code[0] } : {}) };
}

// ---- what the daemon answers ---------------------------------------------------------------

const waiting = new Map<number, { resolve: (value: unknown) => void; reject: (error: Error) => void }>();
let nextAsk = 0;

function ask(asked: Asked, signal: AbortSignal | undefined): Promise<unknown> {
  const id = nextAsk++;
  const answered = new Promise<unknown>((resolve, reject) => waiting.set(id, { resolve, reject }));
  send({ op: "ask", id, ...asked });
  if (!signal) return answered;
  const cancel = () => {
    if (waiting.has(id)) send({ op: "cancel", id });
  };
  if (signal.aborted) cancel();
  else signal.addEventListener("abort", cancel, { once: true });
  return answered.finally(() => signal.removeEventListener("abort", cancel));
}

function answer(m: Extract<HostMessage, { op: "answer" }>): void {
  const w = waiting.get(m.id);
  if (!w) return;
  waiting.delete(m.id);
  if (m.error === undefined) w.resolve(m.value);
  else if (m.error.code === undefined) w.reject(new Error("the daemon could not answer"));
  else w.reject(Object.assign(new Error(m.error.message ?? ""), { code: m.error.code, data: m.error.data }));
}

// ---- Claude Code, which the daemon runs ----------------------------------------------------

/** The SDK's view of the Claude Code process: its pipes and its exit, carried over frames. */
class HostedProcess extends EventEmitter {
  killed = false;
  exitCode: number | null = null;
  signalCode: NodeJS.Signals | null = null;
  readonly stdin: Writable;
  readonly stdout: Readable;
  private readonly written: ((error?: Error | null) => void)[] = [];
  private inputEnded = false;
  /** Bytes given to the SDK's reader and not yet reported as taken. */
  private given = 0;

  constructor() {
    super();
    // The SDK waits on the exit from a few places (more for a prewarmed spare), each adding
    // listeners; a bounded number, not a leak.
    this.setMaxListeners(32);
    const endInput = () => {
      if (this.inputEnded) return;
      this.inputEnded = true;
      send({ op: "stdinEnd" });
    };
    this.stdin = new Writable({
      write: (chunk: Buffer, _encoding, done) => {
        if (this.exited) return done(brokenPipe());
        this.written.push(done);
        sendFrame(BYTES_FRAME, chunk);
      },
      final: (done) => {
        endInput();
        done();
      },
      destroy: (error, done) => {
        endInput();
        done(error);
      },
    });
    this.stdout = new Readable({
      read: () => {
        if (this.given === 0) return;
        send({ op: "stdoutTaken", bytes: this.given });
        this.given = 0;
      },
    });
  }

  private get exited(): boolean {
    return this.exitCode !== null || this.signalCode !== null;
  }

  kill(signal: NodeJS.Signals = "SIGTERM"): boolean {
    if (this.exited) return false;
    this.killed = true;
    send({ op: "kill", signal });
    return true;
  }

  output(bytes: Buffer): void {
    this.given += bytes.byteLength;
    this.stdout.push(bytes);
  }

  outputEnded(): void {
    this.stdout.push(null);
  }

  inputTaken(error?: Error): void {
    this.written.shift()?.(error);
  }

  hasExited(code: number | null, signal: NodeJS.Signals | null): void {
    this.exitCode = code;
    this.signalCode = signal;
    for (const done of this.written.splice(0)) done(brokenPipe());
    this.emit("exit", code, signal);
  }

  hasNotStarted(code: string): void {
    const error: NodeJS.ErrnoException = new Error(`spawn ${code}`);
    error.code = code;
    for (const done of this.written.splice(0)) done(brokenPipe());
    this.emit("error", error);
  }
}

function brokenPipe(): Error {
  const error: NodeJS.ErrnoException = new Error("write EPIPE");
  error.code = "EPIPE";
  return error;
}

let claude: HostedProcess | undefined;

function spawnClaude(o: SpawnOptions): SpawnedProcess {
  if (claude) throw new Error("the Claude Agent SDK asked to start a second claude for one session");
  claude = new HostedProcess();
  const env: Record<string, string> = {};
  for (const [name, value] of Object.entries(o.env)) if (value !== undefined) env[name] = value;
  send({ op: "spawn", command: o.command, args: [...o.args], ...(o.cwd !== undefined ? { cwd: o.cwd } : {}), env });
  o.signal.addEventListener("abort", () => send({ op: "sdkAbort" }), { once: true });
  return claude;
}

// ---- the session ---------------------------------------------------------------------------

/** The session's input: one user message per turn, ended when the daemon ends it. */
class Prompts implements AsyncIterable<SDKUserMessage> {
  private readonly items: SDKUserMessage[] = [];
  private wake: (() => void) | undefined;
  private ended = false;

  push(message: SDKUserMessage): void {
    this.items.push(message);
    this.wake?.();
  }

  end(): void {
    this.ended = true;
    this.wake?.();
  }

  async *[Symbol.asyncIterator](): AsyncIterator<SDKUserMessage> {
    for (;;) {
      const next = this.items.shift();
      if (next) yield next;
      else if (this.ended) return;
      else await new Promise<void>((resolve) => (this.wake = resolve));
    }
  }
}

const prompts = new Prompts();
const abort = new AbortController();
let session: Query | undefined;
let spare: SpareProcess | undefined;

function sdkOptions(options: PlainOptions, callbacks: Callbacks): Options {
  const hook =
    (name: string): HookCallback =>
    (input, toolUseId, { signal }) =>
      ask(
        { kind: "hook", hook: name, input, ...(toolUseId !== undefined ? { toolUseId } : {}) },
        signal,
      ) as Promise<HookJSONOutput>;
  const hooks: Partial<Record<HookEvent, HookCallbackMatcher[]>> = {};
  for (const [event, matchers] of Object.entries(callbacks.hooks))
    hooks[event as HookEvent] = matchers.map((m) => ({ ...m, hooks: m.hooks.map(hook) }));
  return {
    ...options,
    abortController: abort,
    canUseTool: (toolName, input, { signal, ...context }) =>
      ask({ kind: "canUseTool", toolName, input, context }, signal) as Promise<PermissionResult>,
    ...(callbacks.dialogs
      ? {
          onUserDialog: (request, { signal }) =>
            ask({ kind: "dialog", request }, signal) as Promise<UserDialogResult | null>,
          supportedDialogKinds: callbacks.dialogs,
        }
      : {}),
    hooks,
    mcpServers: Object.fromEntries(
      Object.entries(callbacks.mcpServers ?? {}).map(([name, info]) => [name, mcpServer(name, info)]),
    ),
    spawnClaudeCodeProcess: spawnClaude,
  };
}

/**
 * An in-process MCP server Claude sees as `source: "sdk"`. `initialize` is answered here, from the
 * name and version the daemon gave, with tools only; the two tool requests go to the daemon.
 */
function mcpServer(
  server: string,
  info: { name: string; version: string; instructions?: string },
): McpSdkServerConfigWithInstance {
  const { instructions, ...serverInfo } = info;
  const instance = new McpServer(serverInfo, {
    capabilities: { tools: {} },
    ...(instructions !== undefined ? { instructions } : {}),
  });
  instance.server.setRequestHandler(
    ListToolsRequestSchema,
    (request, { signal }) =>
      ask({ kind: "mcp", server, method: "tools/list", params: request.params }, signal) as Promise<ListToolsResult>,
  );
  instance.server.setRequestHandler(
    CallToolRequestSchema,
    (request, { signal }) =>
      ask({ kind: "mcp", server, method: "tools/call", params: request.params }, signal) as Promise<CallToolResult>,
  );
  return { type: "sdk", name: server, instance };
}

async function forwardMessages(q: Query): Promise<void> {
  try {
    for await (const message of q) send({ op: "message", message });
    send({ op: "end" });
  } catch (error) {
    send({ op: "failed", error: plainError(error) });
  }
}

function start(q: Query): void {
  session = q;
  void forwardMessages(q);
}

async function park(m: Extract<HostMessage, { op: "prewarm" }>): Promise<void> {
  try {
    spare = await prewarm({
      options: sdkOptions(m.options, m.callbacks),
      initializeTimeoutMs: m.initializeTimeoutMs,
    });
  } catch (error) {
    return send({ op: "prewarmFailed", error: plainError(error) });
  }
  // A spare that ends before it is claimed rejects this; `claim` reports it when there is one.
  spare.claimed.catch(() => undefined);
  send({ op: "parked" });
}

function claim(options: ClaimOptions): void {
  if (!spare) return send({ op: "claimFailed", error: { name: "Error", code: "not_a_spare" } });
  spare.claimed.then(
    ({ sessionId, cwd, parkedMs }) =>
      send({ op: "claimed", sessionId, cwd, ...(parkedMs !== undefined ? { parkedMs } : {}) }),
    (error: unknown) => send({ op: "claimFailed", error: claimError(error) }),
  );
  let q: Query;
  try {
    q = spare.claim({ prompt: prompts, options });
  } catch {
    return send({ op: "claimFailed", error: { name: "Error", code: "claim_not_sent" } });
  }
  start(q);
}

async function call(m: Extract<HostMessage, { op: "call" }>): Promise<void> {
  try {
    const method = QUERY_METHODS.find((name) => name === m.method);
    if (!session || !method) throw new Error("no such call");
    const value = await (session[method] as (...args: unknown[]) => Promise<unknown>).apply(session, m.args);
    send({ op: "result", id: m.id, value });
  } catch (error) {
    send({ op: "result", id: m.id, error: plainError(error) });
  }
}

function close(): void {
  try {
    session?.close();
    spare?.close();
  } catch {
    // Already closed.
  }
}

function received(m: HostMessage): void {
  switch (m.op) {
    case "query":
      return start(query({ prompt: prompts, options: sdkOptions(m.options, m.callbacks) }));
    case "prewarm":
      return void park(m);
    case "claim":
      return claim(m.options);
    case "prompt":
      return prompts.push(m.message);
    case "promptEnd":
      return prompts.end();
    case "call":
      return void call(m);
    case "answer":
      return answer(m);
    case "abort":
      return abort.abort();
    case "close":
      return close();
    case "stdinWritten":
      return claude?.inputTaken();
    case "stdinFailed":
      return claude?.inputTaken(brokenPipe());
    case "stdoutEnd":
      return claude?.outputEnded();
    case "childExit":
      return claude?.hasExited(m.code, m.signal);
    case "spawnFailed":
      return claude?.hasNotStarted(m.code);
  }
}

// ---- the program ---------------------------------------------------------------------------

/** Splits the daemon's stream into frames, whole or not as they arrive. */
function readFrames(input: Readable): void {
  let chunks: Buffer[] = [];
  let held = 0;
  /** Bytes needed before anything more can be done: a header, or a header and its payload. */
  let need = HEADER_BYTES;
  input.on("data", (chunk: Buffer) => {
    chunks.push(chunk);
    held += chunk.byteLength;
    if (held < need) return;
    let buffer = chunks.length === 1 ? chunks[0]! : Buffer.concat(chunks);
    for (;;) {
      need = buffer.byteLength < HEADER_BYTES ? HEADER_BYTES : HEADER_BYTES + buffer.readUInt32BE(0);
      if (buffer.byteLength < need) break;
      const payload = buffer.subarray(HEADER_BYTES, need);
      if (buffer.readUInt8(4) === BYTES_FRAME) claude?.output(payload);
      else received(JSON.parse(payload.toString("utf8")) as HostMessage);
      buffer = buffer.subarray(need);
    }
    chunks = buffer.byteLength > 0 ? [buffer] : [];
    held = buffer.byteLength;
  });
}

// Only frames may reach standard output, whatever a dependency logs.
globalThis.console = new Console(process.stderr, process.stderr);
// The daemon is gone, or has let this session go: nothing here may outlive it.
process.stdin.on("end", () => process.exit(0));
process.stdin.on("error", () => process.exit(0));
process.stdout.on("error", () => process.exit(0));
// Ctrl+C in the daemon's console, and the SIGTERM a service manager sends to every process of a service, are for the
// daemon and for Claude Code. What becomes of the session, the SDK says as it does within the TypeScript daemon.
for (const signal of ["SIGINT", "SIGTERM"] as const) process.on(signal, () => undefined);
readFrames(process.stdin);
send({ op: "ready", protocol: PROTOCOL, builtinTools: BUILTIN_TOOL_NAMES });
