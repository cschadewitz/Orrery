/**
 * One ORCA daemon for one benchmark run (#1388): `orca serve` in its own process, on its own
 * port, with its own store, token and home directory, driven over the same authenticated RPC the
 * desktop app and the CLI use. Requests are submitted with `requests.submit`, gates answered with
 * `inputs.answer` and corrections sent with `inputs.revise`, so a benchmark run is ORCA as a
 * person uses it and not a test harness reaching into the engine.
 *
 * The daemon's environment is small on purpose: `PATH`, `LANG`, the run's `HOME` and what the
 * arm asks for. No ambient ORCA endpoint, token, `NODE_OPTIONS` or provider key reaches it, and
 * agents inherit the daemon's environment.
 */
import { spawn } from "node:child_process";
import { readFile } from "node:fs/promises";
import { request } from "node:http";
import { setTimeout as delay } from "node:timers/promises";

const READY_MS = 30_000;
const STOP_MS = 5_000;

export class RpcError extends Error {
  constructor(method, error) {
    super(`${method}: ${error.code}: ${error.message}`);
    this.name = "RpcError";
    this.code = error.code;
    this.details = error.details;
  }
}

/** One JSON-RPC call on a connection of its own, as the CLI makes one. */
function rpc(url, token, method, params, timeoutMs) {
  const payload = JSON.stringify({ kind: "request", id: 1, method, params });
  return new Promise((resolve, reject) => {
    const req = request(
      new URL("/rpc", url),
      {
        method: "POST",
        agent: false,
        headers: {
          "content-type": "application/json",
          "content-length": Buffer.byteLength(payload),
          connection: "close",
          authorization: `Bearer ${token}`,
        },
        signal: AbortSignal.timeout(timeoutMs),
      },
      (res) => {
        const chunks = [];
        res.on("data", (chunk) => chunks.push(chunk));
        res.on("error", reject);
        res.on("end", () => {
          let message;
          try {
            message = JSON.parse(Buffer.concat(chunks).toString("utf8"));
          } catch {
            return reject(new Error(`${method}: HTTP ${res.statusCode} with a body that is not JSON`));
          }
          if (message?.ok) resolve(message.result);
          else
            reject(
              new RpcError(method, message?.error ?? { code: `HTTP_${res.statusCode}`, message: "no error given" }),
            );
        });
      },
    );
    req.on("error", reject);
    req.end(payload);
  });
}

/**
 * Start `orca serve` for the workspace config in `cwd` and wait until it listens.
 * `command` is how the ORCA CLI is launched (`[node, packages/cli/dist/main.js]`).
 */
export async function startDaemon({ command, cwd, env, log }) {
  const [program, ...args] = command;
  const child = spawn(program, [...args, "serve", "--port", "0", "--cwd", cwd], {
    cwd,
    env,
    stdio: ["ignore", "pipe", "pipe"],
  });
  let output = "";
  let exited;
  let failure;
  child.stdout.on("data", (chunk) => (output += chunk));
  child.stderr.on("data", (chunk) => {
    output += chunk;
    log?.(String(chunk).trimEnd());
  });
  child.on("error", (error) => (failure = error));
  child.on("exit", (code, signal) => (exited = { code, signal }));

  const stop = async () => {
    if (exited || failure) return;
    child.kill("SIGTERM");
    for (let waited = 0; !exited && waited < STOP_MS; waited += 50) await delay(50);
    if (!exited) child.kill("SIGKILL");
    for (let waited = 0; !exited && waited < STOP_MS; waited += 50) await delay(50);
  };

  let url;
  let tokenFile;
  for (let waited = 0; ; waited += 50) {
    // The two lines `orca serve` prints once it is ready: its address, then where its token is.
    url = / listening on (http:\/\/127\.0\.0\.1:\d+) /.exec(output)?.[1];
    tokenFile = /^authentication: token; local token file: (.+)$/m.exec(output)?.[1]?.trim();
    if (url && tokenFile) break;
    if (failure || exited || waited >= READY_MS) {
      await stop();
      const why = failure
        ? failure.message
        : exited
          ? `it exited with ${exited.code ?? exited.signal}`
          : "it never listened";
      throw new Error(`the ORCA daemon did not start: ${why}\n${output.slice(-4000).trim()}`);
    }
    await delay(50);
  }
  const token = (await readFile(tokenFile, "utf8")).trim();
  return {
    url,
    /** Call a daemon method. `timeoutMs` bounds calls that answer only when a run parks or ends. */
    call: (method, params = {}, timeoutMs = 30_000) => rpc(url, token, method, params, timeoutMs),
    /** Whether the process is still there. */
    alive: () => !exited && !failure,
    output: () => output,
    close: stop,
  };
}
