/** The frames, calls and errors between the plugin host and the Rust daemon (`../plugin-host.ts` describes them). */
import type { Readable } from "node:stream";
import {
  isHostFileMissing,
  markHostFileMissing,
  OwnedFsFailedWithoutEffect,
  OwnedFsNotDispatched,
  OwnedFsTooLarge,
} from "@orrery/agents";
import { isOrreryError, OrreryError, type Logger, type OrreryErrorCode } from "@orrery/core";
import { isHumanInputPending } from "@orrery/engine";

const JSON_FRAME = 0;
const BYTES_FRAME = 1;
const HEADER_BYTES = 5;
const STREAM_ID_BYTES = 4;

/**
 * How many bytes may be on the way on one stream that the other side has not taken. So what waits for a slow
 * reader stays with who made it, and calls and cancellations never wait behind it. As `WINDOW` of
 * rust/crates/orrery-hooks/src/plugin_host/streams.rs.
 */
export const STREAM_WINDOW = 256 * 1024;
/** The daemon is told of what was taken in pieces of this size, not of each write. */
const TOLD_AT = STREAM_WINDOW / 2;

/** How many things that were thrown are kept for when the daemon hands them back. */
const THROWN_KEPT = 100;

/** What a value that was thrown is on the wire. `was` is the number that this process knows it by. */
type WireError = { missing?: true; ownedFs?: "not-dispatched" | "too-large" | "without-effect"; was?: number } & (
  | { kind: "orrery"; code: string; message: string; details?: Record<string, unknown> }
  | { kind: "error"; name: string; message: string }
  | { kind: "thrown"; type: string; text: string }
);

type Message =
  | { op: "ready"; protocol: number }
  | { op: "call"; id: number; method: string; params: unknown }
  | { op: "result"; id: number; value?: unknown }
  | { op: "error"; id: number; error: WireError }
  | { op: "cancel"; id: number; reason: string }
  | { op: "notify"; method: string; params: unknown }
  | { op: "taken"; stream: number; bytes: number };

/** A call of the daemon's that is being answered. Its signal fires when the daemon cancels it. */
export interface ServedCall {
  id: number;
  signal: AbortSignal;
}

/** Bytes of one stream, or `undefined` for its end. `taken` says that these bytes are dealt with. */
export type StreamSink = (bytes: Buffer | undefined, taken: () => void) => void;

/** What the daemon sends on a stream. */
interface Inlet {
  sink: StreamSink;
  /** Bytes that the sink has and is not done with. */
  held: number;
  /** Bytes that it is done with, and the daemon was not told. */
  taken: number;
}

/** What this process sends on a stream. */
interface Outlet {
  /** How many bytes may be sent now. */
  room: number;
  /** Goes on with the bytes that wait for room. */
  more?: () => void;
}

// Each method's own code says what its params are: the daemon is trusted to send them.
type Handler = (params: never, call: ServedCall) => unknown;

/** The refusal of what a plugin can do in the TypeScript daemon only. `what` begins the sentence. */
export function notSupported(what: string): OrreryError {
  return new OrreryError("NOT_SUPPORTED", `${what} is not supported by the Rust daemon`);
}

/** This process's end of the connection. */
export class DaemonLink {
  private nextId = 1;
  private nextThrown = 1;
  /** The last things that were thrown here, by the number the daemon has for them. */
  private readonly thrown = new Map<number, unknown>();
  private readonly waiting = new Map<number, { resolve: (value: unknown) => void; reject: (error: unknown) => void }>();
  private readonly serving = new Map<number, AbortController>();
  private readonly methods = new Map<string, { handler: Handler; now: boolean }>();
  private readonly notifications = new Map<string, (params: never) => void>();
  private readonly inlets = new Map<number, Inlet>();
  private readonly outlets = new Map<number, Outlet>();

