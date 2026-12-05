/**
 * The memory benchmark's model gateway (#1388): the one place every model call of a run passes
 * through, so tokens and calls are counted the same way for every agent and every arm.
 *
 * Each agent of a run is given its own base URL, `http://127.0.0.1:<port>/agent/<agentId>`, and
 * a token of its own that opens that route and no other. The gateway checks the token against
 * the route, hands the call to that agent's backend and records what the answer cost against
 * the benchmark request that is running (`setRequest`). So a call is attributed to the route
 * whose token it carried. Orrery records no token usage itself, and agents report theirs in
 * different ways or not at all; the model's own usage figures, read here, are the one measure
 * they share.
 *
 * **Which request a call is counted against.** The one that was running when the call arrived
 * here: when its request line and headers had been read, before any of its body. That is
 * read once and kept for the call, so a call whose body is still arriving when the next
 * request begins, or whose answer comes after it, stays the earlier request's: in the counts
 * here, in what the leak detector is shown, and in what a backend is told (`requestIndex`),
 * which is what a hosted backend marks the call with for the provider's proxy. It says when a
 * call arrived, and is no proof of what caused it: a call that an agent makes for one
 * request's work and that first arrives here after that request has ended is counted against
 * whatever is running then, the next request or none.
 *
 * **What the tokens are, and are not.** They keep the routes apart for callers that hold only
 * their own token: a call cannot land on another agent's backend by mistake, and a caller with
 * no token gets nothing. They are not a boundary between the agents of a run. Every agent's
 * token is in the run's Orrery config, and the agents, the daemon and the harness are processes of
 * one account, so an agent that goes looking can read another's. Nothing here should be given a
 * secret on the strength of these tokens.
 *
 * Each agent has a backend, `{ name, handle({ agentId, requestIndex, path, headers, body, signal }) }`
 * returning `{ status, body, model?, usage?: { input, output } }`, or, for an agent that reads
 * its answers as a stream, `{ status, events: [{ event, data }], model?, usage? }`, which is sent
 * as server-sent events in that order. `signal` is aborted when the caller's connection is gone
 * before its answer was sent, which is also what closing the gateway does to every call that is
 * still open; a backend that waits on something else gives the wait up then. This file ships none, and none of the ones there are
 * holds a credential: the stand-in model and its two faces for real agents (stand-in/), and
 * the backend for a hosted model (hosted-backend.js), which hands a call to a provider proxy's
 * socket file. The key is the proxy's, in another process. A run is given a proxy's socket by
 * the harness's `proxies` option (`run.js --proxy`); nothing starts a proxy for a run yet
 * (#1392, docs/performance/memory-benchmark/CREDENTIALS.md).
 *
 * `observe`, when given, is shown the text of every call's request (`prompt`) and of its answer
 * (`output`) as `observe({ requestIndex, agentId, place, text })`: the leak detector's view of
 * what reached a model and what came back (leaks.js, #1389). Nothing is kept here.
 *
 * It listens on loopback only, and refuses any call that does not carry the token of the route
 * it is made on, with the same answer whether the route exists or not.
 */
import { randomBytes, timingSafeEqual } from "node:crypto";
import { once } from "node:events";
import { createServer } from "node:http";

const MAX_BODY_BYTES = 32 * 1024 * 1024;

function sameToken(given, expected) {
  const a = Buffer.from(String(given ?? ""));
  const b = Buffer.from(expected);
  return a.length === b.length && timingSafeEqual(a, b);
}

