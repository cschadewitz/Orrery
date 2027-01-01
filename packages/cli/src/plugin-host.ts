/**
 * The process that runs `config.plugins` for the Rust daemon (rust/PORTING.md, "What stays in
 * Node"). It is a program, not a module of the CLI: nothing imports it, and the TypeScript daemon
 * does not use it.
 *
 * Plugins are JavaScript modules, so the Rust daemon starts one such process when its configuration
 * names any. All plugins load here, with the code that loads them in the TypeScript daemon
 * (`plugin-loading.ts`), over the TypeScript registries. The daemon does the same registrations on
 * its side, and calls back here for what is code: an executor, a gate, an agent host.
 *
 * To a plugin this process is the daemon. What cannot work across two processes fails with
 * `NOT_SUPPORTED` and a message that names it; nothing a plugin does is left out in silence.
 * docs/EXTENSIBILITY.md lists it. The two processes trust each other: a plugin is the owner's code
 * and runs with the daemon's account. When this process ends, every call to it fails, which a gate
 * counts as a refusal, and the daemon does not start another.
 *
 * ## Frames
 *
 * Both directions of stdio carry frames: a big-endian `u32` payload length, one byte for the kind,
 * then the payload. Kind 0 is a JSON message with an `op`. Kind 1 is a big-endian `u32` stream
 * number and then bytes of that stream; no bytes are its end. Frames are handled in order. Standard
 * error is the daemon's own, and what plugins print goes there. This process ends when its input does.
 *
 * ## Messages, the same both ways
 *
 * | op | fields |
 * | --- | --- |
 * | `call` | `id` (each side counts its own), `method`, `params` |
 * | `result` | `id`, `value` (left out for `undefined`) |
 * | `error` | `id`, `error` |
 * | `cancel` | `id`, `reason`: fires the signal of that call, which is still answered |
 * | `notify` | `method`, `params`: not answered |
 * | `taken` | `stream`, `bytes`: so many bytes that came on the stream are dealt with |
 *
 * This process first sends `{ op: "ready", protocol }`. An error is `{ kind: "orrery", code, message,
 * details? }`, `{ kind: "error", name, message }` for another `Error`, or `{ kind: "thrown", type, text }`
 * for a value that is none; `missing: true` marks a host file that is not there, and `ownedFs` what became of a
 * checked file access: `not-dispatched`, `too-large`, or `without-effect`, and then the rest describes what it
 * failed with (`OwnedFsNotDispatched` and its like of `@orrery/agents`). One that this process sends has a
 * number, `was`: with it the daemon hands back what was thrown when it fails a call with that error.
 *
 * ## Calls from the daemon
 *
 * While a call marked "now" waits, the daemon's thread is blocked, so it is answered before
 * anything else happens here. Nothing here ever waits like that for the daemon.
 *
 * | method | params, and the answer |
 * | --- | --- |
 * | `start` | `StartParams`, answered with `Registered` (`plugin-host/start.ts`) |
 * | `restore` | `{ records }`: executors for a recorded generation, `{ executors }` as in `Registered` |
 * | `executor.validate` (now) | `{ executor, node }`: `NodeValidation` or nothing |
 * | `executor.execute` | `{ executor, step }`, a `StepView` (`plugin-host/context.ts`) with the run's `overrides?`, and `registries?` for a run of another generation: a `StepOutcome`. Its signal is `ctx.signal` |
 * | `artifact.check` (now) | `{ ctx, call, stored }`: the `check` of that `ctx.recordArtifact` call, a string or nothing |
 * | `signals.extract` | `{ extractor, artifact }`: `Partial<PlanSignals>` or nothing |
 * | `humanInput.ask`, `humanInput.recordsAnswer` (now) | `{ query, takesNote }`: whether it has an `onNote`. The signal of `ask` is `query.signal` |
 * | `workspace.provision`, `.forkWorkspace` | `{ input }` |
 * | `workspace.checkRef` | `{ ref, allowed? }` |
 * | `workspace.validate`, `.release` | `{ workspace }` |
 * | `host.fs.readFile`, `.exists`, `.mkdirp`, `.writeFile`, `.existsMany` | `{ host, path }`, and `content`, or `{ host, paths }` |
 * | `host.fs.readFileBytes` | `{ host, path, maxBytes }`: `{ bytes }` as base64, or `{ tooLarge: { maxBytes, size? } }` |
 * | `host.fs.bound.read`, `.write`, `.writeCompatibility` | `{ host, binding }`, and `options?` or `content` |
 * | `host.fs.remoteOwned.resolve` | `{ host, path, roots }`: `RemoteOwnedTarget` or nothing |
 * | `host.fs.remoteOwned.read`, `.write` | `{ host, io }`, and `content` |
 * | `host.fs.remoteOwned.stillBound`, `.readBound`, `.writeBound` | `{ host, binding }`, and `path`, `options?` or `content` |
 * | `host.fs.workspace.copy` | `{ host, copy, request }`: a `WorkspaceCopy`. Its bytes come before that, in calls of `host.fs.workspace.piece` with the same `copy` |
 * | `host.fs.workspace.look`, `.changes` | `{ host, request }`: a `WorkspaceLook`, and `{ names, changes }` with a `WorkspaceChanges`, `null` for a name that is not text |
 * | `host.exec`, `host.execStatus` | `{ host, command, options }`, `{ host, command, timeoutMs }` |
 * | `host.joinPath` (now) | `{ host, parts }` |
 * | `host.ssh.baseArgs`, `host.ssh.remoteCommand` (now) | `{ host }`, `{ host, script }`: of an `SshHost` |
 * | `host.spawnAgent` | `{ host, agent, options }`: `{ process, stream, pid?, stdio, secretValues? }` |
 * | `process.stderrTail` (now) | `{ process }` |
 * | `lifecycle.observe`, `lifecycle.gate` | `{ registration, event }`, and `current`: nothing, or what the gate answered |
 *
 * and the notifications `process.kill` `{ process, signal }`, and `close`: the daemon stops. What plugins
 * have under way gets as long from then on as in the TypeScript daemon, and calls are answered until then.
 *
 * ## Calls to the daemon
 *
 * Every `ctx.*` call has the `ctx` of its `StepView`. It is answered with `{ value?, step, state?,
 * publicState? }`: the step as it is now and, after a call that may have changed it, the run's
 * state (and its public state, when that is not the same).
 *
 * | method | params |
 * | --- | --- |
 * | `ctx.emit` | `{ event }` |
 * | `ctx.evalContext`, `ctx.evaluate`, `ctx.render` | `{}`, `{ expr, extra? }`, `{ body, extra? }` |
 * | `ctx.resolveInputs` | `{ refs }`: `null` for one that did not resolve |
 * | `ctx.recordArtifact` | `{ spec, content, extra, check }`: whether to call `artifact.check` |
 * | `ctx.recordBinaryArtifact` | `{ spec, bytes, extra }`, the bytes as base64 |
 * | `ctx.runChild`, `ctx.ask` | `{ target, options }`, `{ query }`; the call is cancelled with their signal |
 * | `ctx.builtin` | `{ type, node }`: run the daemon's own executor of `type` for this step |
 * | `ctx.request`, `ctx.workItem`, `ctx.visibleArtifacts` | `{}`; the artifacts as entries |
 * | `ctx.store` | `{ store, method, args }`: a read of the events or artifacts, bytes as base64 |
 * | `host.fs.workspace.piece` | `{ copy, bytes }`: the next bytes of a file as base64, answered when the daemon has them |
 * | `plan` | `{ method, args }`: a method of `PlanService` (no `ctx`, and the bare value) |
 *
 * and the notifications `log` `{ level, msg, fields?, ctx? }` (with `ctx`, to the step's log, which
 * redacts the run's secrets), `query.note` and `query.answerNote` `{ call, note }`, `lifecycle.stop`
 * `{ registration }`, and `process.exited` `{ process, code, signal }` or `{ process, error }`.
 *
 * ## Agent processes
 *
 * An agent that a plugin's host starts belongs to this process. `stream` carries its input from the
 * daemon and its output to it, either the raw bytes (`stdio`: for a driver that reads those) or one
 * line of JSON for each message of the handle's ACP `stream`. `process.exited` comes after the last
 * of the output, or a second after the exit if something else holds that open or the daemon is slow
 * to take it.
 *
 * Either side has at most `STREAM_WINDOW` bytes on the way on a stream for which no `taken` has come. Then
 * it reads no more from the agent, or from the driver, and these wait as for a pipe that is full. A side
 * that has no use for the bytes any more still says that it took them. Calls, answers and notifications are
 * sent at once, whatever waits. The daemon stops reading while megabytes of them wait for it, and the rest
 * waits in this process.
 */