  constructor(
    input: Readable,
    private readonly write: (frame: Buffer) => void,
    /** Told of an error that nobody waits for. */
    private readonly failed: (error: unknown) => void,
  ) {
    readFrames(input, (kind, payload) => {
      try {
        if (kind === BYTES_FRAME) this.receivedBytes(payload);
        else this.received(JSON.parse(payload.toString("utf8")) as Message);
      } catch (error) {
        this.failed(error);
      }
    });
  }

  /** Call `method` in the daemon; the call is sent before this returns. `signal` cancels it there. */
  call(
    method: string,
    params: unknown,
    signal?: AbortSignal,
    cancelReason: (reason: unknown) => string = String,
  ): Promise<unknown> {
    return this.start(method, params, signal, cancelReason).answer;
  }

  /** `call`, for a caller that must know the call's number. */
  start(
    method: string,
    params: unknown,
    signal?: AbortSignal,
    cancelReason: (reason: unknown) => string = String,
  ): { id: number; answer: Promise<unknown> } {
    const id = this.nextId++;
    this.send({ op: "call", id, method, params }, refuseFunctions(method));
    const answer = new Promise<unknown>((resolve, reject) => this.waiting.set(id, { resolve, reject }));
    if (!signal) return { id, answer };
    const cancel = () => {
      if (this.waiting.has(id)) this.send({ op: "cancel", id, reason: cancelReason(signal.reason) });
    };
    if (signal.aborted) cancel();
    else signal.addEventListener("abort", cancel, { once: true });
    return { id, answer: answer.finally(() => signal.removeEventListener("abort", cancel)) };
  }

  /**
   * What the daemon gets of something that was thrown here. When it fails a call of a plugin with that,
   * the plugin gets the very thing back: its class, a `code` that was put on it, a value that is no error.
   */
  describe(thrown: unknown): WireError {
    const was = this.nextThrown++;
    this.thrown.set(was, thrown);
    this.thrown.delete(was - THROWN_KEPT);
    return { ...wireError(thrown), was };
  }

  notify(method: string, params: unknown): void {
    this.send({ op: "notify", method, params });
  }

  /** Answer calls of `method` with what `handler` resolves to. */
  answer<P>(method: string, handler: (params: P, call: ServedCall) => Promise<unknown>): void {
    this.methods.set(method, { handler, now: false });
  }

  /**
   * Answer calls of `method` with what `handler` returns, before anything else happens: the
   * daemon's thread is blocked until it has the answer.
   */
  answerNow<P>(method: string, handler: (params: P, call: ServedCall) => unknown): void {
    this.methods.set(method, { handler, now: true });
  }

  onNotify<P>(method: string, handler: (params: P) => void): void {
    this.notifications.set(method, handler);
  }

  /** Hand what the daemon sends on `stream` to `sink`, until its end. */
  onStream(stream: number, sink: StreamSink): void {
    this.inlets.set(stream, { sink, held: 0, taken: 0 });
  }

  /** What the daemon has sent and still sends on `stream` is of no use any more. */
  closeStream(stream: number): void {
    const inlet = this.inlets.get(stream);
    this.inlets.delete(stream);
    if (inlet) this.took(stream, inlet.held + inlet.taken);
  }

  /** Send `bytes` as the daemon takes what was sent before. Await it before the next call for the stream. */
  async sendBytes(stream: number, bytes: Uint8Array): Promise<void> {
    let outlet = this.outlets.get(stream);
    if (!outlet) this.outlets.set(stream, (outlet = { room: STREAM_WINDOW }));
    // Never an empty frame: that is the end of the stream.
    for (let rest = bytes; rest.byteLength > 0;) {
      if (outlet.room <= 0) await new Promise<void>((more) => (outlet.more = more));
      const part = rest.subarray(0, outlet.room);
      outlet.room -= part.byteLength;
      this.sendStreamFrame(stream, part);
      rest = rest.subarray(part.byteLength);
    }
  }

  endStream(stream: number): void {
    this.outlets.delete(stream);
    this.sendStreamFrame(stream, new Uint8Array());
  }

  ready(protocol: number): void {
    this.send({ op: "ready", protocol });
  }

