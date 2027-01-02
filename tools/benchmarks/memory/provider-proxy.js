/**
 * The memory benchmark's provider proxy (#1392): the one process of a scheduled run that holds
 * a provider's key. docs/performance/memory-benchmark/CREDENTIALS.md says why it exists and
 * what is claimed about it; this file is the narrow door and the spend bound.
 *
 * One proxy serves one provider. It listens on a socket file, in a directory only its own
 * account can open, and forwards a fixed list of `POST` paths to one fixed host, adding the
 * key. A caller chooses none of: the host, the key, the header the key travels in. Neither
 * does whoever starts it: a proxy that is given a provider's key (`startProviderProxy`, or the
 * command line without `--stand-in-host`) sends to the provider's host and has nothing that
 * names another. Everything else is answered here and never reaches the provider:
 *
 * - another method, path or query string (404);
 * - a body that is not JSON, or names no model, or caps its output with something that is
 *   not a count (400);
 * - a model with no entry in the price file (400): a call that cannot be priced and bounded is
 *   not made;
 * - a tool whose use the provider bills outside token usage, such as a hosted web search
 *   (400): only the tool types in `PROVIDERS.<id>.tools` pass, and for OpenAI the two ways it
 *   has of offering such tools (a named group of them, and a search the caller runs itself),
 *   wherever in the call they are offered (`unpricedTool`);
 * - for OpenAI, anything that is not on the lists of what a call may ask for (400,
 *   `unpricedOfOpenai`): one call there is one run of one model over what the call itself
 *   holds, with no cache write that is kept longer than the priced one;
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
 *
 * A reservation is given back without usage in one case only: no connection to the provider
 * was made for the call, so nothing of it left this machine. That is a provider that could not
 * be reached, and a caller that had gone by the time its call could be forwarded: such a call
 * is not forwarded, and is counted as refused (`caller-gone`). Once a connection has been made,
 * the reservation is replaced by the usage of a whole successful answer or it is kept. An
 * error from the provider is not taken as not billed: its pages describe what each error
 * means and none says that an error costs nothing, and a bound on spend cannot rest on a
 * reading. So a rate limit, an overloaded provider and a refused request all keep the whole
 * reservation and stop the proxy, where a retry would have been cheaper.
 *
 * **Stopping.** The proxy stops forwarding, for good, when it can no longer say what the run
 * cost, and the call's whole reservation is then kept as spend: a successful answer that is
 * not a whole one (the end of an HTTP answer is not the end of the provider's: a body has to
 * be a finished message, and a stream has to have reached the provider's own last event with
 * no error event in it), a successful answer with no usage in it, usage it has no price for (a
 * cache write with no cache price, a tier other than standard, inference in a place that is
 * not the standard one, a hosted tool's count, more than the one round of sampling it knows
 * how to read), an answer from another model than the one that was asked for, an answer that
 * broke off, an answer with any status but 200, a call that reached the provider and was
 * never answered, or usage that cost more than the reservation, which means a pinned limit or
 * price is not the provider's. `state().stopped` says why.
 *
 * It keeps counts and totals (`state()`), and writes them to `stateFile` after every call when
 * given one. The file is replaced whole each time: the state is written to a file beside it
 * that the proxy makes for that one state (`stagedAs`, mode 600, never a file that was there),
 * and that file is moved over it. So a reader never finds part of a state there, and the state
 * file is always one the proxy made. A proxy that is killed between the two leaves that file
 * beside the state file: no proxy writes to it or removes it afterwards. It never logs or
 * stores a header or a body, and nothing it writes holds the key.
 * The state names the job the proxy was started in, where it was given one (`job`, `--job`:
 * job.js), and says whether the proxy has been closed (`closed`): a state file with `closed`
 * true is the last the proxy wrote, and its counts are of everything it was ever asked. It
 * says as well whether the proxy is a stand-in (`standIn`), which holds no key and whose calls
 * no provider billed.
 *
 * **What a call was for.** A caller may say, in the header `MARK_HEADER`, what a call is for:
 * a mark, which is lower-case names joined by `/` (`isMark`). The proxy does not know what a
 * mark means and sends it nowhere: the header is not among the ones it forwards. It keeps,
 * for each mark, how many calls that named it were forwarded and what their whole answers
 * cost by their usage (`marks`), and the same for the calls that named none (`unmarked`), in
 * the way and at the moments it keeps them for each model (`models`). So the costs under
 * `marks` and `unmarked` add up to the costs under `models`, and the calls to the calls. A
 * reservation that was kept as spend is under no mark, as it is under no model: it is no
 * measured cost. Which mark a call names is its caller's word. What the calls of a mark cost
 * is measured here. A call that names something that is no mark, or names a mark twice, is
 * not forwarded (400), and neither is one that would be the first of more than `MAX_MARKS`
 * marks (400): what this proxy keeps and writes after every call is bounded.
 *
 * **Closing.** `close()` first stops taking work: a call that comes then, or that was waiting
 * for room, is refused (`closing`) and counted as refused. A call that was already forwarded
 * is let run to its end, since what it cost is not known before. `closed: true` is written
 * only once every call that was taken has been accounted for, every connection is ended and
 * no call is being handled, so that nothing is left that could write after it. Where that
 * does not come within `settleMs` (`CLOSE_SETTLE_MS` where none is given), the proxy is shut
 * all the same and the state it leaves says `closed: false`: it is not the last word on what
 * was spent, and `close()` resolves to false. The command line then ends with 1.
 * It has no token of its own: one would have to be held in the account it is meant to keep
 * out. Its count of forwarded calls is compared with the gateway's instead.
 *
 * **The stand-in.** Tests and the boundary check need a proxy whose upstream is not the
 * provider. That is another way to start one (`startStandInProxy`, `--stand-in-host`), and it
 * cannot hold a provider's key: what it sends where a key goes is a canary of a fixed shape
 * (`STAND_IN_CANARY`), read from a variable of its own, and it does not start while a
 * provider's key variable is set, whatever is in it.
 */
