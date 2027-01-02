/** What asks a daemon for speed.mjs: requests that end at a deadline, and the events of runs. */
import { Agent, request } from "node:http";
import { createRequire } from "node:module";
import { setTimeout as sleep } from "node:timers/promises";

const WebSocket = createRequire(new URL("../../../packages/daemon/package.json", import.meta.url))("ws");

/** What may be asked twice. A daemon may have done anything else although its answer was lost. */
const READS = new Set(["hello", "runs.list", "runs.get", "runs.events", "config.get"]);

/**
 * Ask again for as long as the store is busy: it waits 100 ms for others and then refuses, with nothing done. All of
 * it ends at `until`, with nothing. `refused` is called for each refusal. An answer that was lost is not asked for again.
 */
export async function patiently(daemon, method, params, until, refused = () => {}) {
  while (performance.now() < until)
    try {
      return await daemon.call(method, params, until);
    } catch (error) {
      if (error.refusal !== "STORE_LOCK_TIMEOUT") throw error;
      refused();
      await sleep(10);
    }
  return undefined;
}

/** A client of the daemon at `hostname` and `port`, with at most `atOnce` connections for its requests. */
export function clientOf({ hostname, port, headers, atOnce }) {
  const agent = new Agent({ keepAlive: true, maxSockets: atOnce });

  /** Gives the answer's text, or nothing if there is none when `performance.now()` is `until`. After it, none is sent. */
  const call = (method, params, until) =>
    new Promise((answered, reject) => {
      if (performance.now() >= until) return answered(undefined);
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

  /**
   * Call `seen` with each notification of `methods`, about all runs, over a connection of its own. Gives what ends it,
   * or nothing if the daemon has not said by `until` that it will send them. Fails if it closes the connection first.
   */
  const watch = (methods, seen, until) =>
    new Promise((open, reject) => {
      const socket = new WebSocket(`ws://${hostname}:${port}/socket`, { headers });
      const timer = setTimeout(() => end(open), Math.max(0, until - performance.now()));
      /** It is not open and will not be. */
      const end = (settle, value) => {
        clearTimeout(timer);
        settle(value);
        socket.terminate();
      };
      socket.on("error", (error) => end(reject, error));
      socket.once("close", () => end(reject, new Error("the connection was closed before it was subscribed")));
      socket.on("message", (data) => {
        const { kind, ok, error, method, params } = JSON.parse(data);
        if (kind !== "response") return params && seen(method, params);
        if (!ok) return end(reject, new Error(error.message));
        clearTimeout(timer);
        open(({ cut } = {}) => (cut ? socket.terminate() : socket.close()));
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
    events: (seen, until) => watch(["event.appended"], (_, { event }) => seen(event), until),
    watch,
    close: () => agent.destroy(),
  };
}
