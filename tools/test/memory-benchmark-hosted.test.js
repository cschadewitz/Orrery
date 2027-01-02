/**
 * The model gateway's backend for a hosted model (#1392), held to a stand-in proxy and a
 * stand-in provider on loopback: what of an agent's call is sent on and what stays behind,
 * how an answer comes back and is metered, what the proxy's own refusals look like to an
 * agent, what a call does that is not answered, not answered whole or cancelled, and how the
 * backend's counts are held against the proxy's. One group holds a call that is priced after
 * its request was read, from the proxy's record to the report qualified from it (qualify.js,
 * with every verdict given as holding, so it asks no jq). The last test runs a whole
 * benchmark run through the chain an agent's call will take: gateway, backend, proxy, provider.
 *
 * No test here has a real key or calls a real provider. Every proxy is a stand-in proxy, which
 * takes a canary and no key.
 */
import { spawnSync } from "node:child_process";
import { once } from "node:events";
import { chmod, mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { createServer, request } from "node:http";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterAll, afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { childBundle } from "@orrery/testing/child-bundle";

import { BENCHMARK_DIR, loadDefinitions } from "../benchmarks/memory/definitions.js";
import { startGateway } from "../benchmarks/memory/gateway.js";
import { ceilingReached, refusedForCeiling, runBenchmark } from "../benchmarks/memory/harness.js";
import { countProblems, eventsOf, hostedBackend } from "../benchmarks/memory/hosted-backend.js";
import { markOf } from "../benchmarks/memory/mark.js";
import {
  MARK_HEADER,
  SPEND_CEILING,
  isMark,
  startStandInProxy,
  worstCaseMicroUsd,
} from "../benchmarks/memory/provider-proxy.js";
import { qualify } from "../benchmarks/memory/qualify.js";
import { stable, validateReport } from "../benchmarks/memory/report.js";
import { STAND_IN_MODEL, standInModel } from "../benchmarks/memory/stand-in/model.js";

import {
  ALL_HOLD,
  JOB,
  content,
  filesOf,
  gate,
  keyOf,
  lockSha256,
  markAt,
  requestThatCost,
  withRequests,
} from "./memory-benchmark-qualify-files.js";

const here = dirname(fileURLToPath(import.meta.url));
const CANARY = "orrery-canary-0b6e2d91a4c85f37e1d09a6c4b7f2e58";
const scratch = await mkdtemp(join(tmpdir(), "orrery-memory-hosted-test-"));
afterAll(() => rm(scratch, { recursive: true, force: true }));

/** Prices in millionths of a dollar per million tokens, as round numbers. */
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
};
const PLAIN = { input: 1_000_000, output: 2_000_000, maxInputTokens: 200_000, maxOutputTokens: 10_000 };
/** 1,000 plain, 200 read from a cache, 30 and 40 written to one: 1,270 on the input side. */
const USAGE = {
  input_tokens: 1000,
  output_tokens: 100,
  cache_read_input_tokens: 200,
  cache_creation_input_tokens: 70,
  cache_creation: { ephemeral_5m_input_tokens: 30, ephemeral_1h_input_tokens: 40 },
};
const sse = (events) => events.map((data) => `event: ${data.type}\ndata: ${JSON.stringify(data)}\n\n`).join("");

const open = [];
afterEach(async () => {
  for (const each of open.splice(0).reverse()) await each.close();
});

/**
 * A stand-in provider on loopback. `answer(request)` returns `{ status?, body }` (JSON),
 * `{ stream: [events] }`, or `{ cut: text }` for a stream that sends `text` and then loses its
 * connection. `seen` is every request that reached it.
 */
