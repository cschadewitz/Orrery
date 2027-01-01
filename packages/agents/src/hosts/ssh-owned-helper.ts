/**
 * The client side of the `python3` helper Orrery runs on an SSH host for its own `fs/*` I/O
 * (#1032, `ssh-owned-helper-script.ts`): one persistent session per host, closed when idle,
 * like the SFTP session.
 *
 * - A host where the helper cannot run (`python3` is not found, exit 127, or the helper says it
 *   is not usable there) is remembered as having none for `retryMs`, and its I/O goes the SFTP
 *   way (`ssh-owned-fs.ts`). Any other failure to start, a dropped session or a missed deadline
 *   fails the call: it is never taken as "no helper".
 * - A request that is under way when the session drops or misses its deadline is never sent
 *   again: a write's effect is then unknown.
 */
import { killIfRunning, markHostFileMissing, StderrTail, type PipedChildProcess } from "../host.js";
import type { OwnedFsTarget } from "../owned-fs-gate.js";
import {
  OwnedFsFailedWithoutEffect,
  OwnedFsNotDispatched,
  OwnedFsTooLarge,
  type OwnedFsBinding,
} from "../owned-fs-io.js";
import { OWNED_FS_HELPER_BOOTSTRAP, OWNED_FS_HELPER_SCRIPT } from "./ssh-owned-helper-script.js";

/** The helper cannot run on this host: its I/O goes the SFTP way. */
export class OwnedHelperUnavailableError extends Error {}

/**
 * The helper session failed (could not start, dropped, or missed a deadline). `sent` says
 * whether the request had been sent: one that was may have had its effect.
 */
export class OwnedHelperConnectionError extends Error {
  constructor(
    message: string,
    readonly sent = false,
  ) {
    super(message);
  }
}

export interface OwnedHelperOptions {
  /** Starts the process that carries the helper: `ssh … -- exec python3 -I -u -c <bootstrap>`. */
  start: () => PipedChildProcess;
  /** Deadline for the hello and for each request. */
  requestTimeoutMs: number;
  idleMs: number;
  retryMs: number;
}

type Reply = Record<string, unknown> & { id: number };

interface Session {
  child: PipedChildProcess;
  ready: Promise<void>;
  pending: Map<number, { resolve(r: Reply): void; reject(e: Error): void; timer: NodeJS.Timeout }>;
  /** Settles `ready` with a failure while the hello is still awaited. */
  failHello?: (e: Error) => void;
  failure?: Error;
}

/** The remote shell command that runs the helper. */
export function ownedHelperCommand(quote: (s: string) => string): string {
  return `exec python3 -I -u -c ${quote(OWNED_FS_HELPER_BOOTSTRAP)}`;
}

export class OwnedHelper {
  private session: Session | undefined;
  private unavailableUntil = 0;
  private nextId = 1;
  private active = 0;
  private idleTimer: NodeJS.Timeout | undefined;

  constructor(private readonly options: OwnedHelperOptions) {}

  /** Whether the helper is known not to run here right now. */
  get unavailable(): boolean {
    return Date.now() < this.unavailableUntil;
  }

  close(): void {
    const s = this.session;
    this.session = undefined;
    if (s) this.fail(s, new OwnedHelperConnectionError("the helper session was closed"));
  }

  /**
   * One request. Throws `OwnedHelperUnavailableError` when the helper cannot run on this host
   * (nothing was sent), `OwnedHelperConnectionError` when the session failed.
   */
  async request(op: string, body: Record<string, unknown>): Promise<Reply> {
    if (this.unavailable) throw new OwnedHelperUnavailableError("python3 is not available on this host");
    this.active++;
    if (this.idleTimer) clearTimeout(this.idleTimer);
    this.idleTimer = undefined;
    try {
      const s = this.current();
      await s.ready;
      return await this.send(s, op, body);
    } finally {
      if (--this.active === 0) this.armIdle();
    }
  }

  private armIdle(): void {
    if (!this.session) return;
    this.idleTimer = setTimeout(() => {
      this.idleTimer = undefined;
      if (this.active === 0) this.close();
    }, this.options.idleMs);
    this.idleTimer.unref();
  }

