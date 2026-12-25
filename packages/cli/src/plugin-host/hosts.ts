/** Agent hosts that plugins supply: the Rust daemon reads files, runs commands and starts agents on them here. */
import { Readable, Writable } from "node:stream";
import { StringDecoder } from "node:string_decoder";
import { setTimeout as sleep } from "node:timers/promises";
import {
  codexAppServerRequested,
  HostFileTooLarge,
  type AgentHost,
  type AgentProcessHandle,
  type SpawnAgentOptions,
} from "@orrery/agents";
import type { AgentSpec } from "@orrery/core";
import { base64, type DaemonLink } from "./rpc.js";

/**
 * How long the end of an agent's output may come after its exit: a process it started can hold it open, and
 * the daemon may be slow to take it.
 */
const OUTPUT_GRACE_MS = 1_000;
/** For how many processes that have exited `process.stderrTail` still answers. */
const EXITED_KEPT = 100;

/** Serve `host.*` and `process.*` over the hosts that `host` finds. */
export function serveHosts(link: DaemonLink, host: (id: string) => AgentHost): void {
  /** By their number, which is also the number of the stream that carries their input and output. */
  const processes = new Map<number, AgentProcessHandle>();
  const exited: number[] = [];
  let last = 0;

  type OnHost<P = unknown> = { host: string } & P;
  link.answer("host.fs.readFile", async (p: OnHost<{ path: string }>) => host(p.host).fs.readFile(p.path));
  link.answer("host.fs.readFileBytes", async (p: OnHost<{ path: string; maxBytes: number }>, { signal }) => {
    try {
      return { bytes: base64(await host(p.host).fs.readFileBytes(p.path, { maxBytes: p.maxBytes, signal })) };
    } catch (error) {
      if (!(error instanceof HostFileTooLarge)) throw error;
      // The daemon tells it from other errors, and an error on the wire has no fields of its own.
      return { tooLarge: { maxBytes: error.maxBytes, size: error.size } };
    }
  });
  link.answer("host.fs.writeFile", async (p: OnHost<{ path: string; content: string }>) =>
    host(p.host).fs.writeFile(p.path, p.content),
  );
  link.answer("host.fs.exists", async (p: OnHost<{ path: string }>) => host(p.host).fs.exists(p.path));
  link.answer("host.fs.existsMany", async (p: OnHost<{ paths: string[] }>) => host(p.host).fs.existsMany(p.paths));
  link.answer("host.fs.mkdirp", async (p: OnHost<{ path: string }>) => host(p.host).fs.mkdirp(p.path));
  link.answer("host.exec", async (p: OnHost<{ command: string; options?: Parameters<AgentHost["exec"]>[1] }>) =>
    host(p.host).exec(p.command, p.options),
  );
  link.answer("host.execStatus", async (p: OnHost<{ command: string; timeoutMs: number }>) =>
    host(p.host).execStatus!(p.command, { timeoutMs: p.timeoutMs }),
  );
  link.answerNow("host.joinPath", (p: OnHost<{ parts: string[] }>) => host(p.host).joinPath(...p.parts));

  link.answer("host.spawnAgent", async (p: OnHost<{ agent: AgentSpec; options: SpawnAgentOptions }>) => {
    const handle = await host(p.host).spawnAgent(p.agent, p.options);
    // The one an open session would use. A plugin may have put a stream of its own in the handle,
    // which `stdio()` would go past.
    const stdio = codexAppServerRequested(p.agent) && handle.stdio !== undefined;
    const { stdin, stdout } = stdio ? handle.stdio!() : jsonLines(handle.stream);
    const process = ++last;
    processes.set(process, handle);
    // A write that fails is an agent that is gone, which `exited` says.
    stdin.on("error", () => undefined);
    link.onStream(process, (bytes, taken) => void (bytes ? stdin.write(bytes, taken) : stdin.end()));
    // After the answer, so that the daemon knows the process when it hears of it.
    setImmediate(() => report(process, handle, stdout));
    return {
      process,
      stream: process,
      pid: handle.pid,
      stdio,
      ...(handle.secretValues ? { secretValues: Object.fromEntries(handle.secretValues) } : {}),
    };
  });
  link.answerNow("process.stderrTail", (p: { process: number }) => processes.get(p.process)?.stderrTail() ?? "");
  link.onNotify("process.kill", (p: { process: number; signal: NodeJS.Signals }) =>
    processes.get(p.process)?.kill(p.signal),
  );

  /** Send the agent's output, and then its exit. */
  function report(process: number, handle: AgentProcessHandle, stdout: Readable): void {
    const send = async () => {
      for await (const bytes of stdout as AsyncIterable<Buffer | string>)
        await link.sendBytes(process, typeof bytes === "string" ? Buffer.from(bytes) : bytes);
    };
    // An error, or a stream that is closed before its end: there is no more output.
    const ended = send()
      .catch(() => undefined)
      .then(() => link.endStream(process));
    const over = async (how: object) => {
      await Promise.race([ended, sleep(OUTPUT_GRACE_MS)]);
      link.notify("process.exited", { process, ...how });
      link.closeStream(process);
      exited.push(process);
      if (exited.length > EXITED_KEPT) processes.delete(exited.shift()!);
    };
    void handle.exited.then(over, (error: unknown) => over({ error: link.describe(error) }));
  }
}

/** An ACP message stream as the lines of JSON that the daemon reads and writes. */
function jsonLines(stream: AgentProcessHandle["stream"]): { stdin: Writable; stdout: Readable } {
  const writer = stream.writable.getWriter();
  const decoder = new StringDecoder("utf8");
  let rest = "";
  const write = async (bytes: Buffer) => {
    const lines = (rest + decoder.write(bytes)).split("\n");
    rest = lines.pop()!;
    for (const line of lines) if (line) await writer.write(JSON.parse(line) as Parameters<typeof writer.write>[0]);
  };
  const settle = (done: (error?: Error) => void, work: Promise<unknown>) => void work.then(() => done(), done);
  async function* lines() {
    for await (const message of stream.readable) yield Buffer.from(`${JSON.stringify(message)}\n`);
  }
  return {
    stdin: new Writable({
      write: (bytes: Buffer, _encoding, done) => settle(done, write(bytes)),
      final: (done) => settle(done, writer.close()),
    }),
    stdout: Readable.from(lines(), { objectMode: false }),
  };
}
