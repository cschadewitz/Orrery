/**
 * The model gateway's backend for a hosted model (#1392), held to a stand-in proxy and a
 * stand-in provider on loopback: what of an agent's call is sent on and what stays behind,
 * how an answer comes back and is metered, what the proxy's own refusals look like to an
 * agent, what a call does that is not answered, not answered whole or cancelled, and how the
 * backend's counts are held against the proxy's. The last test runs a whole
 * benchmark run through the chain an agent's call will take: gateway, backend, proxy, provider.
 *
 * No test here has a real key or calls a real provider. Every proxy is a stand-in proxy, which
 * takes a canary and no key.
 */
import { once } from "node:events";
import { chmod, mkdir, mkdtemp, rm } from "node:fs/promises";
import { createServer, request } from "node:http";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterAll, afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { childBundle } from "@orca/testing/child-bundle";

import { startGateway } from "../benchmarks/memory/gateway.js";
import { runBenchmark } from "../benchmarks/memory/harness.js";
import { countProblems, eventsOf, hostedBackend } from "../benchmarks/memory/hosted-backend.js";
import { startStandInProxy } from "../benchmarks/memory/provider-proxy.js";
import { stable, validateReport } from "../benchmarks/memory/report.js";
import { STAND_IN_MODEL, standInModel } from "../benchmarks/memory/stand-in/model.js";

const here = dirname(fileURLToPath(import.meta.url));
const CANARY = "orca-canary-0b6e2d91a4c85f37e1d09a6c4b7f2e58";
const scratch = await mkdtemp(join(tmpdir(), "orca-memory-hosted-test-"));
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
async function proxyFor(upstream, { name = "anthropic", prices = PRICES, ceilingMicroUsd = 50_000_000 } = {}) {
  const dir = join(scratch, `proxy-${sockets++}`);
  await mkdir(dir, { recursive: true });
  await chmod(dir, 0o700);
  const proxy = await startStandInProxy({
    provider: name,
    prices,
    ceilingMicroUsd,
    socketPath: join(dir, "s"),
    canary: CANARY,
    standInHost: upstream.host,
  });
  open.push(proxy);
  return proxy;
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
    expect(upstream.seen[0].headers).toMatchObject({ authorization: `Bearer ${CANARY}`, "openai-beta": "b" });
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
    if (!built?.main) throw new Error("the ORCA CLI could not be bundled for this run");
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
        orca: { command: [process.execPath, cli], commit: "0".repeat(40), dirty: false },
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
