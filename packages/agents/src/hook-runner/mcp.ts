/**
 * Hooks (#1943, experimental flag `hooks`; docs/hooks.md "The `mcp` and `orrery` handlers"): call one
 * tool of one stdio MCP server once, for an `mcp` hook. The caller has decided who the call is made
 * as and that the server may be used; this starts the server, calls the tool and ends the server.
 *
 * - **Start.** Inside a slot of the daemon's hook process limit, in a fresh owner-only scratch
 *   directory (never the workspace), with the short environment a command hook gets
 *   (`hookEnvironment`) plus the server's own `env`. No shell. Its stderr is not read. The directory
 *   and the environment are hygiene, not isolation: the server has the daemon account's full reach.
 * - **The binding.** `confirm` is asked synchronously right before the server starts and again right
 *   before `tools/call` is written, the last thing before the effect. Unless it is `true` nothing is
 *   called.
 * - **What was sent.** Every failure before `tools/call` is written is an `McpToolNotSent`: the tool
 *   was not called. Any other error means the server may have done the work.
 * - **The conversation.** Newline-delimited JSON-RPC: `initialize`, `notifications/initialized`, one
 *   `tools/call`. The client offers no capability; it answers `ping` and refuses every other request
 *   of the server's. A line that is not JSON-RPC is ignored; one over `HOOK_MCP_LINE_BYTES` ends
 *   the conversation (`overBound` once the tool was called).
 * - **The end.** The answer is returned as soon as it is there. The server's stdin is then closed
 *   and, where it does not leave, it is sent SIGTERM and SIGKILL (its process group on POSIX);
 *   stopped by `signal`, it is killed at once. `ended` resolves after that, and the slot is held until
 *   then. That end is best effort: unlike a command hook's containment it proves nothing about a
 *   process that left the group.
 */
import { spawn, type ChildProcess } from "node:child_process";
import { tmpdir } from "node:os";
import type { HookEventName } from "@orrery/core";
import { hookEnvironment } from "./environment.js";
import { makeHookScratch, removeHookScratch } from "./scratch.js";
import type { HookProcessSlots } from "./slots.js";

/** The longest line read from a server. An answer the hook accepts is far smaller (64 KiB). */
export const HOOK_MCP_LINE_BYTES = 1024 * 1024;
/** How long a server has to leave after its stdin closes, and again after SIGTERM. */
export const HOOK_MCP_EXIT_GRACE_MS = 2_000;
/** The MCP version Orrery opens a server with; the server answers with its own. */
const PROTOCOL_VERSION = "2025-06-18";

/** The tool was not called: nothing past the server's start happened. */
export class McpToolNotSent extends Error {
  constructor(message: string) {
    super(message);
    this.name = "McpToolNotSent";
  }
}

export interface HookMcpToolRequest {
  /** The server's program: an absolute path, as resolved when its use was decided. */
  readonly command: string;
  readonly args: readonly string[];
  /** The server's own `env`, every secret reference already read. */
  readonly env: Readonly<Record<string, string>>;
  readonly tool: string;
  readonly arguments: Readonly<Record<string, unknown>>;
  readonly event: HookEventName;
  readonly hookId: string;
  readonly deliveryId: string;
  readonly runId?: string | undefined;
}

export interface HookMcpToolOptions {
  readonly slots: HookProcessSlots;
  /** Synchronous: whether the call may still be made. */
  readonly confirm: () => boolean;
  /** Ends the call (its deadline, the daemon stopping). */
  readonly signal: AbortSignal;
  readonly clientInfo: { readonly name: string; readonly version: string };
  /** Told once a server was started, with the promise of its end. */
  readonly onStarted?: ((ended: Promise<void>) => void) | undefined;
  readonly scratchRoot?: string | undefined;
  readonly exitGraceMs?: number | undefined;
}

export interface HookMcpToolAnswer {
  readonly isError: boolean;
  readonly content: unknown;
  readonly overBound?: true;
}

type Message = Record<string, unknown>;

/** Call the tool once. Rejects with `McpToolNotSent` when it was not called. */
export async function callHookMcpTool(
  request: HookMcpToolRequest,
  options: HookMcpToolOptions,
): Promise<HookMcpToolAnswer> {
  let release: () => void;
  try {
    release = await options.slots.acquire(options.signal, request.event);
  } catch {
    throw new McpToolNotSent("stopped while waiting for a process slot");
  }
  let scratch: string | undefined;
  let child: ChildProcess;
  try {
    scratch = await makeHookScratch(options.scratchRoot ?? tmpdir());
    const env = hookEnvironment({
      base: process.env,
      platform: process.platform,
      context: {
        event: request.event,
        hookId: request.hookId,
        deliveryId: request.deliveryId,
        runId: request.runId,
        scratch,
      },
      hookEnv: request.env,
    });
    if (options.signal.aborted) throw new McpToolNotSent("stopped before the server started");
    if (!options.confirm()) throw new McpToolNotSent("no longer allowed");
    child = spawn(request.command, [...request.args], {
      cwd: scratch,
      env,
      stdio: ["pipe", "pipe", "ignore"],
      shell: false,
      // A process group of its own, so that its end reaches what it started.
      detached: process.platform !== "win32",
      windowsHide: true,
    });
  } catch (error) {
    if (scratch !== undefined) await removeHookScratch(scratch);
    release();
    throw error instanceof McpToolNotSent ? error : new McpToolNotSent("the server could not be started");
  }

  const exited = new Promise<void>((resolve) => {
    child.once("exit", () => resolve());
    // Without a pid nothing started, and no exit follows.
    child.once("error", () => {
      if (child.pid === undefined) resolve();
    });
  });
  const answered = converse(child, exited, request, options);
  const ended = answered
    .then(
      () => false,
      () => options.signal.aborted,
    )
    .then((now) => end(child, exited, now, options.exitGraceMs ?? HOOK_MCP_EXIT_GRACE_MS))
    .then(async () => {
      await removeHookScratch(scratch);
      release();
    });
  options.onStarted?.(ended);
  return answered;
}

