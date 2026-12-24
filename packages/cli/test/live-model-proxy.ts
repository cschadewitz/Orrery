/**
 * The capped live-model proxy the opt-in real-Claude cases share (#1396 memory, #1402
 * consolidation, #1896 coordinator injection, #1974 coordinator views, #1856 peers): the key is read once from a file and the file
 * removed, then held only by this process's proxy (Claude Code gets a placeholder). The proxy
 * forwards `POST /v1/messages` with the real key and nothing else, and keeps spend under a dollar
 * ceiling by its own estimate. That estimate is conservative, not a cap the provider enforces: it
 * is the proxy's reckoning at Claude Opus 5.5's list prices from what it can see (the request it
 * forwards and the usage the answer reports), and it is only as good as that upstream billing
 * matches those prices and that report. What it does:
 *
 * - Before a call goes upstream it is priced at its worst case (`reservationFor`): every byte of
 *   the forwarded body as an input token at the dearest input rate the body can be billed at, a
 *   fixed allowance for what the API adds around the body and for each image, and the capped
 *   `max_tokens` as output. A call whose cost that cannot bound (input that is not in the body,
 *   features billed on top of tokens, no usable `max_tokens`) is refused.
 * - It is admitted only if the spend recorded so far, plus every reservation still in flight, plus
 *   its own reservation stays within the ceiling. The check and the reservation are one
 *   synchronous step, so overlapping calls are counted against the same balance.
 * - When it ends, its reservation is released and what it used, as the answer reports it (input,
 *   cache writes, cache reads, output), is recorded. If the use cannot be read or is incomplete or
 *   invalid (an error, a cut stream, a missing or malformed counter; see `usageOf`) the whole
 *   reservation is recorded as spent.
 * - If a call reports more than its reservation, or recorded spend passes the ceiling, the estimate
 *   was wrong: the proxy latches a breach, refuses every later call, and the live cases fail on it.
 *   Calls already in flight at that moment still finish; their spend is recorded.
 *
 * Only models whose list prices are at or below Claude Opus 5.5's are admitted (`PRICED_MODELS`),
 * and every call is priced at Opus 5.5's rates whatever model runs. Refused calls answer 429 and
 * are counted; a live case fails on any. `memory-live-acceptance.yml` writes the key file and puts
 * `liveUsageLine` in the step summary.
 */
import { readFileSync, unlinkSync } from "node:fs";
import { createServer, type IncomingMessage, type Server, type ServerResponse } from "node:http";
import type { AddressInfo } from "node:net";

/**
 * The live key, read once from `file` and the file removed at once: never in an environment, an
 * argument or a file an agent could find later. `undefined` when no file is named.
 */
export function readLiveKeyFile(file: string | undefined): string | undefined {
  if (!file) return undefined;
  const key = readFileSync(file, "utf8").trim();
  unlinkSync(file);
  if (!key) throw new Error("the live key file is empty");
  return key;
}

/** Tokens by billing class. `cacheWrite` counts every cache write; `cacheWrite1h` the 1-hour ones among them. */
export type LiveUsage = { input: number; output: number; cacheRead: number; cacheWrite: number; cacheWrite1h?: number };

/**
 * Claude Opus 5.5's rates in tenths of a micro-dollar per token ($ per million tokens × 10), so
 * every sum is an exact integer: input $4, output $20, 5-minute cache write $5 (1.25×), 1-hour
 * cache write $8 (2×), cache read $0.20.
 */
const RATE = { input: 40, output: 200, cacheWrite5m: 50, cacheWrite1h: 80, cacheRead: 2 } as const;
/** Units per dollar. */
const UNITS = 10_000_000;
const toUnits = (usd: number) => Math.round(usd * UNITS);
const toUsd = (units: number) => units / UNITS;

