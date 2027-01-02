/** What asks a daemon for speed.mjs: requests that end at a deadline, and the events of runs. */
import { Agent, request } from "node:http";
import { createRequire } from "node:module";

const WebSocket = createRequire(new URL("../../../packages/daemon/package.json", import.meta.url))("ws");

/** What may be asked twice. A daemon may have done anything else although its answer was lost. */
const READS = new Set(["hello", "runs.list", "runs.get", "runs.events", "config.get"]);

/** A client of the daemon at `hostname` and `port`, with at most `atOnce` connections for its requests. */
export function clientOf({ hostname, port, headers, atOnce }) {
  const agent = new Agent({ keepAlive: true, maxSockets: atOnce });

  /** Gives the answer's text, or nothing if there is none when `performance.now()` is `until`. */
  const call = (method, params, until) =>
    new Promise((answered, reject) => {
      const body = JSON.stringify({ kind: "request", id: "1", method, params });
      // What is not a read goes out on a connection of its own, which no daemon closes for having been idle.
      const again = READS.has(method);
      let late = false;
      const sent = request(
        { hostname, port, method: "POST", path: "/rpc", headers, agent: again && agent },
        (answer) => {
          const chunks = [];
          answer.on("data", (chunk) => chunks.push(chunk));
          answer.once("error", reject);
          answer.once("end", () => {
            const text = Buffer.concat(chunks).toString("utf8");
            // Reading each answer would measure this client. A refusal is short.
            const { ok, error } = text.length < 10_000 ? JSON.parse(text) : { ok: true };
            if (ok) answered(text);
            else reject(Object.assign(new Error(`${method}: ${text}`), { refusal: error?.code }));
          });
        },
      );
      const timer = setTimeout(
        () => {
          late = true;
          answered(undefined);
          sent.destroy();
        },
        Math.max(0, until - performance.now()),
      );
      sent.once("close", () => clearTimeout(timer));
      // A daemon closes a connection that was idle for some seconds, perhaps just as this request goes out on it.
      sent.on("error", (error) =>
        again && sent.reusedSocket && error.code === "ECONNRESET" && !late
          ? call(method, params, until).then(answered, reject)
          : reject(error),
      );
      sent.end(body);
    });

  /** Call `seen` with each notification of `methods`, about all runs, over a connection of its own. Gives what ends it. */
  const watch = (methods, seen) =>
    new Promise((open, reject) => {
      const socket = new WebSocket(`ws://${hostname}:${port}/socket`, { headers });
      socket.on("error", reject);
      socket.on("message", (data) => {
        const { kind, ok, error, method, params } = JSON.parse(data);
        if (kind === "response")
          return ok
            ? open(({ cut } = {}) => (cut ? socket.terminate() : socket.close()))
            : reject(new Error(error.message));
        if (params) seen(method, params);
      });
      const subscribe = JSON.stringify({ kind: "request", id: "1", method: "subscribe", params: { methods } });
      socket.once("open", () => socket.send(subscribe));
    });

  return {
    call,
    async must(method, params, until) {
      const text = await call(method, params, until);
      if (text === undefined) throw new Error(`${method} was not answered in time`);
      return JSON.parse(text).result;
    },
    /** Call `seen` with each event of each run, as an app that shows the runs gets them. Gives what ends it. */
    events: (seen) => watch(["event.appended"], (_, { event }) => seen(event)),
    watch,
    close: () => agent.destroy(),
  };
}
