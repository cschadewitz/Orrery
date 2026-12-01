/**
 * The memory benchmark's model gateway (#1388): the one place every model call of a run passes
 * through, so tokens and calls are counted the same way for every agent and every arm.
 *
 * Each agent of a run is given its own base URL, `http://127.0.0.1:<port>/agent/<agentId>`, and
 * a token of its own that opens that route and no other. The gateway checks the token against
 * the route, hands the call to that agent's backend and records what the answer cost against
 * the benchmark request that is running (`setRequest`). So a call is attributed to the agent
 * whose credential made it, and one agent cannot spend, or read through, another's backend. ORCA records no
 * token usage itself, and agents report theirs in different ways or not at all; the model's own
 * usage figures, read here, are the one measure they share.
 *
 * Each agent has a backend, `{ name, handle({ agentId, requestIndex, path, headers, body }) }`
 * returning `{ status, body, model?, usage?: { input, output } }`. This file ships none: the
 * stand-in model (stand-in/model.js) is the deterministic one, and the backends that forward to a
 * hosted model arrive with the real agents (#1390). A forwarding backend is where a provider key
 * is held, so no agent process is ever given one.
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
export async function startGateway({ backends }) {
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
    const chunks = [];
    let size = 0;
    req.on("data", (chunk) => {
      size += chunk.length;
      if (size > MAX_BODY_BYTES) req.destroy();
      else chunks.push(chunk);
    });
    req.on("end", () => {
      void (async () => {
        let body;
        try {
          body = JSON.parse(Buffer.concat(chunks).toString("utf8"));
        } catch {
          return refuse(400, "the body is not JSON");
        }
        const agentId = match[1];
        const at = requestIndex;
        try {
          const answer = await backend.handle({
            agentId,
            requestIndex: at,
            path: match[2],
            headers: req.headers,
            body,
          });
          calls.push({
            agentId,
            requestIndex: at,
            status: answer.status,
            model: answer.model ?? null,
            input: answer.usage?.input ?? 0,
            output: answer.usage?.output ?? 0,
          });
          send(answer.status, answer.body);
        } catch (error) {
          calls.push({ agentId, requestIndex: at, status: 502, model: null, input: 0, output: 0 });
          refuse(502, `the ${backend.name} backend failed: ${error.message}`);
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