/** The one conversation with a started server. */
function converse(
  child: ChildProcess,
  exited: Promise<void>,
  request: HookMcpToolRequest,
  options: HookMcpToolOptions,
): Promise<HookMcpToolAnswer> {
  return new Promise((resolve, reject) => {
    let sent = false;
    let over = false;
    const settle = (act: () => void) => {
      if (over) return;
      over = true;
      options.signal.removeEventListener("abort", onAbort);
      act();
    };
    const lost = (why: string) => settle(() => reject(sent ? new Error(why) : new McpToolNotSent(why)));
    const onAbort = () => lost("the call was stopped");
    const write = (message: Message) => child.stdin?.write(`${JSON.stringify({ jsonrpc: "2.0", ...message })}\n`);

    const take = (message: Message) => {
      if (typeof message.method === "string") {
        // A request of the server's: Orrery offers it nothing but an answer to `ping`.
        if (message.id !== undefined)
          write(
            message.method === "ping"
              ? { id: message.id, result: {} }
              : { id: message.id, error: { code: -32601, message: "not supported" } },
          );
        return;
      }
      const result = message.result as Message | undefined;
      const isResult = typeof result === "object" && result !== null && !Array.isArray(result);
      if (!sent && message.id === 0) {
        if (!isResult || typeof result.protocolVersion !== "string") return lost("the server did not initialize");
        write({ method: "notifications/initialized" });
        // The binding, synchronously, as the last thing before the effect.
        if (options.signal.aborted || !options.confirm()) return lost("no longer allowed");
        sent = true;
        write({ id: 1, method: "tools/call", params: { name: request.tool, arguments: request.arguments } });
      } else if (sent && message.id === 1) {
        // A protocol error is the tool's refusal: its text is never kept.
        if (message.error !== undefined) return settle(() => resolve({ isError: true, content: null }));
        if (!isResult) return lost("the server's answer was not valid");
        settle(() => resolve({ isError: result.isError === true, content: result }));
      }
    };

    let waiting: Buffer[] = [];
    let waitingBytes = 0;
    child.stdout?.on("data", (chunk: Buffer) => {
      let from = 0;
      while (!over) {
        const at = chunk.indexOf(0x0a, from);
        const part = chunk.subarray(from, at < 0 ? undefined : at);
        waitingBytes += part.length;
        if (waitingBytes > HOOK_MCP_LINE_BYTES) {
          if (sent) return settle(() => resolve({ isError: false, content: null, overBound: true }));
          return lost("the server wrote a line over the bound");
        }
        waiting.push(part);
        if (at < 0) return;
        const line = Buffer.concat(waiting).toString("utf8");
        waiting = [];
        waitingBytes = 0;
        from = at + 1;
        let message: unknown;
        try {
          message = JSON.parse(line);
        } catch {
          continue;
        }
        if (typeof message === "object" && message !== null && !Array.isArray(message)) take(message as Message);
      }
    });
    child.stdout?.on("error", () => lost("the server's output failed"));
    // What the server wrote before it left is read first: `close` comes after its output.
    child.once("close", () => lost("the server ended"));
    child.stdin?.on("error", () => undefined);
    child.once("error", () => lost("the server could not be started"));
    // A child of the server's may hold its output open; the server itself is gone all the same.
    void exited.then(() => setTimeout(() => lost("the server ended"), 250).unref());
    options.signal.addEventListener("abort", onAbort, { once: true });
    if (options.signal.aborted) return onAbort();
    write({
      id: 0,
      method: "initialize",
      params: { protocolVersion: PROTOCOL_VERSION, capabilities: {}, clientInfo: options.clientInfo },
    });
  });
}

/** End the server: its stdin, then SIGTERM, then SIGKILL; `now` goes straight to SIGKILL. */
async function end(child: ChildProcess, exited: Promise<void>, now: boolean, graceMs: number): Promise<void> {
  if (child.pid === undefined) return;
  const kill = (signal: NodeJS.Signals) => {
    try {
      if (process.platform === "win32") child.kill(signal);
      else process.kill(-child.pid!, signal);
    } catch {
      // Nothing of the group is left.
    }
  };
  const left = async (): Promise<boolean> => {
    let timer: NodeJS.Timeout | undefined;
    const late = new Promise<false>((resolve) => (timer = setTimeout(() => resolve(false), graceMs)));
    const gone = await Promise.race([exited.then(() => true as const), late]);
    clearTimeout(timer);
    return gone;
  };
  child.stdin?.end();
  if (now || !(await left())) {
    if (!now) kill("SIGTERM");
    if (now || !(await left())) {
      kill("SIGKILL");
      await left();
    }
  }
  // Whatever it started and left in its group.
  if (process.platform !== "win32") kill("SIGKILL");
  child.stdout?.destroy();
}
