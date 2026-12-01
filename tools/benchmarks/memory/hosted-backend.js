/**
 * The model gateway's backend for a hosted model (#1392, the second half of step 2 of the build
 * order in docs/performance/memory-benchmark/CREDENTIALS.md): it hands an agent's call to a
 * provider proxy's socket file and gives the gateway the answer. It holds no key and names no
 * host. The key, the host, what may be asked and what a run may spend are the proxy's
 * (provider-proxy.js); all this file knows of a provider is which of an agent's headers the
 * proxy takes and how an answer says what it used.
 *
 * **What is sent on.** The path the agent called, the body as the gateway parsed it, and those
 * of the agent's headers that are on the provider's list (`PROVIDERS.<id>.requestHeaders`).
 * Nothing else: the agent's `x-api-key` or `authorization` is its gateway token, and stays
 * here. A query string is not sent either; the gateway does not pass one on.
 *
 * **What comes back.** The proxy's answer, whole: its status and its body, or, for an answer
 * that is a stream, its events in their order. The gateway sends an answer when it has all of
 * it, so an agent that asked for a stream gets every event at once, at the end. A refusal of
 * the proxy's own (a model with no price, a call that does not fit under the ceiling, a proxy
 * that has stopped) comes back as it is, with its status, and the agent sees it as the
 * provider's error. An answer that is not what its content type says (a body that is not JSON,
 * a stream with an event that is not) is an error of this backend, which the gateway answers
 * with 502.
 *
 * **What is metered.** For the gateway's count of tokens, the usage a whole successful answer
 * reports, read as the proxy reads it: `input` is every token on the input side (plain, read
 * from a cache, written to one) and `output` the output. An answer that is not a success, or
 * not a whole one, or whose usage cannot be read, is given no usage. This is a count for the
 * report, made in the account that runs the agents; what a run cost is the proxy's to say.
 *
 * **What is counted.** `counts()` is how many calls this backend handed to the socket (`sent`)
 * and how many of them the proxy answered (`answered`). A proxy counts every call that reaches
 * it as forwarded or as refused, and it can be reached only through its socket, so after a run
 * the two have to agree (`countProblems`): a call the proxy saw and this backend did not make
 * came from somewhere else.
 */
import { once } from "node:events";
import { request } from "node:http";

import { PROVIDERS } from "./provider-proxy.js";

const MAX_ANSWER_BYTES = 64 * 1024 * 1024;

/**
 * The events of a server-sent stream, as `[{ event, data }]` with `data` parsed. An event with
 * no name gets its data's `type`. Comment lines and events with no data are left out.
 */
export function eventsOf(text) {
  const events = [];
  for (const block of text.split(/\r?\n\r?\n/)) {
    let name = null;
    const data = [];
    for (const line of block.split(/\r?\n/)) {
      if (line.startsWith("event:")) name = line.slice(6).trim();
      else if (line.startsWith("data:")) data.push(line.slice(5).replace(/^ /, ""));
    }
    if (data.length === 0) continue;
    let parsed;
    try {
      parsed = JSON.parse(data.join("\n"));
    } catch {
      throw new Error("the stream has an event whose data is not JSON");
    }
    events.push({ event: name ?? String(parsed?.type ?? "message"), data: parsed });
  }
  return events;
}

/** The gateway's token counts for a usage the proxy's reader could read, or undefined. */
function metered(rules, usage) {
  const { tokens } = rules.usage(usage);
  if (!tokens) return undefined;
  return { input: tokens.input + tokens.cacheRead + tokens.cacheWrite5m + tokens.cacheWrite1h, output: tokens.output };
}

/** The model a whole answer names, and what it used: `{ model, usage }`, each possibly undefined. */
function read(rules, answer) {
  if (answer.events) {
    const whole = rules.whole.stream();
    let usage;
    let model;
    for (const { data } of answer.events) {
      whole.see(data);
      usage = rules.eventUsage(usage, data);
      model ??= rules.answeredBy ? rules.answeredBy.event(data) : data?.response?.model;
    }
    return { model, usage: whole.lacks() === null ? metered(rules, usage) : undefined };
  }
  const model = rules.answeredBy ? rules.answeredBy.body(answer.body) : answer.body?.model;
  return {
    model,
    usage: rules.whole.body(answer.body) === null ? metered(rules, rules.bodyUsage(answer.body)) : undefined,
  };
}

/**
 * A backend for the agents of one provider. `socketPath` is the socket file of that provider's
 * proxy. Returns `{ name, handle, counts }`.
 */
export function hostedBackend({ provider, socketPath }) {
  const rules = Object.hasOwn(PROVIDERS, provider) ? PROVIDERS[provider] : null;
  if (!rules) throw new Error(`no provider ${JSON.stringify(provider)}`);
  if (typeof socketPath !== "string" || !socketPath.startsWith("/"))
    throw new Error("the proxy's socket file needs an absolute path");
  const counted = { sent: 0, answered: 0 };

  return {
    name: `hosted ${provider}`,
    async handle({ path, headers, body }) {
      const sent = JSON.stringify(body);
      const forward = { "content-type": "application/json", "content-length": Buffer.byteLength(sent) };
      for (const name of rules.requestHeaders)
        if (name !== "content-type" && typeof headers?.[name] === "string") forward[name] = headers[name];
      // A connection of its own for every call, so that no answer is read from another call's.
      const call = request({ socketPath, path, method: "POST", headers: forward, agent: false });
      counted.sent++;
      call.end(sent);
      let answer;
      try {
        [answer] = await once(call, "response");
      } catch (error) {
        throw new Error(`the ${provider} proxy could not be reached on its socket (${error.code ?? "no answer"})`, {
          cause: error,
        });
      }
      counted.answered++;
      const chunks = [];
      let bytes = 0;
      for await (const chunk of answer) {
        bytes += chunk.length;
        if (bytes > MAX_ANSWER_BYTES) {
          answer.destroy();
          throw new Error(`the ${provider} proxy's answer is larger than this backend reads`);
        }
        chunks.push(chunk);
      }
      const text = Buffer.concat(chunks).toString("utf8");
      const status = answer.statusCode;
      const given = {};
      if (String(answer.headers["content-type"] ?? "").startsWith("text/event-stream")) given.events = eventsOf(text);
      else {
        try {
          given.body = JSON.parse(text);
        } catch {
          throw new Error(`the ${provider} proxy's answer (status ${status}) is not JSON`);
        }
      }
      if (status !== 200) return { status, ...given };
      const { model, usage } = read(rules, given);
      return { status, ...given, ...(typeof model === "string" ? { model } : {}), ...(usage ? { usage } : {}) };
    },
    /** How many calls were handed to the socket, and how many of them the proxy answered. */
    counts: () => ({ ...counted }),
  };
}

/**
 * What does not agree between a proxy's own counts (`state()`, or its state file) and the
 * counts of the backend that is the only one given its socket, as a list of sentences. Every
 * call a proxy answers it has counted once, as forwarded or as refused for a reason.
 */
export function countProblems({ proxy, backend }) {
  const refused = Object.values(proxy.refused ?? {}).reduce((sum, n) => sum + n, 0);
  const seen = proxy.forwarded + refused;
  const problems = [];
  if (backend.sent !== backend.answered)
    problems.push(
      `${backend.sent - backend.answered} of the ${backend.sent} calls handed to the ${proxy.provider} proxy got no answer`,
    );
  if (seen !== backend.answered)
    problems.push(
      `the ${proxy.provider} proxy counted ${seen} calls (${proxy.forwarded} forwarded, ${refused} refused) and the gateway's backend ${backend.answered}`,
    );
  return problems;
}
