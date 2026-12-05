/**
 * One Orrery daemon for one benchmark run (#1388): `orrery serve` in its own process, on its own
 * port, with its own store, token and home directory, driven over the same authenticated RPC the
 * desktop app and the CLI use. Requests are submitted with `requests.submit`, gates answered with
 * `inputs.answer` and corrections sent with `inputs.revise`, so a benchmark run is Orrery as a
 * person uses it and not a test harness reaching into the engine.
 *
 * The daemon's environment is small on purpose: `PATH`, `LANG`, the run's `HOME` and what the
 * arm asks for. No ambient Orrery endpoint, token, `NODE_OPTIONS` or provider key reaches it, and
 * agents inherit the daemon's environment.
 *
 * The daemon is a process of the agents' side (side.js): it is started there, and its token is
 * read there. What reaches this side of it is its output, its address and its RPC.
 */
import { request } from "node:http";
import { setTimeout as delay } from "node:timers/promises";

import { files, sameAccount } from "./side.js";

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
 * Start `orrery serve` for the workspace config in `cwd` and wait until it listens.
 * `command` is how the Orrery CLI is launched (`[node, packages/cli/dist/main.js]`), and `side`
 * where (the harness's own account unless given).
 */
export async function startDaemon({ command, cwd, env, log, side = sameAccount() }) {
  const child = side.spawn([...command, "serve", "--port", "0", "--cwd", cwd], {
    cwd,
    env,
    stdio: ["ignore", "pipe", "pipe"],
    lasting: true,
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
    if (!exited) throw new Error(`the Orrery daemon (pid ${child.pid}) did not stop`);
  };
  /** Stop the child on the way out of a failed start, keeping the failure that caused it. */
  const abandon = async (message) => {
    const unstopped = await stop().then(
      () => "",
      (error) => `
${error.message}`,
    );
    return new Error(
      `${message}${unstopped}
${output.slice(-4000).trim()}`.trim(),
    );
  };

  let url;
  let tokenFile;
  for (let waited = 0; ; waited += 50) {
    // The two lines `orrery serve` prints once it is ready: its address, then where its token is.
    url = / listening on (http:\/\/127\.0\.0\.1:\d+) /.exec(output)?.[1];
    tokenFile = /^authentication: token; local token file: (.+)$/m.exec(output)?.[1]?.trim();
    if (url && tokenFile) break;
    if (failure || exited || waited >= READY_MS) {
      const why = failure
        ? failure.message
        : exited
          ? `it exited with ${exited.code ?? exited.signal}`
          : "it never listened";
      throw await abandon(`the Orrery daemon did not start: ${why}`);
    }
    await delay(50);
  }
  // The process is up from here on. Whatever goes wrong before the handle is returned, nobody
  // else could stop it, so it is stopped here.
  let token;
  try {
    [token] = await files(side, [{ op: "read", path: tokenFile }]);
    token = token.trim();
    if (!token) throw new Error("the file is empty");
  } catch (error) {
    throw await abandon(`the Orrery daemon started, and its token file could not be read: ${error.message}`);
  }
  return {
    url,
    /** Call a daemon method. `timeoutMs` bounds calls that answer only when a run parks or ends. */
    call: (method, params = {}, timeoutMs = 30_000) => rpc(url, token, method, params, timeoutMs),
    /** The same, as the holder of another credential: `callAs(token)(method, params, timeoutMs)`. */
    callAs:
      (other) =>
      (method, params = {}, timeoutMs = 30_000) =>
        rpc(url, other, method, params, timeoutMs),
    /** Whether the process is still there. */
    alive: () => !exited && !failure,
    output: () => output,
    /** Stop the process. Throws when it is still there after being killed. */
    close: stop,
  };
}