  private sendStreamFrame(stream: number, bytes: Uint8Array): void {
    const payload = Buffer.allocUnsafe(STREAM_ID_BYTES + bytes.byteLength);
    payload.writeUInt32BE(stream);
    payload.set(bytes, STREAM_ID_BYTES);
    this.write(frame(BYTES_FRAME, payload));
  }

  private send(message: Message, replacer?: (key: string, value: unknown) => unknown): void {
    this.write(frame(JSON_FRAME, Buffer.from(JSON.stringify(message, replacer), "utf8")));
  }

  private receivedBytes(payload: Buffer): void {
    const stream = payload.readUInt32BE(0);
    const inlet = this.inlets.get(stream);
    const bytes = payload.subarray(STREAM_ID_BYTES);
    const count = bytes.byteLength;
    if (count === 0) {
      this.inlets.delete(stream);
      inlet?.sink(undefined, () => undefined);
      return;
    }
    if (!inlet) return this.took(stream, count);
    inlet.held += count;
    inlet.sink(bytes, () => {
      // Of a stream that was closed the daemon has been told already.
      if (this.inlets.get(stream) !== inlet) return;
      inlet.held -= count;
      inlet.taken += count;
      if (inlet.taken < TOLD_AT) return;
      this.took(stream, inlet.taken);
      inlet.taken = 0;
    });
  }

  private took(stream: number, bytes: number): void {
    if (bytes > 0) this.send({ op: "taken", stream, bytes });
  }

  private received(message: Message): void {
    switch (message.op) {
      case "call":
        return this.serve(message);
      case "result":
        return this.settle(message.id)?.resolve(message.value);
      case "error":
        return this.settle(message.id)?.reject(this.failure(message.error));
      case "cancel":
        return this.serving.get(message.id)?.abort(message.reason);
      case "notify": {
        const handler = this.notifications.get(message.method) as ((params: unknown) => void) | undefined;
        if (!handler) throw new Error(`the daemon sent an unknown notification: ${message.method}`);
        return handler(message.params);
      }
      case "taken": {
        const outlet = this.outlets.get(message.stream);
        if (!outlet) return;
        outlet.room += message.bytes;
        outlet.more?.();
        return;
      }
      case "ready":
        throw new Error("the daemon does not send this");
    }
  }

  private failure(wire: WireError): unknown {
    return wire.was !== undefined && this.thrown.has(wire.was) ? this.thrown.get(wire.was) : errorFrom(wire);
  }

  private settle(id: number) {
    const waiting = this.waiting.get(id);
    this.waiting.delete(id);
    return waiting;
  }

  private serve({ id, method, params }: Extract<Message, { op: "call" }>): void {
    const served = this.methods.get(method);
    if (!served) return this.refuse(id, notSupported(`'${method}'`));
    const controller = new AbortController();
    let value: unknown;
    try {
      value = (served.handler as (params: unknown, call: ServedCall) => unknown)(params, {
        id,
        signal: controller.signal,
      });
    } catch (error) {
      return this.refuse(id, error);
    }
    if (served.now) return this.reply(id, value);
    this.serving.set(id, controller);
    void (value as Promise<unknown>)
      .then(
        (value) => this.reply(id, value),
        (error: unknown) => this.refuse(id, error),
      )
      .finally(() => this.serving.delete(id));
  }

  private reply(id: number, value: unknown): void {
    try {
      this.send({ op: "result", id, value });
    } catch (error) {
      // What the plugin answered is not JSON (a cycle, a bigint).
      this.refuse(id, error);
    }
  }

  private refuse(id: number, thrown: unknown): void {
    this.send({ op: "error", id, error: this.describe(thrown) });
  }
}

function frame(kind: number, payload: Buffer): Buffer {
  const header = Buffer.allocUnsafe(HEADER_BYTES);
  header.writeUInt32BE(payload.byteLength, 0);
  header.writeUInt8(kind, 4);
  return Buffer.concat([header, payload]);
}