import { once } from "node:events";
import { chmodSync, closeSync, openSync, readFileSync, renameSync, rmSync, statSync, writeFileSync } from "node:fs";
import { createServer, request as httpRequest } from "node:http";
import { request as httpsRequest } from "node:https";
import { dirname } from "node:path";
import { fileURLToPath } from "node:url";

import { jobProblems, readJob } from "./job.js";

const MAX_BODY_BYTES = 32 * 1024 * 1024;
/** How long `close()` waits for the calls that were taken to be accounted for, where it is not told. */
export const CLOSE_SETTLE_MS = 30 * 1000;
/** How long a provider may be silent, before its answer begins or between two parts of it. */
export const UPSTREAM_IDLE_MS = 15 * 60 * 1000;

/**
 * Where a state is written before it takes the place of `stateFile`: a file beside it, named
 * by this process and a number. The proxy takes the first of them, from 0, that is not there.
 */
export const stagedAs = (stateFile, n) => `${stateFile}.${process.pid}.${n}.next`;

/** The header in which a caller says what a call is for. It is read here and never sent on. */
export const MARK_HEADER = "x-orrery-bench-mark";
/** How many marks a proxy keeps a count for. A call that would be the first of one more is refused. */
export const MAX_MARKS = 4096;
const MAX_MARK_LENGTH = 512;
const MARK = /^[a-z0-9][a-z0-9-]*(?:\/[a-z0-9][a-z0-9-]*)*$/;
/** Whether `value` is a mark: lower-case names of letters, digits and `-`, joined by `/`. */
export const isMark = (value) => typeof value === "string" && value.length <= MAX_MARK_LENGTH && MARK.test(value);

/** The price fields of a model, in whole millionths of a dollar per million tokens. */
const PRICE_FIELDS = ["input", "output", "cacheRead", "cacheWrite5m", "cacheWrite30m", "cacheWrite1h"];
/** The fields of a prompt's tokens: every kind but the output. */
const PROMPT_FIELDS = PRICE_FIELDS.filter((field) => field !== "output");

/** How many tokens a call's prompt held: its input and every kind of cache token together. */
export const promptTokens = (tokens) => PROMPT_FIELDS.reduce((sum, field) => sum + (tokens[field] ?? 0), 0);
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
 * The same for an OpenAI Responses answer's `usage`, where `input_tokens` includes the tokens
 * read from the cache and those written to it. A write is dearer than plain input on the models
 * that bill one (`cache_write_tokens`), so it is counted apart. A write kept for 12 hours is
 * dearer again, has no price here and is not asked for (`unpricedOfOpenai`).
 * The tier the answer was served at is not in `usage` there; `PROVIDERS.openai` puts it in.
 */
function openaiUsage(usage) {
  if (usage === null || typeof usage !== "object") return { unpriced: "the answer carried no usage" };
  if (usage.service_tier !== undefined && usage.service_tier !== null && usage.service_tier !== "default")
    return { unpriced: `the answer was served at service_tier ${JSON.stringify(usage.service_tier)}` };
  const input = count(usage.input_tokens);
  const output = count(usage.output_tokens);
  const details = usage.input_tokens_details ?? {};
  const cached = count(details.cached_tokens ?? 0);
  const written = count(details.cache_write_tokens ?? 0);
  if (typeof details !== "object" || [input, output, cached, written].includes(null) || cached + written > input)
    return { unpriced: "the answer's usage has no token counts" };
  // How long the writes are kept. An answer may leave it out, but one that says it has to say
  // the same as the total: a write that is missing there would be priced as plain input.
  const lives = details.cache_write_tokens_details ?? null;
  const short = count(lives?.ttl_30m_tokens ?? 0);
  const long = count(lives?.ttl_12h_tokens ?? 0);
  const whole = ![count(details.cache_write_tokens), short, long].includes(null) && short + long === written;
  if (lives !== null && !whole) return { unpriced: "the answer's cache writes do not add up" };
  if (long !== 0) return { unpriced: "the answer wrote to the cache that is kept for 12 hours" };
  return { tokens: { input: input - cached - written, output, cacheRead: cached, cacheWrite30m: written } };
}