  private current(): Session {
    if (this.session && !this.session.failure) return this.session;
    const child = this.options.start();
    const tail = new StderrTail(10);
    child.stderr.setEncoding("utf8");
    child.stderr.on("data", (d: string) => tail.push(d));
    const s: Session = { child, pending: new Map(), ready: undefined as never };
    this.session = s;
    let hello: { resolve(): void; reject(e: Error): void } | undefined;
    s.ready = new Promise<void>((resolve, reject) => (hello = { resolve, reject }));
    s.ready.catch(() => {});
    const timer = setTimeout(
      () =>
        this.fail(
          s,
          new OwnedHelperConnectionError(`the helper did not start within ${this.options.requestTimeoutMs} ms`),
        ),
      this.options.requestTimeoutMs,
    );
    let buffered = "";
    child.stdout.setEncoding("utf8");
    child.stdout.on("data", (chunk: string) => {
      buffered += chunk;
      for (let at = buffered.indexOf("\n"); at >= 0; at = buffered.indexOf("\n")) {
        const line = buffered.slice(0, at);
        buffered = buffered.slice(at + 1);
        let message: Reply;
        try {
          message = JSON.parse(line) as Reply;
        } catch {
          this.fail(s, new OwnedHelperConnectionError("the helper sent a line that is not JSON"));
          return;
        }
        if (typeof message !== "object" || message === null) {
          this.fail(s, new OwnedHelperConnectionError("the helper sent a line that is not a message"));
          return;
        }
        if (hello) {
          clearTimeout(timer);
          // `fail` settles `ready` through `hello`, so it is cleared only once that is done.
          if (message.hello !== 1) {
            this.fail(s, new OwnedHelperConnectionError("the helper did not say hello"));
            hello = undefined;
            return;
          }
          if (message.usable !== true) {
            this.markUnavailable();
            this.fail(
              s,
              new OwnedHelperUnavailableError("the helper cannot bind I/O on this host (no dir_fd or O_NOFOLLOW)"),
            );
            hello = undefined;
            return;
          }
          hello.resolve();
          hello = undefined;
          continue;
        }
        const p = s.pending.get(message.id);
        if (!p) {
          this.fail(s, new OwnedHelperConnectionError(`the helper answered unknown request ${message.id}`));
          return;
        }
        s.pending.delete(message.id);
        clearTimeout(p.timer);
        p.resolve(message);
      }
    });
    child.once("error", (e) => this.fail(s, new OwnedHelperConnectionError(`cannot start ssh: ${e.message}`)));
    child.once("close", (code, signal) => {
      clearTimeout(timer);
      const why = tail.text();
      // A login shell's "command not found": the helper cannot run here.
      if (hello && code === 127) {
        this.markUnavailable();
        this.fail(s, new OwnedHelperUnavailableError(`python3 is not available on this host${why ? `: ${why}` : ""}`));
        return;
      }
      this.fail(
        s,
        new OwnedHelperConnectionError(
          `the helper session ended (${signal ?? `exit ${code}`})${why ? `: ${why}` : ""}`,
        ),
      );
    });
    s.failHello = (e) => hello?.reject(e);
    const script = Buffer.from(OWNED_FS_HELPER_SCRIPT, "utf8");
    child.stdin.on("error", () => {});
    child.stdin.write(`${script.length}\n`);
    child.stdin.write(script);
    return s;
  }

  private markUnavailable(): void {
    this.unavailableUntil = Date.now() + this.options.retryMs;
  }

  private send(s: Session, op: string, body: Record<string, unknown>): Promise<Reply> {
    if (s.failure) return Promise.reject(s.failure);
    const id = this.nextId++;
    return new Promise<Reply>((resolve, reject) => {
      const timer = setTimeout(
        () =>
          this.fail(
            s,
            new OwnedHelperConnectionError(
              `the helper did not answer ${op} within ${this.options.requestTimeoutMs} ms`,
            ),
          ),
        this.options.requestTimeoutMs,
      );
      s.pending.set(id, { resolve, reject, timer });
      s.child.stdin.write(`${JSON.stringify({ ...body, op, id })}\n`);
    });
  }