async function provider(answer) {
  const seen = [];
  const server = createServer(async (req, res) => {
    const chunks = [];
    for await (const chunk of req) chunks.push(chunk);
    const received = { url: req.url, headers: req.headers, body: Buffer.concat(chunks).toString() };
    seen.push(received);
    const given = await answer(received);
    if (given.cut !== undefined) {
      res.writeHead(200, { "content-type": "text/event-stream" });
      res.write(given.cut);
      return setTimeout(() => res.destroy(), 20);
    }
    if (given.stream) {
      res.writeHead(200, { "content-type": "text/event-stream" });
      return res.end(sse(given.stream));
    }
    const text = JSON.stringify(given.body);
    res.writeHead(given.status ?? 200, { "content-type": "application/json" });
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
/** A stand-in proxy for `upstream`, on a socket file in a directory of its own. */
async function proxyFor(
  upstream,
  { name = "anthropic", prices = PRICES, ceilingMicroUsd = 50_000_000, job = null } = {},
) {
  const dir = join(scratch, `proxy-${sockets++}`);
  await mkdir(dir, { recursive: true });
  await chmod(dir, 0o700);
  const proxy = await startStandInProxy({
    provider: name,
    prices,
    ceilingMicroUsd,
    socketPath: join(dir, "s"),
    stateFile: join(dir, "state.json"),
    canary: CANARY,
    standInHost: upstream.host,
    job,
  });
  open.push(proxy);
  return Object.assign(proxy, { stateFile: join(dir, "state.json") });
}

/**
 * Something that listens on a socket file of its own and is no proxy. `answer(req, res)` is all
 * it does with a call; `calls` is one `{ closed }` per call that reached it, `closed` once the
 * caller's connection is gone.
 */
async function listener(answer) {
  const dir = join(scratch, `listener-${sockets++}`);
  await mkdir(dir);
  const calls = [];
  const server = createServer((req, res) => {
    const call = { closed: false };
    calls.push(call);
    req.socket.on("close", () => (call.closed = true));
    req.resume();
    answer(req, res);
  });
  server.listen(join(dir, "s"));
  await once(server, "listening");
  open.push({
    close: async () => {
      server.closeAllConnections();
      server.close();
      await once(server, "close");
    },
  });
  return { socketPath: join(dir, "s"), calls };
}

/** A gateway whose one agent, `worker`, is answered by `backend`; `ask` calls it as that agent. */
async function gatewayFor(backend) {
  const gateway = await startGateway({ backends: { worker: backend } });
  open.push(gateway);
  gateway.setRequest(0);
  const token = gateway.tokenFor("worker");
  const ask = async (body, { path = "/v1/messages", headers = {}, signal } = {}) => {
    const answer = await fetch(`${gateway.urlFor("worker")}${path}`, {
      method: "POST",
      headers: { "content-type": "application/json", "x-api-key": token, ...headers },
      body: JSON.stringify(body),
      signal,
    });
    const text = await answer.text();
    return { status: answer.status, type: answer.headers.get("content-type"), text };
  };
  return { gateway, token, ask };
}

const message = (model, usage = USAGE) => ({
  id: "msg_1",
  type: "message",
  role: "assistant",
  model,
  content: [{ type: "text", text: "Done." }],
  stop_reason: "end_turn",
  usage,
});
const CALL = { model: "model-a", max_tokens: 1000, messages: [{ role: "user", content: "hello" }] };

/**
 * A call to the agent `worker` of `gateway` (`gatewayFor`) whose body comes later than its
 * headers. `arrived` resolves once the gateway has taken the call up, which it says itself
 * with the `100 Continue` a server answers `Expect: 100-continue` with as it hands a call to
 * its handler. `begin()` sends the first of the body, and `finish()` the rest of it, and
 * resolves to the answer's status.
 */
const slow = (gateway, token) => {
  const body = JSON.stringify(CALL);
  const call = request(`${gateway.urlFor("worker")}/v1/messages`, {
    method: "POST",
    headers: {
      "x-api-key": token,
      "content-type": "application/json",
      "content-length": Buffer.byteLength(body),
      expect: "100-continue",
    },
  });
  const arrived = once(call, "continue");
  const answered = once(call, "response").then(async ([response]) => {
    response.resume();
    await once(response, "end");
    return response.statusCode;
  });
  call.flushHeaders();
  let sent = 0;
  return {
    arrived,
    begin: () => call.write(body.slice(sent, (sent = 10))),
    finish: () => {
      call.end(body.slice(sent));
      return answered;
    },
  };
};

describe("the gateway's backend for a hosted model", () => {
  it("sends on the call and the provider's headers, and keeps the agent's gateway token", async () => {
    const upstream = await provider(() => ({ body: message("model-a") }));
    const proxy = await proxyFor(upstream);
    const backend = hostedBackend({ provider: "anthropic", socketPath: proxy.socketPath });
    const { gateway, token, ask } = await gatewayFor(backend);

    const answer = await ask(CALL, {
      path: "/v1/messages?beta=true",
      headers: {
        "anthropic-version": "2023-06-01",
        "anthropic-beta": "a-beta",
        authorization: `Bearer ${token}`,
        cookie: "session=1",
        "x-other": "1",
      },
    });
    expect(answer.status).toBe(200);
    expect(JSON.parse(answer.text)).toEqual(message("model-a"));

    expect(upstream.seen).toHaveLength(1);
    const [got] = upstream.seen;
    // The path without its query string, and the body with what the proxy pins in every call.
    expect(got.url).toBe("/v1/messages");
    expect(JSON.parse(got.body)).toEqual({ ...CALL, service_tier: "standard_only", inference_geo: "global" });
    // Of the agent's headers only the provider's own; where a key goes, what the proxy put there.
    expect(got.headers).toMatchObject({
      "content-type": "application/json",
      "anthropic-version": "2023-06-01",
      "anthropic-beta": "a-beta",
      "x-api-key": CANARY,
    });
    for (const name of ["authorization", "cookie", "x-other"]) expect(got.headers[name]).toBeUndefined();
    expect(JSON.stringify(upstream.seen)).not.toContain(token);

    // Metered as the proxy reads it: everything on the input side is input.
    expect(gateway.usage(0)).toEqual({ modelCalls: 1, tokens: { input: 1270, output: 100 } });
    expect(gateway.modelsOf("worker")).toEqual(["model-a"]);
    expect(proxy.state()).toMatchObject({ forwarded: 1, answered: 1, stopped: null });
    expect(countProblems({ proxy: proxy.state(), backend: backend.counts() })).toEqual([]);
  });

  it("gives a streamed answer back as its events, in their order, and meters it", async () => {
    const events = [
      {
        type: "message_start",
        message: { id: "msg_1", model: "model-a", usage: { input_tokens: 900, output_tokens: 0 } },
      },
      { type: "content_block_start", index: 0, content_block: { type: "text", text: "" } },
      { type: "ping" },
      { type: "content_block_delta", index: 0, delta: { type: "text_delta", text: "Done." } },
      { type: "content_block_stop", index: 0 },
      { type: "message_delta", delta: { stop_reason: "end_turn" }, usage: { output_tokens: 60 } },
      { type: "message_stop" },
    ];
    const upstream = await provider(() => ({ stream: events }));
    const proxy = await proxyFor(upstream);
    const { gateway, ask } = await gatewayFor(hostedBackend({ provider: "anthropic", socketPath: proxy.socketPath }));

    const answer = await ask({ ...CALL, stream: true });
    expect(answer.status).toBe(200);
    expect(answer.type).toBe("text/event-stream");
    expect(eventsOf(answer.text)).toEqual(events.map((data) => ({ event: data.type, data })));
    expect(gateway.usage(0)).toEqual({ modelCalls: 1, tokens: { input: 900, output: 60 } });
    expect(gateway.modelsOf("worker")).toEqual(["model-a"]);
  });

  it("meters nothing for a stream that did not reach its end, and gives it back as it came", async () => {
    const events = [
      {
        type: "message_start",
        message: { id: "msg_1", model: "model-a", usage: { input_tokens: 900, output_tokens: 0 } },
      },
      { type: "error", error: { type: "overloaded_error", message: "Overloaded" } },
    ];
    const upstream = await provider(() => ({ stream: events }));
    const proxy = await proxyFor(upstream);
    const { gateway, ask } = await gatewayFor(hostedBackend({ provider: "anthropic", socketPath: proxy.socketPath }));

    const answer = await ask({ ...CALL, stream: true });
    expect(eventsOf(answer.text).map((each) => each.event)).toEqual(["message_start", "error"]);
    expect(gateway.usage(0)).toEqual({ modelCalls: 1, tokens: { input: 0, output: 0 } });
    // The proxy keeps the call's reservation and stops, which the next call is told.
    expect(proxy.state().stopped).toMatch(/not a whole one/);
    const next = await ask(CALL);
    expect(next.status).toBe(403);
    expect(JSON.parse(next.text).error.type).toBe("stopped");
    expect(upstream.seen).toHaveLength(1);
  });

  it("gives the proxy's own refusal back with its status, and meters nothing for it", async () => {
    const upstream = await provider(() => ({ body: message("model-a") }));
    const proxy = await proxyFor(upstream);
    const backend = hostedBackend({ provider: "anthropic", socketPath: proxy.socketPath });
    const { gateway, ask } = await gatewayFor(backend);

    const unpriced = await ask({ ...CALL, model: "model-with-no-price" });
    expect(unpriced.status).toBe(400);
    expect(JSON.parse(unpriced.text)).toMatchObject({ type: "error", error: { type: "unpriced-model" } });
    const elsewhere = await ask(CALL, { path: "/v1/complete" });
    expect(elsewhere.status).toBe(404);
    expect(upstream.seen).toEqual([]);
    expect(gateway.usage(0)).toEqual({ modelCalls: 0, tokens: { input: 0, output: 0 } });
    // Both were counted by the proxy, as refused, and by the backend, as answered whole.
    expect(backend.counts()).toEqual({ sent: 2, started: 2, complete: 2 });
    expect(countProblems({ proxy: proxy.state(), backend: backend.counts() })).toEqual([]);
  });

  it("gives a provider's error back with its status; the proxy stops, and the next call is told so", async () => {
    const overloaded = { type: "error", error: { type: "rate_limit_error", message: "slow down" } };
    const upstream = await provider(() => ({ status: 429, body: overloaded }));
    const proxy = await proxyFor(upstream);
    const backend = hostedBackend({ provider: "anthropic", socketPath: proxy.socketPath });
    const { gateway, ask } = await gatewayFor(backend);

    const first = await ask(CALL);
    expect(first.status).toBe(429);
    expect(JSON.parse(first.text)).toEqual(overloaded);
    const second = await ask(CALL);
    expect(second.status).toBe(403);
    expect(upstream.seen).toHaveLength(1);
    expect(gateway.usage(0)).toEqual({ modelCalls: 0, tokens: { input: 0, output: 0 } });
    expect(countProblems({ proxy: proxy.state(), backend: backend.counts() })).toEqual([]);
  });

  it("reads an OpenAI answer's usage and model, as a body and as a stream", async () => {
    const usage = { input_tokens: 500, output_tokens: 40, input_tokens_details: { cached_tokens: 300 } };
    const response = {
      object: "response",
      status: "completed",
      model: "model-o-2026-01-01",
      service_tier: "default",
      usage,
    };
    const upstream = await provider((got) =>
      JSON.parse(got.body).stream
        ? {
            stream: [
              { type: "response.created", response: { model: response.model } },
              { type: "response.completed", response },
            ],
          }
        : { body: response },
    );
    const proxy = await proxyFor(upstream, { name: "openai", prices: { "model-o": { ...PLAIN, cacheRead: 100_000 } } });
    const { gateway, ask } = await gatewayFor(hostedBackend({ provider: "openai", socketPath: proxy.socketPath }));
    const call = { model: "model-o", input: "hello" };

    const whole = await ask(call, { path: "/v1/responses", headers: { "openai-beta": "b", "anthropic-version": "x" } });
    expect(whole.status).toBe(200);
    expect(upstream.seen[0].headers).toMatchObject({ authorization: `Bearer ${CANARY}` });
    // A beta header is not passed on: what it turns on has no price (and the proxy refuses a call with one).
    expect(upstream.seen[0].headers["openai-beta"]).toBeUndefined();
    expect(upstream.seen[0].headers["anthropic-version"]).toBeUndefined();
    const streamed = await ask({ ...call, stream: true }, { path: "/v1/responses" });
    expect(eventsOf(streamed.text).map((each) => each.event)).toEqual(["response.created", "response.completed"]);
    // The cached tokens are part of the input there, and are counted once.
    expect(gateway.usage(0)).toEqual({ modelCalls: 2, tokens: { input: 1000, output: 80 } });
    expect(gateway.modelsOf("worker")).toEqual(["model-o-2026-01-01"]);
    expect(proxy.state().stopped).toBeNull();
  });

  it("fails a call when the proxy cannot be reached or does not answer in JSON, and counts it", async () => {
    const backend = hostedBackend({ provider: "anthropic", socketPath: join(scratch, "nothing-listens") });
    const { gateway, ask } = await gatewayFor(backend);
    const answer = await ask(CALL);
    expect(answer.status).toBe(502);
    expect(JSON.parse(answer.text).error.message).toBe(
      "the hosted anthropic backend failed: the anthropic proxy could not be reached on its socket (ENOENT)",
    );
    expect(gateway.usage(0)).toEqual({ modelCalls: 0, tokens: { input: 0, output: 0 } });
    expect(backend.counts()).toEqual({ sent: 1, started: 0, complete: 0 });
    expect(
      countProblems({ proxy: { provider: "anthropic", forwarded: 0, refused: {} }, backend: backend.counts() }),
    ).toEqual(["1 of the 1 calls handed to the anthropic proxy got no answer"]);

    // Something that answers on a socket file, and is no proxy.
    const dir = join(scratch, "not-a-proxy");
    await mkdir(dir);
    const other = createServer((req, res) => res.end("<html>hello</html>"));
    other.listen(join(dir, "s"));
    await once(other, "listening");
    open.push({ close: () => new Promise((done) => other.close(done)) });
    const through = await gatewayFor(hostedBackend({ provider: "anthropic", socketPath: join(dir, "s") }));
    const html = await through.ask(CALL);
    expect(html.status).toBe(502);
    expect(JSON.parse(html.text).error.message).toMatch(/the anthropic proxy's answer \(status 200\) is not JSON$/);
  });

  it("finds a call that reached the proxy from somewhere else, by the two counts", async () => {
    const upstream = await provider(() => ({ body: message("model-a") }));
    const proxy = await proxyFor(upstream);
    const backend = hostedBackend({ provider: "anthropic", socketPath: proxy.socketPath });
    const { ask } = await gatewayFor(backend);
    expect((await ask(CALL)).status).toBe(200);
    expect((await ask({ ...CALL, model: "model-with-no-price" })).status).toBe(400);
    expect(countProblems({ proxy: proxy.state(), backend: backend.counts() })).toEqual([]);

    // A call made on the socket itself, as only the proxy's own account can.
    const direct = request({ socketPath: proxy.socketPath, path: "/v1/messages", method: "POST", agent: false });
    direct.end(JSON.stringify(CALL));
    const [answered] = await once(direct, "response");
    answered.resume();
    await once(answered, "end");
    expect(countProblems({ proxy: proxy.state(), backend: backend.counts() })).toEqual([
      "the anthropic proxy counted 3 calls (2 forwarded, 1 refused) and the gateway's backend handed it 2, of which 2 were answered",
    ]);
  });

  it("gives up a call that a silent socket does not begin to answer, and does not make it again", async () => {
    const silent = await listener(() => {});
    const backend = hostedBackend({ provider: "anthropic", socketPath: silent.socketPath, answerTimeoutMs: 200 });
    const { gateway, ask } = await gatewayFor(backend);

    const answer = await ask(CALL);
    expect(answer.status).toBe(502);
    expect(JSON.parse(answer.text).error.message).toBe(
      "the hosted anthropic backend failed: the anthropic proxy did not begin an answer within 200 ms",
    );
    // The backend closed its own connection, and the call reached the socket once.
    await vi.waitFor(() => expect(silent.calls).toEqual([{ closed: true }]));
    expect(gateway.usage(0)).toEqual({ modelCalls: 0, tokens: { input: 0, output: 0 } });
    expect(backend.counts()).toEqual({ sent: 1, started: 0, complete: 0 });
    // Whatever was at the other end may have counted the call or not: one that got no answer is named either way.
    for (const forwarded of [0, 1])
      expect(
        countProblems({ proxy: { provider: "anthropic", forwarded, refused: {} }, backend: backend.counts() }),
      ).toEqual(["1 of the 1 calls handed to the anthropic proxy got no answer"]);
  });

  it("gives up an answer that begins and does not arrive whole in time", async () => {
    const stalls = await listener((req, res) => {
      res.writeHead(200, { "content-type": "application/json" });
      res.write('{"type":"mess');
    });
    const backend = hostedBackend({ provider: "anthropic", socketPath: stalls.socketPath, bodyTimeoutMs: 200 });
    const { gateway, ask } = await gatewayFor(backend);

    const answer = await ask(CALL);
    expect(answer.status).toBe(502);
    expect(JSON.parse(answer.text).error.message).toBe(
      "the hosted anthropic backend failed: the anthropic proxy's answer had not arrived whole within 200 ms",
    );
    await vi.waitFor(() => expect(stalls.calls).toEqual([{ closed: true }]));
    expect(gateway.usage(0)).toEqual({ modelCalls: 0, tokens: { input: 0, output: 0 } });
    // An answer that began is not an answer that arrived.
    expect(backend.counts()).toEqual({ sent: 1, started: 1, complete: 0 });
    expect(
      countProblems({ proxy: { provider: "anthropic", forwarded: 1, refused: {} }, backend: backend.counts() }),
    ).toEqual(["1 of the 1 answers the anthropic proxy began did not arrive whole"]);
  });

  it("names an answer that is cut off before its end, whatever had arrived of it", async () => {
    // By something on the socket that loses the connection in the middle of a body with a length,
    const cuts = await listener((req, res) => {
      res.writeHead(200, { "content-type": "application/json", "content-length": 500 });
      res.write(JSON.stringify(message("model-a")));
      setTimeout(() => res.destroy(), 20);
    });
    const direct = hostedBackend({ provider: "anthropic", socketPath: cuts.socketPath });
    const first = await gatewayFor(direct);
    const cut = await first.ask(CALL);
    expect(cut.status).toBe(502);
    expect(JSON.parse(cut.text).error.message).toBe(
      "the hosted anthropic backend failed: the anthropic proxy's answer broke off before its end",
    );
    expect(direct.counts()).toEqual({ sent: 1, started: 1, complete: 0 });

    // and by a proxy whose provider loses it in the middle of a stream.
    const start = { type: "message_start", message: { id: "msg_1", model: "model-a", usage: USAGE } };
    const upstream = await provider(() => ({ cut: sse([start]) }));
    const proxy = await proxyFor(upstream);
    const backend = hostedBackend({ provider: "anthropic", socketPath: proxy.socketPath });
    const { gateway, ask } = await gatewayFor(backend);
    const answer = await ask({ ...CALL, stream: true });
    expect(answer.status).toBe(502);
    expect(JSON.parse(answer.text).error.message).toBe(
      "the hosted anthropic backend failed: the anthropic proxy's answer broke off before its end",
    );
    // Nothing of it is metered or given to the agent as an answer, and the call is not made again.
    expect(gateway.usage(0)).toEqual({ modelCalls: 0, tokens: { input: 0, output: 0 } });
    expect(upstream.seen).toHaveLength(1);
    expect(backend.counts()).toEqual({ sent: 1, started: 1, complete: 0 });
    // The proxy counted the call, so the two counts agree, and the answer that did not arrive is named.
    await vi.waitFor(() => expect(proxy.state().stopped).toMatch(/broke off/));
    expect(countProblems({ proxy: proxy.state(), backend: backend.counts() })).toEqual([
      "1 of the 1 answers the anthropic proxy began did not arrive whole",
    ]);
  });

  it("leaves what the proxy reserved to the proxy when it gives a call up", async () => {
    let answerNow;
    const waited = new Promise((resolve) => (answerNow = resolve));
    const upstream = await provider(async () => {
      await waited;
      return { body: message("model-a") };
    });
    const proxy = await proxyFor(upstream);
    const backend = hostedBackend({ provider: "anthropic", socketPath: proxy.socketPath, answerTimeoutMs: 300 });
    const { ask } = await gatewayFor(backend);

    const answer = await ask(CALL);
    expect(answer.status).toBe(502);
    expect(JSON.parse(answer.text).error.message).toMatch(/did not begin an answer within 300 ms$/);
    // The proxy forwarded the call and still holds all it reserved for it; nothing was given back or spent.
    const held = proxy.state();
    expect(held).toMatchObject({ forwarded: 1, answered: 0, spentMicroUsd: 0, stopped: null });
    expect(held.reservedMicroUsd).toBeGreaterThan(0);
    expect(backend.counts()).toEqual({ sent: 1, started: 0, complete: 0 });

    // The provider answers after the caller is gone: the proxy settles the call by what it used.
    answerNow();
    await vi.waitFor(() => expect(proxy.state().reservedMicroUsd).toBe(0));
    expect(proxy.state()).toMatchObject({ forwarded: 1, answered: 1, spentMicroUsd: 6510, stopped: null });
    expect(held.reservedMicroUsd).toBeGreaterThan(6510);
    expect(upstream.seen).toHaveLength(1);
    expect(countProblems({ proxy: proxy.state(), backend: backend.counts() })).toEqual([
      "1 of the 1 calls handed to the anthropic proxy got no answer",
    ]);
  });

  it("can be cancelled: by its signal, by an agent that goes away, and by the gateway closing", async () => {
    const silent = await listener(() => {});
    const backend = hostedBackend({ provider: "anthropic", socketPath: silent.socketPath });

    const stop = new AbortController();
    const call = backend.handle({ path: "/v1/messages", headers: {}, body: CALL, signal: stop.signal });
    await vi.waitFor(() => expect(silent.calls).toHaveLength(1));
    stop.abort();
    await expect(call).rejects.toThrow("a call to the anthropic proxy was cancelled before its answer began");
    // One that is cancelled before it starts is not handed over at all.
    await expect(
      backend.handle({ path: "/v1/messages", headers: {}, body: CALL, signal: stop.signal }),
    ).rejects.toThrow("a call was cancelled before it was handed to the anthropic proxy");
    expect(backend.counts()).toEqual({ sent: 1, started: 0, complete: 0 });

    const { gateway, ask } = await gatewayFor(backend);
    const leaves = new AbortController();
    const left = ask(CALL, { signal: leaves.signal }).catch((error) => error.name);
    await vi.waitFor(() => expect(silent.calls).toHaveLength(2));
    leaves.abort();
    expect(await left).toBe("AbortError");
    await vi.waitFor(() => expect(silent.calls[1].closed).toBe(true));

    const waiting = ask(CALL).catch(() => "closed");
    await vi.waitFor(() => expect(silent.calls).toHaveLength(3));
    await gateway.close();
    expect(await waiting).toBe("closed");
    await vi.waitFor(() => expect(silent.calls.map((each) => each.closed)).toEqual([true, true, true]));
    expect(backend.counts()).toEqual({ sent: 3, started: 0, complete: 0 });

    // An answer that has begun is cancelled the same way.
    const stalls = await listener((req, res) => {
      res.writeHead(200, { "content-type": "application/json" });
      res.write("{");
    });
    const second = hostedBackend({ provider: "anthropic", socketPath: stalls.socketPath });
    const late = new AbortController();
    const begun = second.handle({ path: "/v1/messages", headers: {}, body: CALL, signal: late.signal });
    await vi.waitFor(() => expect(second.counts().started).toBe(1));
    late.abort();
    await expect(begun).rejects.toThrow(
      "a call to the anthropic proxy was cancelled before its answer had arrived whole",
    );
    expect(second.counts()).toEqual({ sent: 1, started: 1, complete: 0 });
  });

  it("marks every call with its run and the request the gateway says is running, and takes no mark from an agent", async () => {
    const upstream = await provider(() => ({ body: message("model-a") }));
    const proxy = await proxyFor(upstream);
    const key = { task: "smoke", configuration: "hosted", arm: "no-memory", seed: 3 };
    const backend = hostedBackend({
      provider: "anthropic",
      socketPath: proxy.socketPath,
      run: { key, requests: ["r1", "r2"] },
    });
    const { gateway, ask } = await gatewayFor(backend);
    // What an agent says of its own call is not what the call is marked as, here or anywhere.
    const own = { headers: { [MARK_HEADER]: "another/run/altogether/0/r1" } };
    // The first request, the second twice, no request, and the index of a request the run has not.
    for (const index of [0, 1, 1, -1, 2]) {
      gateway.setRequest(index);
      expect((await ask(CALL, own)).status).toBe(200);
    }
    /** What one answer with `USAGE` costs at `PRICES`: 4000 + 2000 + 40 + 150 + 320. */
    const COST = 6510;
    const state = proxy.state();
    expect(state.marks).toEqual({
      "smoke/hosted/no-memory/3/r1": { calls: 1, costMicroUsd: COST },
      "smoke/hosted/no-memory/3/r2": { calls: 2, costMicroUsd: 2 * COST },
      // A call in no request of the run is the run's, and no request's.
      "smoke/hosted/no-memory/3": { calls: 2, costMicroUsd: 2 * COST },
    });
    expect(state.unmarked).toEqual({ calls: 0, costMicroUsd: 0 });
    expect(state.spentMicroUsd).toBe(5 * COST);
    // The marks are the proxy's to read: the provider gets none, the agent's own included.
    expect(upstream.seen).toHaveLength(5);
    for (const got of upstream.seen) expect(got.headers[MARK_HEADER]).toBeUndefined();
    expect(JSON.stringify(upstream.seen)).not.toContain("altogether");

    // A backend that is given no run names nothing, whatever the agent says.
    const bare = await proxyFor(upstream);
    const unmarked = await gatewayFor(hostedBackend({ provider: "anthropic", socketPath: bare.socketPath }));
    expect((await unmarked.ask(CALL, own)).status).toBe(200);
    expect(bare.state()).toMatchObject({ marks: {}, unmarked: { calls: 1, costMicroUsd: COST } });
  });

  it("marks a call with the request it arrived in, and not with the one that runs when its body has arrived", async () => {
    const upstream = await provider(() => ({ body: message("model-a") }));
    const proxy = await proxyFor(upstream);
    const key = { task: "smoke", configuration: "hosted", arm: "no-memory", seed: 3 };
    const backend = hostedBackend({
      provider: "anthropic",
      socketPath: proxy.socketPath,
      run: { key, requests: ["r1", "r2"] },
    });
    const { gateway, token } = await gatewayFor(backend);
    /** What one answer with `USAGE` costs at `PRICES`. */
    const COST = 6510;

    // A call that arrives in the first request, with part of its body. The rest of the body
    // comes when the second request is running, and so does the provider's answer.
    gateway.setRequest(0);
    const late = slow(gateway, token);
    await late.arrived;
    late.begin();
    gateway.setRequest(1);
    expect(await late.finish()).toBe(200);
    // It did not acquire the second request's mark: the proxy counted it for the first.
    expect(proxy.state().marks).toEqual({ "smoke/hosted/no-memory/3/r1": { calls: 1, costMicroUsd: COST } });
    expect([gateway.usage(0).modelCalls, gateway.usage(1).modelCalls]).toEqual([1, 0]);

    // A call that arrives in the second request and ends after it is the second's.
    const last = slow(gateway, token);
    await last.arrived;
    gateway.setRequest(-1);
    expect(await last.finish()).toBe(200);
    // One that arrives between requests is no request's, whichever request its body arrives in.
    const between = slow(gateway, token);
    await between.arrived;
    gateway.setRequest(1);
    expect(await between.finish()).toBe(200);
    expect(proxy.state().marks).toEqual({
      "smoke/hosted/no-memory/3/r1": { calls: 1, costMicroUsd: COST },
      "smoke/hosted/no-memory/3/r2": { calls: 1, costMicroUsd: COST },
      "smoke/hosted/no-memory/3": { calls: 1, costMicroUsd: COST },
    });
    expect(proxy.state().unmarked).toEqual({ calls: 0, costMicroUsd: 0 });
  });

  it("makes a mark of a run's key and a request's id, and is no backend for a run that makes none", () => {
    const key = { task: "preference-changelog", configuration: "claude-single", arm: "agent-memory", seed: 0 };
    expect(markOf(key)).toBe("preference-changelog/claude-single/agent-memory/0");
    expect(markOf(key, "r2")).toBe("preference-changelog/claude-single/agent-memory/0/r2");
    expect(markOf({ ...key, seed: 12 }, "r10")).toBe("preference-changelog/claude-single/agent-memory/12/r10");
    for (const mark of [markOf(key), markOf(key, "r2")]) expect(isMark(mark)).toBe(true);
    // Two runs, or two requests of one, never make the same mark: every part is a whole id.
    const marks = [
      markOf(key),
      markOf(key, "r1"),
      markOf({ ...key, seed: 1 }),
      markOf({ ...key, arm: "no-memory" }),
      markOf({ ...key, task: "preference", configuration: "changelog-claude-single" }),
    ];
    expect(new Set(marks).size).toBe(marks.length);

    const made = (run) => () => hostedBackend({ provider: "anthropic", socketPath: "/tmp/s", run });
    expect(made({ key, requests: ["r1", "r2"] })).not.toThrow();
    expect(made({ key, requests: [] })).not.toThrow();
    for (const run of [
      { key: { ...key, task: "Preference" }, requests: ["r1"] },
      { key: { ...key, arm: "agent/memory" }, requests: ["r1"] },
      { key: { ...key, configuration: "" }, requests: ["r1"] },
      { key: { ...key, seed: -1 }, requests: ["r1"] },
      { key: { ...key, seed: 1.5 }, requests: ["r1"] },
      { key: { ...key, seed: "0" }, requests: ["r1"] },
      { key: { ...key, seed: 2 ** 53 }, requests: ["r1"] },
      { key: { ...key, task: 7 }, requests: ["r1"] },
      { key, requests: ["r1", "R2"] },
      { key, requests: ["r1", "r/2"] },
      { key, requests: [""] },
      { key: { ...key, task: "a".repeat(600) }, requests: [] },
      // Each part a name, and the whole of them longer than a mark is.
      { key: { ...key, task: "a".repeat(300), configuration: "b".repeat(300) }, requests: [] },
      { key: { ...key, task: "a".repeat(480) }, requests: ["r1", "r".repeat(40)] },
    ])
      expect(made(run)).toThrow("the run's key and requests do not make a mark each");
  });

  it("is made only for a known provider, an absolute socket path and limits that are whole milliseconds", () => {
    expect(() => hostedBackend({ provider: "elsewhere", socketPath: "/tmp/s" })).toThrow('no provider "elsewhere"');
    expect(() => hostedBackend({ provider: "constructor", socketPath: "/tmp/s" })).toThrow(/no provider/);
    expect(() => hostedBackend({ provider: "anthropic", socketPath: "s" })).toThrow(/absolute path/);
    // A limit a timer cannot hold would be no limit.
    for (const limit of [0, -1, 1.5, "1000", Infinity, 2 ** 31]) {
      expect(() => hostedBackend({ provider: "anthropic", socketPath: "/tmp/s", answerTimeoutMs: limit })).toThrow(
        "answerTimeoutMs needs a positive whole number of milliseconds that a timer can hold",
      );
      expect(() => hostedBackend({ provider: "anthropic", socketPath: "/tmp/s", bodyTimeoutMs: limit })).toThrow(
        "bodyTimeoutMs needs a positive whole number of milliseconds that a timer can hold",
      );
    }
  });
});

describe("a call that is priced after its request was read, in the proxy's record and in a qualified report", () => {
  /** What one answer with `USAGE` costs at `PRICES`. */
  const COST = 6510;
  /** The marks of the two requests of the run here, as `qualify.js` makes them of the report. */
  const [FIRST, SECOND] = [markAt(0, 0), markAt(0, 1)];

  /**
   * One run of two requests through a gateway, its backend, a stand-in proxy that is started
   * in the job `JOB`, and a stand-in provider that holds its answer to the first call it gets
   * until `letGo()` and resolves `held` when it has that call.
   *
   * `read()` is a reading of the proxy's running total as a request ends, and gives what the
   * request cost by it: what was spent since the reading before. That is how a report comes
   * by a request's cost (harness.js), but for one thing: the harness reads once the proxy has
   * nothing reserved and nothing waiting, and `read()` reads at once, so that a test says
   * when. `ended()` closes the proxy and gives its last state from the file it leaves.
   * `qualified(state, costs)` is the report qualified from the files of a job whose report
   * says the two requests cost `costs` and whose proxy left `state`.
   */
  const chain = async () => {
    let has, letGo;
    const held = new Promise((resolve) => (has = resolve));
    const free = new Promise((resolve) => (letGo = resolve));
    let calls = 0;
    const upstream = await provider(async () => {
      if (calls++ === 0) {
        has();
        await free;
      }
      return { body: message("model-a") };
    });
    const proxy = await proxyFor(upstream, { job: JOB });
    const backend = hostedBackend({
      provider: "anthropic",
      socketPath: proxy.socketPath,
      run: { key: keyOf(0), requests: ["r0", "r1"] },
    });
    const { gateway, token, ask } = await gatewayFor(backend);
    let before = 0;
    const read = () => {
      const now = proxy.state().spentMicroUsd;
      const cost = now - before;
      before = now;
      return cost;
    };
    const ended = async () => {
      gateway.setRequest(-1);
      expect(await proxy.close()).toBe(true);
      return JSON.parse(await readFile(proxy.stateFile, "utf8"));
    };
    const qualified = (state, costs) => {
      const made = content(JOB);
      const run = withRequests(costs.map(requestThatCost), { anthropic: 2 }, 0);
      run.calls.anthropic = backend.counts();
      made.report.runs = [run];
      made.proxies = { anthropic: state };
      return qualify({ files: filesOf(made), gate, lockSha256, verdict: () => true });
    };
    return { proxy, gateway, token, ask, held, letGo, read, ended, qualified };
  };
  /** The proxies' four rows of a qualified report, and what it names against its cost. */
  const rows = (report) => [
    Object.fromEntries(["counts", "spend", "split", "provider"].map((row) => [row, report.evidence.holds[row]])),
    report.diagnostic.cost,
  ];
  /** What a proxy that was the provider's own would have left in place of `state`: said here, and by no stand-in. */
  const asTheProvidersOwn = (state) => ({ ...state, standIn: false });

  it("keeps a late answer's cost under the mark of the request the call arrived in, and a report that has it in the next request's cost does not qualify though the job's total is the same", async () => {
    const { proxy, gateway, ask, held, letGo, read, ended, qualified } = await chain();
    // The first request's call reaches the provider, which holds its answer.
    gateway.setRequest(0);
    const late = ask(CALL);
    await held;
    // The proxy has counted the call for the first request, and has no cost of it yet.
    expect(proxy.state()).toMatchObject({
      spentMicroUsd: 0,
      marks: { [FIRST]: { calls: 1, costMicroUsd: 0 } },
    });
    expect(proxy.state().reservedMicroUsd).toBeGreaterThan(0);
    // The first request is read now, before its answer. The second makes its own call, the
    // first one's answer comes while it runs, and then it is read.
    const costs = [read()];
    gateway.setRequest(1);
    expect((await ask(CALL)).status).toBe(200);
    letGo();
    expect((await late).status).toBe(200);
    costs.push(read());
    expect(costs).toEqual([0, 2 * COST]);

    // The mark that was made when the call arrived keeps what the call cost, whenever that was known.
    const state = await ended();
    expect(state).toMatchObject({
      closed: true,
      reservedMicroUsd: 0,
      spentMicroUsd: 2 * COST,
      marks: { [FIRST]: { calls: 1, costMicroUsd: COST }, [SECOND]: { calls: 1, costMicroUsd: COST } },
      unmarked: { calls: 0, costMicroUsd: 0 },
    });
    expect(Object.keys(state.marks)).toEqual([FIRST, SECOND]);

    // The report by those readings has the job's total right and each request wrong. The sums
    // agree and the row of the spend holds; the row of the spend run by run does not.
    const early = qualified(state, costs);
    expect(early.evidence.holds).toEqual({ ...ALL_HOLD, counts: true, spend: true, split: false, provider: false });
    expect(rows(early)[1]).toEqual(["no-cost-by-run", "no-provider-proxy"]);
    // The report that has each call in its own request's cost holds both, of the same state.
    expect(rows(qualified(state, [COST, COST]))).toEqual([
      { counts: true, spend: true, split: true, provider: false },
      ["no-provider-proxy"],
    ]);
    // And it is that row alone that keeps the first report's cost from qualifying: of a state
    // that says it is the provider's own, the second report's cost qualifies and the first's
    // does not.
    const own = asTheProvidersOwn(state);
    expect([qualified(own, [COST, COST]).qualifies.cost, qualified(own, costs).qualifies.cost]).toEqual([true, false]);
    expect(rows(qualified(own, costs))).toEqual([
      { counts: true, spend: true, split: false, provider: true },
      ["no-cost-by-run"],
    ]);
  });

  it("does the same of a call that had not reached the proxy when its request was read, which a reader that waits for the proxy reads no later", async () => {
    const { proxy, gateway, token, ask, letGo, read, ended, qualified } = await chain();
    letGo();
    // The first request's call has arrived at the gateway and its body has not. The proxy has
    // not heard of it: it has nothing reserved and nothing waiting, which is all the harness
    // waits for before it reads.
    gateway.setRequest(0);
    const late = slow(gateway, token);
    await late.arrived;
    late.begin();
    expect(proxy.state()).toMatchObject({ forwarded: 0, reservedMicroUsd: 0, waiting: 0, marks: {} });
    const costs = [read()];
    gateway.setRequest(1);
    expect((await ask(CALL)).status).toBe(200);
    expect(await late.finish()).toBe(200);
    costs.push(read());
    expect(costs).toEqual([0, 2 * COST]);

    const state = await ended();
    expect(state.marks).toEqual({
      [SECOND]: { calls: 1, costMicroUsd: COST },
      [FIRST]: { calls: 1, costMicroUsd: COST },
    });
    expect(rows(qualified(state, costs))).toEqual([
      { counts: true, spend: true, split: false, provider: false },
      ["no-cost-by-run", "no-provider-proxy"],
    ]);
    const own = asTheProvidersOwn(state);
    expect([qualified(own, [COST, COST]).qualifies.cost, qualified(own, costs).qualifies.cost]).toEqual([true, false]);
  });

  it("holds neither row where the late answer comes after the run's last reading: the cost is in no request", async () => {
    const { gateway, ask, held, letGo, read, ended, qualified } = await chain();
    // The provider holds the first call it gets, which here is the run's first too. The
    // second request's call is answered and both requests are read before it is let go.
    gateway.setRequest(0);
    const late = ask(CALL);
    await held;
    const costs = [read()];
    gateway.setRequest(1);
    expect((await ask(CALL)).status).toBe(200);
    costs.push(read());
    expect(costs).toEqual([0, COST]);
    letGo();
    expect((await late).status).toBe(200);

    const state = await ended();
    expect(state).toMatchObject({
      spentMicroUsd: 2 * COST,
      marks: { [FIRST]: { calls: 1, costMicroUsd: COST }, [SECOND]: { calls: 1, costMicroUsd: COST } },
    });
    expect(rows(qualified(state, costs))).toEqual([
      { counts: true, spend: false, split: false, provider: false },
      ["no-cost-comparison", "no-cost-by-run", "no-provider-proxy"],
    ]);
    expect(qualified(asTheProvidersOwn(state), costs).qualifies.cost).toBe(false);
  });
});

describe("the events of a stream", () => {
  it("are read by name and data, whatever the line ends and with what a provider puts between them", () => {
    const text = [
      'event: a\ndata: {"type":"a","n":1}\n\n',
      ": a comment\n\n",
      'event: b\r\ndata: {"type":"b",\r\ndata: "n":2}\r\n\r\n',
      'data:{"type":"unnamed"}\n\n',
      "event: empty\n\n",
      'data: {"n":3}\n\n',
    ].join("");
    expect(eventsOf(text)).toEqual([
      { event: "a", data: { type: "a", n: 1 } },
      { event: "b", data: { type: "b", n: 2 } },
      { event: "unnamed", data: { type: "unnamed" } },
      { event: "message", data: { n: 3 } },
    ]);
    expect(eventsOf("")).toEqual([]);
    expect(() => eventsOf("event: a\ndata: [DONE]\n\n")).toThrow("the stream has an event whose data is not JSON");
  });
});

describe("a benchmark run through the gateway, the backend, a proxy and a provider", () => {
  /** A run is a daemon start and several agent processes; the default 30 s is for unit tests. */
  const RUN_TIMEOUT = 180_000;
  let cli;
  beforeAll(() => {
    const built = childBundle("memory-benchmark-daemon", {
      entries: { main: join(here, "fixtures/memory-benchmark/daemon-entry.js") },
    });
    if (!built?.main) throw new Error("the Orrery CLI could not be bundled for this run");
    cli = built.main;
  });

  it(
    "gives the report the stand-in model gives directly, and the proxy has priced every call of it",
    async () => {
      const options = (name) => ({
        tasks: ["smoke"],
        configurations: ["stand-in"],
        arms: ["no-memory"],
        seeds: [3],
        scratch: join(scratch, name),
        orrery: { command: [process.execPath, cli], commit: "0".repeat(40), dirty: false },
      });
      const direct = await runBenchmark(options("direct"));

      // The provider is the stand-in model itself, behind HTTP: it answers as the run's own
      // stand-in would, for the request the gateway says is running.
      let model = null;
      let requestIndex = -1;
      const upstream = await provider(async (got) => {
        const answer = await model.handle({ requestIndex, path: got.url, body: JSON.parse(got.body) });
        return { status: answer.status, body: answer.body };
      });
      const proxy = await proxyFor(upstream, { prices: { [STAND_IN_MODEL]: PLAIN } });
      const backends = [];
      const hosted = await runBenchmark({
        ...options("hosted"),
        backends: {
          "stand-in": ({ task, seed, root }) => {
            model = standInModel({ task, seed, root });
            const backend = hostedBackend({ provider: "anthropic", socketPath: proxy.socketPath });
            backends.push(backend);
            return {
              ...backend,
              handle(call) {
                requestIndex = call.requestIndex;
                return backend.handle(call);
              },
            };
          },
        },
      });

      expect(validateReport(hosted)).toEqual([]);
      expect(hosted.runs.map((run) => [run.status, run.failure])).toEqual([["complete", null]]);
      expect(stable(hosted)).toEqual(stable(direct));

      // Every call of the run went through the one proxy, which read the same tokens and priced them.
      const [run] = hosted.runs;
      const state = proxy.state();
      expect(backends).toHaveLength(1);
      expect(countProblems({ proxy: state, backend: backends[0].counts() })).toEqual([]);
      expect(state).toMatchObject({ stopped: null, refused: {}, reservedMicroUsd: 0 });
      expect(state.forwarded).toBe(run.totals.modelCalls);
      expect(state.forwarded).toBeGreaterThan(0);
      expect(state.models[STAND_IN_MODEL]).toMatchObject({
        calls: run.totals.modelCalls,
        tokens: { input: run.totals.tokens.input, output: run.totals.tokens.output },
      });
      expect(state.spentMicroUsd).toBe(state.models[STAND_IN_MODEL].costMicroUsd);
      expect(state.spentMicroUsd).toBeGreaterThan(0);
      // The canary went where a key goes, in every call, and nowhere into the report.
      expect(upstream.seen.every((got) => got.headers["x-api-key"] === CANARY)).toBe(true);
      expect(JSON.stringify(hosted)).not.toContain(CANARY);
    },
    RUN_TIMEOUT,
  );
});

describe("a run that is given a proxy", () => {
  const RUN_TIMEOUT = 180_000;
  let cli;
  let definitionDirs;
  beforeAll(async () => {
    const built = childBundle("memory-benchmark-daemon", {
      entries: { main: join(here, "fixtures/memory-benchmark/daemon-entry.js") },
    });
    if (!built?.main) throw new Error("the Orrery CLI could not be bundled for this run");
    cli = built.main;
    // The stand-in agent as an agent of a hosted provider, and a configuration of it.
    const dir = join(scratch, "hosted-definitions");
    const agent = JSON.parse(await readFile(join(BENCHMARK_DIR, "agents/stand-in.json"), "utf8"));
    await mkdir(join(dir, "agents"), { recursive: true });
    await mkdir(join(dir, "configurations"), { recursive: true });
    await writeFile(
      join(dir, "agents/stand-in-hosted.json"),
      JSON.stringify({ ...agent, id: "stand-in-hosted", provider: "anthropic" }),
    );
    await writeFile(
      join(dir, "configurations/hosted.json"),
      JSON.stringify({
        id: "hosted",
        description: "The stand-in agent, answered through a provider proxy.",
        workflow: "memory-bench-single",
        roles: { "bench-worker": "stand-in-hosted" },
      }),
    );
    definitionDirs = [BENCHMARK_DIR, dir];
  });

  /**
   * A stand-in provider that answers as the run's own stand-in model would, a stand-in proxy
   * in front of it, and the options of a run that is given that proxy. `answer(n, usual)`
   * may answer the provider's n-th call with something else, and `ceilingMicroUsd` is the
   * proxy's spend ceiling where the usual one, which no run here reaches, is not wanted.
   */
  async function hostedRun(name, { seed = 3, answer = (n, usual) => usual(), ceilingMicroUsd } = {}) {
    const task = loadDefinitions(definitionDirs).tasks.get("smoke");
    let model = null;
    let requestIndex = 0;
    const upstream = await provider(async (got) => {
      const usual = async () => {
        const made = await model.handle({ requestIndex, path: got.url, body: JSON.parse(got.body) });
        return { status: made.status, body: made.body };
      };
      return answer(upstream.seen.length, usual);
    });
    const proxy = await proxyFor(upstream, { prices: { [STAND_IN_MODEL]: PLAIN }, ceilingMicroUsd });
    const options = {
      definitionDirs,
      tasks: ["smoke"],
      configurations: ["hosted"],
      arms: ["no-memory"],
      seeds: [seed],
      scratch: join(scratch, name),
      orrery: { command: [process.execPath, cli], commit: "0".repeat(40), dirty: false },
      proxies: { anthropic: { socketPath: proxy.socketPath, stateFile: proxy.stateFile } },
      hooks: {
        prepared: (dirs) => {
          model = standInModel({ task, seed, root: dirs.root });
          requestIndex = 0;
        },
        requestFinished: (dirs, index) => {
          requestIndex = index + 1;
        },
      },
    };
    return { upstream, proxy, options };
  }

  it(
    "has a cost for every request, which is what the proxy spent while it ran",
    async () => {
      const { upstream, proxy, options } = await hostedRun("priced");
      const report = await runBenchmark(options);
      expect(validateReport(report)).toEqual([]);
      const [run] = report.runs;
      expect([run.status, run.failure]).toEqual(["complete", null]);
      // The proxy's own count, in its state file, is where the cost comes from.
      const state = JSON.parse(await readFile(proxy.stateFile, "utf8"));
      expect(state).toMatchObject({ stopped: null, refused: {}, reservedMicroUsd: 0 });
      expect(state.forwarded).toBe(run.totals.modelCalls);
      expect(upstream.seen).toHaveLength(state.forwarded);
      // The run says what its backend handed to the proxy: that many calls, each answered whole.
      const sent = state.forwarded;
      expect(sent).toBeGreaterThan(0);
      expect(run.calls).toEqual({ anthropic: { sent, started: sent, complete: sent } });
      const costs = run.requests.map((request) => request.costMicroUsd);
      expect(costs.every((cost) => Number.isInteger(cost) && cost > 0)).toBe(true);
      expect(costs.reduce((sum, cost) => sum + cost, 0)).toBe(state.spentMicroUsd);
      expect(run.totals.costMicroUsd).toBe(state.spentMicroUsd);
      // The proxy's own account of what each request's calls cost, under the mark of the run
      // and the request, is the cost the report gives the request: every call of the run was
      // made in one of its requests, and each cost what the proxy measured for it.
      const marks = Object.fromEntries(
        run.requests.map((request) => [
          markOf(run.key, request.id),
          { calls: request.modelCalls, costMicroUsd: request.costMicroUsd },
        ]),
      );
      expect(Object.keys(marks)).toHaveLength(run.requests.length);
      expect(Object.keys(marks)[0]).toBe(`smoke/hosted/no-memory/3/${run.requests[0].id}`);
      expect(state.marks).toEqual(marks);
      expect(state.unmarked).toEqual({ calls: 0, costMicroUsd: 0 });
      // At $1 and $2 a million tokens the cost is bounded by the tokens the gateway counted,
      // and differs from it only by the rounding up of each call.
      const { input, output } = run.totals.tokens;
      const exact = (input * PLAIN.input + output * PLAIN.output) / 1e6;
      expect(state.spentMicroUsd).toBeGreaterThanOrEqual(Math.floor(exact));
      expect(state.spentMicroUsd).toBeLessThanOrEqual(Math.ceil(exact) + state.forwarded);
      // A cost that was read here, in the account that ran the agents, does not qualify.
      expect(report.qualifies.cost).toBe(false);

      // A second run on the same proxy is counted from where the first one ended.
      const again = await runBenchmark({ ...options, scratch: join(scratch, "priced-again") });
      expect(again.runs.map((made) => [made.status, made.failure])).toEqual([["complete", null]]);
      expect(again.runs[0].totals.costMicroUsd).toBe(run.totals.costMicroUsd);
      // What a run says it handed over is its own calls, and not the proxy's count since it was started.
      expect(again.runs[0].calls).toEqual(run.calls);
      expect(proxy.state().forwarded).toBe(2 * sent);
      expect(proxy.state().spentMicroUsd).toBe(2 * run.totals.costMicroUsd);
      // A run of the same key is marked the same, so the proxy has counted both under its marks.
      expect(proxy.state().marks).toEqual(
        Object.fromEntries(
          Object.entries(marks).map(([mark, of]) => [mark, { calls: 2 * of.calls, costMicroUsd: 2 * of.costMicroUsd }]),
        ),
      );
    },
    2 * RUN_TIMEOUT,
  );

  it(
    "has no cost when an agent of the run is not answered through a proxy",
    async () => {
      const { proxy, options } = await hostedRun("unpriced");
      const report = await runBenchmark({ ...options, hooks: {}, configurations: ["stand-in"] });
      expect(validateReport(report)).toEqual([]);
      const [run] = report.runs;
      expect([run.status, run.failure]).toEqual(["complete", null]);
      expect(run.requests.map((request) => request.costMicroUsd)).toEqual(run.requests.map(() => null));
      expect(run.totals.costMicroUsd).toBeNull();
      expect(proxy.state()).toMatchObject({ forwarded: 0, refused: {} });
      // Nothing was handed to a proxy, and the run says of none that anything was.
      expect(run.calls).toEqual({});
    },
    RUN_TIMEOUT,
  );

  it(
    "fails for accounting when the proxy stops, and starts no agent on a proxy that has stopped",
    async () => {
      const limited = { type: "error", error: { type: "rate_limit_error", message: "slow down" } };
      const { upstream, proxy, options } = await hostedRun("stops", {
        answer: (n, usual) => (n === 2 ? { status: 429, body: limited } : usual()),
      });
      const report = await runBenchmark(options);
      expect(validateReport(report)).toEqual([]);
      const [run] = report.runs;
      expect(run.status).toBe("incomplete");
      expect(run.failure.reason).toBe("accounting");
      expect(run.failure.message).toBe(
        "the anthropic proxy stopped forwarding: an answer with status 429 is not a success, and nothing says it was not billed",
      );
      expect(run.requests.find((request) => request.id === run.failure.request).costMicroUsd).toBeNull();
      expect(run.totals.costMicroUsd).toBeNull();
      expect(proxy.state().stopped).toMatch(/status 429/);

      const calls = upstream.seen.length;
      const next = await runBenchmark({ ...options, scratch: join(scratch, "stops-next") });
      expect(next.runs[0].failure).toEqual({
        request: null,
        reason: "accounting",
        message: `the anthropic proxy has stopped forwarding: ${proxy.state().stopped}`,
      });
      expect(next.runs[0].requests.every((request) => request.status === "not-run")).toBe(true);
      expect(upstream.seen).toHaveLength(calls);
      // A run that failed for accounting still says what it handed over, and one that started no
      // agent handed over nothing.
      expect(Object.keys(run.calls)).toEqual(["anthropic"]);
      expect(run.calls.anthropic.sent).toBeGreaterThanOrEqual(calls);
      expect(next.runs[0].calls).toEqual({});
    },
    2 * RUN_TIMEOUT,
  );

  /**
   * What a run of the smoke task costs, request by request, and the worst case of one of its
   * calls: read from a run under a ceiling it does not reach. The stand-in answers the same
   * way every time, so a second run costs what this one did.
   */
  async function usualRun(name) {
    const { upstream, options } = await hostedRun(name);
    const report = await runBenchmark(options);
    const [run] = report.runs;
    expect([run.status, run.failure]).toEqual(["complete", null]);
    const caps = [...new Set(upstream.seen.map((got) => JSON.parse(got.body).max_tokens))];
    expect(caps).toHaveLength(1);
    return {
      costs: run.requests.map((request) => request.costMicroUsd),
      calls: run.requests.map((request) => request.modelCalls),
      cap: caps[0],
      worst: worstCaseMicroUsd(PLAIN, caps[0]),
    };
  }

  it(
    "fails for accounting when the proxy refuses a call for its spend ceiling, keeps what was spent, and starts no agent after it",
    async () => {
      const { costs, calls, worst } = await usualRun("ceiling-usual");
      expect(costs).toHaveLength(2);
      // Room for every call of the first request and for none of the second: the first call
      // of the second request comes when the first request's cost is spent, and with it the
      // call's worst case is one millionth of a dollar over.
      const { upstream, proxy, options } = await hostedRun("ceiling", { ceilingMicroUsd: costs[0] + worst - 1 });
      const report = await runBenchmark({ ...options, seeds: [3, 4] });
      expect(validateReport(report)).toEqual([]);
      const [run, next] = report.runs;
      const refused = proxy.state().refused[SPEND_CEILING];
      expect(refused).toBeGreaterThan(0);
      expect(proxy.state()).toMatchObject({ stopped: null, refused: { [SPEND_CEILING]: refused } });
      expect(run.status).toBe("incomplete");
      // Whatever the agent made of the refusal, the run says what it was.
      expect(run.failure).toEqual({
        request: "farewell",
        reason: "accounting",
        message: `the anthropic proxy refused ${refused} call${refused === 1 ? "" : "s"} of this request for its spend ceiling`,
      });
      expect(run.failure.message).toBe(refusedForCeiling("anthropic", refused));
      // The first request ran as it does under any ceiling, and what both cost is known: the
      // second was forwarded nothing.
      expect(run.requests.map((each) => [each.id, each.status, each.costMicroUsd])).toEqual([
        ["greeting", "ran", costs[0]],
        ["farewell", "error", 0],
      ]);
      expect(upstream.seen).toHaveLength(calls[0]);
      expect(proxy.state().spentMicroUsd).toBe(costs[0]);
      // What the run handed over is the calls that were forwarded and the ones that were refused,
      // each answered whole: a refusal is an answer too.
      const sent = calls[0] + refused;
      expect(run.calls.anthropic).toEqual({ sent, started: sent, complete: sent });

      // The run after it, in the same benchmark, is not started on that proxy: no agent, no call.
      expect([next.key.seed, next.status]).toEqual([4, "incomplete"]);
      expect(next.failure).toEqual({ request: null, reason: "accounting", message: ceilingReached("anthropic") });
      expect(next.failure.message).toBe(
        "the anthropic proxy has refused a call for its spend ceiling, and no run is started on it after that",
      );
      expect(next.requests.every((request) => request.status === "not-run")).toBe(true);
      expect(next.calls).toEqual({});
      // Nor is one in a benchmark started later: the proxy's own count says it.
      const later = await runBenchmark({ ...options, scratch: join(scratch, "ceiling-later") });
      expect(later.runs.map((made) => made.failure)).toEqual([
        { request: null, reason: "accounting", message: ceilingReached("anthropic") },
      ]);
      expect(upstream.seen).toHaveLength(calls[0]);
      expect(proxy.state()).toMatchObject({ spentMicroUsd: costs[0], refused: { [SPEND_CEILING]: refused } });
    },
    4 * RUN_TIMEOUT,
  );

  it(
    "fails a request for accounting that came to its own end while a call was refused for the spend ceiling",
    async () => {
      const { costs, calls, cap, worst } = await usualRun("ceiling-foreign-usual");
      // Room for every call of the first request, as above. Two calls like the run's own, made
      // on the socket itself when the first request has run, are the ones that find none.
      const { upstream, proxy, options } = await hostedRun("ceiling-foreign", {
        ceilingMicroUsd: costs[0] + worst - 1,
      });
      let made = false;
      const report = await runBenchmark({
        ...options,
        hooks: {
          ...options.hooks,
          requestRan: async () => {
            if (made) return;
            made = true;
            for (let n = 0; n < 2; n++) {
              const direct = request({
                socketPath: proxy.socketPath,
                path: "/v1/messages",
                method: "POST",
                agent: false,
              });
              direct.end(JSON.stringify({ model: STAND_IN_MODEL, max_tokens: cap, messages: [] }));
              const [answered] = await once(direct, "response");
              answered.resume();
              await once(answered, "end");
              expect(answered.statusCode).toBe(403);
            }
          },
        },
      });
      expect(validateReport(report)).toEqual([]);
      const [run] = report.runs;
      expect(proxy.state().refused).toEqual({ [SPEND_CEILING]: 2 });
      // The first request had come to its end, with nothing of its own refused, and is the one
      // that failed: calls were refused for the ceiling while it ran, and it says how many.
      expect(run.status).toBe("incomplete");
      expect(run.failure).toEqual({
        request: "greeting",
        reason: "accounting",
        message: "the anthropic proxy refused 2 calls of this request for its spend ceiling",
      });
      expect(run.requests.map((each) => [each.id, each.status, each.success])).toEqual([
        ["greeting", "error", null],
        ["farewell", "not-run", null],
      ]);
      // Every call the request made was forwarded and answered: it was no call of the request's
      // own that was refused, and the run had not failed before the proxy's count was read.
      expect(upstream.seen).toHaveLength(calls[0]);
      expect(run.calls.anthropic).toEqual({ sent: calls[0], started: calls[0], complete: calls[0] });
    },
    3 * RUN_TIMEOUT,
  );

  it(
    "fails for accounting when the proxy counted a call the run did not make",
    async () => {
      const { proxy, options } = await hostedRun("another-caller");
      let made = false;
      const report = await runBenchmark({
        ...options,
        hooks: {
          ...options.hooks,
          // A call on the socket itself while the run is under way. The proxy refuses it (no
          // such model) and counts it.
          requestRan: async () => {
            if (made) return;
            made = true;
            const direct = request({
              socketPath: proxy.socketPath,
              path: "/v1/messages",
              method: "POST",
              agent: false,
            });
            direct.end(JSON.stringify({ model: "model-with-no-price" }));
            const [answered] = await once(direct, "response");
            answered.resume();
            await once(answered, "end");
          },
        },
      });
      expect(validateReport(report)).toEqual([]);
      const [run] = report.runs;
      const { forwarded } = proxy.state();
      expect(run.status).toBe("incomplete");
      expect(run.failure).toEqual({
        request: null,
        reason: "accounting",
        message: `the anthropic proxy counted ${forwarded + 1} calls (${forwarded} forwarded, 1 refused) and the gateway's backend handed it ${forwarded}, of which ${forwarded} were answered`,
      });
      // The proxy spent, every request ran, and none of them has a cost: what was read from the
      // proxy's total as each ended cannot be said to be that request's, so nor can the sum.
      expect(proxy.state().spentMicroUsd).toBeGreaterThan(0);
      expect(run.requests.map((each) => [each.status, each.costMicroUsd])).toEqual(
        run.requests.map(() => ["ran", null]),
      );
      expect(run.totals.costMicroUsd).toBeNull();
      // The run says what its own backend handed over, which is one call fewer than the proxy counted.
      expect(run.calls).toEqual({ anthropic: { sent: forwarded, started: forwarded, complete: forwarded } });
    },
    RUN_TIMEOUT,
  );

  it(
    "fails at setup when a proxy's state cannot be read, is another proxy's, or does not say what it refused",
    async () => {
      const { upstream, proxy, options } = await hostedRun("no-state");
      const failureWith = async (stateFile, name) => {
        const report = await runBenchmark({
          ...options,
          scratch: join(scratch, name),
          proxies: { anthropic: { socketPath: proxy.socketPath, stateFile } },
        });
        expect(validateReport(report)).toEqual([]);
        return report.runs[0].failure;
      };
      expect(await failureWith(join(scratch, "no-such-state.json"), "no-state-a")).toMatchObject({
        reason: "setup",
        message: expect.stringMatching(/^the anthropic proxy's state could not be read: ENOENT/),
      });
      const other = join(scratch, "other-state.json");
      await writeFile(other, JSON.stringify({ ...proxy.state(), provider: "openai" }));
      expect(await failureWith(other, "no-state-b")).toEqual({
        request: null,
        reason: "setup",
        message: "the state file given for anthropic is another proxy's",
      });
      // A state that does not say what the proxy refused is not one that says it refused nothing.
      const { refused: _counts, ...silent } = proxy.state();
      const said = [undefined, null, [], "none", 0, { [SPEND_CEILING]: -1 }, { [SPEND_CEILING]: 0.5 }, { other: "1" }];
      for (const [n, refused] of said.entries()) {
        const state = join(scratch, `refused-state-${n}.json`);
        await writeFile(state, JSON.stringify(refused === undefined ? silent : { ...silent, refused }));
        expect([n, await failureWith(state, `no-state-c${n}`)]).toEqual([
          n,
          { request: null, reason: "setup", message: "the anthropic proxy's state has no counts of what it refused" },
        ]);
      }
      // One that says it refused a call for its spend ceiling is believed, whoever wrote it.
      const spent = join(scratch, "spent-state.json");
      await writeFile(spent, JSON.stringify({ ...silent, refused: { [SPEND_CEILING]: 1 } }));
      expect(await failureWith(spent, "no-state-d")).toEqual({
        request: null,
        reason: "accounting",
        message: ceilingReached("anthropic"),
      });
      expect(upstream.seen).toEqual([]);
    },
    RUN_TIMEOUT,
  );

  it("takes --proxy on the command line only as a known provider with two absolute paths, once", () => {
    const runJs = join(BENCHMARK_DIR, "run.js");
    const refused = (...proxy) => {
      const ran = spawnSync(
        process.execPath,
        [runJs, "--task", "smoke", "--configuration", "stand-in", "--arm", "no-memory", ...proxy],
        { encoding: "utf8" },
      );
      expect(ran.status).toBe(2);
      return ran.stderr.split("\n")[0];
    };
    expect(refused("--proxy", "elsewhere=/a,/b")).toBe(
      "--proxy takes provider=SOCKET,STATE, with a provider of anthropic, openai",
    );
    expect(refused("--proxy", "anthropic=/a")).toMatch(/^--proxy takes provider=SOCKET,STATE/);
    expect(refused("--proxy", "anthropic=a,/b")).toBe("--proxy takes absolute paths");
    expect(refused("--proxy", "anthropic=/a,/b", "--proxy", "anthropic=/c,/d")).toBe("--proxy names anthropic twice");
  });
});
