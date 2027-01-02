/**
 * JSON-RPC to another Orrery daemon over connections handed out one at a time (#883): each one
 * is a stream from the profile's `SshTunnel.connect()`, an authenticated `ssh -W` channel to
 * the daemon's loopback port, so a request that carries the credential is bound to that exact
 * channel and is never sent to whatever might listen on a local port. Requests that arrive
 * while the tunnel cannot give a stream fail before a byte is written; the client never
 * redials under a request.
 *
 * HTTP only: the delegating session reads the remote run's log by cursor (`runs.events`), so
 * it has nothing to resume after a dropped connection beyond the cursor it already holds.
 */
import { Agent, request, type ClientRequestArgs } from "node:http";
import type { Duplex } from "node:stream";
import { ResponseMessageSchema, type ProtocolError } from "@orrery/protocol";

export type StreamConnect = () => Duplex;

/** The remote daemon answered, and refused. `code` is its wire code (`AUTH_INVALID`, `RUN_STATE`, …). */
export class RemoteFault extends Error {
  override readonly name = "RemoteFault";
  readonly code: string;
  readonly details: Record<string, unknown> | undefined;
  constructor(
    readonly method: string,
    error: ProtocolError,
  ) {
    super(`${method}: ${error.code}: ${error.message}`);
    this.code = error.code;
    this.details = error.details;
  }
}

/**
 * No answer: the stream could not be opened, broke, or the call timed out. Nothing says
 * whether the daemon acted on the request, so only an idempotent call may be repeated.
 */
export class RemoteUnreachable extends Error {
  override readonly name = "RemoteUnreachable";
  constructor(
    readonly method: string,
    override readonly cause: unknown,
  ) {
    super(`${method}: no answer from the remote daemon`);
  }
}

/** A keep-alive agent whose connections come from `connect()`, so a burst of calls shares one stream. */
class StreamAgent extends Agent {
  constructor(private readonly open: StreamConnect) {
    super({ keepAlive: true, maxSockets: 4 });
  }
  override createConnection(
    _options: ClientRequestArgs,
    created?: (error: Error | null, stream: Duplex) => void,
  ): Duplex | null | undefined {
    try {
      return this.open();
    } catch (error) {
      (created as (error: Error | null, stream: Duplex) => void)(error as Error, undefined as unknown as Duplex);
      return undefined;
    }
  }
}

/**
 * An agent that opens exactly one stream: every call through it shares that connection, and
 * once the stream is gone a further call fails before a byte is written instead of opening
 * another one. What one call verified about the remote then holds for the next.
 */
class OneStreamAgent extends Agent {
  private opened = false;
  constructor(private readonly open: StreamConnect) {
    super({ keepAlive: true, maxSockets: 1 });
  }
  override createConnection(
    _options: ClientRequestArgs,
    created?: (error: Error | null, stream: Duplex) => void,
  ): Duplex | null | undefined {
    const fail = (error: Error) => {
      (created as (error: Error | null, stream: Duplex) => void)(error, undefined as unknown as Duplex);
      return undefined;
    };
    if (this.opened) return fail(new Error("the verified connection to the remote daemon is gone"));
    this.opened = true;
    try {
      return this.open();
    } catch (error) {
      return fail(error as Error);
    }
  }
}

/** The calls made on one connection (see `RemoteDaemonClient.onOneConnection`). */
export type ConnectionCall = (
  method: string,
  params: unknown,
  options?: { timeoutMs?: number; signal?: AbortSignal | undefined },
) => Promise<unknown>;

/**
 * One request on a connection that carries no credential: a path, headers and no body. Resolves
 * with the status and the answer's JSON (undefined when it is not JSON), whatever the status.
 */
export type ConnectionAsk = (
  path: string,
  headers: Record<string, string>,
  options?: { timeoutMs?: number; signal?: AbortSignal | undefined },
) => Promise<{ status: number; body: unknown }>;

/** The most one answer may be: an artifact's text is capped at 1 MB on the daemon side. */
const ANSWER_LIMIT = 8 * 1024 * 1024;

export interface RemoteClientOptions {
  connect: StreamConnect;
  /** The bearer credential the remote daemon issued for this daemon. */
  token: string;
  /** Per-call limit. Default 30 s. */
  timeoutMs?: number;
}

export class RemoteDaemonClient {
  private readonly agent: StreamAgent;
  private nextId = 1;
  constructor(private readonly options: RemoteClientOptions) {
    this.agent = new StreamAgent(options.connect);
  }

  /** One call. Resolves with the result, or rejects with a `RemoteFault` or `RemoteUnreachable`. */
  call(
    method: string,
    params: unknown,
    options: { timeoutMs?: number; signal?: AbortSignal | undefined } = {},
  ): Promise<unknown> {
    return this.send(this.agent, method, params, options);
  }

  /**
   * Run `fn` with calls that all travel on one new connection, closed afterwards (#363). A call
   * after that connection broke rejects with `RemoteUnreachable` without sending anything, so a
   * check made by an earlier call is about the daemon a later call reaches.
   */
  async onOneConnection<T>(fn: (call: ConnectionCall) => Promise<T>): Promise<T> {
    const agent = new OneStreamAgent(this.options.connect);
    try {
      return await fn((method, params, options = {}) => this.send(agent, method, params, options));
    } finally {
      agent.destroy();
    }
  }

