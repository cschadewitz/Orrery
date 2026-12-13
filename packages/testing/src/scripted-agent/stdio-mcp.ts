/**
 * A minimal MCP client over stdio for the scripted agent (#1855): what an ACP agent without MCP over
 * ACP does with a server `session/new` declares by `command`, `args` and `env`. It starts the
 * process with its own environment plus the declared variables, speaks newline-delimited JSON-RPC
 * (MCP's stdio transport), initializes, lists the tools and makes `tools/call` requests.
 *
 * It keeps nothing of the declared environment beyond handing it to the child, and logs nothing.
 */
import { spawn, type ChildProcessWithoutNullStreams } from "node:child_process";

const PROTOCOL_VERSION = "2025-06-18";

export class StdioMcpClient {
  private readonly child: ChildProcessWithoutNullStreams;
  private nextId = 1;
  private buffered = "";
  private readonly pending = new Map<number, { resolve: (value: unknown) => void; reject: (error: Error) => void }>();
  private exited: Error | undefined;

  constructor(server: { command: string; args: readonly string[]; env: Readonly<Record<string, string>> }) {
    this.child = spawn(server.command, [...server.args], {
      env: { ...process.env, ...server.env },
      stdio: ["pipe", "pipe", "pipe"],
    });
    this.child.stdout.setEncoding("utf8");
    this.child.stdout.on("data", (chunk: string) => this.read(chunk));
    // Drained so the child never blocks on a full pipe; not kept, since it may name its environment.
    this.child.stderr.resume();
    const fail = (error: Error) => {
      this.exited ??= error;
      for (const { reject } of this.pending.values()) reject(error);
      this.pending.clear();
    };
    this.child.once("error", fail);
    this.child.once("exit", (code, signal) => fail(new Error(`stdio MCP server exited (${code ?? signal})`)));
  }

  /** Initialize and list the tools: what an agent does when its session starts. */
  async start(signal?: AbortSignal): Promise<string[]> {
    await this.request(
      "initialize",
      {
        protocolVersion: PROTOCOL_VERSION,
        capabilities: {},
        clientInfo: { name: "orrery-scripted-agent", version: "0.1.0" },
      },
      signal,
    );
    this.send({ jsonrpc: "2.0", method: "notifications/initialized" });
    const listed = (await this.request("tools/list", {}, signal)) as { tools?: { name?: unknown }[] };
    return (listed.tools ?? []).map((tool) => String(tool.name));
  }

  /** One `tools/call`: the raw result, as `McpOverAcpCaller` answers it. */
  callTool(name: string, args: Record<string, unknown>, signal?: AbortSignal): Promise<unknown> {
    return this.request("tools/call", { name, arguments: args }, signal);
  }

  close(): void {
    this.child.stdin.end();
    if (this.child.exitCode === null) this.child.kill();
  }

  private request(method: string, params: unknown, signal?: AbortSignal): Promise<unknown> {
    if (this.exited) return Promise.reject(this.exited);
    const id = this.nextId++;
    return new Promise((resolve, reject) => {
      const onAbort = () => {
        this.pending.delete(id);
        this.send({ jsonrpc: "2.0", method: "notifications/cancelled", params: { requestId: id } });
        reject(new Error("cancelled"));
      };
      if (signal?.aborted) return onAbort();
      signal?.addEventListener("abort", onAbort, { once: true });
      this.pending.set(id, {
        resolve: (value) => (signal?.removeEventListener("abort", onAbort), resolve(value)),
        reject: (error) => (signal?.removeEventListener("abort", onAbort), reject(error)),
      });
      this.send({ jsonrpc: "2.0", id, method, params });
    });
  }

  private send(message: unknown): void {
    if (!this.exited) this.child.stdin.write(`${JSON.stringify(message)}\n`);
  }

  private read(chunk: string): void {
    this.buffered += chunk;
    let newline: number;
    while ((newline = this.buffered.indexOf("\n")) !== -1) {
      const line = this.buffered.slice(0, newline).trim();
      this.buffered = this.buffered.slice(newline + 1);
      if (!line) continue;
      let message: { id?: unknown; result?: unknown; error?: { code?: unknown; message?: unknown } };
      try {
        message = JSON.parse(line) as typeof message;
      } catch {
        continue;
      }
      if (typeof message.id !== "number") continue;
      const waiter = this.pending.get(message.id);
      if (!waiter) continue;
      this.pending.delete(message.id);
      if (message.error)
        waiter.reject(Object.assign(new Error(String(message.error.message)), { code: message.error.code }));
      else waiter.resolve(message.result);
    }
  }
}
