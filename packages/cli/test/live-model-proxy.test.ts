/**
 * The shared live-model proxy's dollar ceiling (`live-model-proxy.ts`), against a local mock
 * upstream that reports made-up usage: no key, no network, no spend. Every call is reserved at its
 * worst case before it goes upstream; it is admitted only while recorded spend plus reservations in
 * flight plus its own stays within the ceiling; on its end the reservation is released and the
 * reported use recorded, or the whole reservation when the use cannot be read; a call whose cost
 * cannot be bounded is refused; a use that is incomplete or invalid is charged at the whole
 * reservation; a call over its reservation, or spend over the ceiling, latches a breach that refuses
 * every later call; a model not priced at or below Claude Opus 5.5's rates is refused.
 */
import { once } from "node:events";
import { createServer, type Server, type ServerResponse } from "node:http";
import { afterEach, describe, expect, it } from "vitest";
import {
  IMAGE_TOKENS,
  type LiveUsage,
  OVERHEAD_TOKENS,
  listen,
  liveProxy,
  liveUsageLine,
  readBody,
  reservationFor,
  spentUsd,
  usageOf,
} from "./live-model-proxy.js";

type Answer = (res: ServerResponse) => void;

/** A Messages endpoint that answers each call with the next queued answer, or holds it until `release`. */
async function mockUpstream() {
  const seen: { url: string; body: Record<string, unknown>; key: string }[] = [];
  const answers: Answer[] = [];
  const held: (() => void)[] = [];
  let hold = false;
  const server: Server = createServer((req, res) => {
    void readBody(req).then((body) => {
      seen.push({
        url: req.url ?? "",
        body: JSON.parse(body) as Record<string, unknown>,
        key: String(req.headers["x-api-key"]),
      });
      const answer = answers.shift() ?? json({ input_tokens: 10, output_tokens: 10 });
      if (hold) held.push(() => answer(res));
      else answer(res);
    });
  });
  const url = await listen(server);
  return {
    server,
    url,
    seen,
    answers,
    hold: () => (hold = true),
    /** Answers every held call. */
    release: () => {
      hold = false;
      for (const go of held.splice(0)) go();
    },
    heldCount: () => held.length,
  };
}

/** A JSON message answer with this usage (none when `usage` is undefined). */
const json =
  (usage: Record<string, unknown> | undefined): Answer =>
  (res) => {
    res.writeHead(200, { "content-type": "application/json" });
    res.end(
      JSON.stringify({
        type: "message",
        id: "msg_1",
        role: "assistant",
        content: [{ type: "text", text: "ok" }],
        ...(usage ? { usage } : {}),
      }),
    );
  };

/** Streamed answer text: `message_start` with `start` usage, one `message_delta` per `deltas` entry. */
function sse(start: unknown, deltas: unknown[], stop = true): string {
  const events: [string, unknown][] = [
    ["message_start", { type: "message_start", message: { id: "msg_1", type: "message", usage: start } }],
    ["content_block_delta", { type: "content_block_delta", index: 0, delta: { type: "text_delta", text: "ok" } }],
    ...deltas.map((usage): [string, unknown] => [
      "message_delta",
      { type: "message_delta", delta: { stop_reason: "end_turn" }, usage },
    ]),
  ];
  if (stop) events.push(["message_stop", { type: "message_stop" }]);
  return events.map(([event, data]) => `event: ${event}\ndata: ${JSON.stringify(data)}\n\n`).join("");
}

/** A JSON message answer's text with this usage. */
const jsonText = (usage: unknown) => JSON.stringify({ type: "message", id: "msg_1", content: [], usage });

/** The use `usageOf` read, or fails the test with why it read none. */
function used(status: number, text: string): LiveUsage {
  const metered = usageOf(status, text);
  if ("unmetered" in metered) throw new Error(metered.unmetered);
  return metered.usage;
}
/** Why `usageOf` read no trustworthy use, or `undefined` when it read one. */
const unmetered = (text: string) => {
  const metered = usageOf(200, text);
  return "unmetered" in metered ? metered.unmetered : undefined;
};