/** Splits `input` into frames, whole or not as they arrive. */
function readFrames(input: Readable, received: (kind: number, payload: Buffer) => void): void {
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
      const kind = buffer.readUInt8(4);
      buffer = buffer.subarray(need);
      received(kind, payload);
    }
    chunks = buffer.byteLength > 0 ? [buffer] : [];
    held = buffer.byteLength;
  });
}

/** Bytes as they are in a message, without a copy of them first. */
export function base64(bytes: Uint8Array): string {
  return Buffer.from(bytes.buffer, bytes.byteOffset, bytes.byteLength).toString("base64");
}

/** JSON would drop a function without a word, and with it what the plugin meant it to do. */
function refuseFunctions(method: string) {
  return (key: string, value: unknown): unknown => {
    if (typeof value === "function") throw notSupported(`a function ('${key}') in what a plugin passes to ${method}`);
    return value;
  };
}

/** What the daemon gets of something that was thrown. */
function wireError(thrown: unknown): WireError {
  // What the class alone says of a checked file access: the daemon answers an agent by it.
  if (thrown instanceof OwnedFsFailedWithoutEffect)
    return { ...wireError(thrown.original), ownedFs: "without-effect" as const };
  if (thrown instanceof OwnedFsNotDispatched)
    return { kind: "error", name: thrown.name, message: thrown.message, ownedFs: "not-dispatched" };
  if (thrown instanceof OwnedFsTooLarge)
    return { kind: "error", name: thrown.name, message: thrown.message, ownedFs: "too-large" };
  const missing = isHostFileMissing(thrown) ? { missing: true as const } : {};
  if (isOrreryError(thrown)) {
    const { code, message, details } = thrown;
    // Without details that are not JSON: the error must arrive all the same.
    return { kind: "orrery", code, message, ...(details && isJson(details) ? { details } : {}), ...missing };
  }
  if (thrown instanceof Error) return { kind: "error", name: thrown.name, message: thrown.message, ...missing };
  return { kind: "thrown", type: typeof thrown, text: textOf(thrown), ...missing };
}

export function isJson(value: unknown): boolean {
  try {
    JSON.stringify(value);
    return true;
  } catch {
    return false;
  }
}

function textOf(value: unknown): string {
  try {
    return String(value);
  } catch {
    // An object without a prototype, or one whose `toString` throws.
    return Object.prototype.toString.call(value);
  }
}

function errorFrom(wire: WireError): unknown {
  const error = plainErrorFrom(wire);
  return wire.missing ? markHostFileMissing(error) : error;
}

function plainErrorFrom(wire: WireError): Error {
  switch (wire.kind) {
    case "orrery": {
      const error = new OrreryError(wire.code as OrreryErrorCode, wire.message, wire.details);
      // The one error of a class of its own that a plugin's step is told.
      return named(error, isHumanInputPending(error) ? "HumanInputPending" : error.name);
    }
    case "error":
      return named(new Error(wire.message), wire.name);
    case "thrown":
      return new Error(wire.text);
  }
}

function named(error: Error, name: string): Error {
  if (name !== error.name) Object.defineProperty(error, "name", { value: name, configurable: true });
  return error;
}

/** A logger whose lines go to the daemon's log; with `ctx`, to that step's, which redacts the run's secrets. */
export function daemonLogger(link: DaemonLink, ctx?: number, bound: Record<string, unknown> = {}): Logger {
  const log: Logger["log"] = (level, msg, fields) => {
    const all = { ...bound, ...fields };
    link.notify("log", {
      level,
      msg,
      ...(Object.keys(all).length ? { fields: all } : {}),
      ...(ctx === undefined ? {} : { ctx }),
    });
  };
  return {
    log,
    debug: (msg, fields) => log("debug", msg, fields),
    info: (msg, fields) => log("info", msg, fields),
    warn: (msg, fields) => log("warn", msg, fields),
    error: (msg, fields) => log("error", msg, fields),
    child: (fields) => daemonLogger(link, ctx, { ...bound, ...fields }),
  };
}
