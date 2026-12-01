/**
 * The memory benchmark's provider proxy (#1392): the one process of a scheduled run that holds
 * a provider's key. docs/performance/memory-benchmark/CREDENTIALS.md says why it exists and
 * what is claimed about it; this file is the narrow door and the spend bound.
 *
 * One proxy serves one provider. It listens on a socket file, in a directory only its own
 * account can open, and forwards a fixed list of `POST` paths to one fixed host, adding the
 * key. A caller chooses none of: the host, the key, the header the key travels in. Everything
 * else is answered here and never reaches the provider:
 *
 * - another method, path or query string (404);
 * - a body that is not JSON, or names no model, or caps its output with something that is
 *   not a count (400);
 * - a model with no entry in the price file (400): a call that cannot be priced and bounded is
 *   not made;
 * - a tool whose use the provider bills outside token usage, such as a hosted web search
 *   (400): only the tool types in `PROVIDERS.<id>.tools` pass;
 * - a speed, a service tier or a place of inference other than the standard one (400). The
 *   proxy writes the standard tier, and for Anthropic the standard place (`inference_geo:
 *   "global"`), into every billed call itself, so that no call is served at a dearer rate
 *   because of what a caller left open or a workspace has as its default;
 * - a call that lets another model answer (`fallbacks`, 400): that model's prices and limits
 *   are not the ones the call was reserved at;
 * - a call whose worst case does not fit under the run's ceiling, or any call once the proxy
 *   has stopped (403).
 *
 * **The spend bound.** Before a billed call is forwarded, its worst case is reserved: the
 * model's input limit at its dearest input-side price plus its output limit (or the call's own
 * cap, if smaller) at its dearest output price. A call is forwarded only when spend so far,
 * every reservation outstanding and its own worst case are together at most the ceiling. One
 * that does not fit waits, in the order of arrival, while other reservations are outstanding,
 * and is refused once none is. When the answer has been read to its end, the usage the
 * provider reports in it (the body, or the stream's events) is priced in whole millionths of a
 * dollar, rounded up, and replaces the reservation. The proxy reads an answer to its end even
 * when the caller has gone, because the provider bills what it generated and not what was read.
 * An answer that is not a success is taken as not billed.
 *
 * **Stopping.** The proxy stops forwarding, for good, when it can no longer say what the run
 * cost, and the call's whole reservation is then kept as spend: a successful answer with no
 * usage in it, usage it has no price for (a cache write with no cache price, a tier other than
 * standard, inference in a place that is not the standard one, a hosted tool's count, more
 * than the one round of sampling it knows how to read), an answer from another model than the
 * one that was asked for, an answer that broke off, a call that was sent and never answered,
 * or usage that cost more than the reservation, which means a pinned limit or price is not the
 * provider's. `state().stopped` says why.
 *
 * It keeps counts and totals (`state()`), and writes them to `stateFile` after every call when
 * given one. It never logs or stores a header or a body, and nothing it writes holds the key.
 * It has no token of its own: one would have to be held in the account it is meant to keep
 * out. Its count of forwarded calls is compared with the gateway's instead.
 */
