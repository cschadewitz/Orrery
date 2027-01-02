/**
 * The memory benchmark's provider proxy (#1392), held to a stand-in provider on loopback: what
 * it forwards and what it adds, what never reaches the provider, how every answer is priced,
 * how each call's worst case is reserved under the spend ceiling before it is sent, and when
 * the proxy stops because it can no longer say what a run cost. No test here has a real key
 * or calls a real provider: every proxy that forwards anything here is a stand-in proxy, which
 * takes a canary and no key, and the tests look for the canary everywhere it must not be.
 */
import { spawn } from "node:child_process";
import { readFileSync } from "node:fs";
import { once } from "node:events";
import {
  chmod,
  lstat,
  mkdir,
  mkdtemp,
  open as openFile,
  readFile,
  readdir,
  readlink,
  rm,
  stat,
  symlink,
  writeFile,
} from "node:fs/promises";
import { createServer, request } from "node:http";
import { tmpdir } from "node:os";
import { basename, join } from "node:path";
import { fileURLToPath } from "node:url";
import { setTimeout as delay } from "node:timers/promises";
import { afterAll, afterEach, describe, expect, it } from "vitest";

import {
  MARK_HEADER,
  MAX_MARKS,
  PROVIDERS,
  STAND_IN_CANARY,
  STAND_IN_CANARY_ENV,
  costMicroUsd,
  priceProblems,
  stagedAs,
  startProviderProxy,
  isMark,
  startStandInProxy,
  worstCaseMicroUsd,
} from "../benchmarks/memory/provider-proxy.js";

const PROXY_FILE = fileURLToPath(new URL("../benchmarks/memory/provider-proxy.js", import.meta.url));
const PRICE_FILE = fileURLToPath(new URL("../benchmarks/memory/prices.json", import.meta.url));
const CANARY = "orrery-canary-7f3a91c2e5d84b60a1c9e2f47b3d5a68";
/** A job, as the runner names one (job.js). */
const JOB = {
  repository: "someone/Some.Repo",
  workflow: "someone/Some.Repo/.github/workflows/memory-benchmark.yml@refs/heads/main",
  runId: "46654791303",
  runAttempt: "1",
  sha: "985cbf4e5d6c7b8a9f0e1d2c3b4a5968778695a4",
  ref: "refs/heads/main",
  event: "schedule",
};
const scratch = await mkdtemp(join(tmpdir(), "orrery-memory-proxy-test-"));
afterAll(() => rm(scratch, { recursive: true, force: true }));

/**
 * Prices in millionths of a dollar per million tokens, and the limits a call is bounded by, as
 * round numbers to check by hand. The worst case of one call, in millionths of a dollar:
 *
 *   model-a       100,000 in at $8 (the 1-hour cache write) + 10,000 out at $20 = 1,000,000
 *   model-tiered  200,000 in at $0.50 + 10,000 out at $2.50 (the long-prompt rates) = 125,000
 *   model-plain   50,000 in at $1 + 5,000 out at $2 = 60,000
 */
const PRICES = {
  "model-a": {
    input: 4_000_000,
    output: 20_000_000,
    cacheRead: 200_000,
    cacheWrite5m: 5_000_000,
    cacheWrite1h: 8_000_000,
    maxInputTokens: 100_000,
    maxOutputTokens: 10_000,
  },
  "model-tiered": {
    input: 100_000,
    output: 500_000,
    above: { promptTokens: 100_000, input: 500_000, output: 2_500_000 },
    maxInputTokens: 200_000,
    maxOutputTokens: 10_000,
  },
  "model-plain": { input: 1_000_000, output: 2_000_000, maxInputTokens: 50_000, maxOutputTokens: 5_000 },
};
/** The worst case of one call to model-a that sets no cap of its own. */
const WORST = 1_000_000;
const USAGE = { input_tokens: 1000, output_tokens: 100 };
/** 1000 x $4 + 100 x $20 per million = $0.006. */
const USAGE_COST = 6000;
/** The dearest answer model-a's limits allow: all of the input a 1-hour cache write, all of the output. */
const DEAREST = { input_tokens: 0, output_tokens: 10_000, cache_creation_input_tokens: 100_000 };

const sse = (events) => events.map((data) => `event: ${data.type}\ndata: ${JSON.stringify(data)}\n\n`).join("");

const open = [];
afterEach(async () => {
  for (const each of open.splice(0)) await each.close();
});

/**
 * A stand-in provider. `answer(request)` returns `{ status?, headers?, body, breakAfter? }`
 * (JSON), `{ stream: [events], pause?, breakAfter? }` for server-sent events, or
 * `{ hangUp: true }` to take the request and never answer. `seen` is every request that
 * reached it. Like a provider, a successful answer on a billed path is a finished one unless
 * the answer says otherwise: a message with the model that was asked for and the reason it
 * stopped, or a completed response. A stream is sent as the test wrote it, with the model
 * that was asked for in its first event.
 */
async function provider(answer = () => ({ body: { usage: USAGE } })) {
  const seen = [];
  const server = createServer(async (req, res) => {
    const chunks = [];
    for await (const chunk of req) chunks.push(chunk);
    const request = { method: req.method, url: req.url, headers: req.headers, body: Buffer.concat(chunks).toString() };
    seen.push(request);
    const given = await answer(request, seen.length);
    if (given.hangUp) return req.socket.destroy();
    let asked;
    try {
      asked = JSON.parse(request.body).model;
    } catch {
      asked = undefined;
    }
    if (given.stream) {
      res.writeHead(200, { "content-type": "text/event-stream", "set-cookie": "session=1", ...given.headers });
      const events = given.stream.map((event) =>
        event.type === "message_start" ? { ...event, message: { model: asked, ...event.message } } : event,
      );
      const text = sse(events);
      const half = Math.floor(text.length / 2);
      res.write(text.slice(0, half));
      await (given.pause ?? delay(0));
      if (given.breakAfter) return res.destroy();
      return res.end(text.slice(half));
    }
    const finished = /^\/v1\/messages(\?|$)/.test(req.url)
      ? { type: "message", model: asked, stop_reason: "end_turn" }
      : req.url === "/v1/responses"
        ? { object: "response", status: "completed" }
        : {};
    const plain = given.body !== null && typeof given.body === "object" && (given.status ?? 200) === 200;
    const named = plain ? { ...finished, ...given.body } : given.body;
    const text = typeof named === "string" ? named : JSON.stringify(named);
    res.writeHead(given.status ?? 200, {
      "content-type": "application/json",
      "set-cookie": "session=1",
      ...given.headers,
    });
    if (given.breakAfter) {
      res.write(text.slice(0, Math.floor(text.length / 2)));
      await delay(20);
      return res.destroy();
    }
    res.end(text);
  });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  const made = {
    seen,
    host: `http://127.0.0.1:${server.address().port}`,
    close: async () => {
      server.closeAllConnections();
      server.close();
      await once(server, "close");
    },
  };
  open.push(made);
  return made;
}

let sockets = 0;
async function proxyFor(upstream, options = {}) {
  const proxy = await startStandInProxy({
    provider: "anthropic",
    canary: CANARY,
    prices: PRICES,
    ceilingMicroUsd: 10 * WORST,
    socketPath: join(scratch, `proxy-${sockets++}.sock`),
    standInHost: upstream.host,
    ...options,
  });
  open.push(proxy);
  return proxy;
}

/** One call through the proxy's socket file. Resolves to `{ status, headers, text, json() }`. */
function call(
  proxy,
  { path = "/v1/messages", method = "POST", headers = {}, body = { model: "model-a" }, signal } = {},
) {
  return new Promise((resolve, reject) => {
    const sent = method === "POST" ? (typeof body === "string" ? body : JSON.stringify(body)) : "";
    const outgoing = request(
      {
        socketPath: proxy.socketPath,
        path,
        method,
        headers: { "content-type": "application/json", "content-length": Buffer.byteLength(sent), ...headers },
        signal,
      },
      (res) => {
        let text = "";
        res.setEncoding("utf8");
        res.on("data", (chunk) => (text += chunk));
        res.on("error", reject);
        res.on("end", () =>
          resolve({ status: res.statusCode, headers: res.headers, text, json: () => JSON.parse(text) }),
        );
      },
    );
    outgoing.on("error", reject);
    outgoing.end(sent);
  });
}
const refusedAs = (response) => [response.status, response.json().error.type];
const until = async (holds) => {
  for (let i = 0; i < 200 && !holds(); i++) await delay(10);
  expect(holds()).toBe(true);
};
/**
 * Waits until a proxy that was started as a program takes calls on `socketPath`. The socket
 * file is there from the moment the proxy binds it, which is before it listens, before it has
 * written its first state and before it takes a signal as being told to end. It has its mode
 * once the proxy listens, so that is what is waited for, and not the file.
 */
const listens = async (socketPath) => {
  let ready = false;
  for (let i = 0; i < 200 && !ready; i++) {
    await delay(10);
    ready = await stat(socketPath).then(
      (found) => found.isSocket() && (found.mode & 0o777) === 0o600,
      () => false,
    );
  }
  expect(ready).toBe(true);
};