/** What `u` costs, in units, at Claude Opus 5.5's rates. */
function unitsFor(u: LiveUsage): number {
  const longWrites = Math.min(u.cacheWrite1h ?? 0, u.cacheWrite);
  return (
    u.input * RATE.input +
    u.output * RATE.output +
    (u.cacheWrite - longWrites) * RATE.cacheWrite5m +
    longWrites * RATE.cacheWrite1h +
    u.cacheRead * RATE.cacheRead
  );
}

/** What `u` costs at Claude Opus 5.5's rates, in dollars, whatever model ran. */
export const priced = (u: LiveUsage) => toUsd(unitsFor(u));

/**
 * The models a call may name. Each one's first-party list prices are at or below Claude Opus 5.5's
 * for every billing class the proxy counts (Anthropic's published table as of 2026-11: Opus 5.5
 * $4 in / $20 out, Sonnet 5.5 $2 / $10, Haiku 5.5 $0.10 / $0.50, $0.50 / $2.50 past 100K input,
 * with cache writes and reads at the same or smaller multiples of input). Assumed, not checked at
 * run time: those prices, that `api.anthropic.com` bills at them, and that Opus 5.5 has no
 * long-context premium. Claude Fable 5.2 ($8 / $40) costs more and is left out, as is any model not
 * named here: fail closed rather than guess a price.
 */
export const PRICED_MODELS: ReadonlySet<string> = new Set(["claude-opus-5-5", "claude-sonnet-5-5", "claude-haiku-5-5"]);

/**
 * Input tokens reserved for what the API adds around the body on every call: the chat template,
 * the tool-use system prompt (a few hundred tokens), thinking instructions. Generous on purpose.
 */
export const OVERHEAD_TOKENS = 4096;
/**
 * Input tokens reserved for each image block, whatever its source. The API downscales an image
 * before the model reads it, so one costs a bounded number of tokens (a few thousand at most on
 * current models) however many bytes it is; this is about twice that bound. A base64 image's bytes
 * are counted as well, as part of the body.
 */
export const IMAGE_TOKENS = 10_000;

/**
 * Top-level request fields whose cost the reservation bounds. Anything else (`speed`, `fallbacks`,
 * `mcp_servers`, `container`, `thread`, `inference_geo`, a field added later) may bill on top of
 * the tokens in the body or bring input from elsewhere, so a request with one is refused.
 * `thinking` is removed before forwarding (see `admit`).
 */
const BOUNDED_FIELDS = new Set([
  "model",
  "messages",
  "system",
  "tools",
  "tool_choice",
  "max_tokens",
  "stream",
  "metadata",
  "stop_sequences",
  "temperature",
  "top_p",
  "top_k",
  "thinking",
  "output_config",
  "context_management",
  "cache_control",
]);

type Json = Record<string, unknown>;
const isObject = (v: unknown): v is Json => typeof v === "object" && v !== null && !Array.isArray(v);

/** What scanning a body found: the image blocks, the dearest cache TTL, or why it cannot be bounded. */
function scan(value: unknown, found: { images: number; cache: "none" | "5m" | "1h"; unbounded?: string }): void {
  if (Array.isArray(value)) {
    for (const v of value) scan(v, found);
    return;
  }
  if (!isObject(value)) return;
  const cache = value["cache_control"];
  if (isObject(cache)) found.cache = cache["ttl"] === "1h" || found.cache === "1h" ? "1h" : "5m";
  const type = value["type"];
  const source = value["source"];
  if (type === "image") found.images++;
  if (type === "document" && isObject(source) && source["type"] !== "text" && source["type"] !== "content")
    // A PDF's pages are read as text and as images: its tokens are not bounded by its bytes.
    found.unbounded ??= `a ${String(source["type"])} document`;
  if (type === "container_upload") found.unbounded ??= "a container upload";
  for (const v of Object.values(value)) scan(v, found);
}

/** A request's worst-case cost, or why it has none. */
export type Reservation =
  { units: number; usd: number; inputTokens: number; outputTokens: number } | { refuse: string };