/**
 * The first tool a call offers that could be billed outside token usage, or undefined. Tools
 * are looked for where the provider takes them (`rules.toolLists`), since a list that was not
 * looked at is a way past this. `rules.tools` are the types that pass. `rules.toolGroup` is the
 * type of a named group of tools, which passes where each of its tools does, and
 * `rules.ownSearch` says whether a tool is a search the caller runs itself.
 */
function unpricedTool(rules, parsed) {
  const first = (tools) => {
    for (const tool of tools) {
      if (rules.tools.includes(tool?.type) || rules.ownSearch?.(tool)) continue;
      if (rules.toolGroup !== undefined && tool?.type === rules.toolGroup && Array.isArray(tool.tools)) {
        const inside = first(tool.tools);
        if (inside) return inside;
      } else return { type: tool?.type };
    }
    return undefined;
  };
  return first(rules.toolLists(parsed).flatMap((list) => (Array.isArray(list) ? list : [{ type: "not a list" }])));
}

const given = (value) => value !== undefined && value !== null;

/**
 * What a call to OpenAI may hold. The lists are of what passes and not of what does not, so
 * that a way to be billed that is not known here is refused: what Codex 0.180.0 was recorded
 * sending, and the plain settings beside it. What they leave out on purpose: `multi_agent` (the
 * provider runs agents of its own in one call), `background`, `context_management`, and every
 * way to bring in what the proxy has not seen (`previous_response_id`, `conversation`, `prompt`
 * and an `item_reference`, which is also an item with an id and no type).
 */
const OPENAI_FIELDS = [
  ...["model", "input", "instructions", "stream", "stream_options", "store", "include", "metadata", "client_metadata"],
  ...["tools", "tool_choice", "parallel_tool_calls", "max_tool_calls", "max_output_tokens", "truncation"],
  ...["reasoning", "text", "temperature", "top_p", "service_tier", "prompt_cache_key", "prompt_cache_options"],
];
/** How a model reasons. `mode` is not here: it can ask for more than one run of the model. */
const OPENAI_REASONING = ["effort", "summary", "context"];
/** `agent_message` is between agents that Codex runs itself, each of which makes its own calls. */
const OPENAI_ITEMS = [
  ...["message", "agent_message", "reasoning", "additional_tools", "tool_search_call", "tool_search_output"],
  ...["function_call", "function_call_output", "custom_tool_call", "custom_tool_call_output"],
];

/** The first thing a call to OpenAI asks for that has no price or no bound here, or undefined. */
function unpricedOfOpenai(body, headers) {
  // What a beta header turns on is not known from the body.
  if (headers["openai-beta"] !== undefined) return "the header openai-beta";
  for (const field of Object.keys(body)) if (given(body[field]) && !OPENAI_FIELDS.includes(field)) return field;
  for (const field of Object.keys(body.reasoning ?? {}))
    if (given(body.reasoning[field]) && !OPENAI_REASONING.includes(field)) return `reasoning.${field}`;
  if (given(body.input) && typeof body.input !== "string") {
    if (!Array.isArray(body.input)) return "input";
    for (const item of body.input) {
      // A message may leave its type out, and has a role then.
      const type = item?.type ?? (typeof item?.role === "string" ? "message" : undefined);
      if (!OPENAI_ITEMS.includes(type)) return `input item type ${JSON.stringify(type ?? null)}`;
    }
  }
  // A breakpoint can stand on any part of the call and has a life of its own, which goes before
  // the call's. So every part is looked at, with a list and not by recursion: how deep a body
  // goes is the caller's to say.
  const parts = [body];
  while (parts.length > 0) {
    const part = parts.pop();
    for (const field of ["prompt_cache_options", "prompt_cache_breakpoint"]) {
      if (!Object.hasOwn(part, field) || !given(part[field])) continue;
      const { ttl } = part[field];
      if (typeof part[field] !== "object" || (given(ttl) && ttl !== "30m")) return `${field}.ttl`;
    }
    for (const value of Object.values(part)) if (value !== null && typeof value === "object") parts.push(value);
  }
  return undefined;
}

/**
 * What a proxy forwards for each provider, and how it reads the answer. `host` is the only
 * place a key is sent. `queries` are the query strings accepted on a path, exactly.
 */