/** A streamed answer; `stop: false` cuts it before `message_stop`. */
const stream =
  (start: Record<string, unknown>, delta: Record<string, unknown>, stop = true): Answer =>
  (res) => {
    const events: [string, unknown][] = [
      ["message_start", { type: "message_start", message: { id: "msg_1", type: "message", usage: start } }],
      ["content_block_delta", { type: "content_block_delta", index: 0, delta: { type: "text_delta", text: "ok" } }],
      ["message_delta", { type: "message_delta", delta: { stop_reason: "end_turn" }, usage: delta }],
    ];
    if (stop) events.push(["message_stop", { type: "message_stop" }]);
    res.writeHead(200, { "content-type": "text/event-stream" });
    for (const [event, data] of events) res.write(`event: ${event}\ndata: ${JSON.stringify(data)}\n\n`);
    res.end();
  };

const MAX_TOKENS = 1000;
/** A request as the proxy forwards it: `max_tokens` already within the cap, no thinking. */
const request = (text = "hello", extra: Record<string, unknown> = {}) => ({
  model: "claude-haiku-5-5",
  max_tokens: MAX_TOKENS,
  messages: [{ role: "user", content: text }],
  ...extra,
});
/** What the proxy reserves for `r`, in dollars. */
function reserved(r: Record<string, unknown>): number {
  const reservation = reservationFor(r, Buffer.byteLength(JSON.stringify(r), "utf8"));
  if ("refuse" in reservation) throw new Error(reservation.refuse);
  return reservation.usd;
}
/** One unit, the proxy's smallest amount. */
const UNIT = 1e-7;

const closing: Server[] = [];
afterEach(async () => {
  for (const server of closing.splice(0)) {
    server.close();
    server.closeAllConnections();
    await once(server, "close").catch(() => undefined);
  }
});

async function setup(maxUsd: number, maxCalls = 40) {
  const upstream = await mockUpstream();
  const proxy = await liveProxy("test-key-not-real", {
    maxCalls,
    maxUsd,
    maxTokens: MAX_TOKENS,
    upstream: upstream.url,
  });
  closing.push(upstream.server, proxy.server);
  const send = (body: unknown, path = "/v1/messages?beta=true") =>
    fetch(`${proxy.url}${path}`, {
      method: "POST",
      headers: { "content-type": "application/json", "anthropic-version": "2023-06-01" },
      body: typeof body === "string" ? body : JSON.stringify(body),
    });
  return { upstream, proxy, send };
}

describe("reservationFor", () => {
  it("bounds input by the body's bytes plus the overhead, at the dearest input rate the body allows, and output by max_tokens", () => {
    const r = request("x".repeat(1000));
    const bytes = Buffer.byteLength(JSON.stringify(r), "utf8");
    const plain = reservationFor(r, bytes);
    expect(plain).toMatchObject({ inputTokens: bytes + OVERHEAD_TOKENS, outputTokens: MAX_TOKENS });
    expect("usd" in plain && plain.usd).toBeCloseTo(((bytes + OVERHEAD_TOKENS) * 4 + MAX_TOKENS * 20) / 1e6, 10);

    const cached = { ...r, cache_control: { type: "ephemeral" } };
    const cachedBytes = Buffer.byteLength(JSON.stringify(cached), "utf8");
    expect("usd" in reservationFor(cached, cachedBytes) && reservationFor(cached, cachedBytes)).toMatchObject({
      usd: ((cachedBytes + OVERHEAD_TOKENS) * 5 + MAX_TOKENS * 20) / 1e6,
    });
    const hour = { ...r, system: [{ type: "text", text: "s", cache_control: { type: "ephemeral", ttl: "1h" } }] };
    const hourBytes = Buffer.byteLength(JSON.stringify(hour), "utf8");
    expect(reservationFor(hour, hourBytes)).toMatchObject({
      usd: ((hourBytes + OVERHEAD_TOKENS) * 8 + MAX_TOKENS * 20) / 1e6,
    });
  });

  it("adds an allowance per image, however small its bytes", () => {
    const image = {
      ...request(),
      messages: [
        {
          role: "user",
          content: [
            { type: "image", source: { type: "url", url: "https://example.invalid/a.png" } },
            { type: "text", text: "what is this" },
          ],
        },
      ],
    };
    const bytes = Buffer.byteLength(JSON.stringify(image), "utf8");
    expect(reservationFor(image, bytes)).toMatchObject({ inputTokens: bytes + OVERHEAD_TOKENS + IMAGE_TOKENS });
  });

  it("refuses what it cannot bound", () => {
    const refusal = (r: Record<string, unknown>) => {
      const reservation = reservationFor(r, JSON.stringify(r).length);
      return "refuse" in reservation ? reservation.refuse : undefined;
    };
    expect(refusal({ model: "m", messages: [] })).toMatch(/max_tokens/);
    expect(refusal({ ...request(), max_tokens: "lots" })).toMatch(/max_tokens/);
    expect(refusal({ ...request(), speed: "fast" })).toMatch(/speed/);
    expect(refusal({ ...request(), fallbacks: "default" })).toMatch(/fallbacks/);
    expect(refusal({ ...request(), mcp_servers: [] })).toMatch(/mcp_servers/);
    expect(refusal({ ...request(), tools: [{ type: "web_search_20260318", name: "web_search" }] })).toMatch(
      /web_search/,
    );
    expect(refusal({ ...request(), context_management: { edits: [{ type: "compact_20260112" }] } })).toMatch(
      /context management/,
    );
    expect(
      refusal({
        ...request(),
        messages: [
          {
            role: "user",
            content: [
              { type: "document", source: { type: "base64", media_type: "application/pdf", data: "JVBERi0=" } },
            ],
          },
        ],
      }),
    ).toMatch(/base64 document/);
    // The caller's own tools and clearing edits are bounded.
    expect(
      refusal({
        ...request(),
        tools: [{ name: "Read", description: "read", input_schema: { type: "object" } }],
        context_management: { edits: [{ type: "clear_tool_uses_20250919" }] },
      }),
    ).toBeUndefined();
  });
});

