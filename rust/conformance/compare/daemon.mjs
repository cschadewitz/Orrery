/** One daemon under comparison: started, asked, and everything it answered written down. */
import { spawn } from "node:child_process";
import { readFileSync } from "node:fs";
import { request } from "node:http";
import { createRequire } from "node:module";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = fileURLToPath(new URL("../../../", import.meta.url));
const CLI = join(ROOT, "packages/cli/dist/main.js");
const WebSocket = createRequire(join(ROOT, "packages/daemon/package.json"))("ws");
const READY_MS = 30_000;
const ANSWER_MS = 30_000;

/** Headers that say when an answer was sent, not what it is. */
const UNSTABLE_HEADERS = new Set(["date"]);

/**
 * Start `orrery serve` on `workspace` as `impl` ("node", or the path of a Rust daemon).
 * Resolves with an object whose calls are recorded in `transcript`. `panicLog`: where a debug build of
 * the Rust daemon notes its panics.
 */
export async function startDaemon({ impl, workspace, home, panicLog, env = {}, args = [] }) {
  const transcript = [];
  const record = (step, value) => void transcript.push({ step, value: JSON.parse(JSON.stringify(value ?? null)) });
  const incubating = [env.ORRERY_INCUBATING, impl === "node" ? undefined : "rust-daemon"].filter(Boolean).join(",");
  const child = spawn(process.execPath, [CLI, "serve", "--port", "0", "--cwd", workspace, ...args], {
    cwd: workspace,
    env: {
      PATH: process.env.PATH,
      LANG: "C.UTF-8",
      HOME: home,
      ...env,
      ...(incubating && { ORRERY_INCUBATING: incubating }),
      ...(impl !== "node" && { ORRERY_DAEMON_IMPL: "rust", ORRERY_DAEMON_BIN: impl, ORRERY_PANIC_LOG: panicLog }),
    },
    stdio: ["ignore", "pipe", "pipe"],
  });
  const output = { stdout: "", stderr: "" };
  child.stdout.setEncoding("utf8").on("data", (text) => (output.stdout += text));
  child.stderr.setEncoding("utf8").on("data", (text) => (output.stderr += text));
  const exited = new Promise((resolve) => child.once("close", (code, signal) => resolve({ code, signal })));
  const started = Date.now();
  while (!(/listening on \S+/.test(output.stdout) && /local token file: .+/.test(output.stdout))) {
    if (child.exitCode !== null || child.signalCode !== null || Date.now() - started > READY_MS) {
      child.kill("SIGKILL");
      await exited;
      throw new Error(
        `the ${impl === "node" ? "TypeScript" : "Rust"} daemon did not start:\n${output.stdout}${output.stderr}`,
      );
    }
    await new Promise((resolve) => setTimeout(resolve, 20));
  }
  const url = new URL(/listening on (\S+)/.exec(output.stdout)[1]);
  const token = readFileSync(/local token file: (.+)/.exec(output.stdout)[1].trim(), "utf8").trim();

  /** One HTTP request, answered with its status, headers and body. Not recorded. */
  const exchange = ({ method = "POST", path = "/rpc", headers = {}, body }) =>
    new Promise((resolve, reject) => {
      const sent = request({ host: url.hostname, port: url.port, method, path, headers, agent: false }, (answer) => {
        const chunks = [];
        answer.on("data", (chunk) => chunks.push(chunk));
        answer.once("error", reject);
        answer.once("end", () => {
          const text = Buffer.concat(chunks).toString("utf8");
          const pairs = [];
          for (let i = 0; i < answer.rawHeaders.length; i += 2)
            if (!UNSTABLE_HEADERS.has(answer.rawHeaders[i].toLowerCase()))
              pairs.push(`${answer.rawHeaders[i]}: ${answer.rawHeaders[i + 1]}`);
          resolve({ status: answer.statusCode, headers: pairs, body: readable(text) });
        });
      });
      sent.setTimeout(ANSWER_MS, () => sent.destroy(new Error(`no answer to ${method} ${path} in ${ANSWER_MS} ms`)));
      // A daemon that hangs up is an answer too.
      sent.once("error", (error) => resolve({ hungUp: error.code ?? error.message }));
      sent.end(body);
    });

  const authorization = { authorization: `Bearer ${token}` };
  let id = 0;
  const daemon = {
    impl,
    url,
    token,
    workspace,
    transcript,
    record,
    exchange,
    /** Send any HTTP request and record the whole answer. */
    async http(step, options) {
      const answer = await exchange(options);
      record(step, answer);
      return answer;
    },
    /** Call a method as the local owner and record the answer. Returns the response message. */
    async call(method, params, { as, quiet = false } = {}) {
      const headers = {
        "content-type": "application/json",
        ...(as === undefined ? authorization : as && { authorization: `Bearer ${as}` }),
      };
      const answer = await exchange({
        headers,
        // How often a client polled must not show in the ids of what it asked next.
        body: JSON.stringify({
          kind: "request",
          id: quiet ? "poll" : ++id,
          method,
          ...(params !== undefined && { params }),
        }),
      });
      if (!quiet) record(`${method} ${shown(params)}`, answer);
      return typeof answer.body === "object" ? answer.body : answer;
    },
    /**
     * Ask until `done(result)` holds, then record that answer alone: how often a client has to ask
     * is a matter of speed.
     */
    async until(method, params, done, timeoutMs = 60_000) {
      const end = Date.now() + timeoutMs;
      for (;;) {
        const answer = await daemon.call(method, params, { quiet: true });
        const over = Date.now() > end;
        if (over || (answer.ok && done(answer.result))) {
          record(`${method} ${shown(params)} until settled`, over ? { timedOut: true, answer } : answer);
          return answer;
        }
        await new Promise((resolve) => setTimeout(resolve, 100));
      }
    },
    socket: (step, options) => openSocket(step, options),
    async stop(signal = "SIGTERM") {
      child.kill(signal);
      const timer = setTimeout(() => child.kill("SIGKILL"), 20_000);
      const end = await exited;
      clearTimeout(timer);
      record("exit", end);
      record("stdout", output.stdout.split("\n"));
      record("stderr", output.stderr.split("\n"));
    },
  };

  /** Open a WebSocket. Every message it gets is kept in order and recorded by `drain`. */
  function openSocket(step, { headers = authorization, protocols = [], path = "/socket" } = {}) {
    return new Promise((resolve) => {
      const socket = new WebSocket(`ws://${url.host}${path}`, protocols, { headers });
      const messages = [];
      let wake = () => {};
      const arrived = (message) => {
        messages.push(message);
        wake();
      };
      socket.on("message", (data, binary) =>
        arrived(binary ? { binary: data.toString("base64") } : readable(data.toString())),
      );
      socket.on("close", (code, reason) => arrived({ closed: code, reason: reason.toString() }));
      socket.once("unexpected-response", (_request, answer) => {
        const chunks = [];
        answer.on("data", (chunk) => chunks.push(chunk));
        answer.on("end", () => {
          record(step, { status: answer.statusCode, body: readable(Buffer.concat(chunks).toString()) });
          resolve(undefined);
        });
      });
      socket.once("error", (error) => {
        if (socket.readyState === WebSocket.OPEN) return;
        record(step, { error: error.message.replace(/:\d+$/, "") });
        resolve(undefined);
      });
      socket.once("open", () => {
        record(step, { open: true, protocol: socket.protocol });
        const api = {
          messages,
          send: (message) =>
            socket.send(typeof message === "string" || Buffer.isBuffer(message) ? message : JSON.stringify(message)),
          request: async (requestId, method, params) => {
            api.send({ kind: "request", id: requestId, method, ...(params !== undefined && { params }) });
            return api.wait((message) => message.kind === "response" && message.id === requestId);
          },
          /** The first message, already here or still to come, that `matches`. */
          wait: async (matches, timeoutMs = ANSWER_MS) => {
            const end = Date.now() + timeoutMs;
            for (;;) {
              const found = messages.find(matches);
              if (found) return found;
              if (Date.now() > end) return undefined;
              await new Promise((ready) => {
                wake = ready;
                setTimeout(ready, 50);
              });
            }
          },
          /** Record what arrived so far under `name`, and forget it. */
          drain: (name) => record(name, messages.splice(0)),
          close: (code, reason) => socket.close(code, reason),
        };
        resolve(api);
      });
    });
  }
  return daemon;
}

/** JSON as a value, so a difference inside it has a path; anything else as the text it is. */
function readable(text) {
  try {
    const value = JSON.parse(text);
    // Text that JSON writes differently (spacing, escapes) must still show as a difference.
    return typeof value === "object" && value !== null && JSON.stringify(value) === text ? value : { text };
  } catch {
    return { text };
  }
}

/** Parameters for a step's name, cut short. */
function shown(params) {
  const text = JSON.stringify(params) ?? "";
  return text.length > 160 ? `${text.slice(0, 160)}…` : text;
}