  /**
   * Like `onOneConnection`, with one difference: nothing on the connection carries the
   * credential until `confirm` has resolved (#2011). `confirm` gets requests that are sent
   * without it, on the same stream the calls then use, so what it establishes about the daemon
   * is about the daemon the credential goes to. When it throws, the connection is closed and no
   * call was ever built.
   */
  async onConfirmedConnection<T>(
    confirm: (ask: ConnectionAsk) => Promise<void>,
    fn: (call: ConnectionCall) => Promise<T>,
  ): Promise<T> {
    const agent = new OneStreamAgent(this.options.connect);
    try {
      await confirm((path, headers, options = {}) => this.ask(agent, path, headers, options));
      return await fn((method, params, options = {}) => this.send(agent, method, params, options));
    } finally {
      agent.destroy();
    }
  }

  /**
   * Run `fn` with calls that each go to a daemon `prove` accepted on the very connection that carries
   * the call (#2543). Unlike `onOneConnection` it lives on when a connection is lost: the call that
   * met the loss rejects, and the next one opens another connection and proves that one first. What
   * `prove` throws rejects the call, and nothing of the call was sent. A call's limit covers its proof
   * too. One call at a time.
   */
  async onProvenConnections<T>(
    prove: (call: ConnectionCall) => Promise<void>,
    fn: (call: ConnectionCall) => Promise<T>,
  ): Promise<T> {
    let proven: Agent | undefined;
    const drop = (agent: Agent) => {
      if (proven === agent) proven = undefined;
      agent.destroy();
    };
    const call: ConnectionCall = async (method, params, { timeoutMs, signal } = {}) => {
      const until = Date.now() + (timeoutMs ?? this.options.timeoutMs ?? 30_000);
      const agent = proven ?? new OneStreamAgent(this.options.connect);
      const send: ConnectionCall = (name, given) => {
        const left = until - Date.now();
        if (left <= 0) return Promise.reject(new RemoteUnreachable(name, new Error("timed out")));
        return this.send(agent, name, given, { timeoutMs: left, signal });
      };
      try {
        if (proven !== agent) {
          await prove(send);
          proven = agent;
        }
        return await send(method, params);
      } catch (error) {
        // An answer leaves the connection as it was. Anything else ends it, and what it proved.
        if (proven !== agent || !(error instanceof RemoteFault)) drop(agent);
        throw error;
      }
    };
    try {
      return await fn(call);
    } finally {
      if (proven) drop(proven);
    }
  }

  private async send(
    agent: Agent,
    method: string,
    params: unknown,
    options: { timeoutMs?: number; signal?: AbortSignal | undefined },
  ): Promise<unknown> {
    const body = JSON.stringify({ kind: "request", id: this.nextId++, method, params });
    const { status, parsed } = await this.exchange(agent, method, "/rpc", body, options, {
      "content-type": "application/json",
      authorization: `Bearer ${this.options.token}`,
    });
    const answer = ResponseMessageSchema.safeParse(parsed);
    if (!answer.success) throw new RemoteUnreachable(method, new Error(`HTTP ${status} with no Orrery answer`));
    if (answer.data.ok) return answer.data.result;
    throw new RemoteFault(method, answer.data.error);
  }

  /** A request without the credential. This is the only sender that never attaches it. */
  private async ask(
    agent: Agent,
    path: string,
    headers: Record<string, string>,
    options: { timeoutMs?: number; signal?: AbortSignal | undefined },
  ): Promise<{ status: number; body: unknown }> {
    const { status, parsed } = await this.exchange(agent, path, path, "", options, headers, true);
    return { status, body: parsed };
  }

  /** One POST and its answer. Rejects with `RemoteUnreachable` when no whole answer came back. */
  private exchange(
    agent: Agent,
    method: string,
    path: string,
    body: string,
    options: { timeoutMs?: number; signal?: AbortSignal | undefined },
    headers: Record<string, string>,
    anyText = false,
  ): Promise<{ status: number; parsed: unknown }> {
    const timeoutMs = options.timeoutMs ?? this.options.timeoutMs ?? 30_000;
    return new Promise<{ status: number; parsed: unknown }>((resolve, reject) => {
      let settled = false;
      const finish = (fn: () => void) => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        options.signal?.removeEventListener("abort", abort);
        fn();
      };
      const req = request(
        {
          agent,
          // Never dialled: the agent's connection is the tunnel's stream. The host names the
          // remote loopback for the daemon's Host check.
          host: "127.0.0.1",
          path,
          method: "POST",
          headers: { ...headers, "content-length": Buffer.byteLength(body) },
        },
        (res) => {
          const chunks: Buffer[] = [];
          let size = 0;
          res.on("data", (chunk: Buffer) => {
            size += chunk.length;
            if (size > ANSWER_LIMIT) {
              req.destroy(new Error("answer too large"));
              return;
            }
            chunks.push(chunk);
          });
          res.on("error", (error) => finish(() => reject(new RemoteUnreachable(method, error))));
          res.on("end", () => {
            let parsed: unknown;
            try {
              parsed = JSON.parse(Buffer.concat(chunks).toString("utf8"));
            } catch (error) {
              // An uncredentialed request reads the status of an answer that is not JSON.
              if (!anyText) {
                finish(() => reject(new RemoteUnreachable(method, error)));
                return;
              }
            }
            finish(() => resolve({ status: res.statusCode ?? 0, parsed }));
          });
        },
      );
      const timer = setTimeout(() => req.destroy(new Error("timed out")), timeoutMs);
      const abort = () => req.destroy(new Error("aborted"));
      options.signal?.addEventListener("abort", abort, { once: true });
      req.on("error", (error) => finish(() => reject(new RemoteUnreachable(method, error))));
      req.end(body);
    });
  }

  /** Ends every pooled connection; the tunnel's streams close with them. */
  close(): void {
    this.agent.destroy();
  }
}