export const PROVIDERS = {
  anthropic: {
    host: "https://api.anthropic.com",
    keyEnv: "ORRERY_MEMORY_BENCH_ANTHROPIC_API_KEY",
    paths: { "/v1/messages": { billed: true }, "/v1/messages/count_tokens": { billed: false } },
    queries: ["", "?beta=true"],
    requestHeaders: ["content-type", "accept", "anthropic-version", "anthropic-beta"],
    keyHeaders: (key) => ({ "x-api-key": key }),
    /** Tools the agent runs itself: no `type`, or `custom`. Hosted tools are billed per use. */
    tools: [undefined, "custom"],
    toolLists: (body) => [body.tools ?? []],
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
    /**
     * What a successful answer lacks to be a whole one, or null. A body is a message with the
     * reason it stopped. A stream is `message_start`, a `message_delta` with the reason, and
     * `message_stop` as its end, with no `error` event (the provider sends one in a stream that
     * began as a success): platform.claude.com/docs/en/build-with-claude/streaming, read 2026-12-01.
     */
    whole: {
      body: (body) =>
        body?.type === "message" && typeof body.stop_reason === "string" && body.stop_reason !== ""
          ? null
          : "the body is not a message with the reason it stopped",
      stream: () => {
        let started = false;
        let reason = false;
        let stopped = false;
        let broken = null;
        return {
          see(data) {
            if (stopped) broken ??= "the stream went on after message_stop";
            else if (data?.type === "error") broken ??= "the stream carried an error event";
            else if (data?.type === "message_start") {
              if (started) broken ??= "the stream started a second message";
              started = true;
            } else if (data?.type === "message_delta") {
              if (typeof data.delta?.stop_reason === "string" && data.delta.stop_reason !== "") reason = true;
            } else if (data?.type === "message_stop") stopped = true;
          },
          lacks: () =>
            broken ??
            (!started
              ? "the stream has no message_start"
              : !reason
                ? "the stream gave no reason for stopping"
                : !stopped
                  ? "the stream did not reach message_stop"
                  : null),
        };
      },
    },
  },
  openai: {
    host: "https://api.openai.com",
    keyEnv: "ORRERY_MEMORY_BENCH_OPENAI_API_KEY",
    paths: { "/v1/responses": { billed: true } },
    queries: [""],
    requestHeaders: ["content-type", "accept"],
    keyHeaders: (key) => ({ authorization: `Bearer ${key}` }),
    tools: ["function", "custom"],
    toolGroup: "namespace",
    /** A search over the caller's own tools, run by the caller: the provider runs nothing and bills tokens. */
    ownSearch: (tool) => tool?.type === "tool_search" && tool.execution === "client",
    /**
     * A call offers tools in `tools`, and in any item of its input that carries a list of them:
     * Codex 0.180.0 offers its newer models every tool in an `additional_tools` item and leaves
     * `tools` out, and a search it ran gives what it found as an item with `tools`.
     */
    toolLists: (body) => [
      body.tools ?? [],
      ...(Array.isArray(body.input) ? body.input : [])
        .filter((item) => item?.tools !== undefined && item.tools !== null)
        .map((item) => item.tools),
    ],
    /** What else a call can ask for that has no price or no bound here: its name, or undefined. */
    unpricedField: unpricedOfOpenai,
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
    /**
     * A whole answer here is a response whose status is `completed`, as a body or as the
     * stream's `response.completed` event, with no `error`, `response.failed` or
     * `response.incomplete` event. That is narrower than what the provider may bill (an
     * incomplete response has usage too), which errs on the side of stopping. It is held to a
     * stand-in provider only: no call has been made to the provider through this proxy yet.
     */
    whole: {
      body: (body) =>
        body?.object === "response" && body.status === "completed" ? null : "the body is not a completed response",
      stream: () => {
        let completed = false;
        let broken = null;
        return {
          see(data) {
            if (completed) broken ??= "the stream went on after response.completed";
            else if (["error", "response.failed", "response.incomplete"].includes(data?.type))
              broken ??= `the stream carried a ${data.type} event`;
            else if (data?.type === "response.completed") {
              if (data.response?.status === "completed") completed = true;
              else broken ??= "the stream's last response is not completed";
            }
          },
          lacks: () => broken ?? (completed ? null : "the stream did not reach response.completed"),
        };
      },
    },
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
  const rates = price.above && promptTokens(tokens) > price.above.promptTokens ? price.above : price;
  let total = 0;
  for (const field of PRICE_FIELDS) {
    if (!tokens[field]) continue;
    if (rates[field] === undefined) return null;
    total += tokens[field] * rates[field];
  }
  return Math.ceil(total / 1_000_000);
}

/**
 * What a call is refused as, in the proxy's count of what it refused, when its worst case does
 * not fit under the ceiling. It is refused so only when no other call is outstanding, so
 * nothing more can come back: what is spent does not go down, and a call with that worst case
 * or a greater one is refused from then on. A call with a smaller worst case can still fit.
 */
export const SPEND_CEILING = "spend-ceiling";

/**
 * The most a call to a model can be billed, in whole millionths of a dollar, rounded up: its
 * input limit at the dearest input-side price it has (plain input, a cache read, any cache
 * write, and the same for a long prompt) plus its output limit at its dearest output price.
 * `outputCap` is the call's own cap on output tokens, used when it is the smaller one.
 */
export function worstCaseMicroUsd(price, outputCap = null) {
  const rates = [price, ...(price.above ? [price.above] : [])];
  const dearest = (fields) => Math.max(...rates.flatMap((each) => fields.map((field) => each[field] ?? 0)));
  const output = outputCap === null ? price.maxOutputTokens : Math.min(outputCap, price.maxOutputTokens);
  const total = price.maxInputTokens * dearest(PROMPT_FIELDS) + output * dearest(["output"]);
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
    "x-orrery-provider-proxy": type,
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

/** The only thing a stand-in proxy sends where a key goes. No provider's key has this shape. */
export const STAND_IN_CANARY = /^orrery-canary-[0-9a-f]{32}$/;
/** Where the command line reads that canary from. A provider's key is never read from it. */
export const STAND_IN_CANARY_ENV = "ORRERY_MEMORY_BENCH_STAND_IN_CANARY";

const OPTIONS = ["provider", "prices", "ceilingMicroUsd", "socketPath", "stateFile", "job"];
const onlyOptions = (given, more) => {
  for (const name of Object.keys(given))
    if (![...OPTIONS, ...more].includes(name)) throw new Error(`a proxy has no option ${JSON.stringify(name)}`);
};

/**
 * Start a proxy for `provider` (a key of `PROVIDERS`) that holds its key and sends to its
 * host. There is no option that names another host.
 *
 *   key              the provider's key. Held in this closure and sent only to the host.
 *   prices           `{ <model id>: { input, output, cacheRead?, cacheWrite5m?, cacheWrite1h?,
 *                    cacheWrite30m?, above?, maxInputTokens, maxOutputTokens } }`
 *   ceilingMicroUsd  the run's spend ceiling for this provider, in millionths of a dollar
 *   socketPath       the socket file to listen on. Its directory has to belong to this
 *                    account and be closed to every other (mode 700).
 *   stateFile        when given, `state()` is written there after every call (mode 600), by
 *                    way of a file beside it that takes its place
 *   job              the job this proxy is started in (job.js), named in its state, or null
 *
 * Returns `{ socketPath, state(), close() }`.
 */
export async function startProviderProxy(options) {
  onlyOptions(options, ["key"]);
  const { provider, key } = options;
  if (!PROVIDERS[provider]) throw new Error(`unknown provider ${JSON.stringify(provider)}`);
  if (typeof key !== "string" || key.length === 0) throw new Error(`the ${provider} proxy was given no key`);
  return start({ ...options, credential: key, upstream: new URL(PROVIDERS[provider].host), standIn: false });
}

/**
 * Start a proxy for `provider` whose upstream is a stand-in on this machine's loopback, for
 * tests and the boundary check. It takes no key: `canary` is what it sends where a key goes,
 * and has to have the shape `STAND_IN_CANARY`. `standInHost` is `http://127.0.0.1:<port>`.
 * The other options are `startProviderProxy`'s.
 */
export async function startStandInProxy(options) {
  onlyOptions(options, ["canary", "standInHost"]);
  const { provider, canary, standInHost } = options;
  if (!PROVIDERS[provider]) throw new Error(`unknown provider ${JSON.stringify(provider)}`);
  if (typeof canary !== "string" || !STAND_IN_CANARY.test(canary))
    throw new Error("a stand-in proxy sends a canary (orrery-canary- and 32 hex digits) and nothing else as a key");
  if (typeof standInHost !== "string" || !/^http:\/\/127\.0\.0\.1:\d+$/.test(standInHost))
    throw new Error("a stand-in host must be http://127.0.0.1:<port>");
  return start({ ...options, credential: canary, upstream: new URL(standInHost), standIn: true });
}

async function start({
  provider,
  credential: key,
  upstream,
  prices,
  ceilingMicroUsd,
  socketPath,
  stateFile = null,
  job = null,
  standIn,
}) {
  if (job !== null && jobProblems(job).length > 0) throw new Error(`not a job: ${jobProblems(job).join("; ")}`);
  const rules = PROVIDERS[provider];
  const problems = priceProblems(prices);
  if (problems.length) throw new Error(`the ${provider} prices: ${problems.join("; ")}`);
  if (count(ceilingMicroUsd) === null) throw new Error("the spend ceiling must be whole millionths of a dollar");
  if (typeof socketPath !== "string" || !socketPath.startsWith("/"))
    throw new Error("the socket file needs an absolute path");
  const directory = statSync(dirname(socketPath));
  if (directory.uid !== process.getuid() || (directory.mode & 0o077) !== 0)
    throw new Error("the socket file's directory must belong to this account and be closed to every other (mode 700)");
  const send = upstream.protocol === "https:" ? httpsRequest : httpRequest;

  const totals = {
    forwarded: 0,
    answered: 0,
    refused: {},
    spentMicroUsd: 0,
    reservedMicroUsd: 0,
    models: {},
    unmarked: { calls: 0, costMicroUsd: 0 },
  };
  /** The same for each mark that a forwarded call named. */
  const marks = new Map();
  let stopped = null;
  /** `close()` was called: no more work is taken. */
  let closing = false;
  /** Every call that was taken is accounted for, and nothing more is written. */
  let closed = false;
  /** The calls that are being handled: each may still change the counts and write them. */
  let handling = 0;
  /** Called when the last of them is over, while `close()` waits for that. */
  let whenSettled = null;
  /** Billed calls that do not fit yet, in the order they came: `{ worst, go(reason | null) }`. */
  const waiting = [];

  const state = () => ({
    provider,
    standIn,
    job,
    ceilingMicroUsd,
    stopped,
    closed,
    waiting: waiting.length,
    // A model whose single call can never fit under this ceiling is never called.
    neverFits: Object.keys(prices).filter((model) => worstCaseMicroUsd(prices[model]) > ceilingMicroUsd),
    ...structuredClone(totals),
    marks: Object.fromEntries([...marks].map(([mark, each]) => [mark, { ...each }])),
  });
  const save = () => {
    if (!stateFile) return;
    const text = `${JSON.stringify(state(), null, 2)}\n`;
    // Each state is written beside the file and moved over it, which puts it in the file's
    // place in one step. So whoever reads the file while the proxy runs, as the harness does,
    // reads one state whole, the one before or this one, and never part of one.
    //
    // The file it is written to is one this call makes (`wx`: a name that is taken, by a file
    // or by a link, is not opened and the next name is tried), with mode 600. So what takes
    // the state file's place is a file nobody else made or had open, and nothing that was
    // there before is written to, moved or removed.
    let staged;
    let fd;
    for (let n = 0; fd === undefined; n++) {
      staged = stagedAs(stateFile, n);
      try {
        fd = openSync(staged, "wx", 0o600);
      } catch (error) {
        if (error.code !== "EEXIST") throw error;
      }
    }
    try {
      try {
        writeFileSync(fd, text);
      } finally {
        closeSync(fd);
      }
      renameSync(staged, stateFile);
    } catch (error) {
      // What could not take the state file's place is this call's own file, and is not left.
      rmSync(staged, { force: true });
      throw error;
    }
  };
  const refuse = (res, status, type, message) => {
    totals.refused[type] = (totals.refused[type] ?? 0) + 1;
    save();
    refusal(res, status, type, message);
  };
  const fits = (worst) => totals.spentMicroUsd + totals.reservedMicroUsd + worst <= ceilingMicroUsd;
  const whyStopped = () => ["stopped", `the ${provider} proxy has stopped forwarding: ${stopped}`];
  const whyClosing = () => ["closing", `the ${provider} proxy is closing and forwards nothing more`];
  /** Whether a call that names `mark`, or none, can be counted: its mark is kept, or there is room for one more. */
  const keeps = (mark) => mark === null || marks.has(mark) || marks.size < MAX_MARKS;
  const whyTooMany = () => ["too-many-marks", `the ${provider} proxy keeps a count for ${MAX_MARKS} marks and no more`];
  const whyNoRoom = () => [
    SPEND_CEILING,
    `the call's worst case does not fit under the run's ${provider} spend ceiling`,
  ];

  /** Let the calls at the head of the line go, or refuse them, for as long as that can be decided. */
  function admitWaiting() {
    while (waiting.length) {
      const [next] = waiting;
      if (stopped) next.go(whyStopped());
      else if (closing) next.go(whyClosing());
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
  function forward({ path, worst, model, mark, headers, body, res }) {
    return new Promise((settle) => {
      const billed = worst !== null;
      totals.forwarded++;
      const perModel = (totals.models[model] ??= { calls: 0, costMicroUsd: 0, tokens: {} });
      perModel.calls++;
      if (mark !== null && !marks.has(mark)) marks.set(mark, { calls: 0, costMicroUsd: 0 });
      const perMark = mark === null ? totals.unmarked : marks.get(mark);
      perMark.calls++;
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
          if (cost !== null) {
            perModel.costMicroUsd += cost;
            perMark.costMicroUsd += cost;
          }
        }
        settle();
      };

      let connected = false;
      const up = send(
        upstream,
        // A connection of its own for each call, so that "a connection was made" is said of this call.
        { method: "POST", path, agent: false, headers: { ...headers, "content-length": body.length } },
        (answer) => {
          const ok = answer.statusCode === 200;
          const passed = {};
          for (const name of RESPONSE_HEADERS)
            if (answer.headers[name] !== undefined) passed[name] = answer.headers[name];
          res.writeHead(answer.statusCode, passed);

          const stream = String(answer.headers["content-type"] ?? "").includes("text/event-stream");
          const whole = rules.whole.stream();
          let seen;
          let answeredBy;
          let text = "";
          const read = stream
            ? eventReader((data) => {
                seen = rules.eventUsage(seen, data);
                answeredBy ??= rules.answeredBy?.event(data);
                whole.see(data);
              })
            : (chunk) => {
                if (text.length <= MAX_BODY_BYTES) text += chunk;
              };
          answer.setEncoding("utf8");
          answer.on("data", (chunk) => {
            if (billed) read(chunk);
            if (!callerGone) res.write(chunk);
          });
          let ended = false;
          answer.on("error", () => {});
          answer.on("close", () => {
            if (ended) return;
            res.destroy();
            // Whatever its status was, an answer that broke off may have been billed.
            finish(null, "an answer broke off before its end");
          });
          answer.on("end", () => {
            ended = true;
            totals.answered++;
            if (!callerGone) res.end();
            if (!billed) return finish(0);
            let answered;
            if (!stream && text.length <= MAX_BODY_BYTES) {
              try {
                answered = JSON.parse(text);
              } catch {
                answered = undefined;
              }
            }
            // No error of the provider's is known not to be billed, so none gives a reservation back.
            if (!ok)
              return finish(
                null,
                `an answer with status ${answer.statusCode} is not a success, and nothing says it was not billed`,
              );
            const lacks = stream ? whole.lacks() : rules.whole.body(answered);
            if (lacks) return finish(null, `a successful answer was not a whole one: ${lacks}`);
            if (!stream) {
              seen = rules.bodyUsage(answered);
              answeredBy = rules.answeredBy?.body(answered);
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
      // From the moment its connection is made, a call may have reached the provider.
      up.on("socket", (socket) => {
        if (!socket.connecting) connected = true;
        else socket.once("connect", () => (connected = true));
      });
      up.on("error", () => {
        if (!res.headersSent) refusal(res, 502, "upstream-error", `the ${provider} proxy could not reach the provider`);
        // Nothing of a call left this machine when no connection was made. After that it may have been billed.
        finish(connected ? null : 0, "a call reached the provider and was never answered");
      });
      up.end(body);
    });
  }

  const handle = async (req, res) => {
    try {
      const at = req.url.indexOf("?");
      const pathname = at < 0 ? req.url : req.url.slice(0, at);
      const query = at < 0 ? "" : req.url.slice(at);
      const route = Object.hasOwn(rules.paths, pathname) ? rules.paths[pathname] : null;
      if (req.method !== "POST" || !route || !rules.queries.includes(query)) {
        req.resume();
        return refuse(res, 404, "not-forwarded", "this proxy does not forward that method and path");
      }
      // What the call is said to be for. A header that came twice is read as one value that
      // no mark has the shape of.
      const mark = req.headers[MARK_HEADER] ?? null;
      if (mark !== null && !isMark(mark)) {
        req.resume();
        return refuse(res, 400, "bad-request", `${MARK_HEADER} does not name a mark`);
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
      const tool = unpricedTool(rules, parsed);
      if (tool)
        return refuse(
          res,
          400,
          "unpriced-tool",
          `tool type ${JSON.stringify(tool.type)} is billed outside token usage and has no price here`,
        );
      const field = rules.unpricedField?.(parsed, req.headers);
      if (field) return refuse(res, 400, "unpriced-field", `${field} asks for what has no price or no bound here`);

      const headers = rules.keyHeaders(key);
      for (const name of rules.requestHeaders) if (req.headers[name] !== undefined) headers[name] = req.headers[name];
      // No `accept-encoding`: the answer has to be readable here.
      headers["accept-encoding"] = "identity";

      if (!route.billed) {
        if (stopped) return refuse(res, 403, ...whyStopped());
        // A proxy that is closing takes no more work. (A billed call is told so where it asks for room.)
        if (closing) return refuse(res, 403, ...whyClosing());
        if (!keeps(mark)) return refuse(res, 400, ...whyTooMany());
        await forward({ path: pathname + query, worst: null, model, mark, headers, body: received, res });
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
      // A caller that left while its call waited for room is not there to be answered. Nothing of
      // the call has left this machine, so it is not forwarded and what was reserved is given back.
      if (res.destroyed) {
        totals.refused["caller-gone"] = (totals.refused["caller-gone"] ?? 0) + 1;
        settleReservation(worst, 0);
        return save();
      }
      // Nor is a call that would be the first of one mark too many. From here to where the call
      // is counted nothing else runs, so the marks are never more than that.
      if (!keeps(mark)) {
        settleReservation(worst, 0);
        return refuse(res, 400, ...whyTooMany());
      }
      await forward({ path: pathname + query, worst, model, mark, headers, body, res });
      save();
    } catch {
      if (!res.headersSent) refusal(res, 500, "proxy-error", `the ${provider} proxy failed`);
      else res.destroy();
    }
  };
  const server = createServer(async (req, res) => {
    handling++;
    try {
      await handle(req, res);
    } finally {
      handling--;
      if (handling === 0) whenSettled?.();
    }
  });
  rmSync(socketPath, { force: true });
  server.listen(socketPath);
  await once(server, "listening");
  chmodSync(socketPath, 0o600);
  save();
  /** What `close()` gives, once it was called. */
  let shut = null;

  return {
    socketPath,
    state,
    /**
     * Stops taking work, waits at most `settleMs` for the calls that were taken to be accounted
     * for, and shuts the proxy. Resolves to whether the state it left is the last one
     * (`closed: true`). Called again, it gives what the first call gives.
     */
    close({ settleMs = CLOSE_SETTLE_MS } = {}) {
      if (!Number.isSafeInteger(settleMs) || settleMs < 0)
        throw new Error("how long closing waits is a whole number of milliseconds");
      shut ??= (async () => {
        closing = true;
        // The calls that wait for room are told now, and no connection is taken from here on.
        admitWaiting();
        const shutServer = once(server, "close");
        server.close();
        server.closeIdleConnections();
        // Until no call is being handled, or the time is over.
        let timer;
        await new Promise((resolve) => {
          if (handling === 0) return resolve();
          whenSettled = resolve;
          timer = setTimeout(resolve, settleMs);
        });
        clearTimeout(timer);
        whenSettled = null;
        // Every connection is ended, so no call can come after this. Where none is being handled
        // either, nothing is left that could write: what is written now is the last state.
        server.closeAllConnections();
        closed = handling === 0;
        save();
        await shutServer;
        return closed;
      })();
      return shut;
    },
  };
}

function usage() {
  return [
    "usage: node provider-proxy.js --provider <anthropic|openai> --prices <file> --ceiling-micro-usd <n>",
    "                              --socket <file> [--state-file <file>] [--job <file>] [--settle-ms <n>]",
    "       The key is read from the provider's environment variable and from nowhere else,",
    "       and is sent to the provider's host and nowhere else. Told to end (SIGTERM, SIGINT), it",
    "       waits --settle-ms for the calls it took to be accounted for, and ends with 1 where they",
    "       were not: the state it leaves then does not say it is closed.",
    "",
    "       node provider-proxy.js ... --stand-in-host http://127.0.0.1:<port>",
    `       A stand-in for tests: it sends the canary in ${STAND_IN_CANARY_ENV} to that host,`,
    "       and does not start while a provider's key variable is set.",
  ].join("\n");
}

/**
 * The command line: one proxy, until SIGTERM or SIGINT. Without `--stand-in-host` it holds the
 * provider's key, from the environment only, and nothing on the command line or in the
 * environment names another host for it. With `--stand-in-host` it is a stand-in, and refuses
 * to start, before it reads or opens anything else, while any provider's key variable is set.
 */
async function main(argv, env) {
  const options = {};
  for (let i = 0; i < argv.length; i += 2) {
    if (!argv[i].startsWith("--") || argv[i + 1] === undefined) throw new Error(usage());
    options[argv[i].slice(2)] = argv[i + 1];
  }
  const standIn = options["stand-in-host"] !== undefined;
  const keyVariables = Object.values(PROVIDERS).map((each) => each.keyEnv);
  if (standIn)
    for (const name of keyVariables)
      if (env[name] !== undefined) throw new Error(`a stand-in proxy does not start while ${name} is set`);
  if (!standIn && env[STAND_IN_CANARY_ENV] !== undefined)
    throw new Error(`${STAND_IN_CANARY_ENV} is for a stand-in proxy (--stand-in-host), and this is not one`);
  const rules = PROVIDERS[options.provider];
  if (!rules || !options.prices || !options.socket || options["ceiling-micro-usd"] === undefined)
    throw new Error(usage());
  if (options["settle-ms"] !== undefined && !/^(0|[1-9][0-9]{0,8})$/.test(options["settle-ms"]))
    throw new Error(usage());
  const from = standIn ? STAND_IN_CANARY_ENV : rules.keyEnv;
  const credential = env[from];
  delete env[from];
  if (!credential) throw new Error(`${from} is not set`);
  const all = JSON.parse(readFileSync(options.prices, "utf8"));
  const shared = {
    provider: options.provider,
    prices: all[options.provider] ?? {},
    ceilingMicroUsd: Number(options["ceiling-micro-usd"]),
    socketPath: options.socket,
    stateFile: options["state-file"] ?? null,
    job: options.job === undefined ? null : readJob(options.job),
  };
  const proxy = standIn
    ? await startStandInProxy({ ...shared, canary: credential, standInHost: options["stand-in-host"] })
    : await startProviderProxy({ ...shared, key: credential });
  const { neverFits } = proxy.state();
  if (neverFits.length)
    console.error(
      `one call's worst case is over the ceiling for: ${neverFits.join(", ")}. Nothing is forwarded for these.`,
    );
  // A proxy that was shut with calls unaccounted for did not leave its last state: that is said, and it ends with 1.
  const settleMs = options["settle-ms"] === undefined ? CLOSE_SETTLE_MS : Number(options["settle-ms"]);
  const stop = () =>
    proxy.close({ settleMs }).then((last) => {
      if (!last) console.error("the proxy was shut with calls that were not accounted for: its state is not its last");
      process.exit(last ? 0 : 1);
    });
  process.on("SIGTERM", stop);
  process.on("SIGINT", stop);
}

if (process.argv[1] === fileURLToPath(import.meta.url))
  main(process.argv.slice(2), process.env).catch((error) => {
    console.error(error.message);
    process.exit(2);
  });
