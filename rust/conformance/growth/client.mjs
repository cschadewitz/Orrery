/** What the loads of growth.mjs ask a daemon with: many connections at once, some of which behave badly. */
import { Agent, request } from "node:http";
import { createRequire } from "node:module";
import { connect as connectTcp } from "node:net";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = fileURLToPath(new URL("../../../", import.meta.url));
const WebSocket = createRequire(join(ROOT, "packages/daemon/package.json"))("ws");
const ANSWER_MS = 120_000;

export const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/** `count` pieces of work, `width` at a time. */
export async function together(count, width, work) {
  let next = 0;
  await Promise.all(
    Array.from({ length: width }, async () => {
      for (let i; (i = next++) < count;) await work(i);
    }),
  );
}

/** Ask until `done` gives something. */
export async function wait(what, done, timeoutMs = ANSWER_MS) {
  for (const end = Date.now() + timeoutMs; ; await pause(25)) {
    const found = await done();
    if (found) return found;
    if (Date.now() > end) throw new Error(`waited too long for ${what}`);
  }
}

/** A client of `daemon`, as compare/daemon.mjs gives it. Nothing is recorded, so that the script does not grow. */
export function clientOf({ url, token }) {
  const { hostname: host, port } = url;
  const agents = new Set();
  let id = 0;

  /** One request: its status and text, or why there is no answer. `leave(sent)` may hang up before one comes. */
  const send = ({ method = "POST", path = "/rpc", headers = {}, body, agent = false, leave }) =>
    new Promise((resolve) => {
      const sent = request({ host, port, method, path, headers, agent }, (answer) => {
        const chunks = [];
        answer.on("data", (chunk) => chunks.push(chunk));
        answer.once("error", (error) => resolve({ hungUp: error.code }));
        answer.once("end", () => resolve({ status: answer.statusCode, text: Buffer.concat(chunks).toString("utf8") }));
      });
      sent.setTimeout(ANSWER_MS, () => sent.destroy(new Error(`no answer to ${method} ${path}`)));
      sent.once("error", (error) => resolve({ hungUp: error.code ?? error.message }));
      if (leave) leave(sent);
      else sent.end(body);
    });
  const headers = { "content-type": "application/json", authorization: `Bearer ${token}` };
  const message = (method, params) => ({ kind: "request", id: ++id, method, ...(params !== undefined && { params }) });

  const client = {
    host,
    port: Number(port),
    headers,
    send,
    message,
    /** A method's answer, refused or not. */
    async call(method, params, options = {}) {
      const { status, text, hungUp } = await send({
        headers,
        body: JSON.stringify(message(method, params)),
        ...options,
      });
      if (hungUp) throw new Error(`${method}: ${hungUp}`);
      try {
        return JSON.parse(text);
      } catch {
        return { ok: false, status, text };
      }
    },
    /** A method's result. Many that write at once wait for one lock, and the daemon has some ask again. */
    async ask(method, params, options) {
      for (;;) {
        const answer = await client.call(method, params, options);
        if (answer.ok) return answer.result;
        if (answer.error?.code !== "STORE_LOCK_TIMEOUT")
          throw new Error(`${method} was refused: ${JSON.stringify(answer.error ?? answer)}`);
      }
    },
    /** `width` connections that stay open from one request to the next. */
    kept(width) {
      const agent = new Agent({ keepAlive: true, maxSockets: width });
      agents.add(agent);
      return {
        agent,
        close() {
          agent.destroy();
          agents.delete(agent);
        },
      };
    },
    /** A WebSocket that is open. `ask` waits for the answer; `seen` counts what is pushed. */
    socket: () =>
      new Promise((resolve, reject) => {
        const socket = new WebSocket(`ws://${url.host}/socket`, [], { headers: { authorization: `Bearer ${token}` } });
        const waiting = new Map();
        const opened = {
          socket,
          seen: 0,
          ask: (method, params) =>
            new Promise((answered, failed) => {
              const asked = message(method, params);
              waiting.set(asked.id, (answer) =>
                answer.ok ? answered(answer.result) : failed(new Error(`${method}: ${JSON.stringify(answer.error)}`)),
              );
              socket.send(JSON.stringify(asked));
            }),
          closed: new Promise((over) => socket.once("close", over)),
        };
        socket.on("message", (data) => {
          const { kind, id: answers, ...rest } = JSON.parse(data.toString());
          if (kind === "notification") opened.seen++;
          waiting.get(answers)?.(rest);
          waiting.delete(answers);
        });
        socket.once("open", () => resolve(opened));
        socket.on("error", reject);
      }),
    /** A TCP connection to write anything to. */
    raw: () =>
      new Promise((resolve, reject) => {
        const socket = connectTcp(Number(port), host, () => resolve(socket));
        socket.on("error", reject);
      }),
    close() {
      for (const agent of agents) agent.destroy();
    },
  };
  return client;
}