/** Start a gateway over `backends` (`{ <agentId>: backend }`). `close()` stops it; `calls` is every call it answered. */
export async function startGateway({ backends, observe = () => {} }) {
  /** One token per agent route. An agent is given its own and never sees another's. */
  const tokens = new Map(Object.keys(backends).map((agentId) => [agentId, randomBytes(24).toString("hex")]));
  /** One entry per answered call: `{ agentId, requestIndex, model, input, output, status }`. */
  const calls = [];
  let requestIndex = -1;

  const server = createServer((req, res) => {
    const send = (status, body) => {
      const text = JSON.stringify(body);
      res.writeHead(status, { "content-type": "application/json", "content-length": Buffer.byteLength(text) });
      res.end(text);
    };
    const stream = (status, events) => {
      res.writeHead(status, { "content-type": "text/event-stream", "cache-control": "no-cache" });
      for (const { event, data } of events) res.write(`event: ${event}\ndata: ${JSON.stringify(data)}\n\n`);
      res.end();
    };
    const refuse = (status, message) => send(status, { type: "error", error: { type: "gateway", message } });
    const match = /^\/agent\/([A-Za-z0-9._-]+)(\/[^?]*)(?:\?.*)?$/.exec(req.url ?? "");
    const given = req.headers["x-api-key"] ?? /^Bearer (.+)$/.exec(req.headers.authorization ?? "")?.[1];
    // The token is the route's own. A route nobody has, and a token for another agent's route,
    // get the same refusal, so a wrong caller learns nothing about which agents exist.
    const expected = match ? tokens.get(match[1]) : undefined;
    if (expected === undefined || !sameToken(given, expected))
      return refuse(401, "missing or wrong gateway token for this route");
    const backend = backends[match[1]];
    if (req.method !== "POST") return refuse(404, "not a gateway route");
    // The request that is running as the call arrives, before any of its body is read. What
    // is running when the body has arrived, or when the answer has, may be another.
    const at = requestIndex;
    const chunks = [];
    let size = 0;
    req.on("data", (chunk) => {
      size += chunk.length;
      if (size > MAX_BODY_BYTES) req.destroy();
      else chunks.push(chunk);
    });
    req.on("end", () => {
      void (async () => {
        const sent = Buffer.concat(chunks).toString("utf8");
        let body;
        try {
          body = JSON.parse(sent);
        } catch {
          return refuse(400, "the body is not JSON");
        }
        const agentId = match[1];
        observe({ requestIndex: at, agentId, place: "prompt", text: sent });
        const gone = new AbortController();
        const left = () => {
          if (!res.writableFinished) gone.abort();
        };
        res.on("close", left);
        if (res.destroyed) left();
        try {
          const answer = await backend.handle({
            agentId,
            requestIndex: at,
            path: match[2],
            headers: req.headers,
            body,
            signal: gone.signal,
          });
          calls.push({
            agentId,
            requestIndex: at,
            status: answer.status,
            model: answer.model ?? null,
            input: answer.usage?.input ?? 0,
            output: answer.usage?.output ?? 0,
          });
          observe({ requestIndex: at, agentId, place: "output", text: JSON.stringify(answer.events ?? answer.body) });
          if (answer.events) stream(answer.status, answer.events);
          else send(answer.status, answer.body);
        } catch (error) {
          calls.push({ agentId, requestIndex: at, status: 502, model: null, input: 0, output: 0 });
          if (!res.destroyed) refuse(502, `the ${backend.name} backend failed: ${error.message}`);
        }
      })();
    });
  });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  const { port } = server.address();

  return {
    /** The token that opens `agentId`'s route, and only that route. */
    tokenFor(agentId) {
      const token = tokens.get(agentId);
      if (token === undefined) throw new Error(`the gateway has no route for agent ${agentId}`);
      return token;
    },
    calls,
    /** The base URL to give `agentId`. */
    urlFor: (agentId) => `http://127.0.0.1:${port}/agent/${agentId}`,
    /** Calls from now on are counted against this benchmark request (its index in the task). */
    setRequest(index) {
      requestIndex = index;
    },
    /** Totals of the answered calls of one benchmark request. */
    usage(index) {
      const mine = calls.filter((call) => call.requestIndex === index && call.status === 200);
      return {
        modelCalls: mine.length,
        tokens: { input: mine.reduce((n, c) => n + c.input, 0), output: mine.reduce((n, c) => n + c.output, 0) },
      };
    },
    /** The distinct model ids that answered `agentId`, in first-seen order. */
    modelsOf: (agentId) => [...new Set(calls.filter((c) => c.agentId === agentId && c.model).map((c) => c.model))],
    async close() {
      server.closeAllConnections();
      server.close();
      await once(server, "close").catch(() => undefined);
    },
  };
}