/**
 * The most `request` (already as forwarded, `max_tokens` capped) can cost, in units and dollars.
 * `bodyBytes` is the UTF-8 length of the body that goes upstream.
 *
 * Input: one token per byte of the body. The tokenizer works on bytes and every token stands for at
 * least one byte of the text the model reads; that text is the body's strings (JSON encoding only
 * ever adds bytes: quotes, keys, escapes), so the body's length bounds their tokens. What the body
 * does not hold is added: `OVERHEAD_TOKENS` for the template around it and `IMAGE_TOKENS` per image.
 * Input that is not in the body at all (a PDF, a file or container reference, server tools that
 * fetch or search) cannot be bounded and the request is refused. Every input token is priced at
 * the dearest class the body allows: a 1-hour cache write if any `cache_control` asks for one, a
 * 5-minute write if any `cache_control` is present, plain input otherwise (cache reads are cheaper
 * than all three).
 *
 * Output: `max_tokens`, which bounds everything the model writes, thinking included.
 */
export function reservationFor(request: Json, bodyBytes: number): Reservation {
  for (const field of Object.keys(request))
    if (!BOUNDED_FIELDS.has(field)) return { refuse: `the request's \`${field}\` cannot be bounded` };
  const maxTokens = request["max_tokens"];
  if (typeof maxTokens !== "number" || !Number.isSafeInteger(maxTokens) || maxTokens < 1)
    return { refuse: "the request has no usable max_tokens" };
  const model = request["model"];
  if (typeof model !== "string" || !PRICED_MODELS.has(model))
    return { refuse: `the model ${JSON.stringify(model)} is not one priced at or below Claude Opus 5.5's rates` };
  if ("thinking" in request) return { refuse: "thinking is removed before a request is priced" };
  const tools = request["tools"];
  if (tools !== undefined && !Array.isArray(tools)) return { refuse: "the request's tools are not a list" };
  for (const tool of tools ?? []) {
    // A typed tool is Anthropic's: server tools (search, fetch, code execution, an advisor) bill
    // on top of tokens or read input from elsewhere. Only the caller's own tools are bounded.
    const type = isObject(tool) ? tool["type"] : undefined;
    if (!isObject(tool) || (type !== undefined && type !== "custom"))
      return { refuse: `the request offers a ${String(type)} tool` };
  }
  const management = request["context_management"];
  if (management !== undefined) {
    const edits = isObject(management) ? management["edits"] : undefined;
    if (
      !Array.isArray(edits) ||
      edits.some((e) => !isObject(e) || typeof e["type"] !== "string" || !e["type"].startsWith("clear_"))
    )
      // Compaction samples a summary on top of the answer; only clearing edits are bounded.
      return { refuse: "the request's context management cannot be bounded" };
  }
  const found: { images: number; cache: "none" | "5m" | "1h"; unbounded?: string } = { images: 0, cache: "none" };
  scan(request, found);
  if (found.unbounded) return { refuse: `the request holds ${found.unbounded}` };
  const inputRate = found.cache === "1h" ? RATE.cacheWrite1h : found.cache === "5m" ? RATE.cacheWrite5m : RATE.input;
  const inputTokens = bodyBytes + OVERHEAD_TOKENS + found.images * IMAGE_TOKENS;
  const units = inputTokens * inputRate + maxTokens * RATE.output;
  return { units, usd: toUsd(units), inputTokens, outputTokens: maxTokens };
}

/** What an answer says a call used, or why that cannot be trusted. */
export type Metered = { usage: LiveUsage } | { unmetered: string };

/** The usage counters read; each is `undefined` until reported. */
type Counters = {
  input?: number | undefined;
  output?: number | undefined;
  cacheRead?: number | undefined;
  cacheWrite?: number | undefined;
  write5m?: number | undefined;
  write1h?: number | undefined;
};

/** A value for a message: numbers as written (NaN and Infinity too), the rest as JSON. */
const show = (v: unknown) => (typeof v === "number" ? String(v) : (JSON.stringify(v) ?? typeof v));