import "./owned-fs-addon-env.js";
import { Console } from "node:console";
import { syncBuiltinESMExports } from "node:module";
import { Readable } from "node:stream";
import { describeError } from "@orrery/core";
import { daemonLogger, DaemonLink, isJson } from "./plugin-host/rpc.js";
import { servePlugins } from "./plugin-host/start.js";

/** Changes with any change to the messages above that an older daemon would misread. */
const PROTOCOL = 3;

const { stdin, stdout } = process;
const write = stdout.write.bind(stdout);

/** Only frames may reach standard output, and only the daemon is read, whatever a plugin prints or reads. */
function hideProtocol(): void {
  stdout.write = process.stderr.write.bind(process.stderr);
  Object.defineProperty(process, "stdout", { value: process.stderr, configurable: true, enumerable: true });
  Object.defineProperty(process, "stdin", { value: Readable.from([]), configurable: true, enumerable: true });
  globalThis.console = new Console(process.stderr, process.stderr);
  // For a plugin that imports them by name from "node:process".
  syncBuiltinESMExports();
}

/** Log an error nobody waited for and go on, as the TypeScript daemon does (`installProcessErrorHandlers`). */
function escaped(what: string): (error: unknown) => void {
  return (error) => {
    const { details, ...described } = describeError(error);
    daemonLogger(link).error(what, {
      component: "cli",
      error: { ...described, details: isJson(details) ? details : undefined },
      serving: true,
    });
  };
}

/** How long what plugins have under way may take once the daemon stops: as in `exitWhenDone` of `main.ts`. */
const EXIT_GRACE_MS = 2_000;

hideProtocol();
const link = new DaemonLink(stdin, (frame) => void write(frame), escaped("plugin host"));
process.on("unhandledRejection", escaped("unhandled rejection"));
process.on("uncaughtException", escaped("uncaught exception"));
// Ctrl+C in the daemon's terminal, and the SIGTERM a service manager sends to every process of a service, are
// for the daemon, which decides when this process ends: a step that a plugin is running goes on until then.
for (const signal of ["SIGINT", "SIGTERM"] as const) process.on(signal, () => undefined);
let closing = false;
link.onNotify("close", () => {
  closing = true;
  setTimeout(() => process.exit(0), EXIT_GRACE_MS).unref();
});
stdin.on("end", () => {
  // A daemon that is gone may be started again at once: nothing here may outlive it.
  if (!closing) process.exit(0);
});
stdin.on("error", () => process.exit(0));
stdout.on("error", () => process.exit(0));
servePlugins(link);
link.ready(PROTOCOL);