describe("memory benchmark: the provider proxy", () => {
  it("forwards the listed paths with the key, and only the headers it names", async () => {
    const upstream = await provider(() => ({
      body: { usage: USAGE },
      headers: { "request-id": "req_1", "x-echo": "no" },
    }));
    const proxy = await proxyFor(upstream);
    const response = await call(proxy, {
      path: "/v1/messages?beta=true",
      headers: {
        host: "the-callers-own.example",
        authorization: "Bearer the-callers-own",
        "x-api-key": "the-callers-own",
        "anthropic-version": "2023-06-01",
        "anthropic-beta": "one,two",
        accept: "application/json",
        "accept-encoding": "gzip",
        "x-forwarded-for": "10.0.0.1",
        cookie: "a=b",
        // What the call is said to be for is read here, and is none of the provider's.
        [MARK_HEADER]: "a-task/a-configuration/an-arm/0/r1",
      },
      body: { model: "model-a", messages: [], tools: [{ name: "Write", input_schema: {} }] },
    });
    expect(response.status).toBe(200);
    expect(response.json()).toEqual({ type: "message", model: "model-a", stop_reason: "end_turn", usage: USAGE });
    // Of the provider's headers the caller gets the named ones.
    expect(response.headers["request-id"]).toBe("req_1");
    expect(response.headers["set-cookie"]).toBeUndefined();
    expect(response.headers["x-echo"]).toBeUndefined();

    expect(upstream.seen).toHaveLength(1);
    const [got] = upstream.seen;
    expect([got.method, got.url]).toEqual(["POST", "/v1/messages?beta=true"]);
    // The body is the caller's, with the tier and the place every billed call is pinned to written in.
    expect(JSON.parse(got.body)).toEqual({
      model: "model-a",
      messages: [],
      tools: [{ name: "Write", input_schema: {} }],
      service_tier: "standard_only",
      inference_geo: "global",
    });
    const { host, connection, "content-length": length, ...headers } = got.headers;
    expect(headers).toEqual({
      "x-api-key": CANARY,
      "content-type": "application/json",
      "anthropic-version": "2023-06-01",
      "anthropic-beta": "one,two",
      accept: "application/json",
      "accept-encoding": "identity",
    });
    expect(host).toBe(new URL(upstream.host).host);
    // Each call has a connection of its own.
    expect([connection, Number(length)]).toEqual(["close", got.body.length]);
  });

  it("sends an OpenAI key as a bearer token, on the Responses path only", async () => {
    const upstream = await provider(() => ({ body: { usage: { input_tokens: 10, output_tokens: 1 } } }));
    const proxy = await proxyFor(upstream, { provider: "openai" });
    const response = await call(proxy, {
      path: "/v1/responses",
      headers: { authorization: "Bearer the-callers-own", "x-api-key": "the-callers-own" },
      body: {
        model: "model-plain",
        input: [],
        tools: [
          { type: "function", name: "exec_command" },
          { type: "custom", name: "apply_patch" },
        ],
      },
    });
    expect(response.status).toBe(200);
    expect(upstream.seen[0].headers.authorization).toBe(`Bearer ${CANARY}`);
    expect(upstream.seen[0].headers["x-api-key"]).toBeUndefined();
    expect(JSON.parse(upstream.seen[0].body).service_tier).toBe("default");
    // The other provider's paths are not this proxy's.
    expect(refusedAs(await call(proxy, { path: "/v1/messages" }))).toEqual([404, "not-forwarded"]);
    expect(refusedAs(await call(proxy, { path: "/v1/responses?beta=true" }))).toEqual([404, "not-forwarded"]);
    expect(upstream.seen).toHaveLength(1);
  });

  it("answers anything else itself, and the provider never hears of it", async () => {
    const upstream = await provider();
    const proxy = await proxyFor(upstream);
    const notForwarded = [
      { method: "GET" },
      { method: "DELETE" },
      { path: "/v1/models" },
      { path: "/v1/messages/batches" },
      { path: "/v1/files" },
      { path: "/v1/organizations/api_keys" },
      { path: "/v1/responses" },
      { path: "/v1/messages/" },
      { path: "//v1/messages" },
      { path: "/v1/messages/../files" },
      { path: "/v1/messages%2Fbatches" },
      { path: "/v1/messages?beta=false" },
      { path: "/v1/messages?beta=true&x=1" },
      { path: "/v1/messages/count_tokens/x" },
      { path: "/" },
    ];
    for (const each of notForwarded) expect(refusedAs(await call(proxy, each))).toEqual([404, "not-forwarded"]);

    const refused = [
      [{ body: "not json" }, "bad-request"],
      [{ body: "null" }, "bad-request"],
      [{ body: {} }, "bad-request"],
      [{ body: { model: 7 } }, "bad-request"],
      [{ body: { model: "model-a", tools: {} } }, "bad-request"],
      [{ body: { model: "model-a", max_tokens: 0 } }, "bad-request"],
      [{ body: { model: "model-a", max_tokens: "many" } }, "bad-request"],
      [{ body: { model: "model-z" } }, "unpriced-model"],
      [{ body: { model: "toString" } }, "unpriced-model"],
      [{ body: { model: "model-a", tools: [{ type: "web_search_20260209", name: "web_search" }] } }, "unpriced-tool"],
      [
        {
          body: { model: "model-a", tools: [{ name: "Write", input_schema: {} }, { type: "code_execution_20260521" }] },
        },
        "unpriced-tool",
      ],
      [{ path: "/v1/messages/count_tokens", body: { model: "model-z" } }, "unpriced-model"],
      // A dearer way to be served is not asked for through this proxy.
      [{ body: { model: "model-a", service_tier: "priority" } }, "unpriced-tier"],
      [{ body: { model: "model-a", speed: "fast" } }, "unpriced-tier"],
      [{ body: { model: "model-a", inference_geo: "us" } }, "unpriced-tier"],
      // Nor is another model, whose prices and limits the call was not reserved at.
      [{ body: { model: "model-a", fallbacks: "default" } }, "other-model"],
      [{ body: { model: "model-a", fallbacks: [{ model: "model-plain" }] } }, "other-model"],
    ];
    for (const [each, type] of refused) expect(refusedAs(await call(proxy, each))).toEqual([400, type]);
    expect(upstream.seen).toEqual([]);
    expect(proxy.state()).toMatchObject({
      forwarded: 0,
      spentMicroUsd: 0,
      reservedMicroUsd: 0,
      refused: {
        "not-forwarded": notForwarded.length,
        "bad-request": 7,
        "unpriced-model": 3,
        "unpriced-tool": 2,
        "unpriced-tier": 3,
        "other-model": 2,
      },
    });

    const openai = await proxyFor(upstream, { provider: "openai" });
    for (const type of ["web_search", "tool_search", "image_generation", undefined])
      expect(
        refusedAs(await call(openai, { path: "/v1/responses", body: { model: "model-plain", tools: [{ type }] } })),
      ).toEqual([400, "unpriced-tool"]);
    for (const tier of ["priority", "flex", "scale"])
      expect(
        refusedAs(await call(openai, { path: "/v1/responses", body: { model: "model-plain", service_tier: tier } })),
      ).toEqual([400, "unpriced-tier"]);
    expect(upstream.seen).toEqual([]);
  });

  it("writes the standard tier and place into every billed call, whatever the caller left open", async () => {
    const upstream = await provider((request) =>
      request.url.endsWith("count_tokens") ? { body: { input_tokens: 1 } } : { body: { usage: USAGE } },
    );
    const proxy = await proxyFor(upstream);
    await call(proxy, { body: { model: "model-a", service_tier: "auto", speed: "standard" } });
    await call(proxy, { body: { model: "model-a", service_tier: "standard_only", inference_geo: "global" } });
    // The path that is not billed is passed on as it came.
    await call(proxy, { path: "/v1/messages/count_tokens", body: { model: "model-a", messages: [] } });
    expect(upstream.seen.map((each) => JSON.parse(each.body))).toEqual([
      { model: "model-a", service_tier: "standard_only", speed: "standard", inference_geo: "global" },
      { model: "model-a", service_tier: "standard_only", inference_geo: "global" },
      { model: "model-a", messages: [] },
    ]);
    const openai = await proxyFor(upstream, { provider: "openai" });
    await call(openai, { path: "/v1/responses", body: { model: "model-plain", service_tier: "auto" } });
    expect(JSON.parse(upstream.seen[3].body)).toEqual({ model: "model-plain", service_tier: "default" });
  });

  it("prices a body's usage, with cache reads and both kinds of cache write", async () => {
    const usage = {
      input_tokens: 1_000,
      output_tokens: 500,
      cache_read_input_tokens: 40_000,
      cache_creation_input_tokens: 3_000,
      cache_creation: { ephemeral_5m_input_tokens: 2_000, ephemeral_1h_input_tokens: 1_000 },
      service_tier: "standard",
    };
    const upstream = await provider(() => ({ body: { usage } }));
    const proxy = await proxyFor(upstream);
    await call(proxy);
    // 1000 x 4 + 500 x 20 + 40000 x 0.2 + 2000 x 5 + 1000 x 8 dollars per million tokens.
    const cost =
      (1_000 * 4_000_000 + 500 * 20_000_000 + 40_000 * 200_000 + 2_000 * 5_000_000 + 1_000 * 8_000_000) / 1e6;
    expect(cost).toBe(40_000);
    expect(proxy.state()).toMatchObject({
      forwarded: 1,
      answered: 1,
      stopped: null,
      spentMicroUsd: cost,
      reservedMicroUsd: 0,
      models: {
        "model-a": {
          calls: 1,
          costMicroUsd: cost,
          tokens: { input: 1_000, output: 500, cacheRead: 40_000, cacheWrite5m: 2_000, cacheWrite1h: 1_000 },
        },
      },
    });
    // A cache write with no split is counted at the dearer price.
    expect(
      costMicroUsd(PRICES["model-a"], { input: 0, output: 0, cacheRead: 0, cacheWrite5m: 0, cacheWrite1h: 3_000 }),
    ).toBe(24_000);
    const unsplit = await provider(() => ({
      body: { usage: { input_tokens: 0, output_tokens: 0, cache_creation_input_tokens: 3_000 } },
    }));
    const second = await proxyFor(unsplit);
    await call(second);
    expect(second.state().spentMicroUsd).toBe(24_000);
  });

  it("prices a stream's usage from its events, for both providers", async () => {
    const claude = await provider(() => ({
      stream: [
        {
          type: "message_start",
          message: { usage: { input_tokens: 2_000, output_tokens: 1, cache_read_input_tokens: 10_000 } },
        },
        { type: "content_block_delta", delta: { type: "text_delta", text: "data: not an event\n\n" } },
        { type: "message_delta", delta: { stop_reason: "end_turn" }, usage: { output_tokens: 300 } },
        { type: "message_stop" },
      ],
    }));
    const proxy = await proxyFor(claude);
    const { text } = await call(proxy, { body: { model: "model-a", stream: true } });
    expect(text).toContain("event: message_stop");
    expect(proxy.state().models["model-a"].tokens).toEqual({
      input: 2_000,
      output: 300,
      cacheRead: 10_000,
      cacheWrite5m: 0,
      cacheWrite1h: 0,
    });
    expect(proxy.state().spentMicroUsd).toBe(2_000 * 4 + 300 * 20 + 10_000 * 0.2);

    const codex = await provider(() => ({
      stream: [
        { type: "response.created", response: { id: "r" } },
        { type: "response.output_item.done", item: { type: "message" } },
        {
          type: "response.completed",
          response: {
            status: "completed",
            service_tier: "default",
            usage: { input_tokens: 5_000, input_tokens_details: { cached_tokens: 4_000 }, output_tokens: 250 },
          },
        },
      ],
    }));
    const plain = { "model-plain": { ...PRICES["model-plain"], cacheRead: 100_000 } };
    const openai = await proxyFor(codex, { provider: "openai", prices: plain });
    await call(openai, { path: "/v1/responses", body: { model: "model-plain" } });
    // Cached input is part of input_tokens there: 1000 fresh, 4000 cached, 250 out.
    expect(openai.state().models["model-plain"].tokens).toEqual({
      input: 1_000,
      output: 250,
      cacheRead: 4_000,
      cacheWrite30m: 0,
    });
    expect(openai.state().spentMicroUsd).toBe(1_000 * 1 + 250 * 2 + 4_000 * 0.1);
  });

  it("prices what OpenAI writes to its cache apart, and stops at a write it has no price for", async () => {
    const answering = (details) =>
      provider(() => ({
        body: {
          object: "response",
          status: "completed",
          service_tier: "default",
          usage: { input_tokens: 5_000, input_tokens_details: details, output_tokens: 100 },
        },
      }));
    const prices = { "model-plain": { ...PRICES["model-plain"], cacheRead: 100_000, cacheWrite30m: 1_250_000 } };
    const asked = { path: "/v1/responses", body: { model: "model-plain" } };
    const details = {
      cached_tokens: 3_000,
      cache_write_tokens: 1_600,
      cache_write_tokens_details: { ttl_30m_tokens: 1_600, ttl_12h_tokens: 0 },
    };
    const priced = await proxyFor(await answering(details), { provider: "openai", prices });
    await call(priced, asked);
    // Both are part of input_tokens: 400 fresh, 3000 read, 1600 written, 100 out.
    expect(priced.state()).toMatchObject({
      stopped: null,
      spentMicroUsd: 400 * 1 + 3_000 * 0.1 + 1_600 * 1.25 + 100 * 2,
      models: { "model-plain": { tokens: { input: 400, output: 100, cacheRead: 3_000, cacheWrite30m: 1_600 } } },
    });
    // The write is the dearest way in, so a call is bounded by it.
    expect(worstCaseMicroUsd(prices["model-plain"])).toBe(50_000 * 1.25 + 5_000 * 2);

    for (const [given, why, at = prices] of [
      [
        { ...details, cache_write_tokens_details: { ttl_30m_tokens: 0, ttl_12h_tokens: 1_600 } },
        "the answer wrote to the cache that is kept for 12 hours",
      ],
      [{ cached_tokens: 3_000, cache_write_tokens: 2_001 }, "the answer's usage has no token counts"],
      [{ cached_tokens: 0, cache_write_tokens: "1" }, "the answer's usage has no token counts"],
      // What it says of how long writes are kept has to be whole and to agree with the total.
      ...[
        { cache_write_tokens_details: { ttl_30m_tokens: 1_600, ttl_12h_tokens: 0 } },
        { cache_write_tokens: 0, cache_write_tokens_details: { ttl_30m_tokens: 1_600 } },
        { cache_write_tokens: null, cache_write_tokens_details: { ttl_30m_tokens: 0, ttl_12h_tokens: 0 } },
        { cache_write_tokens: 1_600, cache_write_tokens_details: { ttl_30m_tokens: 1_599, ttl_12h_tokens: 0 } },
        { cache_write_tokens: 1_600, cache_write_tokens_details: { ttl_30m_tokens: 1_600, ttl_12h_tokens: 1 } },
        { cache_write_tokens: 1_600, cache_write_tokens_details: { ttl_30m_tokens: "1600" } },
        { cache_write_tokens: 1_600, cache_write_tokens_details: { ttl_30m_tokens: 1_600, ttl_12h_tokens: -1 } },
        { cache_write_tokens: 1_600, cache_write_tokens_details: {} },
        { cache_write_tokens: 1_600, cache_write_tokens_details: "30m" },
      ].map((more) => [{ cached_tokens: 3_000, ...more }, "the answer's cache writes do not add up"]),
      ["3000", "the answer's usage has no token counts"],
      // A model whose price names no cache write is not taken to write for nothing.
      [{ cache_write_tokens: 1 }, "model model-plain has no price for a kind of token the answer used", PRICES],
    ]) {
      const proxy = await proxyFor(await answering(given), { provider: "openai", prices: at });
      await call(proxy, asked);
      expect(proxy.state()).toMatchObject({ stopped: why, spentMicroUsd: worstCaseMicroUsd(at["model-plain"]) });
    }
  });

  it("prices an OpenAI prompt at the long rates from the first token over the threshold", async () => {
    const shipped = JSON.parse(readFileSync(PRICE_FILE, "utf8")).openai;
    // 100,000 read, 72,000 written and the rest fresh, with 1,000 out, with and without the writes' split.
    for (const split of [{}, { cache_write_tokens_details: { ttl_30m_tokens: 72_000, ttl_12h_tokens: 0 } }])
      for (const [input, cost] of [
        [272_000, 100_000 * 2 + 100_000 * 0.1 + 72_000 * 2.5 + 1_000 * 10],
        [272_001, 100_001 * 4 + 100_000 * 0.2 + 72_000 * 5 + 1_000 * 15],
      ]) {
        const details = { cached_tokens: 100_000, cache_write_tokens: 72_000, ...split };
        const usage = { input_tokens: input, input_tokens_details: details, output_tokens: 1_000 };
        const upstream = await provider(() => ({
          body: { object: "response", status: "completed", service_tier: "default", usage },
        }));
        const openai = await proxyFor(upstream, { provider: "openai", prices: shipped, ceilingMicroUsd: 10_000_000 });
        await call(openai, { path: "/v1/responses", body: { model: "gpt-6.2-sol" } });
        expect(openai.state()).toMatchObject({ stopped: null, spentMicroUsd: cost });
      }
  });

  it("sends OpenAI only a call that is one run of one model over what the call holds", async () => {
    const usage = { input_tokens: 1, output_tokens: 1 };
    const upstream = await provider(() => ({
      body: { object: "response", status: "completed", service_tier: "default", usage },
    }));
    const openai = await proxyFor(upstream, { provider: "openai" });
    const ask = ({ headers, ...more }) =>
      call(openai, { path: "/v1/responses", headers, body: { model: "model-plain", ...more } });
    const text = (more) => ({ type: "input_text", text: "a", ...more });
    const message = (...content) => ({ type: "message", role: "user", content });
    const long = { prompt_cache_breakpoint: { mode: "explicit", ttl: "12h" } };
    let deep = long;
    for (let level = 0; level < 500; level++) deep = { a: deep };

    for (const more of [
      // A breakpoint's own life goes before the call's, wherever it stands.
      { input: [message(text(), text(long))] },
      { input: [message(text(long))], prompt_cache_options: { mode: "explicit", ttl: "30m" } },
      { input: [{ type: "function_call_output", call_id: "c", output: [text(long)] }] },
      { input: [{ type: "custom_tool_call_output", call_id: "c", output: [text(long)] }] },
      { input: [{ ...message(text()), ...long }] },
      { tools: [{ type: "function", name: "f", ...long }] },
      { input: [message(text({ prompt_cache_breakpoint: "12h" }))] },
      { input: [message(deep)] },
      // More than one run of a model, or one that goes on without the caller.
      { multi_agent: { enabled: true } },
      { headers: { "openai-beta": "responses_multi_agent=v1" } },
      { reasoning: { effort: "low", mode: "pro" } },
      { background: true },
      { context_management: [{ type: "compaction", compact_threshold: 1_000 }] },
      // What the provider holds and the proxy has not seen.
      { previous_response_id: "resp_1" },
      { conversation: "conv_1" },
      { input: [{ type: "item_reference", id: "msg_1" }] },
      { input: [{ id: "msg_1" }] },
      { input: [message(text()), { type: "compaction_trigger" }] },
      { input: [null] },
      { input: { 0: message(text()) } },
      { a_field_of_next_year: true },
    ])
      expect([Object.keys(more), refusedAs(await ask(more))]).toEqual([Object.keys(more), [400, "unpriced-field"]]);
    expect(upstream.seen).toEqual([]);

    const short = { prompt_cache_breakpoint: { mode: "explicit", ttl: "30m" } };
    for (const more of [
      { input: [message(text(short))], prompt_cache_options: { mode: "explicit", ttl: "30m" } },
      // One with no life of its own has the call's, which is the priced one.
      { input: [message(text({ prompt_cache_breakpoint: { mode: "explicit" } }))] },
      { input: [{ role: "user", content: "a" }], previous_response_id: null, background: null },
      { input: [message(text({ text: JSON.stringify(long) }))], reasoning: { effort: "low", context: "all_turns" } },
    ])
      expect((await ask(more)).status).toBe(200);
    expect(openai.state()).toMatchObject({ forwarded: 4, stopped: null });
  });

  it("looks for hosted tools wherever an OpenAI call can offer one, and passes the caller's own", async () => {
    const usage = { input_tokens: 1, output_tokens: 1 };
    const upstream = await provider(() => ({
      body: { object: "response", status: "completed", service_tier: "default", usage },
    }));
    const openai = await proxyFor(upstream, { provider: "openai" });
    const ask = (more) => call(openai, { path: "/v1/responses", body: { model: "model-plain", ...more } });
    const group = (...tools) => ({ type: "namespace", name: "functions", tools });
    const item = (...tools) => ({ type: "additional_tools", role: "developer", tools });
    const own = [
      { type: "custom", name: "exec" },
      { type: "function", name: "wait" },
    ];
    const hosted = { type: "web_search" };

    for (const more of [
      { tools: [...own, hosted] },
      { tools: [group(...own, hosted)] },
      { tools: [group(group(hosted))] },
      { tools: [{ type: "namespace", name: "no list" }] },
      { tools: [{ type: "tool_search" }] },
      { tools: [{ type: "tool_search", execution: "server" }] },
      // Codex offers its newer models every tool this way, and leaves `tools` out.
      { input: [item(hosted)] },
      { input: [{ type: "message" }, item(...own), item(group(...own, hosted))] },
      { input: [{ type: "tool_search_output", tools: [hosted] }] },
      { input: [{ type: "additional_tools", tools: { 0: hosted } }] },
    ])
      expect([more, refusedAs(await ask(more))]).toEqual([more, [400, "unpriced-tool"]]);
    for (const more of [
      { prompt_cache_options: { ttl: "12h" } },
      { prompt_cache_retention: "24h" },
      { prompt: { id: "pmpt_1" } },
    ])
      expect([more, refusedAs(await ask(more))]).toEqual([more, [400, "unpriced-field"]]);
    expect(upstream.seen).toEqual([]);

    for (const more of [
      { tools: own, input: "text" },
      { input: [item(group(...own)), { type: "message" }, { type: "tool_search_output", tools: own }] },
      { tools: [{ type: "tool_search", execution: "client" }], prompt_cache_options: { ttl: "30m" } },
    ])
      expect((await ask(more)).status).toBe(200);
    expect(openai.state()).toMatchObject({ forwarded: 3, stopped: null });
  });

  it("ships a price file the proxies accept, with the worst case of a call worked out by hand", () => {
    const shipped = JSON.parse(readFileSync(PRICE_FILE, "utf8"));
    for (const provider of Object.keys(PROVIDERS)) expect(priceProblems(shipped[provider])).toEqual([]);
    // Every model that can be called says where its figures were read, and when.
    for (const provider of Object.keys(PROVIDERS)) {
      const source = shipped.sources[provider];
      if (Object.keys(shipped[provider]).length === 0) continue;
      expect(source.read).toMatch(/^\d{4}-\d{2}-\d{2}$/);
      expect(source.pages.length).toBeGreaterThan(0);
    }
    // claude-opus-5-5: 1,000,000 tokens in at $8 (the 1-hour cache write) + 128,000 out at $20.
    expect(worstCaseMicroUsd(shipped.anthropic["claude-opus-5-5"])).toBe(8_000_000 + 2_560_000);
    // With the call's own cap of 32,000 tokens: $8 + $0.64.
    expect(worstCaseMicroUsd(shipped.anthropic["claude-opus-5-5"], 32_000)).toBe(8_000_000 + 640_000);
    // gpt-6.2-sol: 1,050,000 in at $5 (a cache write in a long prompt) + 128,000 out at $15.
    expect(worstCaseMicroUsd(shipped.openai["gpt-6.2-sol"])).toBe(5_250_000 + 1_920_000);
    // No other model Codex calls is dearer than the one it is asked for.
    for (const price of Object.values(shipped.openai))
      expect(worstCaseMicroUsd(price)).toBeLessThanOrEqual(worstCaseMicroUsd(shipped.openai["gpt-6.2-sol"]));
  });

  it("rounds each call up, and prices a long prompt at its own rates", () => {
    const tokens = (input, output) => ({ input, output, cacheRead: 0, cacheWrite5m: 0, cacheWrite1h: 0 });
    expect(costMicroUsd(PRICES["model-plain"], tokens(1, 0))).toBe(1);
    expect(costMicroUsd(PRICES["model-plain"], tokens(0, 0))).toBe(0);
    expect(costMicroUsd(PRICES["model-tiered"], tokens(100_000, 1_000))).toBe(100_000 * 0.1 + 1_000 * 0.5);
    expect(costMicroUsd(PRICES["model-tiered"], tokens(100_001, 1_000))).toBe(Math.ceil(100_001 * 0.5 + 1_000 * 2.5));
    // A kind of token with no price is not priced at zero.
    expect(costMicroUsd(PRICES["model-plain"], { ...tokens(1, 1), cacheRead: 1 })).toBeNull();

    expect(priceProblems(PRICES)).toEqual([]);
    expect(priceProblems([])).toEqual(["the prices are not an object"]);
    const limits = { maxInputTokens: 1, maxOutputTokens: 1 };
    expect(priceProblems({ m: { input: 1.5, output: 1, perCall: 2, ...limits } })).toEqual([
      "m.perCall is not a price field",
      "m.input must be whole millionths of a dollar per million tokens",
    ]);
    expect(
      priceProblems({
        m: { input: 1, ...limits },
        n: null,
        o: { input: 1, output: 1, above: { input: 2, output: 2 }, ...limits },
      }),
    ).toEqual([
      "m.output must be whole millionths of a dollar per million tokens",
      "n has no prices",
      "o.above.promptTokens must be a positive count",
    ]);
    // A model without the limits its calls are bounded by has no worst case, so it is no model here.
    expect(
      priceProblems({
        m: { input: 1, output: 1 },
        n: { input: 1, output: 1, maxInputTokens: 0, maxOutputTokens: 1.5 },
      }),
    ).toEqual([
      "m.maxInputTokens must be a positive count of tokens",
      "m.maxOutputTokens must be a positive count of tokens",
      "n.maxInputTokens must be a positive count of tokens",
      "n.maxOutputTokens must be a positive count of tokens",
    ]);
  });

  it("takes a call's worst case from the model's limits at its dearest prices, and from the call's own cap", () => {
    expect(worstCaseMicroUsd(PRICES["model-a"])).toBe(WORST);
    expect(worstCaseMicroUsd(PRICES["model-tiered"])).toBe(125_000);
    expect(worstCaseMicroUsd(PRICES["model-plain"])).toBe(60_000);
    // The call's own cap counts when it is the smaller one: 100,000 in at $8 + 100 out at $20.
    expect(worstCaseMicroUsd(PRICES["model-a"], 100)).toBe(802_000);
    expect(worstCaseMicroUsd(PRICES["model-a"], 1_000_000)).toBe(WORST);
    // Rounded up to a whole millionth.
    expect(worstCaseMicroUsd({ input: 1, output: 1, maxInputTokens: 1, maxOutputTokens: 1 })).toBe(1);
    // No answer the limits allow costs more than the worst case.
    for (const [input, write5m, write1h, read] of [
      [100_000, 0, 0, 0],
      [0, 100_000, 0, 0],
      [0, 0, 100_000, 0],
      [0, 0, 0, 100_000],
      [25_000, 25_000, 25_000, 25_000],
    ])
      expect(
        costMicroUsd(PRICES["model-a"], {
          input,
          output: 10_000,
          cacheRead: read,
          cacheWrite5m: write5m,
          cacheWrite1h: write1h,
        }),
      ).toBeLessThanOrEqual(WORST);
    expect(
      costMicroUsd(PRICES["model-tiered"], {
        input: 200_000,
        output: 10_000,
        cacheRead: 0,
        cacheWrite5m: 0,
        cacheWrite1h: 0,
      }),
    ).toBe(125_000);
  });

  it("does not bill the token count path, and passes it on", async () => {
    const upstream = await provider(() => ({ body: { input_tokens: 1234 } }));
    const proxy = await proxyFor(upstream);
    const counted = await call(proxy, { path: "/v1/messages/count_tokens" });
    expect([counted.status, counted.json()]).toEqual([200, { input_tokens: 1234 }]);
    expect(proxy.state()).toMatchObject({
      forwarded: 1,
      answered: 1,
      spentMicroUsd: 0,
      reservedMicroUsd: 0,
      stopped: null,
    });
  });

  it("keeps the reservation and stops on every answer that is not a success: no error is taken as not billed", async () => {
    const error = (type) => ({ type: "error", error: { type, message: "no" } });
    const answers = [
      // The provider's own errors, each with the status and type its pages give it.
      { status: 400, body: error("invalid_request_error") },
      { status: 401, body: error("authentication_error") },
      { status: 402, body: error("billing_error") },
      { status: 403, body: error("permission_error") },
      { status: 404, body: error("not_found_error") },
      { status: 409, body: error("conflict_error") },
      { status: 413, body: error("request_too_large") },
      { status: 429, headers: { "retry-after": "7" }, body: error("rate_limit_error") },
      { status: 500, body: error("api_error") },
      { status: 504, body: error("timeout_error") },
      { status: 529, body: error("overloaded_error") },
      // Bodies that are not the provider's, and statuses that are neither a success nor an error.
      { status: 429, body: "<html>slow down</html>" },
      { status: 429, body: "" },
      { status: 202, body: { type: "message", stop_reason: "end_turn", usage: USAGE } },
      { status: 204, body: "" },
      { status: 302, headers: { location: "https://elsewhere.example/v1/messages" }, body: "" },
    ];
    for (const answer of answers) {
      const upstream = await provider(() => answer);
      const proxy = await proxyFor(upstream);
      // The caller still gets the provider's answer as it came.
      const response = await call(proxy);
      expect(response.status).toBe(answer.status);
      if (answer.headers?.["retry-after"]) expect(response.headers["retry-after"]).toBe("7");
      expect(proxy.state()).toMatchObject({
        stopped: `an answer with status ${answer.status} is not a success, and nothing says it was not billed`,
        spentMicroUsd: WORST,
        reservedMicroUsd: 0,
      });
      expect(refusedAs(await call(proxy))).toEqual([403, "stopped"]);
      expect(upstream.seen).toHaveLength(1);
    }
    // An error that broke off before its end.
    const broken = await provider(() => ({ status: 429, body: error("rate_limit_error"), breakAfter: true }));
    const breaking = await proxyFor(broken);
    await call(breaking).catch(() => {});
    await until(() => breaking.state().stopped !== null);
    expect(breaking.state()).toMatchObject({ stopped: "an answer broke off before its end", spentMicroUsd: WORST });

    // The same for the other provider.
    const limited = await provider(() => ({ status: 429, body: { error: { type: "rate_limit_exceeded" } } }));
    const openai = await proxyFor(limited, { provider: "openai" });
    await call(openai, { path: "/v1/responses", body: { model: "model-plain" } });
    expect(openai.state()).toMatchObject({
      stopped: "an answer with status 429 is not a success, and nothing says it was not billed",
      spentMicroUsd: 60_000,
    });
    // An error on the path that is not billed has no reservation to keep, and stops nothing.
    const uncounted = await provider(() => ({ status: 429, body: error("rate_limit_error") }));
    const counting = await proxyFor(uncounted);
    expect((await call(counting, { path: "/v1/messages/count_tokens" })).status).toBe(429);
    expect(counting.state()).toMatchObject({ stopped: null, spentMicroUsd: 0, reservedMicroUsd: 0 });
  });

  it("takes a clean end of an answer for a whole answer only with the provider's own last word", async () => {
    const start = { type: "message_start", message: { usage: USAGE } };
    const reason = { type: "message_delta", delta: { stop_reason: "end_turn" }, usage: { output_tokens: 100 } };
    const stop = { type: "message_stop" };
    const notWhole = (what) => `a successful answer was not a whole one: ${what}`;
    const cases = [
      // A body with usage that is not a finished message.
      [{ body: { stop_reason: null, usage: USAGE } }, "the body is not a message with the reason it stopped"],
      [{ body: { type: "error", usage: USAGE } }, "the body is not a message with the reason it stopped"],
      [{ body: "<html>ok</html>" }, "the body is not a message with the reason it stopped"],
      [{ body: "" }, "the body is not a message with the reason it stopped"],
      // A stream that ends cleanly, with usage in it, before the provider's last event.
      [{ stream: [start] }, "the stream gave no reason for stopping"],
      [
        { stream: [start, { type: "message_delta", delta: {}, usage: { output_tokens: 100 } }, stop] },
        "the stream gave no reason for stopping",
      ],
      [{ stream: [start, reason] }, "the stream did not reach message_stop"],
      [{ stream: [reason, stop] }, "the stream has no message_start"],
      [{ stream: [] }, "the stream has no message_start"],
      // An error event in a stream that began as a success, wherever it comes.
      [
        { stream: [start, { type: "error", error: { type: "overloaded_error" } }] },
        "the stream carried an error event",
      ],
      [
        { stream: [start, { type: "error", error: { type: "overloaded_error" } }, reason, stop] },
        "the stream carried an error event",
      ],
      [{ stream: [start, reason, stop, start] }, "the stream went on after message_stop"],
      [{ stream: [start, start, reason, stop] }, "the stream started a second message"],
    ];
    for (const [answer, lacks] of cases) {
      const upstream = await provider(() => answer);
      const proxy = await proxyFor(upstream);
      expect((await call(proxy)).status).toBe(200);
      expect(proxy.state()).toMatchObject({ stopped: notWhole(lacks), spentMicroUsd: WORST, reservedMicroUsd: 0 });
      expect(refusedAs(await call(proxy))).toEqual([403, "stopped"]);
      expect(upstream.seen).toHaveLength(1);
    }

    const usage = { input_tokens: 10, output_tokens: 1 };
    const completed = { type: "response.completed", response: { status: "completed", usage } };
    const responses = [
      [{ body: { status: "incomplete", usage } }, "the body is not a completed response"],
      [{ body: { object: "list", usage } }, "the body is not a completed response"],
      [{ stream: [{ type: "response.created", response: { usage } }] }, "the stream did not reach response.completed"],
      [
        { stream: [{ type: "response.completed", response: { status: "incomplete", usage } }] },
        "the stream's last response is not completed",
      ],
      [
        { stream: [{ type: "response.failed", response: { status: "failed", usage } }] },
        "the stream carried a response.failed event",
      ],
      [
        { stream: [{ type: "response.incomplete", response: { status: "incomplete", usage } }] },
        "the stream carried a response.incomplete event",
      ],
      [{ stream: [{ type: "error", message: "no" }, completed] }, "the stream carried a error event"],
      [{ stream: [completed, completed] }, "the stream went on after response.completed"],
    ];
    for (const [answer, lacks] of responses) {
      const upstream = await provider(() => answer);
      const proxy = await proxyFor(upstream, { provider: "openai" });
      expect((await call(proxy, { path: "/v1/responses", body: { model: "model-plain" } })).status).toBe(200);
      expect(proxy.state()).toMatchObject({ stopped: notWhole(lacks), spentMicroUsd: 60_000, reservedMicroUsd: 0 });
    }
  });

  it("forwards a call only when its worst case fits under what is left of the ceiling", async () => {
    const upstream = await provider();
    // Room for one worst case and two answers: three calls, each of which costs far less than it could have.
    const proxy = await proxyFor(upstream, { ceilingMicroUsd: WORST + 2 * USAGE_COST });
    for (let i = 0; i < 3; i++) expect((await call(proxy)).status).toBe(200);
    expect(proxy.state()).toMatchObject({ spentMicroUsd: 3 * USAGE_COST, reservedMicroUsd: 0 });
    // What was spent is far under the ceiling, and the next call's worst case still does not fit.
    const refused = await call(proxy);
    expect(refused.headers["x-orrery-provider-proxy"]).toBe("spend-ceiling");
    expect(refusedAs(refused)).toEqual([403, "spend-ceiling"]);
    expect(upstream.seen).toHaveLength(3);
    // A call that caps its own output has a smaller worst case, and that one fits.
    expect((await call(proxy, { body: { model: "model-a", max_tokens: 100 } })).status).toBe(200);
    expect(upstream.seen).toHaveLength(4);
    expect(proxy.state()).toMatchObject({ forwarded: 4, refused: { "spend-ceiling": 1 }, stopped: null });

    // A model whose one call can never fit is named, and never called.
    const small = await proxyFor(upstream, { ceilingMicroUsd: 100_000 });
    expect(small.state().neverFits).toEqual(["model-a", "model-tiered"]);
    expect(refusedAs(await call(small))).toEqual([403, "spend-ceiling"]);
    expect((await call(small, { body: { model: "model-plain" } })).status).toBe(200);
    // A ceiling of nothing forwards nothing.
    const none = await proxyFor(upstream, { ceilingMicroUsd: 0 });
    expect(refusedAs(await call(none))).toEqual([403, "spend-ceiling"]);
    expect(upstream.seen).toHaveLength(5);
  });

  it("never has more in flight than the ceiling covers at the worst case, and never passes it", async () => {
    for (const { usage, statuses } of [
      // Every answer is the dearest the limits allow: three calls spend the whole ceiling.
      { usage: DEAREST, statuses: [200, 200, 200, 403, 403, 403, 403, 403] },
      // Every answer is cheap: the rest wait for room and all of them are served.
      { usage: USAGE, statuses: [200, 200, 200, 200, 200, 200, 200, 200] },
    ]) {
      const made = {};
      let now = 0;
      let most = 0;
      let highest = 0;
      let release;
      const gate = new Promise((go) => (release = go));
      const look = () => {
        const { spentMicroUsd, reservedMicroUsd } = made.proxy.state();
        highest = Math.max(highest, spentMicroUsd + reservedMicroUsd);
      };
      const upstream = await provider(async () => {
        most = Math.max(most, ++now);
        look();
        await gate;
        look();
        now--;
        return { body: { usage } };
      });
      // The ceiling covers three worst cases. Eight calls arrive together.
      const ceilingMicroUsd = 3 * WORST;
      const proxy = (made.proxy = await proxyFor(upstream, { ceilingMicroUsd }));
      const calls = Array.from({ length: 8 }, () => call(proxy));
      await until(() => proxy.state().waiting === 5 && now === 3);
      release();
      const got = (await Promise.all(calls)).map((response) => response.status);
      look();
      expect(most).toBe(3);
      expect(got.sort()).toEqual(statuses);
      expect(highest).toBeLessThanOrEqual(ceilingMicroUsd);
      const served = statuses.filter((status) => status === 200).length;
      expect(upstream.seen).toHaveLength(served);
      expect(proxy.state()).toMatchObject({
        forwarded: served,
        reservedMicroUsd: 0,
        waiting: 0,
        spentMicroUsd: served * (usage === DEAREST ? WORST : USAGE_COST),
        stopped: null,
      });
    }
  });

  it("lets waiting calls go in the order they came", async () => {
    let release;
    const held = new Promise((go) => (release = go));
    const upstream = await provider(async (_, nth) => {
      if (nth === 1) await held;
      return { body: { usage: USAGE } };
    });
    const proxy = await proxyFor(upstream, { ceilingMicroUsd: WORST });
    const first = call(proxy);
    await until(() => upstream.seen.length === 1);
    // Behind the call in flight: one that will not fit when its turn comes, then one that will.
    const second = call(proxy);
    await until(() => proxy.state().waiting === 1);
    const third = call(proxy, { body: { model: "model-a", max_tokens: 100 } });
    await until(() => proxy.state().waiting === 2);
    expect(upstream.seen).toHaveLength(1);
    release();
    expect((await first).status).toBe(200);
    // The second is refused only once nothing is outstanding that could have made room for it.
    expect(refusedAs(await second)).toEqual([403, "spend-ceiling"]);
    expect((await third).status).toBe(200);
    expect(upstream.seen.map((each) => JSON.parse(each.body).max_tokens)).toEqual([undefined, 100]);
  });

  it("stops for good when it cannot say what an answer cost, and keeps the whole reservation", async () => {
    const cases = [
      [{ body: { content: [] } }, "the answer carried no usage"],
      [{ body: { usage: { input_tokens: 1 } } }, "the answer's usage has no token counts"],
      [{ body: { usage: { ...USAGE, speed: "fast" } } }, 'the answer was served at speed "fast"'],
      [{ body: { usage: { ...USAGE, service_tier: "priority" } } }, 'the answer was served at service_tier "priority"'],
      // US-only inference is dearer, and a workspace can have it as its default.
      [{ body: { usage: { ...USAGE, inference_geo: "us" } } }, 'the answer was served at inference_geo "us"'],
      // A summary written on the server, or a second model, is a round of sampling of its own.
      [
        { body: { usage: { ...USAGE, iterations: [{ type: "compaction" }, { type: "message" }] } } },
        "the answer's usage has more than one round of sampling, or one of another kind",
      ],
      [
        { body: { usage: { ...USAGE, iterations: [{ type: "fallback_message" }] } } },
        "the answer's usage has more than one round of sampling, or one of another kind",
      ],
      [
        { body: { model: "model-dearer", usage: USAGE } },
        'an answer came from model "model-dearer", not from model-a, which it was priced as',
      ],
      [
        {
          stream: [
            { type: "message_start", message: { model: "model-dearer", usage: USAGE } },
            { type: "message_delta", delta: { stop_reason: "end_turn" } },
            { type: "message_stop" },
          ],
        },
        'an answer came from model "model-dearer", not from model-a, which it was priced as',
      ],
      [
        { body: { usage: { ...USAGE, server_tool_use: { web_search_requests: 1 } } } },
        "the answer used the hosted tool count web_search_requests",
      ],
      [
        {
          stream: [
            { type: "message_start", message: {} },
            { type: "message_delta", delta: { stop_reason: "end_turn" } },
            { type: "message_stop" },
          ],
        },
        "the answer's usage has no token counts",
      ],
      [
        { stream: [{ type: "message_start", message: { usage: USAGE } }], breakAfter: true },
        "an answer broke off before its end",
      ],
      [{ body: { usage: USAGE }, breakAfter: true }, "an answer broke off before its end"],
      [{ hangUp: true }, "a call reached the provider and was never answered"],
    ];
    for (const [answer, reason] of cases) {
      const upstream = await provider(() => answer);
      const proxy = await proxyFor(upstream);
      await call(proxy).catch(() => {});
      await until(() => proxy.state().stopped !== null);
      expect(proxy.state()).toMatchObject({ stopped: reason, spentMicroUsd: WORST, reservedMicroUsd: 0 });
      expect(refusedAs(await call(proxy))).toEqual([403, "stopped"]);
      // The path that is not billed is closed as well: the proxy forwards nothing any more.
      expect(refusedAs(await call(proxy, { path: "/v1/messages/count_tokens" }))).toEqual([403, "stopped"]);
      expect(upstream.seen).toHaveLength(1);
    }
    // A cache token the model has no price for.
    const upstream = await provider(() => ({ body: { usage: { ...USAGE, cache_read_input_tokens: 5 } } }));
    const proxy = await proxyFor(upstream);
    await call(proxy, { body: { model: "model-plain" } });
    expect(proxy.state()).toMatchObject({
      stopped: "model model-plain has no price for a kind of token the answer used",
      spentMicroUsd: 60_000,
    });
    // An OpenAI answer says which tier it was served at beside its usage.
    const dearer = await provider(() => ({ body: { service_tier: "priority", usage: USAGE } }));
    const openai = await proxyFor(dearer, { provider: "openai" });
    await call(openai, { path: "/v1/responses", body: { model: "model-plain" } });
    expect(openai.state().stopped).toBe('the answer was served at service_tier "priority"');
    // Usage that is priced does not stop it: zero counts, a standard tier and place, one round.
    const fine = await provider(() => ({
      body: {
        usage: {
          ...USAGE,
          speed: "standard",
          inference_geo: "global",
          iterations: [{ type: "message", ...USAGE }],
          server_tool_use: { web_search_requests: 0 },
        },
      },
    }));
    const running = await proxyFor(fine);
    await call(running);
    expect(running.state()).toMatchObject({ stopped: null, spentMicroUsd: USAGE_COST });
  });

  it("stops when an answer cost more than its reservation: a pinned limit or price is wrong", async () => {
    // The call capped its output at 100 tokens, and the answer bills 10,000.
    const upstream = await provider(() => ({ body: { usage: DEAREST } }));
    const proxy = await proxyFor(upstream);
    expect((await call(proxy, { body: { model: "model-a", max_tokens: 100 } })).status).toBe(200);
    expect(proxy.state()).toMatchObject({
      stopped: "model model-a was billed more than its pinned limits and prices allow",
      // What it cost is what is counted, not the smaller reservation.
      spentMicroUsd: WORST,
      reservedMicroUsd: 0,
    });
    expect(refusedAs(await call(proxy))).toEqual([403, "stopped"]);
    expect(upstream.seen).toHaveLength(1);
  });

  it("refuses the calls that are waiting when it stops", async () => {
    let release;
    const held = new Promise((go) => (release = go));
    const upstream = await provider(async () => {
      await held;
      return { body: { content: [] } };
    });
    const proxy = await proxyFor(upstream, { ceilingMicroUsd: WORST });
    const first = call(proxy);
    await until(() => upstream.seen.length === 1);
    const waiting = [call(proxy), call(proxy)];
    await until(() => proxy.state().waiting === 2);
    release();
    await first;
    for (const each of waiting) expect(refusedAs(await each)).toEqual([403, "stopped"]);
    expect(upstream.seen).toHaveLength(1);
  });

  it("does not count a call for which no connection was made, and says the provider could not be reached", async () => {
    const upstream = await provider();
    const proxy = await proxyFor(upstream);
    await upstream.close();
    const response = await call(proxy);
    expect(refusedAs(response)).toEqual([502, "upstream-error"]);
    expect(proxy.state()).toMatchObject({ stopped: null, spentMicroUsd: 0, reservedMicroUsd: 0 });
  });

  it("does not forward a call whose caller left while it waited, and gives back what it reserved", async () => {
    let release;
    const held = new Promise((go) => (release = go));
    const upstream = await provider(async (_, nth) => {
      if (nth === 1) await held;
      return { body: { usage: USAGE } };
    });
    const proxy = await proxyFor(upstream, { ceilingMicroUsd: WORST });
    const first = call(proxy);
    await until(() => upstream.seen.length === 1);
    // Behind the call in flight: one whose caller goes away, then one whose caller stays.
    const gone = new AbortController();
    const second = call(proxy, { body: { model: "model-a", max_tokens: 100 }, signal: gone.signal }).catch(() => null);
    await until(() => proxy.state().waiting === 1);
    const third = call(proxy, { body: { model: "model-a", max_tokens: 101 } });
    await until(() => proxy.state().waiting === 2);
    gone.abort();
    expect(await second).toBeNull();
    await delay(50);
    release();
    expect((await first).status).toBe(200);
    expect((await third).status).toBe(200);
    // The provider never heard of the second call, and nothing is held or spent for it.
    expect(upstream.seen.map((each) => JSON.parse(each.body).max_tokens)).toEqual([undefined, 101]);
    expect(proxy.state()).toMatchObject({
      forwarded: 2,
      answered: 2,
      refused: { "caller-gone": 1 },
      waiting: 0,
      stopped: null,
      spentMicroUsd: 2 * USAGE_COST,
      reservedMicroUsd: 0,
    });
  });

  it("reads an answer to its end and counts it when the caller has gone", async () => {
    let release;
    const held = new Promise((go) => (release = go));
    const upstream = await provider((_, nth) => ({
      pause: nth === 2 ? held : undefined,
      stream: [
        { type: "message_start", message: { usage: { input_tokens: 1_000, output_tokens: 1 } } },
        { type: "message_delta", delta: { stop_reason: "end_turn" }, usage: { output_tokens: 100 } },
        { type: "message_stop" },
      ],
    }));
    const proxy = await proxyFor(upstream);
    expect((await call(proxy)).status).toBe(200);
    const gone = new AbortController();
    const reader = call(proxy, { signal: gone.signal }).catch(() => null);
    await until(() => upstream.seen.length === 2);
    gone.abort();
    expect(await reader).toBeNull();
    release();
    await until(() => proxy.state().answered === 2);
    expect(proxy.state()).toMatchObject({
      forwarded: 2,
      answered: 2,
      stopped: null,
      spentMicroUsd: 2 * USAGE_COST,
      reservedMicroUsd: 0,
    });
  });

  it("keeps what the calls of each mark cost by its own measure, and what the calls that named none did", async () => {
    const stream = [
      { type: "message_start", message: { usage: { input_tokens: 2_000, output_tokens: 1 } } },
      { type: "message_delta", delta: { stop_reason: "end_turn" }, usage: { output_tokens: 300 } },
      { type: "message_stop" },
    ];
    /** 2000 x $4 + 300 x $20 per million = $0.014. */
    const STREAM_COST = 14_000;
    const upstream = await provider((got) =>
      got.url.endsWith("count_tokens")
        ? { body: { input_tokens: 1 } }
        : JSON.parse(got.body).stream
          ? { stream }
          : { body: { usage: USAGE } },
    );
    const proxy = await proxyFor(upstream);
    // A state that has counted nothing says so, and not that it has no such counts.
    expect(proxy.state()).toMatchObject({ marks: {}, unmarked: { calls: 0, costMicroUsd: 0 } });

    const marked = (mark, rest = {}) => call(proxy, { ...rest, headers: { [MARK_HEADER]: mark } });
    const first = "smoke/hosted/no-memory/3/r1";
    const second = "smoke/hosted/no-memory/3/r2";
    const ofRun = "smoke/hosted/no-memory/3";
    for (const response of [
      await marked(first),
      await marked(second, { body: { model: "model-a", stream: true } }),
      await marked(first),
      await marked(ofRun),
      // A path that is not billed is counted as a call of its mark, and costs nothing.
      await marked(second, { path: "/v1/messages/count_tokens" }),
      await call(proxy),
      // A name that every object has is a mark like another, with a count of its own.
      await marked("constructor"),
    ])
      expect(response.status).toBe(200);

    const state = proxy.state();
    expect(state.marks).toEqual({
      [first]: { calls: 2, costMicroUsd: 2 * USAGE_COST },
      [second]: { calls: 2, costMicroUsd: STREAM_COST },
      [ofRun]: { calls: 1, costMicroUsd: USAGE_COST },
      constructor: { calls: 1, costMicroUsd: USAGE_COST },
    });
    expect(Object.hasOwn(state.marks, "constructor")).toBe(true);
    expect(state.unmarked).toEqual({ calls: 1, costMicroUsd: USAGE_COST });
    // The same calls and the same costs as are counted by model and in all.
    const each = [...Object.values(state.marks), state.unmarked];
    const sum = (field) => each.reduce((n, of) => n + of[field], 0);
    expect(sum("calls")).toBe(7);
    expect([state.forwarded, state.models["model-a"].calls]).toEqual([7, 7]);
    expect(sum("costMicroUsd")).toBe(5 * USAGE_COST + STREAM_COST);
    expect([state.spentMicroUsd, state.models["model-a"].costMicroUsd]).toEqual([
      sum("costMicroUsd"),
      sum("costMicroUsd"),
    ]);
    // No mark reached the provider, in a header or anywhere else.
    expect(upstream.seen).toHaveLength(7);
    for (const got of upstream.seen) expect(got.headers[MARK_HEADER]).toBeUndefined();
    expect(JSON.stringify(upstream.seen)).not.toContain("no-memory");
    // What a state gives is a copy: nothing done to it changes the proxy's counts.
    state.marks[first].calls = 99;
    state.unmarked.calls = 99;
    expect(proxy.state().marks[first].calls).toBe(2);
    expect(proxy.state().unmarked.calls).toBe(1);
  });

  it("keeps a reservation that it kept as spend under no mark: it is no measured cost", async () => {
    const upstream = await provider((_, nth) =>
      nth === 2
        ? { status: 429, body: { type: "error", error: { type: "rate_limit_error" } } }
        : { body: { usage: USAGE } },
    );
    const proxy = await proxyFor(upstream);
    const mark = "smoke/hosted/no-memory/3/r1";
    expect((await call(proxy, { headers: { [MARK_HEADER]: mark } })).status).toBe(200);
    expect((await call(proxy, { headers: { [MARK_HEADER]: mark } })).status).toBe(429);
    const state = proxy.state();
    expect(state.stopped).not.toBeNull();
    // Both calls were forwarded for the mark. What the second cost is not known, so the mark
    // has the first one's cost, as the model has, and the whole reservation is spend.
    expect(state.marks).toEqual({ [mark]: { calls: 2, costMicroUsd: USAGE_COST } });
    expect(state.models["model-a"]).toMatchObject({ calls: 2, costMicroUsd: USAGE_COST });
    expect(state.spentMicroUsd).toBe(USAGE_COST + WORST);
    expect(state.unmarked).toEqual({ calls: 0, costMicroUsd: 0 });
  });

  it("does not forward a call that names something that is no mark, and counts no mark for a call it refuses", async () => {
    const upstream = await provider();
    const proxy = await proxyFor(upstream);
    const notMarks = [
      "",
      " ",
      "Smoke/hosted",
      "smoke/Hosted",
      "smoke hosted",
      "/smoke",
      "smoke/",
      "smoke//hosted",
      "-smoke",
      "smoke/-hosted",
      "smoke_hosted",
      "smoke.hosted",
      "smoke/hosted?r1",
      "smoke/hosted#r1",
      "smoke%2Fhosted",
      "__proto__",
      "smoke,hosted",
      "a".repeat(513),
    ];
    for (const mark of notMarks) {
      expect([mark, isMark(mark)]).toEqual([mark, false]);
      expect([mark, refusedAs(await call(proxy, { headers: { [MARK_HEADER]: mark } }))]).toEqual([
        mark,
        [400, "bad-request"],
      ]);
    }
    // Space around a header's value is not part of it, so this one is asked of the shape alone.
    for (const value of ["smoke/hosted ", " smoke", undefined, null, 7, ["smoke"], { mark: "smoke" }])
      expect([value, isMark(value)]).toEqual([value, false]);
    // A header that came twice names no one mark, whatever each of the two is.
    expect(refusedAs(await call(proxy, { headers: { [MARK_HEADER]: ["smoke", "smoke"] } }))).toEqual([
      400,
      "bad-request",
    ]);
    // Nor is it read on a path the proxy does not forward: that is refused as it always was.
    expect(refusedAs(await call(proxy, { path: "/v1/models", headers: { [MARK_HEADER]: "Smoke" } }))).toEqual([
      404,
      "not-forwarded",
    ]);
    // A call that names a mark and is refused for something else leaves no count of the mark.
    expect(
      refusedAs(await call(proxy, { body: { model: "model-z" }, headers: { [MARK_HEADER]: "smoke/hosted" } })),
    ).toEqual([400, "unpriced-model"]);
    expect(upstream.seen).toHaveLength(0);
    expect(proxy.state()).toMatchObject({
      forwarded: 0,
      refused: { "bad-request": notMarks.length + 1, "not-forwarded": 1, "unpriced-model": 1 },
      marks: {},
      unmarked: { calls: 0, costMicroUsd: 0 },
      spentMicroUsd: 0,
      reservedMicroUsd: 0,
    });
    // The longest mark there is, and the shortest, are marks.
    for (const mark of ["a".repeat(512), "0", "a/b/c/0/r1"]) {
      expect([mark.length, isMark(mark)]).toEqual([mark.length, true]);
      expect((await call(proxy, { headers: { [MARK_HEADER]: mark } })).status).toBe(200);
    }
    expect(Object.keys(proxy.state().marks).sort()).toEqual(["0", "a/b/c/0/r1", "a".repeat(512)]);
  });

  it("keeps a count for no more marks than it says, and gives back what it reserved for a call of one more", async () => {
    const upstream = await provider((got) =>
      got.url.endsWith("count_tokens") ? { body: { input_tokens: 1 } } : { body: { usage: USAGE } },
    );
    const proxy = await proxyFor(upstream);
    const counted = (mark, rest = {}) =>
      call(proxy, { path: "/v1/messages/count_tokens", ...rest, headers: { [MARK_HEADER]: mark } });
    // As many marks as it keeps, some at a time.
    for (let from = 0; from < MAX_MARKS; from += 64) {
      const answers = await Promise.all(
        Array.from({ length: Math.min(64, MAX_MARKS - from) }, (_, i) => counted(`m/${from + i}`)),
      );
      expect(answers.every((answer) => answer.status === 200)).toBe(true);
    }
    expect(Object.keys(proxy.state().marks)).toHaveLength(MAX_MARKS);
    const before = proxy.state();

    // One more, on the path that is not billed and on the one that is.
    expect(refusedAs(await counted("m/one-more"))).toEqual([400, "too-many-marks"]);
    expect(refusedAs(await call(proxy, { headers: { [MARK_HEADER]: "m/another" } }))).toEqual([400, "too-many-marks"]);
    const after = proxy.state();
    expect(after.refused).toEqual({ "too-many-marks": 2 });
    expect(after.marks).toEqual(before.marks);
    // Neither reached the provider, and nothing is held or spent for the billed one.
    expect(upstream.seen).toHaveLength(MAX_MARKS);
    expect([after.forwarded, after.spentMicroUsd, after.reservedMicroUsd, after.waiting, after.stopped]).toEqual([
      MAX_MARKS,
      0,
      0,
      0,
      null,
    ]);

    // A call of a mark it keeps, and a call that names none, go on as before.
    expect((await call(proxy, { headers: { [MARK_HEADER]: "m/0" } })).status).toBe(200);
    expect((await call(proxy)).status).toBe(200);
    expect(proxy.state()).toMatchObject({
      forwarded: MAX_MARKS + 2,
      spentMicroUsd: 2 * USAGE_COST,
      unmarked: { calls: 1, costMicroUsd: USAGE_COST },
    });
    expect(proxy.state().marks["m/0"]).toEqual({ calls: 2, costMicroUsd: USAGE_COST });
    expect(Object.keys(proxy.state().marks)).toHaveLength(MAX_MARKS);
  }, 120_000);

  it("writes its counts where it is told, and the key nowhere", async () => {
    const upstream = await provider(() => ({ body: { usage: USAGE, echoed: "nothing" } }));
    const stateFile = join(scratch, "state.json");
    const proxy = await proxyFor(upstream, { stateFile });
    const said = [];
    for (const each of [{}, { method: "GET" }, { body: { model: "model-z" } }, { path: "/v1/messages/count_tokens" }]) {
      const response = await call(proxy, each);
      said.push(JSON.stringify(response.headers), response.text);
    }
    const written = await readFile(stateFile, "utf8");
    expect(JSON.parse(written)).toEqual(proxy.state());
    expect(JSON.parse(written)).toMatchObject({ provider: "anthropic", forwarded: 2, spentMicroUsd: USAGE_COST });
    expect((await stat(stateFile)).mode & 0o777).toBe(0o600);
    for (const text of [written, JSON.stringify(proxy.state()), ...said]) expect(text).not.toContain(CANARY);
    // The key reached the provider, and only in its own header.
    expect(upstream.seen.map((request) => request.headers["x-api-key"])).toEqual([CANARY, CANARY]);
    for (const request of upstream.seen) {
      const { "x-api-key": key, ...rest } = request.headers;
      expect(key).toBe(CANARY);
      expect(JSON.stringify([request.url, rest, request.body])).not.toContain(CANARY);
    }
  });

  it("names the job it was started in, and says in the last state it writes that it is closed", async () => {
    const upstream = await provider(() => ({ body: { usage: USAGE } }));
    const stateFile = join(scratch, "state-of-a-job.json");
    const proxy = await proxyFor(upstream, { stateFile, job: JOB });
    const written = async () => JSON.parse(await readFile(stateFile, "utf8"));
    expect(await written()).toMatchObject({ job: JOB, closed: false, forwarded: 0 });
    expect((await call(proxy)).status).toBe(200);
    await until(() => proxy.state().spentMicroUsd === USAGE_COST);
    expect(await written()).toMatchObject({ job: JOB, closed: false, forwarded: 1 });
    open.splice(open.indexOf(proxy), 1);
    await proxy.close();
    expect(await written()).toEqual({ ...proxy.state(), closed: true });
    expect(await written()).toMatchObject({ job: JOB, forwarded: 1, answered: 1, waiting: 0, reservedMicroUsd: 0 });
    // A proxy that was given no job names none, and one is given a job or nothing.
    const without = await proxyFor(upstream);
    expect(without.state()).toMatchObject({ job: null, closed: false });
    // Every proxy of these tests is a stand-in, and its state says so.
    expect(await written()).toMatchObject({ standIn: true });
    expect(without.state().standIn).toBe(true);
    for (const job of [{}, { ...JOB, sha: "main" }, { ...JOB, more: "of it" }, "a job"])
      await expect(proxyFor(upstream, { job })).rejects.toThrow("not a job: ");
  });

  it("says it is closed only when every call it took is accounted for, and takes no more work while it closes", async () => {
    // A stand-in provider that answers when the test lets it: the call is in flight until then.
    let release;
    const held = new Promise((resolve) => (release = resolve));
    const upstream = await provider(async () => {
      await held;
      return { body: { usage: USAGE } };
    });
    const stateFile = join(scratch, "state-closing.json");
    // Room under the ceiling for one call's worst case, so that a second one waits.
    const proxy = await proxyFor(upstream, { stateFile, job: JOB, ceilingMicroUsd: WORST });
    const written = async () => JSON.parse(await readFile(stateFile, "utf8"));

    const inFlight = call(proxy);
    await until(() => upstream.seen.length === 1);
    const waiting = call(proxy);
    await until(() => proxy.state().waiting === 1);
    // A third call, to the path that is not billed and so waits for no room. The proxy has taken
    // its headers and its body has not come: the proxy says "continue" once it handles the
    // call, and the body is sent after closing has begun.
    const body = JSON.stringify({ model: "model-a" });
    const late = request({
      socketPath: proxy.socketPath,
      path: "/v1/messages/count_tokens",
      method: "POST",
      headers: {
        "content-type": "application/json",
        "content-length": Buffer.byteLength(body),
        expect: "100-continue",
      },
    });
    const lateAnswer = new Promise((resolve, reject) => {
      late.on("error", reject);
      late.on("response", (res) => {
        let text = "";
        res.setEncoding("utf8");
        res.on("data", (chunk) => (text += chunk));
        res.on("end", () => resolve([res.statusCode, JSON.parse(text).error.type]));
      });
    });
    late.flushHeaders();
    await once(late, "continue");

    const shut = { now: "pending" };
    const closing = proxy.close().then((last) => (shut.now = last));
    open.splice(open.indexOf(proxy), 1);
    // The call that waited for room is told at once.
    expect(refusedAs(await waiting)).toEqual([403, "closing"]);
    // A call that comes now is not forwarded: it finds no proxy to connect to, or, where it goes
    // over a connection that was still open, it is refused and counted like the others.
    const newcomer = await call(proxy).then(refusedAs, () => "no connection");
    expect([[403, "closing"], "no connection"]).toContainEqual(newcomer);
    const refused = { closing: newcomer === "no connection" ? 2 : 3 };
    // The call whose body comes now is taken no further either.
    late.end(body);
    expect(await lateAnswer).toEqual([403, "closing"]);
    // One call is still with the provider: nothing says the proxy is closed, and close() waits.
    await delay(50);
    expect(shut.now).toBe("pending");
    expect(await written()).toMatchObject({
      closed: false,
      forwarded: 1,
      answered: 0,
      reservedMicroUsd: WORST,
      spentMicroUsd: 0,
      refused,
    });
    expect(upstream.seen).toHaveLength(1);

    // The provider answers: the call is accounted for, and only then is the last state written.
    release();
    expect((await inFlight).status).toBe(200);
    expect(await closing).toBe(true);
    const last = await readFile(stateFile, "utf8");
    expect(JSON.parse(last)).toEqual({ ...proxy.state(), closed: true });
    expect(JSON.parse(last)).toMatchObject({
      job: JOB,
      closed: true,
      forwarded: 1,
      answered: 1,
      waiting: 0,
      reservedMicroUsd: 0,
      spentMicroUsd: USAGE_COST,
      refused,
      stopped: null,
    });
    // Nothing is written after it, nothing connects to it, and asked again it says the same.
    await expect(call(proxy)).rejects.toThrow();
    await delay(50);
    expect(await readFile(stateFile, "utf8")).toBe(last);
    expect(await proxy.close()).toBe(true);
    expect(await readFile(stateFile, "utf8")).toBe(last);
    for (const settleMs of [-1, 1.5, "50", null]) expect(() => proxy.close({ settleMs })).toThrow("a whole number");
  });

  it("leaves a state that does not say it is closed where a call is not accounted for in time", async () => {
    let release;
    const held = new Promise((resolve) => (release = resolve));
    const upstream = await provider(async () => {
      await held;
      return { body: { usage: USAGE } };
    });
    const stateFile = join(scratch, "state-not-settled.json");
    const proxy = await proxyFor(upstream, { stateFile, job: JOB });
    const written = async () => JSON.parse(await readFile(stateFile, "utf8"));
    const inFlight = call(proxy).catch(() => "its connection was ended");
    await until(() => upstream.seen.length === 1);

    // The provider does not answer within the time closing waits: the proxy is shut, and its
    // state is not its last. What the call cost is not known, and nothing says it is.
    open.splice(open.indexOf(proxy), 1);
    expect(await proxy.close({ settleMs: 50 })).toBe(false);
    expect(await inFlight).toBe("its connection was ended");
    const left = { closed: false, forwarded: 1, answered: 0, reservedMicroUsd: WORST, spentMicroUsd: 0 };
    expect(await written()).toMatchObject(left);
    await expect(call(proxy)).rejects.toThrow();
    // Asked again, it says the same, and waits no longer.
    expect(await proxy.close()).toBe(false);

    // The answer comes after all. It is accounted for, in a state that still does not say closed.
    release();
    await until(() => proxy.state().answered === 1);
    await until(() => proxy.state().reservedMicroUsd === 0);
    expect(await written()).toMatchObject({ closed: false, forwarded: 1, answered: 1, spentMicroUsd: USAGE_COST });
  });

  it("puts each state in the file's place whole, so that a reader finds one state there or the next", async () => {
    const upstream = await provider(() => ({ body: { usage: USAGE } }));
    const dir = await mkdtemp(join(scratch, "whole-"));
    const stateFile = join(dir, "state.json");
    const proxy = await proxyFor(upstream, { stateFile });
    // A reader that has the file open, as one that is reading it while the proxy runs has.
    const first = await readFile(stateFile, "utf8");
    const reader = await openFile(stateFile, "r");
    try {
      expect((await reader.stat()).nlink).toBe(1);
      expect((await call(proxy)).status).toBe(200);
      // The file by its name holds the next state. What the reader has open is no longer the
      // file of that name, and is still the state it was, to its last byte: nothing was
      // written into it.
      expect(JSON.parse(await readFile(stateFile, "utf8"))).toEqual(proxy.state());
      expect(proxy.state().forwarded).toBe(1);
      expect((await reader.stat()).nlink).toBe(0);
      expect(await reader.readFile("utf8")).toBe(first);
      expect(JSON.parse(first)).toMatchObject({ forwarded: 0, closed: false });
    } finally {
      await reader.close();
    }
    // Nothing is left beside the file, while the proxy runs or once it is closed.
    expect(await readdir(dir)).toEqual(["state.json"]);
    expect((await stat(stateFile)).mode & 0o777).toBe(0o600);
    expect(await proxy.close()).toBe(true);
    expect(await readdir(dir)).toEqual(["state.json"]);
    expect(JSON.parse(await readFile(stateFile, "utf8"))).toMatchObject({ forwarded: 1, closed: true });
    expect((await stat(stateFile)).mode & 0o777).toBe(0o600);
  });

  it("writes a state to a file it made itself, and to none that was there, whatever was there", async () => {
    const upstream = await provider(() => ({ body: { usage: USAGE } }));
    const dir = await mkdtemp(join(scratch, "staged-"));
    const stateFile = join(dir, "state.json");
    // What is there before the proxy is, and is nothing a proxy made: a file under the first
    // name a state would be written to, open to every account to read; a link under the
    // second name, to a file of somebody's; and a file under the state file's own name.
    const [taken, linked] = [stagedAs(stateFile, 0), stagedAs(stateFile, 1)];
    const victim = join(dir, "somebody's");
    await writeFile(taken, "not a state\n", { mode: 0o644 });
    await writeFile(victim, "not the proxy's\n", { mode: 0o644 });
    await symlink(victim, linked);
    await writeFile(stateFile, "not a state either\n", { mode: 0o644 });
    const before = { taken: await stat(taken), victim: await stat(victim) };
    const untouched = async () => {
      expect(await readFile(taken, "utf8")).toBe("not a state\n");
      expect(await readFile(victim, "utf8")).toBe("not the proxy's\n");
      for (const [name, path] of [
        ["taken", taken],
        ["victim", victim],
      ]) {
        const now = await stat(path);
        expect([name, now.ino, now.mode, now.mtimeMs]).toEqual([
          name,
          before[name].ino,
          before[name].mode,
          before[name].mtimeMs,
        ]);
      }
      expect((await lstat(linked)).isSymbolicLink()).toBe(true);
      expect(await readlink(linked)).toBe(victim);
      // Nothing more is there than was, and the state file.
      expect((await readdir(dir)).sort()).toEqual(
        ["somebody's", "state.json", basename(taken), basename(linked)].sort(),
      );
    };
    /** The state file is the proxy's own state, in a file of mode 600 that is none of the others. */
    const published = async (proxy) => {
      const live = await lstat(stateFile);
      expect(live.isFile()).toBe(true);
      expect(live.mode & 0o777).toBe(0o600);
      expect(live.nlink).toBe(1);
      expect([before.taken.ino, before.victim.ino]).not.toContain(live.ino);
      expect(JSON.parse(await readFile(stateFile, "utf8"))).toEqual(proxy.state());
    };

    // As it starts, after a call, and as it is closed: three states, each put in place.
    const proxy = await proxyFor(upstream, { stateFile });
    await published(proxy);
    await untouched();
    expect((await call(proxy)).status).toBe(200);
    expect(proxy.state().forwarded).toBe(1);
    await published(proxy);
    await untouched();
    expect(await proxy.close()).toBe(true);
    expect(proxy.state().closed).toBe(true);
    await published(proxy);
    await untouched();
  });

  it("leaves no file of its own behind where a state cannot take the state file's place", async () => {
    const upstream = await provider();
    const dir = await mkdtemp(join(scratch, "no-place-"));
    // A directory where the state file is to be: nothing can be moved over it.
    const stateFile = join(dir, "state.json");
    await mkdir(stateFile);
    await expect(proxyFor(upstream, { stateFile })).rejects.toThrow(/EISDIR|ENOTDIR|EEXIST|ENOTEMPTY/);
    expect(await readdir(dir)).toEqual(["state.json"]);
    expect(await readdir(stateFile)).toEqual([]);
    // And where no file can be made beside it at all, that is what the proxy says.
    await expect(proxyFor(upstream, { stateFile: join(dir, "no-directory", "state.json") })).rejects.toThrow("ENOENT");
    expect(await readdir(dir)).toEqual(["state.json"]);
  });

  it("says it is no stand-in where it is the provider's own, which a stand-in cannot say", async () => {
    // The one proxy of these tests that is not a stand-in. What it is given as a key is a made-up
    // string and no provider's, and it is asked nothing: it is started, its state is read, and
    // it is closed.
    const dir = await mkdtemp(join(scratch, "own-"));
    const stateFile = join(dir, "state.json");
    const proxy = await startProviderProxy({
      provider: "anthropic",
      prices: PRICES,
      ceilingMicroUsd: 1_000_000,
      socketPath: join(dir, "proxy.sock"),
      stateFile,
      key: "a-key-in-a-test",
      job: JOB,
    });
    try {
      expect(proxy.state()).toMatchObject({ standIn: false, job: JOB, closed: false, forwarded: 0, answered: 0 });
    } finally {
      await proxy.close();
    }
    const written = await readFile(stateFile, "utf8");
    expect(JSON.parse(written)).toMatchObject({ standIn: false, job: JOB, closed: true, forwarded: 0 });
    expect(written).not.toContain("a-key-in-a-test");
    // A stand-in is given no way to say it is anything else.
    const upstream = await provider();
    await expect(proxyFor(upstream, { standIn: false })).rejects.toThrow('a proxy has no option "standIn"');
    await expect(proxyFor(upstream, { closed: true })).rejects.toThrow('a proxy has no option "closed"');
  });

  it("listens on a socket file only its own account can open, in a directory closed to every other", async () => {
    const upstream = await provider();
    const proxy = await proxyFor(upstream);
    expect((await stat(proxy.socketPath)).isSocket()).toBe(true);
    expect((await stat(proxy.socketPath)).mode & 0o777).toBe(0o600);
    // A socket file left behind by a proxy that is gone is replaced.
    const again = await proxyFor(upstream, { socketPath: proxy.socketPath });
    expect((await call(again)).status).toBe(200);

    const openDir = join(scratch, "open-to-others");
    await mkdir(openDir);
    for (const mode of [0o755, 0o750, 0o701]) {
      await chmod(openDir, mode);
      await expect(proxyFor(upstream, { socketPath: join(openDir, "proxy.sock") })).rejects.toThrow(
        "the socket file's directory must belong to this account and be closed to every other (mode 700)",
      );
    }
    await expect(proxyFor(upstream, { socketPath: "proxy.sock" })).rejects.toThrow(
      "the socket file needs an absolute path",
    );
    await expect(proxyFor(upstream, { socketPath: undefined })).rejects.toThrow(
      "the socket file needs an absolute path",
    );
  });

  it("refuses to start without a key, with bad prices, or with anything that names another host", async () => {
    const socketPath = join(scratch, "never.sock");
    const shared = { provider: "anthropic", prices: PRICES, ceilingMicroUsd: 1, socketPath };
    // With a key: every one of these is refused, so no proxy that holds a key is started here.
    const start = (options) => startProviderProxy({ ...shared, key: "a-key-in-a-test", ...options });
    await expect(start({ key: "" })).rejects.toThrow("the anthropic proxy was given no key");
    await expect(start({ key: undefined })).rejects.toThrow("the anthropic proxy was given no key");
    await expect(start({ provider: "other" })).rejects.toThrow('unknown provider "other"');
    await expect(start({ prices: { m: {} } })).rejects.toThrow("the anthropic prices: m.input must be");
    await expect(start({ prices: { m: { input: 1, output: 1 } } })).rejects.toThrow(
      "the anthropic prices: m.maxInputTokens must be a positive count of tokens",
    );
    await expect(start({ ceilingMicroUsd: 1.5 })).rejects.toThrow("the spend ceiling must be whole millionths");
    // A proxy with a key has no upstream but its provider's: nothing that could name one is an option.
    for (const name of ["host", "standInHost", "upstream", "canary", "credential"])
      await expect(start({ [name]: "http://127.0.0.1:9" })).rejects.toThrow(`a proxy has no option "${name}"`);
    // Nor is whether it is a stand-in or closed: neither is the caller's to say.
    for (const name of ["standIn", "closed"])
      await expect(start({ [name]: true })).rejects.toThrow(`a proxy has no option "${name}"`);

    // The stand-in: a canary of the one shape, a loopback host, and no key.
    const standIn = (options) =>
      startStandInProxy({ ...shared, canary: CANARY, standInHost: "http://127.0.0.1:9", ...options });
    expect(STAND_IN_CANARY.test(CANARY)).toBe(true);
    for (const canary of [
      "",
      undefined,
      "a-key-in-a-test",
      "canary-key-7f3a91c2e5",
      `${CANARY}0`,
      `x${CANARY}`,
      CANARY.toUpperCase(),
      `${CANARY}\n`,
    ])
      await expect(standIn({ canary })).rejects.toThrow("a stand-in proxy sends a canary");
    for (const name of ["key", "host", "upstream", "credential"])
      await expect(standIn({ [name]: "a-key-in-a-test" })).rejects.toThrow(`a proxy has no option "${name}"`);
    for (const standInHost of [
      undefined,
      "https://example.com",
      "http://example.com:80",
      "http://127.0.0.1:80/x",
      "http://localhost:80",
      "http://127.0.0.1.example.com:80",
      "https://api.anthropic.com",
    ])
      await expect(standIn({ standInHost })).rejects.toThrow("a stand-in host must be http://127.0.0.1:<port>");
    await expect(stat(socketPath)).rejects.toThrow("ENOENT");
    // The hosts and paths are the file's, not a caller's or an option's.
    expect(
      Object.fromEntries(Object.entries(PROVIDERS).map(([id, each]) => [id, [each.host, Object.keys(each.paths)]])),
    ).toEqual({
      anthropic: ["https://api.anthropic.com", ["/v1/messages", "/v1/messages/count_tokens"]],
      openai: ["https://api.openai.com", ["/v1/responses"]],
    });
  });

  it("runs from the command line as a stand-in only without a provider's key, and never with the canary in its arguments", async () => {
    const upstream = await provider();
    const files = {
      prices: join(scratch, "prices.json"),
      state: join(scratch, "cli-state.json"),
      job: join(scratch, "cli-job.json"),
    };
    const socketPath = join(scratch, "cli.sock");
    await writeFile(files.prices, JSON.stringify({ anthropic: PRICES, openai: {} }));
    await writeFile(files.job, JSON.stringify(JOB));
    const args = ["--provider", "anthropic", "--prices", files.prices, "--ceiling-micro-usd", "10000000"];
    const run = (env, more = []) =>
      spawn(process.execPath, [PROXY_FILE, ...args, "--socket", socketPath, "--state-file", files.state, ...more], {
        env: { PATH: process.env.PATH, ...env },
        stdio: ["ignore", "pipe", "pipe"],
      });
    /** How a run that must not start ended: its exit code and what it said. */
    const refusal = async (env, more = []) => {
      const child = run(env, more);
      let said = "";
      child.stderr.on("data", (chunk) => (said += chunk));
      const [code] = await once(child, "exit");
      await expect(stat(socketPath)).rejects.toThrow("ENOENT");
      return [code, said.trim()];
    };
    const standIn = ["--stand-in-host", upstream.host];
    const ANTHROPIC = PROVIDERS.anthropic.keyEnv;
    const OPENAI = PROVIDERS.openai.keyEnv;

    // Without --stand-in-host it wants the provider's key, and takes no canary.
    expect(await refusal({})).toEqual([2, `${ANTHROPIC} is not set`]);
    expect(await refusal({ [STAND_IN_CANARY_ENV]: CANARY })).toEqual([
      2,
      `${STAND_IN_CANARY_ENV} is for a stand-in proxy (--stand-in-host), and this is not one`,
    ]);
    // With it, it does not start while a provider's key variable is set: this provider's or the
    // other's, with a canary beside it or not, and whatever the variable holds.
    for (const env of [
      { [ANTHROPIC]: "a-key-in-a-test", [STAND_IN_CANARY_ENV]: CANARY },
      { [ANTHROPIC]: "a-key-in-a-test" },
      { [ANTHROPIC]: CANARY },
      { [ANTHROPIC]: "", [STAND_IN_CANARY_ENV]: CANARY },
    ])
      expect(await refusal(env, standIn)).toEqual([2, `a stand-in proxy does not start while ${ANTHROPIC} is set`]);
    expect(await refusal({ [OPENAI]: "a-key-in-a-test", [STAND_IN_CANARY_ENV]: CANARY }, standIn)).toEqual([
      2,
      `a stand-in proxy does not start while ${OPENAI} is set`,
    ]);
    // And it sends nothing but a canary of the one shape.
    expect(await refusal({}, standIn)).toEqual([2, `${STAND_IN_CANARY_ENV} is not set`]);
    expect((await refusal({ [STAND_IN_CANARY_ENV]: "a-key-in-a-test" }, standIn))[1]).toContain(
      "a stand-in proxy sends a canary",
    );
    expect((await refusal({ [STAND_IN_CANARY_ENV]: CANARY }, ["--stand-in-host", "https://example.com"]))[1]).toBe(
      "a stand-in host must be http://127.0.0.1:<port>",
    );
    // A file that names no job is no job to start in.
    expect((await refusal({ [STAND_IN_CANARY_ENV]: CANARY }, [...standIn, "--job", files.prices]))[1]).toContain(
      "the file does not name a job: ",
    );
    expect(upstream.seen).toHaveLength(0);

    const child = run({ [STAND_IN_CANARY_ENV]: CANARY }, [...standIn, "--job", files.job]);
    let ended;
    let output = "";
    child.stdout.on("data", (chunk) => (output += chunk));
    child.stderr.on("data", (chunk) => (output += chunk));
    try {
      let listening = false;
      for (let i = 0; i < 100 && !listening; i++) {
        await delay(50);
        listening = await stat(socketPath).then(
          (found) => found.isSocket() && (found.mode & 0o777) === 0o600,
          () => false,
        );
      }
      expect(listening).toBe(true);
      const response = await call({ socketPath });
      expect(response.status).toBe(200);
      expect(upstream.seen[0].headers["x-api-key"]).toBe(CANARY);
      if (process.platform === "linux") {
        expect(await readFile(`/proc/${child.pid}/cmdline`, "utf8")).not.toContain(CANARY);
        // The key is taken out of the environment a later child would inherit; what the kernel
        // shows of the process's first environment is closed to other accounts by the sandbox.
      }
      // The counts are written when the call has been settled, which is after its answer has gone out.
      let written = {};
      for (let i = 0; i < 100 && written.spentMicroUsd !== USAGE_COST; i++) {
        await delay(20);
        written = JSON.parse(await readFile(files.state, "utf8"));
      }
      expect(written).toMatchObject({ forwarded: 1, spentMicroUsd: USAGE_COST, reservedMicroUsd: 0 });
      expect(written).toMatchObject({ job: JOB, closed: false, standIn: true });
    } finally {
      child.kill("SIGTERM");
      ended = await once(child, "exit");
    }
    // Told to end with every call accounted for, it closes, the state it leaves says so, and it ends with 0.
    expect(ended[0]).toBe(0);
    expect(JSON.parse(await readFile(files.state, "utf8"))).toMatchObject({ job: JOB, closed: true, forwarded: 1 });
    expect(output).not.toContain(CANARY);
    for (const file of Object.values(files)) expect(await readFile(file, "utf8")).not.toContain(CANARY);
    // How long it waits when told to end is a count of milliseconds, or it does not start.
    for (const ms of ["-1", "1.5", "soon", ""])
      expect((await refusal({ [STAND_IN_CANARY_ENV]: CANARY }, [...standIn, "--settle-ms", ms]))[1]).toContain(
        "usage: node provider-proxy.js",
      );
  });

  it("runs from the command line as the provider's own where it is given no stand-in's address, and its state says which it is", async () => {
    // What the scheduled job's step starts: the provider, a key in the environment, and nothing
    // that names a host. The key here is a made-up string, and the proxy is asked for nothing
    // it forwards, so nothing leaves this machine: it is started, it refuses one call by
    // itself, its state is read, and it is told to end.
    const dir = await mkdtemp(join(scratch, "cli-own-"));
    const files = { prices: join(dir, "prices.json"), state: join(dir, "state.json"), job: join(dir, "job.json") };
    const socketPath = join(dir, "cli.sock");
    await writeFile(files.prices, JSON.stringify({ anthropic: PRICES, openai: {} }));
    await writeFile(files.job, JSON.stringify(JOB));
    const child = spawn(
      process.execPath,
      [
        PROXY_FILE,
        ...["--provider", "anthropic", "--prices", files.prices, "--ceiling-micro-usd", "10000000"],
        ...["--socket", socketPath, "--state-file", files.state, "--job", files.job],
      ],
      {
        env: { PATH: process.env.PATH, [PROVIDERS.anthropic.keyEnv]: "a-key-in-a-test" },
        stdio: ["ignore", "pipe", "pipe"],
      },
    );
    let said = "";
    child.stdout.on("data", (chunk) => (said += chunk));
    child.stderr.on("data", (chunk) => (said += chunk));
    const exited = once(child, "exit");
    try {
      await listens(socketPath);
      // A proxy that listens has not yet written its first state, and does not yet take a
      // signal as being told to end: both come before it answers its first call, and neither
      // has a sign of its own. So it is asked for something it does not forward. It writes
      // its state before it answers, and writes nothing more until it is told to end.
      const refused = await call({ socketPath }, { method: "GET" });
      expect(refusedAs(refused)).toEqual([404, "not-forwarded"]);
      expect(JSON.parse(await readFile(files.state, "utf8"))).toMatchObject({
        provider: "anthropic",
        standIn: false,
        job: JOB,
        closed: false,
        forwarded: 0,
        refused: { "not-forwarded": 1 },
      });
    } finally {
      child.kill("SIGTERM");
    }
    expect((await exited)[0]).toBe(0);
    const written = await readFile(files.state, "utf8");
    expect(JSON.parse(written)).toMatchObject({
      provider: "anthropic",
      standIn: false,
      job: JOB,
      closed: true,
      forwarded: 0,
      refused: { "not-forwarded": 1 },
    });
    expect(`${said}${written}`).not.toContain("a-key-in-a-test");
  });

  it("ends with 1 from the command line, and leaves a state that does not say closed, where a call is not accounted for in time", async () => {
    let release;
    const held = new Promise((resolve) => (release = resolve));
    const upstream = await provider(async () => {
      await held;
      return { body: { usage: USAGE } };
    });
    const dir = await mkdtemp(join(scratch, "cli-held-"));
    const files = { prices: join(dir, "prices.json"), state: join(dir, "state.json"), job: join(dir, "job.json") };
    const socketPath = join(dir, "cli.sock");
    await writeFile(files.prices, JSON.stringify({ anthropic: PRICES, openai: {} }));
    await writeFile(files.job, JSON.stringify(JOB));
    const child = spawn(
      process.execPath,
      [
        PROXY_FILE,
        ...["--provider", "anthropic", "--prices", files.prices, "--ceiling-micro-usd", "10000000"],
        ...["--socket", socketPath, "--state-file", files.state, "--job", files.job],
        ...["--stand-in-host", upstream.host, "--settle-ms", "50"],
      ],
      { env: { PATH: process.env.PATH, [STAND_IN_CANARY_ENV]: CANARY }, stdio: ["ignore", "pipe", "pipe"] },
    );
    let said = "";
    child.stdout.on("data", (chunk) => (said += chunk));
    child.stderr.on("data", (chunk) => (said += chunk));
    const exited = once(child, "exit");
    try {
      await listens(socketPath);
      const inFlight = call({ socketPath }).catch(() => "its connection was ended");
      await until(() => upstream.seen.length === 1);
      // Told to end while the provider has not answered: it waits its 50 ms and no longer.
      child.kill("SIGTERM");
      expect((await exited)[0]).toBe(1);
      expect(await inFlight).toBe("its connection was ended");
    } finally {
      child.kill("SIGKILL");
      release();
    }
    expect(said.trim()).toBe("the proxy was shut with calls that were not accounted for: its state is not its last");
    expect(JSON.parse(await readFile(files.state, "utf8"))).toMatchObject({
      job: JOB,
      closed: false,
      forwarded: 1,
      answered: 0,
      reservedMicroUsd: WORST,
      spentMicroUsd: 0,
    });
    expect(said).not.toContain(CANARY);
  });
});