  /** Fail the session: every waiter settles with `error`, and the process is stopped. */
  private fail(s: Session, error: Error): void {
    if (s.failure) return;
    s.failure = error;
    s.failHello?.(error);
    for (const p of s.pending.values()) {
      clearTimeout(p.timer);
      p.reject(new OwnedHelperConnectionError(error.message, true));
    }
    s.pending.clear();
    if (this.session === s) this.session = undefined;
    killIfRunning(s.child);
    s.child.stdin.destroy();
  }
}

/** What a bound operation through the helper throws, by the code it answered. */
function refusal(reply: Reply): Error | undefined {
  const message = typeof reply.message === "string" ? reply.message : "the helper refused the operation";
  if (reply.code === 1) return new OwnedFsNotDispatched(message);
  if (reply.code === 2) return new OwnedFsFailedWithoutEffect(new Error(message));
  if (reply.code !== undefined) return new Error(message);
  return undefined;
}

function isBinding(value: unknown): value is OwnedFsBinding {
  const b = value as Partial<OwnedFsBinding> | null;
  return (
    typeof b === "object" &&
    b !== null &&
    typeof b.io === "string" &&
    typeof b.exists === "boolean" &&
    typeof b.anchor === "string" &&
    typeof b.identity === "string"
  );
}

/** Resolve on the host and bind what is there (`bindOwnedFs`); `binding` is undefined when nothing can be bound. */
export async function helperResolve(
  h: OwnedHelper,
  path: string,
  roots: readonly string[],
): Promise<{ target: OwnedFsTarget; binding: OwnedFsBinding | undefined }> {
  const reply = await h.request("resolve", { path, roots: [...roots] });
  const failed = refusal(reply);
  if (failed) throw failed;
  const t = reply.target as Partial<{ ok: boolean; io: string; asWritten: string; reason: string }> | undefined;
  if (t?.ok === true && typeof t.io === "string" && typeof t.asWritten === "string")
    return {
      target: { ok: true, io: t.io, asWritten: t.asWritten },
      binding: isBinding(reply.binding) ? reply.binding : undefined,
    };
  if (t?.ok === false && (t.reason === "outside" || t.reason === "unresolvable"))
    return { target: { ok: false, reason: t.reason }, binding: undefined };
  throw new OwnedHelperConnectionError("the helper answered resolve with something else");
}

export async function helperStillBound(h: OwnedHelper, path: string, binding: OwnedFsBinding): Promise<boolean> {
  const reply = await h.request("stillBound", { path, binding });
  const failed = refusal(reply);
  if (failed) throw failed;
  return reply.bound === true;
}

export async function helperRead(
  h: OwnedHelper,
  binding: OwnedFsBinding,
  options?: { singleLink?: boolean; maxBytes?: number },
): Promise<string> {
  const reply = await h.request("read", {
    binding,
    ...(options?.singleLink ? { singleLink: true } : {}),
    ...(options?.maxBytes !== undefined ? { maxBytes: options.maxBytes } : {}),
  });
  const failed = refusal(reply);
  if (failed) throw failed;
  if (reply.missing === true) throw markHostFileMissing(new Error(`no such file: ${binding.io}`));
  if (reply.tooLarge === true) throw new OwnedFsTooLarge("the file is larger than a read takes");
  if (typeof reply.content !== "string")
    throw new OwnedHelperConnectionError("the helper answered read without content");
  return Buffer.from(reply.content, "base64").toString("utf8");
}

/**
 * Write through the helper. A session that fails while the write is under way leaves its effect
 * unknown: that error is not one of the "nothing changed" classes.
 */
export async function helperWrite(h: OwnedHelper, binding: OwnedFsBinding, content: string): Promise<void> {
  let reply: Reply;
  try {
    reply = await h.request("write", { binding, content: Buffer.from(content, "utf8").toString("base64") });
  } catch (e) {
    // Never sent (the session could not start, or the helper cannot run here): nothing changed.
    if (e instanceof OwnedHelperUnavailableError || (e instanceof OwnedHelperConnectionError && !e.sent))
      throw new OwnedFsFailedWithoutEffect(e);
    throw e;
  }
  const failed = refusal(reply);
  if (failed) throw failed;
}
