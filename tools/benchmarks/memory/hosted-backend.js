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
 * **What a call is said to be for.** A backend that is given a run (`run`, the run's key)
 * names, with every call it hands over, the run and the benchmark request the call was made
 * in, as the gateway attributes it: a mark (`markOf`), in the header the proxy reads it from
 * and sends nowhere (`MARK_HEADER`). A call made while no request was running names the run
 * alone. The agent chooses none of it: its own header of that name is not sent on, like every
 * header that is not on the provider's list. The proxy keeps what the calls of each mark cost
 * by its own measure, so that what a run's requests cost can be read from the proxy's file and
 * not only from the harness's readings of a running total. A backend that is given no run
 * names nothing.
 *
 * The request a call is marked with is the one that was running when the call arrived at the
 * gateway, read once, before any of its body (gateway.js): a call whose body or whose answer
 * comes when the next request is running keeps the mark of the one it arrived in. That is
 * when a call arrived, and no proof of what caused it. A call that an agent makes for one
 * request's work and that first arrives after that request has ended is marked with what is
 * running then: the next request, or the run alone.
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
 * **How long a call may take.** A call is given two limits of its own, both counted on this
 * side of the socket: `answerTimeoutMs` from the moment it is handed to the socket until the
 * proxy's answer begins (its status line and headers), and `bodyTimeoutMs` from there until the
 * answer has arrived whole. The first also covers the time a call waits in the proxy for room
 * under the ceiling. Both defaults are longer than the proxy waits for a silent provider
 * (`UPSTREAM_IDLE_MS`), so that where the provider is the one that is silent, the proxy says so
 * first. A call can also be cancelled: `handle` takes a `signal`, which the gateway aborts when
 * the agent that made the call is gone or the gateway closes.
 *
 * **What a call that fails here does.** A call that is not reached, not answered in time, cut
 * off before its end, larger than this backend reads, or cancelled is a failure of the
 * transport: this backend closes its own connection, throws an error that says which of those
 * it was, and the gateway answers the agent 502. It is not made again. Nothing here says
 * anything to the proxy about it: a proxy that has forwarded the call goes on reading the
 * provider's answer and settles what it reserved by its own rules, whether its caller is there
 * or not.
 *
 * **What is counted.** `counts()` is how many calls this backend handed to the socket (`sent`),
 * how many of them the proxy began to answer (`started`), and how many of those answers arrived
 * whole (`complete`). A proxy counts every call it reads, as forwarded or as refused, before it
 * answers it, and it can be reached only through its socket. So after a run every call handed
 * over has to have an answer that arrived whole, and the proxy has to have counted that many
 * (`countProblems`): a call without an answer and an answer that broke off are each named, and
 * a call the proxy counted and this backend did not make came from somewhere else.
 */
import { once } from "node:events";
import { request } from "node:http";

import { MARK_HEADER, PROVIDERS, UPSTREAM_IDLE_MS, isMark } from "./provider-proxy.js";

const MAX_ANSWER_BYTES = 64 * 1024 * 1024;
/** The longest wait a timer holds; a longer one would end at once. */
const MAX_TIMER_MS = 2 ** 31 - 1;
/** How long a call waits for the proxy's answer to begin, unless the backend is given another limit. */
export const ANSWER_TIMEOUT_MS = UPSTREAM_IDLE_MS + 5 * 60 * 1000;
/** How long an answer that has begun may take to arrive whole, unless the backend is given another limit. */
export const BODY_TIMEOUT_MS = UPSTREAM_IDLE_MS + 15 * 60 * 1000;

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
 * What a call is marked as for a proxy: the run it was made in, by the run's key (`{ task,
 * configuration, arm, seed }`), and the id of the request it was made in, or the run alone
 * where `request` is null. Every part is a lower-case id or a whole number, so the parts are
 * read back from a mark without doubt.
 */
export const markOf = ({ task, configuration, arm, seed }, request = null) =>
  [task, configuration, arm, String(seed), ...(request === null ? [] : [request])].join("/");

/**
 * A backend for the agents of one provider. `socketPath` is the socket file of that provider's
 * proxy; `answerTimeoutMs` and `bodyTimeoutMs` are the two limits of a call, in milliseconds.
 * `run`, where given, is `{ key, requests }`: the key of the run the calls are made in and the
 * ids of its requests in their order, by which each call is marked. Returns `{ name, handle,
 * counts }`.
 */
export function hostedBackend({
  provider,
  socketPath,
  run = null,
  answerTimeoutMs = ANSWER_TIMEOUT_MS,
  bodyTimeoutMs = BODY_TIMEOUT_MS,
}) {
  const rules = Object.hasOwn(PROVIDERS, provider) ? PROVIDERS[provider] : null;
  if (!rules) throw new Error(`no provider ${JSON.stringify(provider)}`);
  if (typeof socketPath !== "string" || !socketPath.startsWith("/"))
    throw new Error("the proxy's socket file needs an absolute path");
  for (const [name, limit] of Object.entries({ answerTimeoutMs, bodyTimeoutMs }))
    if (!Number.isInteger(limit) || limit <= 0 || limit > MAX_TIMER_MS)
      throw new Error(`${name} needs a positive whole number of milliseconds that a timer can hold`);
  // What a call is marked as, by the index of the request it was made in. Each part is one
  // name and each mark is a mark, or this is no backend: a part with a `/` in it would be read
  // back as two, and a call that the proxy refuses for its mark is not what a run is for.
  const ofRun = run === null ? null : markOf(run.key);
  const ofRequest = run === null ? [] : run.requests.map((id) => markOf(run.key, id));
  if (run !== null) {
    const { task, configuration, arm, seed } = run.key;
    const named = [task, configuration, arm, ...run.requests].every((part) => isMark(part) && !part.includes("/"));
    if (!named || !Number.isSafeInteger(seed) || ![ofRun, ...ofRequest].every(isMark))
      throw new Error("the run's key and requests do not make a mark each");
  }
  const counted = { sent: 0, started: 0, complete: 0 };

  return {
    name: `hosted ${provider}`,
    async handle({ path, headers, body, signal, requestIndex = -1 }) {
      if (signal?.aborted) throw new Error(`a call was cancelled before it was handed to the ${provider} proxy`);
      const sent = JSON.stringify(body);
      const forward = { "content-type": "application/json", "content-length": Buffer.byteLength(sent) };
      for (const name of rules.requestHeaders)
        if (name !== "content-type" && typeof headers?.[name] === "string") forward[name] = headers[name];
      if (ofRun !== null) forward[MARK_HEADER] = ofRequest[requestIndex] ?? ofRun;
      // A connection of its own for every call, so that no answer is read from another call's.
      const call = request({ socketPath, path, method: "POST", headers: forward, agent: false });
      // What this backend ends a call for is said where the call is awaited; nothing is left to throw here.
      call.on("error", () => {});
      let answer;
      /** Why this backend itself ended the call: "late", "cancelled" or "large". */
      let ended = null;
      const end = (why) => {
        if (ended !== null) return;
        ended = why;
        const gone = new Error(why);
        answer?.destroy(gone);
        call.destroy(gone);
      };
      const cancel = () => end("cancelled");
      signal?.addEventListener("abort", cancel, { once: true });
      let limit = setTimeout(() => end("late"), answerTimeoutMs);
      try {
        counted.sent++;
        call.end(sent);
        try {
          [answer] = await once(call, "response");
        } catch (error) {
          if (ended === "late")
            throw new Error(`the ${provider} proxy did not begin an answer within ${answerTimeoutMs} ms`, {
              cause: error,
            });
          if (ended === "cancelled")
            throw new Error(`a call to the ${provider} proxy was cancelled before its answer began`, { cause: error });
          throw new Error(`the ${provider} proxy could not be reached on its socket (${error.code ?? "no answer"})`, {
            cause: error,
          });
        }
        counted.started++;
        clearTimeout(limit);
        limit = setTimeout(() => end("late"), bodyTimeoutMs);
        const chunks = [];
        let bytes = 0;
        try {
          for await (const chunk of answer) {
            bytes += chunk.length;
            if (bytes > MAX_ANSWER_BYTES) end("large");
            else chunks.push(chunk);
          }
          if (ended !== null || !answer.complete) throw new Error("the answer ended before its end");
        } catch (error) {
          if (ended === "late")
            throw new Error(`the ${provider} proxy's answer had not arrived whole within ${bodyTimeoutMs} ms`, {
              cause: error,
            });
          if (ended === "cancelled")
            throw new Error(`a call to the ${provider} proxy was cancelled before its answer had arrived whole`, {
              cause: error,
            });
          if (ended === "large")
            throw new Error(`the ${provider} proxy's answer is larger than this backend reads`, { cause: error });
          throw new Error(`the ${provider} proxy's answer broke off before its end`, { cause: error });
        }
        counted.complete++;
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
      } finally {
        clearTimeout(limit);
        signal?.removeEventListener("abort", cancel);
      }
    },
    /**
     * How many calls were handed to the socket, how many of them the proxy began to answer, and
     * how many of those answers arrived whole.
     */
    counts: () => ({ ...counted }),
  };
}

/**
 * What does not agree between a proxy's own counts (`state()`, or its state file) and the
 * counts of the backend that is the only one given its socket, as a list of sentences. A proxy
 * counts a call once, as forwarded or as refused for a reason, before it answers it. So it has
 * counted every call it began to answer and no more calls than it was handed; where every call
 * handed over was answered, those are one number.
 */
export function countProblems({ proxy, backend }) {
  const refused = Object.values(proxy.refused ?? {}).reduce((sum, n) => sum + n, 0);
  const seen = proxy.forwarded + refused;
  const problems = [];
  if (backend.sent !== backend.started)
    problems.push(
      `${backend.sent - backend.started} of the ${backend.sent} calls handed to the ${proxy.provider} proxy got no answer`,
    );
  if (backend.started !== backend.complete)
    problems.push(
      `${backend.started - backend.complete} of the ${backend.started} answers the ${proxy.provider} proxy began did not arrive whole`,
    );
  if (seen < backend.started || seen > backend.sent)
    problems.push(
      `the ${proxy.provider} proxy counted ${seen} calls (${proxy.forwarded} forwarded, ${refused} refused) and the gateway's backend handed it ${backend.sent}, of which ${backend.started} were answered`,
    );
  return problems;
}