import { once } from "node:events";
import { chmodSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { createServer, request as httpRequest } from "node:http";
import { request as httpsRequest } from "node:https";
import { dirname } from "node:path";
import { fileURLToPath } from "node:url";

const MAX_BODY_BYTES = 32 * 1024 * 1024;
const UPSTREAM_IDLE_MS = 15 * 60 * 1000;

/** The price fields of a model, in whole millionths of a dollar per million tokens. */
const PRICE_FIELDS = ["input", "output", "cacheRead", "cacheWrite5m", "cacheWrite1h"];
const REQUIRED_PRICE_FIELDS = ["input", "output"];
/** What the provider enforces for a model: the most tokens a request and an answer may hold. */
const LIMIT_FIELDS = ["maxInputTokens", "maxOutputTokens"];

const count = (value) => (Number.isInteger(value) && value >= 0 ? value : null);

/**
 * What one answer cost in tokens, from an Anthropic Messages answer's `usage` (a body's, or a
 * stream's `message_start` overlaid with its `message_delta`s). `input_tokens` is the uncached
 * remainder there. A cache write without its 5-minute and 1-hour split is counted as 1-hour,
 * the dearer one. Returns `{ tokens }`, or `{ unpriced: reason }`.
 */
function anthropicUsage(usage) {
  if (usage === null || typeof usage !== "object") return { unpriced: "the answer carried no usage" };
  const input = count(usage.input_tokens);
  const output = count(usage.output_tokens);
  if (input === null || output === null) return { unpriced: "the answer's usage has no token counts" };
  for (const [field, standard] of [
    ["speed", "standard"],
    ["service_tier", "standard"],
    ["inference_geo", "global"],
  ])
    if (usage[field] !== undefined && usage[field] !== null && usage[field] !== standard)
      return { unpriced: `the answer was served at ${field} ${JSON.stringify(usage[field])}` };
  // An answer can be more than one round of sampling (a summary written on the server, a
  // second model). How the rounds add up to what is billed is not pinned here, so only an
  // answer that is one round of its own is priced.
  if (usage.iterations !== undefined && usage.iterations !== null) {
    const rounds = usage.iterations;
    if (!Array.isArray(rounds) || rounds.length !== 1 || rounds[0]?.type !== "message")
      return { unpriced: "the answer's usage has more than one round of sampling, or one of another kind" };
  }
  for (const [name, used] of Object.entries(usage.server_tool_use ?? {}))
    if (used) return { unpriced: `the answer used the hosted tool count ${name}` };
  const written = count(usage.cache_creation_input_tokens ?? 0);
  const split = usage.cache_creation;
  const fiveMinute = count(split?.ephemeral_5m_input_tokens ?? 0);
  const oneHour = count(split?.ephemeral_1h_input_tokens ?? 0);
  const read = count(usage.cache_read_input_tokens ?? 0);
  if (written === null || fiveMinute === null || oneHour === null || read === null)
    return { unpriced: "the answer's cache usage is not a count" };
  const hasSplit = split !== null && typeof split === "object";
  return {
    tokens: {
      input,
      output,
      cacheRead: read,
      cacheWrite5m: hasSplit ? fiveMinute : 0,
      cacheWrite1h: hasSplit ? Math.max(oneHour, written - fiveMinute) : written,
    },
  };
}

/**
 * The same for an OpenAI Responses answer's `usage`, where `input_tokens` includes the cached
 * ones. The tier the answer was served at is not in `usage` there; `PROVIDERS.openai` puts it in.
 */
function openaiUsage(usage) {
  if (usage === null || typeof usage !== "object") return { unpriced: "the answer carried no usage" };
  if (usage.service_tier !== undefined && usage.service_tier !== null && usage.service_tier !== "default")
    return { unpriced: `the answer was served at service_tier ${JSON.stringify(usage.service_tier)}` };
  const input = count(usage.input_tokens);
  const output = count(usage.output_tokens);
  const cached = count(usage.input_tokens_details?.cached_tokens ?? 0);
  if (input === null || output === null || cached === null || cached > input)
    return { unpriced: "the answer's usage has no token counts" };
  return { tokens: { input: input - cached, output, cacheRead: cached, cacheWrite5m: 0, cacheWrite1h: 0 } };
}

/**
 * What a proxy forwards for each provider, and how it reads the answer. `host` is the only
 * place a key is sent. `queries` are the query strings accepted on a path, exactly.
 */
export const PROVIDERS = {
  anthropic: {
    host: "https://api.anthropic.com",
    keyEnv: "ORCA_MEMORY_BENCH_ANTHROPIC_API_KEY",
    paths: { "/v1/messages": { billed: true }, "/v1/messages/count_tokens": { billed: false } },
    queries: ["", "?beta=true"],
    requestHeaders: ["content-type", "accept", "anthropic-version", "anthropic-beta"],
    keyHeaders: (key) => ({ "x-api-key": key }),
    /** Tools the agent runs itself: no `type`, or `custom`. Hosted tools are billed per use. */
    tools: [undefined, "custom"],
    /** The call's own cap on output tokens, and the tier every call is pinned to. */
    outputCap: "max_tokens",
    tier: { field: "service_tier", standard: "standard_only", same: ["auto"] },
    /** A faster, dearer way to be served, where a model has one. */
    speed: { field: "speed", standard: "standard" },
    /** Where the call is served. US-only inference is dearer, and a workspace can default to it. */
    place: { field: "inference_geo", standard: "global" },
    /** Fields that let another model answer the call. */
    otherModel: ["fallbacks"],
    /** The model an answer says it came from: in a body, and in a stream's first event. */
    answeredBy: {
      body: (body) => body?.model,
      event: (data) => (data?.type === "message_start" ? data.message?.model : undefined),
    },
    usage: anthropicUsage,
    /** The usage in a body, and in a stream's events so far (`seen` is carried between events). */
    bodyUsage: (body) => body?.usage,
    eventUsage: (seen, data) => {
      if (data?.type === "message_start") return { ...data.message?.usage };
      if (data?.type === "message_delta" && data.usage) return { ...seen, ...data.usage };
      return seen;
    },
  },
  openai: {
    host: "https://api.openai.com",
    keyEnv: "ORCA_MEMORY_BENCH_OPENAI_API_KEY",
    paths: { "/v1/responses": { billed: true } },
    queries: [""],
    requestHeaders: ["content-type", "accept", "openai-beta"],
    keyHeaders: (key) => ({ authorization: `Bearer ${key}` }),
    tools: ["function", "custom"],
    outputCap: "max_output_tokens",
    tier: { field: "service_tier", standard: "default", same: ["auto"] },
    speed: null,
    place: null,
    otherModel: [],
    // An answer there may name a dated version of the model that was asked for, so it is not compared.
    answeredBy: null,
    usage: openaiUsage,
    bodyUsage: (body) => body?.usage && { ...body.usage, service_tier: body.service_tier },
    eventUsage: (seen, data) =>
      data?.response?.usage ? { ...data.response.usage, service_tier: data.response.service_tier } : seen,
  },
};

/** The headers of a provider's answer that are passed back. */
const RESPONSE_HEADERS = ["content-type", "retry-after", "request-id", "x-request-id"];

/** What is wrong with a price file's content for one provider, as a list of sentences. */
export function priceProblems(prices) {
  if (prices === null || typeof prices !== "object" || Array.isArray(prices)) return ["the prices are not an object"];
  const problems = [];
  const check = (where, price, fields) => {
    for (const field of Object.keys(price))
      if (!fields.includes(field)) problems.push(`${where}.${field} is not a price field`);
    for (const field of PRICE_FIELDS) {
      if (price[field] === undefined && !REQUIRED_PRICE_FIELDS.includes(field)) continue;
      if (count(price[field]) === null)
        problems.push(`${where}.${field} must be whole millionths of a dollar per million tokens`);
    }
  };
  for (const [model, price] of Object.entries(prices)) {
    if (price === null || typeof price !== "object") {
      problems.push(`${model} has no prices`);
      continue;
    }
    check(model, price, [...PRICE_FIELDS, ...LIMIT_FIELDS, "above"]);
    for (const field of LIMIT_FIELDS)
      if (!(count(price[field]) > 0)) problems.push(`${model}.${field} must be a positive count of tokens`);
    if (price.above === undefined) continue;
    if (price.above === null || typeof price.above !== "object") problems.push(`${model}.above has no prices`);
    else {
      check(`${model}.above`, price.above, [...PRICE_FIELDS, "promptTokens"]);
      if (!(count(price.above.promptTokens) > 0)) problems.push(`${model}.above.promptTokens must be a positive count`);
    }
  }
  return problems;
}

/**
 * What `tokens` cost at `price`, in whole millionths of a dollar, rounded up; or null when a
 * kind of token was used that the price does not cover. `above`, when the model has one, is the
 * price of a call whose prompt (input and cache tokens together) is over `above.promptTokens`.
 */
export function costMicroUsd(price, tokens) {
  const prompt = tokens.input + tokens.cacheRead + tokens.cacheWrite5m + tokens.cacheWrite1h;
  const rates = price.above && prompt > price.above.promptTokens ? price.above : price;
  let total = 0;
  for (const field of PRICE_FIELDS) {
    if (!tokens[field]) continue;
    if (rates[field] === undefined) return null;
    total += tokens[field] * rates[field];
  }
  return Math.ceil(total / 1_000_000);
}

/**
 * The most a call to a model can be billed, in whole millionths of a dollar, rounded up: its
 * input limit at the dearest input-side price it has (plain input, a cache read, either cache
 * write, and the same for a long prompt) plus its output limit at its dearest output price.
 * `outputCap` is the call's own cap on output tokens, used when it is the smaller one.
 */
export function worstCaseMicroUsd(price, outputCap = null) {
  const rates = [price, ...(price.above ? [price.above] : [])];
  const dearest = (fields) => Math.max(...rates.flatMap((each) => fields.map((field) => each[field] ?? 0)));
  const output = outputCap === null ? price.maxOutputTokens : Math.min(outputCap, price.maxOutputTokens);
  const total =
    price.maxInputTokens * dearest(["input", "cacheRead", "cacheWrite5m", "cacheWrite1h"]) +
    output * dearest(["output"]);
  return Math.ceil(total / 1_000_000);
}

/** Reads server-sent events out of chunks: `feed(chunk)` calls `onData` with each event's parsed `data`. */
function eventReader(onData) {
  let pending = "";
  return (chunk) => {
    pending += chunk;
    for (;;) {
      const end = pending.search(/\r?\n\r?\n/);
      if (end < 0) return;
      const event = pending.slice(0, end);
      pending = pending.slice(end).replace(/^\r?\n\r?\n/, "");
      const data = event
        .split(/\r?\n/)
        .filter((line) => line.startsWith("data:"))
        .map((line) => line.slice(5).trimStart())
        .join("\n");
      if (!data) continue;
      try {
        onData(JSON.parse(data));
      } catch {
        // Not JSON (a keep-alive, "[DONE]"): nothing to read usage from.
      }
    }
  };
}

function refusal(res, status, type, message) {
  const text = JSON.stringify({ type: "error", error: { type, message } });
  res.writeHead(status, {
    "content-type": "application/json",
    "content-length": Buffer.byteLength(text),
    "x-orca-provider-proxy": type,
  });
  res.end(text);
}

async function bodyOf(req) {
  const chunks = [];
  let bytes = 0;
  for await (const chunk of req) {
    bytes += chunk.length;
    if (bytes > MAX_BODY_BYTES) return null;
    chunks.push(chunk);
  }
  return Buffer.concat(chunks);
}

/**
 * Start a proxy for `provider` (a key of `PROVIDERS`).
 *
 *   key              the provider's key. Held in this closure and sent only to the host.
 *   prices           `{ <model id>: { input, output, cacheRead?, cacheWrite5m?, cacheWrite1h?,
 *                    above?, maxInputTokens, maxOutputTokens } }`
 *   ceilingMicroUsd  the run's spend ceiling for this provider, in millionths of a dollar
 *   socketPath       the socket file to listen on. Its directory has to belong to this
 *                    account and be closed to every other (mode 700).
 *   stateFile        when given, `state()` is written there after every call (mode 600)
 *   host             only for tests and the boundary check: a stand-in for the provider's
 *                    host. It must be `http://127.0.0.1:<port>`; anything else is refused.
 *
 * Returns `{ socketPath, state(), close() }`.
 */
export async function startProviderProxy({
  provider,
  key,
  prices,
  ceilingMicroUsd,
  socketPath,
  stateFile = null,
  host = null,
}) {
  const rules = PROVIDERS[provider];
  if (!rules) throw new Error(`unknown provider ${JSON.stringify(provider)}`);
  if (typeof key !== "string" || key.length === 0) throw new Error(`the ${provider} proxy was given no key`);
  const problems = priceProblems(prices);
  if (problems.length) throw new Error(`the ${provider} prices: ${problems.join("; ")}`);
  if (count(ceilingMicroUsd) === null) throw new Error("the spend ceiling must be whole millionths of a dollar");
  if (host !== null && !/^http:\/\/127\.0\.0\.1:\d+$/.test(host))
    throw new Error("a stand-in host must be http://127.0.0.1:<port>");
  if (typeof socketPath !== "string" || !socketPath.startsWith("/"))
    throw new Error("the socket file needs an absolute path");
  const directory = statSync(dirname(socketPath));
  if (directory.uid !== process.getuid() || (directory.mode & 0o077) !== 0)
    throw new Error("the socket file's directory must belong to this account and be closed to every other (mode 700)");
  const upstream = new URL(host ?? rules.host);
  const send = upstream.protocol === "https:" ? httpsRequest : httpRequest;

  const totals = { forwarded: 0, answered: 0, refused: {}, spentMicroUsd: 0, reservedMicroUsd: 0, models: {} };
  let stopped = null;
  /** Billed calls that do not fit yet, in the order they came: `{ worst, go(reason | null) }`. */
  const waiting = [];

  const state = () => ({
    provider,
    ceilingMicroUsd,
    stopped,
    waiting: waiting.length,
    // A model whose single call can never fit under this ceiling is never called.
    neverFits: Object.keys(prices).filter((model) => worstCaseMicroUsd(prices[model]) > ceilingMicroUsd),
    ...structuredClone(totals),
  });
  const save = () => {
    if (stateFile) writeFileSync(stateFile, `${JSON.stringify(state(), null, 2)}\n`, { mode: 0o600 });
  };
  const refuse = (res, status, type, message) => {
    totals.refused[type] = (totals.refused[type] ?? 0) + 1;
    save();
    refusal(res, status, type, message);
  };
  const fits = (worst) => totals.spentMicroUsd + totals.reservedMicroUsd + worst <= ceilingMicroUsd;
  const whyStopped = () => ["stopped", `the ${provider} proxy has stopped forwarding: ${stopped}`];
  const whyNoRoom = () => [
    "spend-ceiling",
    `the call's worst case does not fit under the run's ${provider} spend ceiling`,
  ];

  /** Let the calls at the head of the line go, or refuse them, for as long as that can be decided. */
  function admitWaiting() {
    while (waiting.length) {
      const [next] = waiting;
      if (stopped) next.go(whyStopped());
      else if (fits(next.worst)) {
        totals.reservedMicroUsd += next.worst;
        next.go(null);
      } else if (totals.reservedMicroUsd === 0) next.go(whyNoRoom());
      else return;
      waiting.shift();
    }
  }
  /** Reserve `worst` for a call. Resolves to null once reserved, or to why it is refused. */
  function reserve(worst) {
    return new Promise((go) => {
      waiting.push({ worst, go });
      admitWaiting();
    });
  }
  /** Replace a call's reservation with what it cost, and let the next calls try. */
  function settleReservation(worst, spent) {
    totals.reservedMicroUsd -= worst;
    totals.spentMicroUsd += spent;
    admitWaiting();
  }

  /**
   * Forward one call and settle when the provider's answer has been read to its end. `worst` is
   * what is reserved for it, or null for a path that is not billed.
   */
  function forward({ path, worst, model, headers, body, res }) {
    return new Promise((settle) => {
      const billed = worst !== null;
      totals.forwarded++;
      const perModel = (totals.models[model] ??= { calls: 0, costMicroUsd: 0, tokens: {} });
      perModel.calls++;
      let callerGone = false;
      res.on("close", () => (callerGone = true));
      let done = false;
      /** The call is over. `cost` is what it cost, or null with the reason it cannot be said. */
      const finish = (cost, unknown = null) => {
        if (done) return;
        done = true;
        if (billed) {
          if (cost === null) stopped ??= unknown;
          else if (cost > worst) stopped ??= `model ${model} was billed more than its pinned limits and prices allow`;
          settleReservation(worst, cost === null ? worst : cost);
          if (cost !== null) perModel.costMicroUsd += cost;
        }
        settle();
      };

      let sent = false;
      const up = send(
        upstream,
        { method: "POST", path, headers: { ...headers, "content-length": body.length } },
        (answer) => {
          const ok = answer.statusCode >= 200 && answer.statusCode < 300;
          const passed = {};
          for (const name of RESPONSE_HEADERS)
            if (answer.headers[name] !== undefined) passed[name] = answer.headers[name];
          res.writeHead(answer.statusCode, passed);

          const stream = String(answer.headers["content-type"] ?? "").includes("text/event-stream");
          let seen;
          let answeredBy;
          let text = "";
          const read = stream
            ? eventReader((data) => {
                seen = rules.eventUsage(seen, data);
                answeredBy ??= rules.answeredBy?.event(data);
              })
            : (chunk) => (text += chunk);
          answer.setEncoding("utf8");
          answer.on("data", (chunk) => {
            if (ok && billed) read(chunk);
            if (!callerGone) res.write(chunk);
          });
          let ended = false;
          answer.on("error", () => {});
          answer.on("close", () => {
            if (ended) return;
            res.destroy();
            // An answer that is not a success is not billed. A success that broke off was.
            finish(ok ? null : 0, "an answer broke off before its usage could be read");
          });
          answer.on("end", () => {
            ended = true;
            totals.answered++;
            if (!callerGone) res.end();
            if (!ok || !billed) return finish(0);
            if (!stream) {
              try {
                const answered = JSON.parse(text);
                seen = rules.bodyUsage(answered);
                answeredBy = rules.answeredBy?.body(answered);
              } catch {
                seen = undefined;
              }
            }
            const { tokens, unpriced } = rules.usage(seen);
            if (unpriced) return finish(null, unpriced);
            if (rules.answeredBy && answeredBy !== model)
              return finish(
                null,
                `an answer came from model ${JSON.stringify(answeredBy ?? null)}, not from ${model}, which it was priced as`,
              );
            const cost = costMicroUsd(prices[model], tokens);
            if (cost === null) return finish(null, `model ${model} has no price for a kind of token the answer used`);
            for (const [kind, used] of Object.entries(tokens))
              perModel.tokens[kind] = (perModel.tokens[kind] ?? 0) + used;
            finish(cost);
          });
        },
      );
      up.setTimeout(UPSTREAM_IDLE_MS, () => up.destroy(new Error("the provider did not answer in time")));
      up.on("finish", () => (sent = true));
      up.on("error", () => {
        if (!res.headersSent) refusal(res, 502, "upstream-error", `the ${provider} proxy could not reach the provider`);
        // A call that never left was not billed. One that was sent and never answered may have been.
        finish(sent ? null : 0, "a call was sent and never answered");
      });
      up.end(body);
    });
  }

  const server = createServer(async (req, res) => {
    try {
      const at = req.url.indexOf("?");
      const pathname = at < 0 ? req.url : req.url.slice(0, at);
      const query = at < 0 ? "" : req.url.slice(at);
      const route = Object.hasOwn(rules.paths, pathname) ? rules.paths[pathname] : null;
      if (req.method !== "POST" || !route || !rules.queries.includes(query)) {
        req.resume();
        return refuse(res, 404, "not-forwarded", "this proxy does not forward that method and path");
      }
      const received = await bodyOf(req);
      if (received === null) return refuse(res, 400, "bad-request", "the body is too large");
      let parsed;
      try {
        parsed = JSON.parse(received.toString("utf8"));
      } catch {
        parsed = null;
      }
      const model = parsed?.model;
      if (parsed === null || typeof parsed !== "object" || typeof model !== "string" || !model)
        return refuse(res, 400, "bad-request", "the body is not JSON that names a model");
      if (!Object.hasOwn(prices, model))
        return refuse(res, 400, "unpriced-model", `model ${model} has no pinned price and limits, so it is not called`);
      if (parsed.tools !== undefined && !Array.isArray(parsed.tools))
        return refuse(res, 400, "bad-request", "tools is not a list");
      for (const tool of parsed.tools ?? [])
        if (!rules.tools.includes(tool?.type))
          return refuse(
            res,
            400,
            "unpriced-tool",
            `tool type ${JSON.stringify(tool?.type)} is billed outside token usage and has no price here`,
          );

      const headers = rules.keyHeaders(key);
      for (const name of rules.requestHeaders) if (req.headers[name] !== undefined) headers[name] = req.headers[name];
      // No `accept-encoding`: the answer has to be readable here.
      headers["accept-encoding"] = "identity";

      if (!route.billed) {
        if (stopped) return refuse(res, 403, ...whyStopped());
        await forward({ path: pathname + query, worst: null, model, headers, body: received, res });
        return save();
      }

      const cap = parsed[rules.outputCap];
      if (cap !== undefined && !(count(cap) > 0))
        return refuse(res, 400, "bad-request", `${rules.outputCap} is not a positive count`);
      for (const { field, standard, same = [] } of [rules.tier, rules.speed, rules.place].filter(Boolean)) {
        const asked = parsed[field];
        if (asked !== undefined && asked !== standard && !same.includes(asked))
          return refuse(
            res,
            400,
            "unpriced-tier",
            `${field} ${JSON.stringify(asked)} is not the standard one and has no price here`,
          );
      }
      for (const field of rules.otherModel)
        if (parsed[field] !== undefined)
          return refuse(
            res,
            400,
            "other-model",
            `${field} lets another model answer, and the call is priced and bounded as ${model} only`,
          );
      // Every billed call says which tier it is served at, and where, so that none is served at
      // a dearer rate because of what the caller left open.
      const pinned = { [rules.tier.field]: rules.tier.standard };
      if (rules.place) pinned[rules.place.field] = rules.place.standard;
      const body = Buffer.from(JSON.stringify({ ...parsed, ...pinned }));

      const worst = worstCaseMicroUsd(prices[model], cap ?? null);
      const refusedBecause = await reserve(worst);
      if (refusedBecause) return refuse(res, 403, ...refusedBecause);
      await forward({ path: pathname + query, worst, model, headers, body, res });
      save();
    } catch {
      if (!res.headersSent) refusal(res, 500, "proxy-error", `the ${provider} proxy failed`);
      else res.destroy();
    }
  });
  rmSync(socketPath, { force: true });
  server.listen(socketPath);
  await once(server, "listening");
  chmodSync(socketPath, 0o600);
  save();

  return {
    socketPath,
    state,
    async close() {
      server.closeAllConnections();
      server.close();
      await once(server, "close");
      save();
    },
  };
}

function usage() {
  return [
    "usage: node provider-proxy.js --provider <anthropic|openai> --prices <file> --ceiling-micro-usd <n>",
    "                              --socket <file> [--state-file <file>]",
    "                              [--stand-in-host http://127.0.0.1:<port>]",
    "The key is read from the provider's environment variable and from nowhere else.",
  ].join("\n");
}

/** The command line: one proxy, until SIGTERM or SIGINT. The key comes from the environment only. */
async function main(argv, env) {
  const options = {};
  for (let i = 0; i < argv.length; i += 2) {
    if (!argv[i].startsWith("--") || argv[i + 1] === undefined) throw new Error(usage());
    options[argv[i].slice(2)] = argv[i + 1];
  }
  const rules = PROVIDERS[options.provider];
  if (!rules || !options.prices || !options.socket || options["ceiling-micro-usd"] === undefined)
    throw new Error(usage());
  const key = env[rules.keyEnv];
  delete env[rules.keyEnv];
  if (!key) throw new Error(`${rules.keyEnv} is not set`);
  const all = JSON.parse(readFileSync(options.prices, "utf8"));
  const proxy = await startProviderProxy({
    provider: options.provider,
    key,
    prices: all[options.provider] ?? {},
    ceilingMicroUsd: Number(options["ceiling-micro-usd"]),
    socketPath: options.socket,
    stateFile: options["state-file"] ?? null,
    host: options["stand-in-host"] ?? null,
  });
  const { neverFits } = proxy.state();
  if (neverFits.length)
    console.error(
      `one call's worst case is over the ceiling for: ${neverFits.join(", ")}. Nothing is forwarded for these.`,
    );
  const stop = () => proxy.close().then(() => process.exit(0));
  process.on("SIGTERM", stop);
  process.on("SIGINT", stop);
}

if (process.argv[1] === fileURLToPath(import.meta.url))
  main(process.argv.slice(2), process.env).catch((error) => {
    console.error(error.message);
    process.exit(2);
  });