describe("usageOf", () => {
  it("takes a stream's last cumulative value per class, not their sum", () => {
    const res = {
      writeHead: () => undefined,
      write: (s: string) => chunks.push(s),
      end: () => undefined,
    };
    const chunks: string[] = [];
    stream(
      { input_tokens: 100, output_tokens: 1, cache_read_input_tokens: 50, cache_creation_input_tokens: 20 },
      { input_tokens: 100, output_tokens: 30, cache_read_input_tokens: 50, cache_creation_input_tokens: 20 },
    )(res as unknown as ServerResponse);
    expect(used(200, chunks.join(""))).toEqual({
      input: 100,
      output: 30,
      cacheRead: 50,
      cacheWrite: 20,
      // No 5-minute/1-hour split reported: every write counts at the 1-hour rate.
      cacheWrite1h: 20,
    });
  });

  it("reads a JSON answer's required and cache counters; null is an unreported counter", () => {
    expect(
      used(
        200,
        jsonText({
          input_tokens: 7,
          output_tokens: 3,
          cache_read_input_tokens: null,
          cache_creation_input_tokens: 30,
          cache_creation: { ephemeral_5m_input_tokens: 10, ephemeral_1h_input_tokens: 20 },
          service_tier: "standard",
        }),
      ),
    ).toEqual({ input: 7, output: 3, cacheRead: 0, cacheWrite: 30, cacheWrite1h: 20 });
  });

  it("prices a cache-write split that does not add up to its total at the larger, all at the 1-hour rate", () => {
    const write = (total: number | undefined, m5: number, h1: number) =>
      used(
        200,
        jsonText({
          input_tokens: 1,
          output_tokens: 1,
          ...(total === undefined ? {} : { cache_creation_input_tokens: total }),
          cache_creation: { ephemeral_5m_input_tokens: m5, ephemeral_1h_input_tokens: h1 },
        }),
      );
    expect(write(10, 50, 50)).toMatchObject({ cacheWrite: 100, cacheWrite1h: 100 });
    expect(write(300, 50, 50)).toMatchObject({ cacheWrite: 300, cacheWrite1h: 300 });
    expect(write(undefined, 60, 40)).toMatchObject({ cacheWrite: 100, cacheWrite1h: 40 });
  });

  it("reads no use from a JSON answer missing a required counter or holding an invalid one", () => {
    expect(unmetered(jsonText({ output_tokens: 5 }))).toMatch(/no input_tokens/);
    expect(unmetered(jsonText({ input_tokens: 5 }))).toMatch(/no output_tokens/);
    expect(unmetered(jsonText({ input_tokens: null, output_tokens: 5 }))).toMatch(/no input_tokens/);
    for (const bad of [-1, 1.5, "12", Number.MAX_SAFE_INTEGER + 2, true, {}])
      expect(unmetered(jsonText({ input_tokens: bad, output_tokens: 5 })), JSON.stringify(bad)).toMatch(
        /usage\.input_tokens is/,
      );
    // JSON has no NaN or Infinity: a number too large for a double parses to Infinity.
    expect(unmetered('{"type":"message","usage":{"input_tokens":1,"output_tokens":1e400}}')).toMatch(
      /usage\.output_tokens is/,
    );
    expect(unmetered(jsonText({ input_tokens: 1, output_tokens: 1, cache_read_input_tokens: -3 }))).toMatch(
      /cache_read_input_tokens/,
    );
    expect(unmetered(jsonText({ input_tokens: 1, output_tokens: 1, cache_creation_input_tokens: 2.5 }))).toMatch(
      /cache_creation_input_tokens/,
    );
    expect(unmetered(jsonText({ input_tokens: 1, output_tokens: 1, cache_creation: 40 }))).toMatch(
      /usage\.cache_creation is/,
    );
    expect(
      unmetered(jsonText({ input_tokens: 1, output_tokens: 1, cache_creation: { ephemeral_1h_input_tokens: "9" } })),
    ).toMatch(/ephemeral_1h_input_tokens/);
    expect(
      unmetered(jsonText({ input_tokens: 1, output_tokens: 1, cache_creation: { ephemeral_5m_input_tokens: -1 } })),
    ).toMatch(/ephemeral_5m_input_tokens/);
  });

  it("takes a stream's input from message_start or a later delta, and its output only from the last delta", () => {
    expect(used(200, sse({ output_tokens: 1 }, [{ input_tokens: 9, output_tokens: 4 }]))).toMatchObject({
      input: 9,
      output: 4,
    });
    expect(
      used(
        200,
        sse({ input_tokens: 9, output_tokens: 1 }, [{ output_tokens: 3 }, { output_tokens: 8, input_tokens: null }]),
      ),
    ).toMatchObject({ input: 9, output: 8 });
  });

  it("reads no use from a stream without its final output, or with invalid delta usage", () => {
    // message_start's placeholder output is not the final count.
    expect(unmetered(sse({ input_tokens: 9, output_tokens: 1 }, []))).toMatch(/no output_tokens/);
    expect(unmetered(sse({ input_tokens: 9, output_tokens: 1 }, [{ output_tokens: 5 }, {}]))).toMatch(
      /no output_tokens/,
    );
    expect(unmetered(sse({ input_tokens: 9 }, [{ output_tokens: null }]))).toMatch(/no output_tokens/);
    expect(unmetered(sse({ output_tokens: 1 }, [{ output_tokens: 5 }]))).toMatch(/no input_tokens/);
    expect(unmetered(sse({ input_tokens: 9 }, [{ output_tokens: -5 }]))).toMatch(/usage\.output_tokens is/);
    expect(unmetered(sse({ input_tokens: 9 }, [{ output_tokens: 5.5 }]))).toMatch(/usage\.output_tokens is/);
    expect(unmetered(sse({ input_tokens: 9 }, [{ output_tokens: 5, cache_read_input_tokens: "1" }]))).toMatch(
      /cache_read_input_tokens/,
    );
    expect(unmetered(sse({ input_tokens: 9 }, ["nope"]))).toMatch(/message_delta has no usage/);
    expect(unmetered(sse({ input_tokens: -9 }, [{ output_tokens: 5 }]))).toMatch(/usage\.input_tokens is/);
    expect(unmetered(sse({ input_tokens: 9 }, [{ output_tokens: 5 }], false))).toMatch(/before message_stop/);
  });
});