const isCount = (v: unknown): v is number => typeof v === "number" && Number.isSafeInteger(v) && v >= 0;

/**
 * Reads the counters of one `usage` object into `into`, each present one replacing what was there
 * (a stream's later values are cumulative). A counter must be a non-negative integer; `null` is how
 * the API says a counter is not reported, and counts as absent. Anything else present (a negative
 * or fractional number, a string, NaN, a `cache_creation` that is not an object) makes the whole
 * answer's usage untrustworthy: the reason is returned. Other fields (`service_tier`,
 * `server_tool_use`, ...) are not counters and are ignored; what they could bill is refused before
 * the call goes (`reservationFor`).
 */
function readCounters(u: Json, into: Counters): string | undefined {
  const fields = [
    ["input_tokens", "input"],
    ["output_tokens", "output"],
    ["cache_read_input_tokens", "cacheRead"],
    ["cache_creation_input_tokens", "cacheWrite"],
  ] as const;
  for (const [field, key] of fields) {
    const v = u[field];
    if (v === undefined || v === null) continue;
    if (!isCount(v)) return `usage.${field} is ${show(v)}`;
    into[key] = v;
  }
  const split = u["cache_creation"];
  if (split === undefined || split === null) return undefined;
  if (!isObject(split)) return `usage.cache_creation is ${JSON.stringify(split)}`;
  for (const [field, key] of [
    ["ephemeral_5m_input_tokens", "write5m"],
    ["ephemeral_1h_input_tokens", "write1h"],
  ] as const) {
    const v = split[field];
    if (v === undefined || v === null) continue;
    if (!isCount(v)) return `usage.cache_creation.${field} is ${show(v)}`;
    into[key] = v;
  }
  return undefined;
}

/**
 * The final counters as `LiveUsage`, or why they are incomplete. `input_tokens` and
 * `output_tokens` are required. Cache writes are priced conservatively: with a 5-minute/1-hour
 * split that adds up to the total, each part at its own rate; with no split, or one that does not
 * add up to the total, the larger of the total and the split's sum, all at the 1-hour rate.
 */
function finish(c: Counters): Metered {
  if (c.input === undefined) return { unmetered: "the answer's usage has no input_tokens" };
  if (c.output === undefined) return { unmetered: "the answer's final usage has no output_tokens" };
  const hasSplit = c.write5m !== undefined || c.write1h !== undefined;
  const splitSum = (c.write5m ?? 0) + (c.write1h ?? 0);
  const total = c.cacheWrite ?? (hasSplit ? splitSum : 0);
  let cacheWrite = total;
  let cacheWrite1h = total;
  if (hasSplit && splitSum === total) cacheWrite1h = c.write1h ?? 0;
  else if (hasSplit) cacheWrite = cacheWrite1h = Math.max(total, splitSum);
  return { usage: { input: c.input, output: c.output, cacheRead: c.cacheRead ?? 0, cacheWrite, cacheWrite1h } };
}

/**
 * What the answer says the call used, or why that cannot be trusted (and the call is charged its
 * whole reservation). Not a success, an error event, an unparseable line or usage, a stream cut
 * before `message_stop`, a missing `input_tokens` or final `output_tokens`, or any counter that is
 * not a non-negative integer: all unmetered.
 *
 * A JSON answer must be a message whose `usage` holds both required counters. A stream's
 * `message_start` gives the input classes; each `message_delta` repeats cumulative totals, so the
 * last value of each counter wins (summing them would count input twice). `input_tokens` may come
 * from `message_start` or a later delta; `output_tokens` must be in the last `message_delta`'s
 * usage (the one at `message_start` is a placeholder).
 */
export function usageOf(status: number, text: string): Metered {
  if (status < 200 || status >= 300) return { unmetered: `the answer is HTTP ${status}` };
  const counters: Counters = {};
  if (!text.includes("event:")) {
    let message: unknown;
    try {
      message = JSON.parse(text) as unknown;
    } catch {
      return { unmetered: "the answer is not JSON" };
    }
    if (!isObject(message) || message["type"] !== "message") return { unmetered: "the answer is not a message" };
    if (!isObject(message["usage"])) return { unmetered: "the answer has no usage" };
    const bad = readCounters(message["usage"], counters);
    return bad ? { unmetered: bad } : finish(counters);
  }
  let started = false;
  let stopped = false;
  let finalOutput: number | undefined;
  for (const line of text.split("\n")) {
    if (!line.startsWith("data: ")) continue;
    let data: unknown;
    try {
      data = JSON.parse(line.slice(6));
    } catch {
      return { unmetered: "the stream has a line that is not JSON" };
    }
    if (!isObject(data)) continue;
    const type = data["type"];
    if (type === "error") return { unmetered: "the stream ended in an error" };
    if (type === "message_start") {
      const message = data["message"];
      if (!isObject(message) || !isObject(message["usage"])) return { unmetered: "message_start has no usage" };
      const bad = readCounters(message["usage"], counters);
      if (bad) return { unmetered: bad };
      started = true;
    }
    if (type === "message_delta") {
      const usage = data["usage"];
      if (!isObject(usage)) return { unmetered: "a message_delta has no usage" };
      const bad = readCounters(usage, counters);
      if (bad) return { unmetered: bad };
      const out = usage["output_tokens"];
      finalOutput = isCount(out) ? out : undefined;
    }
    if (type === "message_stop") stopped = true;
  }
  if (!started) return { unmetered: "the stream has no message_start" };
  if (!stopped) return { unmetered: "the stream ended before message_stop" };
  return finish({ ...counters, output: finalOutput });
}

export function readBody(req: IncomingMessage): Promise<string> {
  return new Promise((done, fail) => {
    const chunks: Buffer[] = [];
    req.on("data", (d: Buffer) => chunks.push(d));
    req.on("end", () => done(Buffer.concat(chunks).toString("utf8")));
    req.on("error", fail);
  });
}

export function listen(server: Server): Promise<string> {
  return new Promise((done) =>
    server.listen(0, "127.0.0.1", () => done(`http://127.0.0.1:${(server.address() as AddressInfo).port}`)),
  );
}

export interface LiveProxyCaps {
  /** Calls past this many are refused. */
  maxCalls: number;
  /** The ceiling: recorded spend plus reservations in flight never passes this, in dollars. */
  maxUsd: number;
  /** Each call's `max_tokens` is cut to this before it is priced. */
  maxTokens: number;
  /** Where the calls go, with the real key. */
  upstream: string;
}

/** What the proxy counted: tokens by class, calls, and the reservations behind the ceiling. */
export type LiveProxyUsage = Required<LiveUsage> & {
  /** Calls admitted, each with a reservation. */
  calls: number;
  /** Calls refused: past the call cap, past the ceiling, or not bounded. */
  refused: number;
  /** Calls whose use could not be read or was incomplete or invalid, recorded at their whole reservation. */
  unmetered: number;
  /** What those calls were recorded at, in dollars. */
  unmeteredUsd: number;
  /** Why each of those calls was unmetered, one entry per call. */
  unmeteredReasons: string[];
  /** Calls that reported more than their reservation (recorded as reported). */
  overruns: number;
  /**
   * Why the estimate was breached (a call over its reservation, recorded spend over the ceiling),
   * one entry per breach. Once there is one, every later call is refused; a live case fails on any.
   */
  breaches: string[];
  /** Reservations in flight now, in dollars. */
  reservedUsd: number;
  /** The most ever in flight at once, in dollars. */
  peakReservedUsd: number;
  /** Why calls were refused, one entry per refusal. */
  refusals: string[];
};

/** All the proxy has recorded as spent, in dollars: reported use plus unmetered reservations. */
export const spentUsd = (usage: LiveProxyUsage) => priced(usage) + usage.unmeteredUsd;