describe("the live proxy's ceiling", () => {
  it("refuses a call whose reservation would cross the ceiling though recorded spend is below it", async () => {
    const r = request();
    const { upstream, proxy, send } = await setup(reserved(r));
    upstream.answers.push(json({ input_tokens: 10, output_tokens: 10 }));
    expect((await send(r)).status).toBe(200);
    const spent = spentUsd(proxy.usage);
    expect(spent).toBeGreaterThan(0);
    expect(spent).toBeLessThan(reserved(r));

    const refused = await send(r);
    expect(refused.status).toBe(429);
    expect(await refused.text()).toMatch(/would pass the \$[\d.]+ ceiling/);
    expect(upstream.seen).toHaveLength(1);
    expect(proxy.usage).toMatchObject({ calls: 1, refused: 1 });
  });

  it("counts calls in flight against the same balance", async () => {
    const r = request();
    const { upstream, proxy, send } = await setup(reserved(r) * 1.5);
    upstream.hold();
    const first = send(r);
    await expect.poll(() => upstream.heldCount()).toBe(1);
    expect(proxy.usage.reservedUsd).toBeCloseTo(reserved(r), 10);

    // Nothing is recorded yet, but the first call's reservation leaves too little for a second.
    expect(spentUsd(proxy.usage)).toBe(0);
    const second = await send(r);
    expect(second.status).toBe(429);
    expect(upstream.seen).toHaveLength(1);

    upstream.release();
    expect((await first).status).toBe(200);
    expect(proxy.usage.reservedUsd).toBe(0);
    // With the first settled at its small reported use, there is room again.
    expect((await send(r)).status).toBe(200);
    expect(proxy.usage).toMatchObject({ calls: 2, refused: 1, peakReservedUsd: reserved(r) });
  });

  it("admits any number of overlapping calls that fit together, and no more", async () => {
    const r = request();
    const { upstream, proxy, send } = await setup(reserved(r) * 3);
    upstream.hold();
    const sent = [send(r), send(r), send(r), send(r)];
    await expect.poll(() => upstream.heldCount() + proxy.usage.refused).toBe(4);
    expect(upstream.heldCount()).toBe(3);
    upstream.release();
    const statuses = (await Promise.all(sent)).map((res) => res.status).sort();
    expect(statuses).toEqual([200, 200, 200, 429]);
  });

  it("releases the reservation and records what the call reported, every class", async () => {
    const r = request();
    const { upstream, proxy, send } = await setup(1);
    upstream.answers.push(
      stream(
        {
          input_tokens: 120,
          output_tokens: 1,
          cache_read_input_tokens: 4000,
          cache_creation_input_tokens: 300,
          cache_creation: { ephemeral_5m_input_tokens: 200, ephemeral_1h_input_tokens: 100 },
        },
        { output_tokens: 42 },
      ),
    );
    const res = await send(r);
    expect(res.status).toBe(200);
    expect(await res.text()).toContain("message_stop");
    expect(proxy.usage).toMatchObject({
      input: 120,
      output: 42,
      cacheRead: 4000,
      cacheWrite: 300,
      cacheWrite1h: 100,
      calls: 1,
      unmetered: 0,
      reservedUsd: 0,
    });
    expect(spentUsd(proxy.usage)).toBeCloseTo((120 * 4 + 42 * 20 + 4000 * 0.2 + 200 * 5 + 100 * 8) / 1e6, 10);
    // The real key goes upstream; the client never had it.
    expect(upstream.seen[0]!.key).toBe("test-key-not-real");
    expect(liveUsageLine("m", proxy.usage)).toMatch(
      /1 calls \(0 refused\).*1 reserved.*0 charged at their reservation/,
    );
  });

  it("charges the whole reservation when the use cannot be read", async () => {
    const r = request();
    const { upstream, proxy, send } = await setup(3 * reserved(r) + reserved(r) / 2);
    upstream.answers.push(json(undefined)); // no usage
    upstream.answers.push(stream({ input_tokens: 5 }, { output_tokens: 5 }, false)); // cut before message_stop
    upstream.answers.push((res) => {
      res.writeHead(529, { "content-type": "application/json" });
      res.end(JSON.stringify({ type: "error", error: { type: "overloaded_error", message: "busy" } }));
    });
    expect((await send(r)).status).toBe(200);
    expect((await send(r)).status).toBe(200);
    expect((await send(r)).status).toBe(529);
    expect(proxy.usage).toMatchObject({ calls: 3, unmetered: 3, input: 0, output: 0, reservedUsd: 0 });
    expect(proxy.usage.unmeteredUsd).toBeCloseTo(3 * reserved(r), 10);
    expect(spentUsd(proxy.usage)).toBeCloseTo(3 * reserved(r), 10);
    // What is left is half a reservation: the next call is refused.
    expect((await send(r)).status).toBe(429);
    expect(upstream.seen).toHaveLength(3);
  });

  it("charges the whole reservation when the upstream cannot be reached", async () => {
    const r = request();
    const proxy = await liveProxy("k", {
      maxCalls: 5,
      maxUsd: 1,
      maxTokens: MAX_TOKENS,
      upstream: "http://127.0.0.1:1",
    });
    closing.push(proxy.server);
    const res = await fetch(`${proxy.url}/v1/messages`, { method: "POST", body: JSON.stringify(r) });
    expect(res.status).toBe(502);
    // A fixed answer: the exception's text (and any stack) stays in the test's log.
    expect(await res.json()).toEqual({ type: "error", error: { type: "api_error", message: "upstream call failed" } });
    expect(proxy.usage).toMatchObject({ calls: 1, unmetered: 1, reservedUsd: 0 });
  });

  it("answers a failure inside the proxy with a fixed 502 and still settles the reservation", async () => {
    const r = request();
    const upstream = await mockUpstream();
    const proxy = await liveProxy(
      "k",
      { maxCalls: 5, maxUsd: 1, maxTokens: MAX_TOKENS, upstream: upstream.url },
      () => false,
      () => {
        throw new Error("secret detail /home/runner/key at observe (proxy.ts:1:1)");
      },
    );
    closing.push(upstream.server, proxy.server);
    const res = await fetch(`${proxy.url}/v1/messages`, { method: "POST", body: JSON.stringify(r) });
    expect(res.status).toBe(502);
    const text = await res.text();
    expect(JSON.parse(text)).toEqual({ type: "error", error: { type: "api_error", message: "live proxy failed" } });
    expect(text).not.toMatch(/secret detail|proxy\.ts|at observe/);
    // The upstream answered with usage, so it is recorded and nothing stays reserved.
    expect(proxy.usage).toMatchObject({ calls: 1, unmetered: 0, input: 10, output: 10, reservedUsd: 0 });
  });

  it("records a call over its reservation as reported, latches a breach and refuses every later call", async () => {
    const r = request();
    // The ceiling has room for the overrun and many more calls: only the breach refuses them.
    const { upstream, proxy, send } = await setup(10);
    upstream.answers.push(json({ input_tokens: 100_000, output_tokens: 0 }));
    expect((await send(r)).status).toBe(200);
    expect(proxy.usage).toMatchObject({ overruns: 1, input: 100_000 });
    expect(spentUsd(proxy.usage)).toBeCloseTo(0.4, 6);
    expect(proxy.usage.breaches).toEqual([expect.stringMatching(/over its \$[\d.]+ reservation/)]);

    const refused = await send(request(""));
    expect(refused.status).toBe(429);
    expect(await refused.text()).toMatch(/cap-breach: a call reported/);
    expect(upstream.seen).toHaveLength(1);
    expect(proxy.usage.refusals).toEqual([expect.stringMatching(/^cap-breach: /)]);
    expect(liveUsageLine("m", proxy.usage)).toMatch(/^CAP BREACH \(later calls refused\): a call reported/);
  });

  it("latches a breach when recorded spend passes the ceiling", async () => {
    const r = request();
    const { upstream, proxy, send } = await setup(10);
    upstream.answers.push(json({ input_tokens: 10_000_000, output_tokens: 0 }));
    expect((await send(r)).status).toBe(200);
    expect(spentUsd(proxy.usage)).toBeCloseTo(40, 6);
    expect(proxy.usage.breaches).toEqual([
      expect.stringMatching(/over its \$[\d.]+ reservation/),
      "recorded spend $40.0000 passed the $10 ceiling",
    ]);
    const refused = await send(r);
    expect(refused.status).toBe(429);
    expect(await refused.text()).toMatch(/cap-breach/);
    expect(liveUsageLine("m", proxy.usage)).toMatch(/CAP BREACH.*passed the \$10 ceiling/);
  });

  it("charges the whole reservation for incomplete or invalid usage, in either format, and says why", async () => {
    const r = request();
    const answers: Answer[] = [
      json({ output_tokens: 5 }), // no input_tokens
      json({ input_tokens: 5 }), // no output_tokens
      json({ input_tokens: -5, output_tokens: 5 }),
      json({ input_tokens: 5, output_tokens: 5.5 }),
      json({ input_tokens: "5", output_tokens: 5 }),
      json({ input_tokens: 5, output_tokens: 5, cache_creation_input_tokens: -1 }),
      json({ input_tokens: 5, output_tokens: 5, cache_creation: "lots" }),
      stream({ input_tokens: 5, output_tokens: 1 }, {}), // no final output_tokens
      stream({ input_tokens: 5 }, { output_tokens: -1 }),
      stream({ input_tokens: 5 }, { output_tokens: 5, cache_read_input_tokens: 0.5 }),
    ];
    const { upstream, proxy, send } = await setup(1);
    upstream.answers.push(...answers);
    for (let i = 0; i < answers.length; i++) expect((await send(r)).status).toBe(200);
    expect(proxy.usage).toMatchObject({ calls: answers.length, unmetered: answers.length, input: 0, output: 0 });
    expect(proxy.usage.breaches).toEqual([]);
    expect(proxy.usage.unmeteredUsd).toBeCloseTo(answers.length * reserved(r), 10);
    expect(spentUsd(proxy.usage)).toBeCloseTo(answers.length * reserved(r), 10);
    expect(proxy.usage.unmeteredReasons).toHaveLength(answers.length);
    expect(proxy.usage.unmeteredReasons[0]).toMatch(/no input_tokens/);
    expect(proxy.usage.unmeteredReasons[1]).toMatch(/no output_tokens/);
    expect(proxy.usage.unmeteredReasons[7]).toMatch(/no output_tokens/);
    expect(liveUsageLine("m", proxy.usage)).toMatch(/10 charged at their reservation \(\$[\d.]+: .*no input_tokens/);
  });

  it("refuses a model not priced at or below Claude Opus 5.5's rates before it goes upstream", async () => {
    const { upstream, proxy, send } = await setup(1);
    for (const model of ["claude-fable-5-2", "claude-opus-5", "claude-haiku-5-5-20260101", "", 7])
      expect((await send(request("hi", { model }))).status).toBe(429);
    expect((await send({ max_tokens: 10, messages: [] })).status).toBe(429);
    expect(upstream.seen).toHaveLength(0);
    expect(proxy.usage.refusals.every((why) => /not one priced at or below/.test(why))).toBe(true);
    for (const model of ["claude-opus-5-5", "claude-sonnet-5-5", "claude-haiku-5-5"])
      expect((await send(request("hi", { model }))).status).toBe(200);
  });

  it("refuses an unbounded request before it goes upstream, and clamps one it can bound", async () => {
    const { upstream, proxy, send } = await setup(1);
    // No max_tokens: refused, never forwarded.
    expect((await send({ model: "m", messages: [{ role: "user", content: "hi" }] })).status).toBe(429);
    expect((await send("not json")).status).toBe(429);
    expect((await send(request("hi", { speed: "fast" }))).status).toBe(429);
    expect(upstream.seen).toHaveLength(0);
    expect(proxy.usage.refused).toBe(3);

    // A huge max_tokens and thinking budget: the thinking goes, max_tokens is cut to the cap, and
    // the reservation is for the cut value.
    const big = request("hi", { max_tokens: 128_000, thinking: { type: "enabled", budget_tokens: 100_000 } });
    expect((await send(big)).status).toBe(200);
    expect(upstream.seen[0]!.body["max_tokens"]).toBe(MAX_TOKENS);
    expect(upstream.seen[0]!.body).not.toHaveProperty("thinking");
    expect(proxy.usage.peakReservedUsd).toBeCloseTo(reserved(request("hi")), 10);
  });

  it("forwards only POST /v1/messages; token counts, batches and the rest are answered locally", async () => {
    const { upstream, send } = await setup(1);
    for (const path of ["/v1/messages/count_tokens", "/v1/messages/batches", "/v1/models"])
      expect((await send(request(), path)).status).toBe(200);
    expect(upstream.seen).toHaveLength(0);
  });

  it("admits a call that lands exactly on the ceiling, and refuses one a unit over", async () => {
    const r = request();
    const exact = await setup(reserved(r));
    exact.upstream.answers.push(json(undefined)); // charged in full: the spend is now the ceiling
    expect((await exact.send(r)).status).toBe(200);
    expect(spentUsd(exact.proxy.usage)).toBeCloseTo(reserved(r), 10);
    expect((await exact.send(request(""))).status).toBe(429);

    const under = await setup(reserved(r) - UNIT);
    expect((await under.send(r)).status).toBe(429);
    expect(under.upstream.seen).toHaveLength(0);
  });

  it("still caps the number of calls", async () => {
    const r = request();
    const { upstream, proxy, send } = await setup(1, 2);
    for (let i = 0; i < 3; i++) await send(r);
    expect(upstream.seen).toHaveLength(2);
    expect(proxy.usage.refusals).toEqual(["past 2 calls"]);
  });
});