/** One forwarded call, for a case that checks what the model was sent and said. */
export interface LiveExchange<R> {
  /** The body as the client sent it. */
  body: string;
  /** The request as forwarded. */
  request: R;
  status: number;
  /** The answer, as sent back. */
  text: string;
}

/**
 * The live proxy: the real key upstream, `max_tokens` capped, calls capped, every call reserved
 * against the dollar ceiling before it goes (see the file's comment), usage kept.
 */
export async function liveProxy<R extends { max_tokens?: number }>(
  key: string,
  caps: LiveProxyCaps,
  /** Which forwarded requests to keep in `requests`; none by default. */
  keep: (request: R) => boolean = () => false,
  /** Called with each forwarded call once it ends. */
  observe?: (exchange: LiveExchange<R>) => void,
): Promise<{ server: Server; url: string; requests: R[]; usage: LiveProxyUsage }> {
  const requests: R[] = [];
  const usage: LiveProxyUsage = {
    input: 0,
    output: 0,
    cacheRead: 0,
    cacheWrite: 0,
    cacheWrite1h: 0,
    calls: 0,
    refused: 0,
    unmetered: 0,
    unmeteredUsd: 0,
    unmeteredReasons: [],
    overruns: 0,
    breaches: [],
    reservedUsd: 0,
    peakReservedUsd: 0,
    refusals: [],
  };
  const ceiling = toUnits(caps.maxUsd);
  let recorded = 0; // units
  let outstanding = 0; // units
  let overCeiling = false;
  const refuse = (res: ServerResponse, why: string) => {
    usage.refused++;
    usage.refusals.push(why);
    res.writeHead(429, { "content-type": "application/json" });
    res.end(JSON.stringify({ type: "error", error: { type: "rate_limit_error", message: `test cap: ${why}` } }));
  };

  const server = createServer((req, res) => {
    void (async () => {
      const body = await readBody(req);
      const path = (req.url ?? "").split("?")[0];
      if (req.method !== "POST" || path !== "/v1/messages") {
        // Token counts and anything else are answered here and never forwarded.
        res.writeHead(200, { "content-type": "application/json" });
        res.end(JSON.stringify({ input_tokens: 1 }));
        return;
      }

      // From here to the reservation nothing awaits: the check and the reservation are one step.
      if (usage.breaches.length) return refuse(res, `cap-breach: ${usage.breaches[0]}`);
      if (usage.calls >= caps.maxCalls) return refuse(res, `past ${caps.maxCalls} calls`);
      let request: R & Json;
      try {
        const parsed = JSON.parse(body) as unknown;
        if (!isObject(parsed)) return refuse(res, "the request is not a JSON object");
        request = parsed as R & Json;
      } catch {
        return refuse(res, "the request is not JSON");
      }
      const asked = request["max_tokens"];
      if (typeof asked !== "number" || !Number.isSafeInteger(asked) || asked < 1)
        return refuse(res, "the request has no usable max_tokens");
      request["max_tokens"] = Math.min(asked, caps.maxTokens);
      // Thinking happens inside max_tokens; a thinking budget may not fit under the cap, so it goes.
      delete request["thinking"];
      const forwarded = JSON.stringify(request);
      const reservation = reservationFor(request, Buffer.byteLength(forwarded, "utf8"));
      if ("refuse" in reservation) return refuse(res, reservation.refuse);
      if (recorded + outstanding + reservation.units > ceiling)
        return refuse(
          res,
          `$${toUsd(reservation.units).toFixed(4)} reserved would pass the $${caps.maxUsd} ceiling ` +
            `($${toUsd(recorded).toFixed(4)} spent, $${toUsd(outstanding).toFixed(4)} in flight)`,
        );
      outstanding += reservation.units;
      usage.calls++;
      usage.reservedUsd = toUsd(outstanding);
      usage.peakReservedUsd = Math.max(usage.peakReservedUsd, usage.reservedUsd);
      if (keep(request)) requests.push(request);

      let status = 502;
      let text = "";
      let contentType = "application/json";
      try {
        const headers: Record<string, string> = {
          "content-type": "application/json",
          "x-api-key": key,
          "anthropic-version": String(req.headers["anthropic-version"] ?? "2023-06-01"),
          "accept-encoding": "identity",
        };
        if (req.headers["anthropic-beta"]) headers["anthropic-beta"] = String(req.headers["anthropic-beta"]);
        const upstream = await fetch(`${caps.upstream}${req.url}`, { method: "POST", headers, body: forwarded });
        status = upstream.status;
        contentType = upstream.headers.get("content-type") ?? contentType;
        text = await upstream.text();
      } catch (error: unknown) {
        // The detail goes to the test's log only; the agent gets a fixed message, never a stack.
        console.error("live proxy: upstream call failed", error);
        status = 502;
        text = JSON.stringify({ type: "error", error: { type: "api_error", message: "upstream call failed" } });
      } finally {
        outstanding -= reservation.units;
        usage.reservedUsd = toUsd(outstanding);
        const metered = usageOf(status, text);
        if ("usage" in metered) {
          const used = metered.usage;
          usage.input += used.input;
          usage.output += used.output;
          usage.cacheRead += used.cacheRead;
          usage.cacheWrite += used.cacheWrite;
          usage.cacheWrite1h += used.cacheWrite1h ?? 0;
          const cost = unitsFor(used);
          recorded += cost;
          if (cost > reservation.units) {
            usage.overruns++;
            usage.breaches.push(
              `a call reported $${toUsd(cost).toFixed(4)}, over its $${reservation.usd.toFixed(4)} reservation`,
            );
          }
        } else {
          // Nothing trustworthy says what it used: it is taken to have used all it could.
          recorded += reservation.units;
          usage.unmetered++;
          usage.unmeteredUsd += reservation.usd;
          usage.unmeteredReasons.push(metered.unmetered);
        }
        if (recorded > ceiling && !overCeiling) {
          overCeiling = true;
          usage.breaches.push(`recorded spend $${toUsd(recorded).toFixed(4)} passed the $${caps.maxUsd} ceiling`);
        }
        if (usage.breaches.length) console.error(`live proxy: CAP BREACH: ${usage.breaches.join("; ")}`);
      }
      observe?.({ body, request, status, text });
      res.writeHead(status, { "content-type": contentType });
      res.end(text);
    })().catch((error: unknown) => {
      console.error("live proxy: request failed", error);
      if (res.headersSent) return;
      res.writeHead(502, { "content-type": "application/json" });
      res.end(JSON.stringify({ type: "error", error: { type: "api_error", message: "live proxy failed" } }));
    });
  });
  return { server, url: await listen(server), requests, usage };
}

/** The step summary's line for a live case's spend. */
export const liveUsageLine = (model: string, usage: LiveProxyUsage) =>
  (usage.breaches.length ? `CAP BREACH (later calls refused): ${usage.breaches.join("; ")}; ` : "") +
  `model ${model}: ${usage.calls} calls (${usage.refused} refused), ` +
  `${usage.input} input, ${usage.output} output, ${usage.cacheRead} cache read, ` +
  `${usage.cacheWrite} cache write tokens; an estimated $${spentUsd(usage).toFixed(4)} at Opus 5.5 list prices; ` +
  `${usage.calls} reserved (peak $${usage.peakReservedUsd.toFixed(4)} in flight), ` +
  `${usage.unmetered} charged at their reservation ($${usage.unmeteredUsd.toFixed(4)}` +
  (usage.unmetered ? `: ${[...new Set(usage.unmeteredReasons)].join("; ")}` : "") +
  "), " +
  `${usage.overruns} over their reservation` +
  (usage.refusals.length ? `; refused: ${[...new Set(usage.refusals)].join("; ")}` : "") +
  "\n";
