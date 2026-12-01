/**
 * The memory benchmark's stand-in provider (#1392; tools/benchmarks/memory/stand-in/provider.js):
 * what a stand-in proxy has for an upstream in a job that is run the way the scheduled job is,
 * with no key. It answers as a provider's host does, counts what reached it and with what
 * where a key goes, and writes down nothing of a call. No test here has a key.
 */
import { spawn } from "node:child_process";
import { once } from "node:events";
import { chmod, mkdir, mkdtemp, readFile, rm, stat } from "node:fs/promises";
import { request } from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { setTimeout as delay } from "node:timers/promises";
import { afterAll, afterEach, describe, expect, it } from "vitest";

import { STAND_IN_CANARY_ENV, startStandInProxy } from "../benchmarks/memory/provider-proxy.js";
import { startStandInProvider } from "../benchmarks/memory/stand-in/provider.js";

const PROVIDER_FILE = fileURLToPath(new URL("../benchmarks/memory/stand-in/provider.js", import.meta.url));
const CANARY = "orca-canary-3c1f7a90d2e64b58a7c0e9f15b2d4a61";
const OTHER = "orca-canary-00000000000000000000000000000000";
const scratch = await mkdtemp(join(tmpdir(), "orca-memory-provider-test-"));
afterAll(() => rm(scratch, { recursive: true, force: true }));

const open = [];
afterEach(async () => {
  for (const each of open.splice(0)) await each.close();
});
async function providerWith(options = {}) {
  const provider = await startStandInProvider({ canary: CANARY, ...options });
  open.push(provider);
  return provider;
}

/** One call to `to` (`{ address }` or `{ socketPath }`). Resolves to `{ status, type, text, json() }`. */
function call(to, { path = "/v1/messages", method = "POST", key = CANARY, body = {} } = {}) {
  return new Promise((resolve, reject) => {
    const sent = typeof body === "string" ? body : JSON.stringify(body);
    const where = to.socketPath ? { socketPath: to.socketPath } : { host: "127.0.0.1", port: new URL(to.address).port };
    const outgoing = request(
      {
        ...where,
        path,
        method,
        headers: {
          "content-type": "application/json",
          "content-length": Buffer.byteLength(sent),
          ...(key === null ? {} : { "x-api-key": key }),
        },
      },
      (res) => {
        let text = "";
        res.setEncoding("utf8");
        res.on("data", (chunk) => (text += chunk));
        res.on("error", reject);
        res.on("end", () =>
          resolve({ status: res.statusCode, type: res.headers["content-type"], text, json: () => JSON.parse(text) }),
        );
      },
    );
    outgoing.on("error", reject);
    outgoing.end(sent);
  });
}
const ask = (text, more = {}) => ({
  model: "model-plain",
  max_tokens: 1000,
  messages: [{ role: "user", content: text }],
  ...more,
});
/** The events of a stream, as `[name, data]`. */
const eventsOf = (text) =>
  text
    .split("\n\n")
    .filter(Boolean)
    .map((event) => {
      const [name, data] = event.split("\n");
      return [name.replace("event: ", ""), JSON.parse(data.replace("data: ", ""))];
    });

describe("memory benchmark: the stand-in provider", () => {
  it("answers a call with a finished message of the model that was asked for, as a body or as a stream", async () => {
    const provider = await providerWith();
    expect(provider.address).toMatch(/^http:\/\/127\.0\.0\.1:\d+$/);
    const whole = await call(provider, { body: ask("hello") });
    expect([whole.status, whole.type]).toEqual([200, "application/json"]);
    expect(whole.json()).toMatchObject({
      type: "message",
      role: "assistant",
      model: "model-plain",
      stop_reason: "end_turn",
      content: [{ type: "text" }],
      // A token for every four characters of what the call held, and of what was answered.
      usage: { input_tokens: 2, output_tokens: 4 },
    });
    expect((await call(provider, { body: ask("hello", { model: "another-model" }) })).json().model).toBe(
      "another-model",
    );

    const streamed = await call(provider, { body: ask("hello", { stream: true }) });
    expect([streamed.status, streamed.type]).toEqual([200, "text/event-stream"]);
    const events = eventsOf(streamed.text);
    expect(events.map(([name]) => name)).toEqual([
      "message_start",
      "content_block_start",
      "content_block_delta",
      "content_block_stop",
      "message_delta",
      "message_stop",
    ]);
    expect(events[0][1].message).toMatchObject({ model: "model-plain", usage: { input_tokens: 2 } });
    expect(events[4][1]).toMatchObject({ delta: { stop_reason: "end_turn" }, usage: { output_tokens: 4 } });

    const counted = await call(provider, { path: "/v1/messages/count_tokens", body: ask("hello") });
    expect([counted.status, counted.json()]).toEqual([200, { input_tokens: 2 }]);
  });

  it("writes the files a step of the benchmark's workflows is asked to deliver, and nothing of a task", async () => {
    const provider = await providerWith();
    const prompt = [
      "<!-- memory-bench step=work -->",
      "Do the work in the repository at `/work/main`.",
      "- **report** at `.orca/out/report.md`",
    ].join("\n");
    const tools = [{ name: "write_file", input_schema: { type: "object" } }];
    const first = (await call(provider, { body: ask(prompt, { tools }) })).json();
    expect(first.stop_reason).toBe("tool_use");
    expect(
      first.content.filter((block) => block.type === "tool_use").map((block) => [block.name, block.input.path]),
    ).toEqual([["write_file", ".orca/out/report.md"]]);
    // When the tools have run, the step is done.
    const after = ask(prompt, {
      tools,
      messages: [
        { role: "user", content: prompt },
        { role: "assistant", content: first.content },
        { role: "user", content: [{ type: "tool_result", tool_use_id: first.content[1].id, content: "ok" }] },
      ],
    });
    expect((await call(provider, { body: after })).json()).toMatchObject({
      stop_reason: "end_turn",
      content: [{ type: "text", text: "Done." }],
    });
    // A call that names nothing to deliver, or offers no tool to write with, is answered with a line of text.
    for (const body of [ask("a title for this session, please", { tools }), ask(prompt)])
      expect((await call(provider, { body })).json()).toMatchObject({
        stop_reason: "end_turn",
        content: [{ type: "text" }],
      });
  });

  it("counts what reached it, and with what where a key goes", async () => {
    const stateFile = join(scratch, "provider-state.json");
    const provider = await providerWith({ stateFile });
    const written = async () => JSON.parse(await readFile(stateFile, "utf8"));
    expect(await written()).toEqual({ calls: {}, keys: { canary: 0, other: 0, none: 0 }, notFound: 0 });
    await call(provider, { body: ask("one") });
    await call(provider, { body: ask("two"), key: OTHER });
    await call(provider, { body: ask("three"), key: `${CANARY}0` });
    await call(provider, { body: ask("four"), key: null });
    await call(provider, { path: "/v1/messages/count_tokens", body: ask("five") });
    // Anything but the two calls is not found, and is not counted as a call.
    for (const each of [{ method: "GET" }, { path: "/v1/responses" }, { path: "/v1/models" }, { path: "/" }])
      expect((await call(provider, each)).status).toBe(404);
    // A body that is no call is a provider's refusal.
    expect((await call(provider, { body: "{" })).status).toBe(400);
    const expected = {
      calls: { "/v1/messages": 5, "/v1/messages/count_tokens": 1 },
      keys: { canary: 3, other: 2, none: 1 },
      notFound: 4,
    };
    expect(provider.state()).toEqual(expected);
    expect(await written()).toEqual(expected);
    expect((await stat(stateFile)).mode & 0o777).toBe(0o600);
    // Nothing of a call is written, and the canary is not.
    const text = await readFile(stateFile, "utf8");
    for (const word of [CANARY, OTHER, "three", "model-plain"]) expect(text).not.toContain(word);
  });

  it("is a provider to a stand-in proxy: every call the proxy forwards carries the canary and is priced", async () => {
    const provider = await providerWith();
    const dir = join(scratch, "proxy");
    await mkdir(dir);
    await chmod(dir, 0o700);
    const proxy = await startStandInProxy({
      provider: "anthropic",
      canary: CANARY,
      prices: {
        "model-plain": { input: 1_000_000, output: 2_000_000, maxInputTokens: 50_000, maxOutputTokens: 5_000 },
      },
      ceilingMicroUsd: 1_000_000,
      socketPath: join(dir, "s"),
      standInHost: provider.address,
    });
    open.push(proxy);
    // The caller's own key is not what reaches the provider.
    const whole = await call(proxy, { body: ask("hello"), key: "a-callers-own" });
    expect(whole.json()).toMatchObject({ model: "model-plain", stop_reason: "end_turn" });
    const streamed = await call(proxy, { body: ask("hello", { stream: true }) });
    expect(eventsOf(streamed.text).at(-1)[0]).toBe("message_stop");
    for (let i = 0; i < 100 && proxy.state().answered < 2; i++) await delay(10);
    expect(proxy.state()).toMatchObject({ standIn: true, stopped: null, forwarded: 2, answered: 2, refused: {} });
    // 2 tokens in at $1 and 4 out at $2 a million, each call rounded up to a millionth of a dollar.
    expect(proxy.state().spentMicroUsd).toBe(2 * 10);
    expect(provider.state()).toEqual({
      calls: { "/v1/messages": 2 },
      keys: { canary: 2, other: 0, none: 0 },
      notFound: 0,
    });
  });

  it("is given a canary of the one shape, and runs from the command line until it is told to end", async () => {
    await expect(startStandInProvider({ canary: "a-key-in-a-test" })).rejects.toThrow(
      "a stand-in provider is given a canary",
    );
    await expect(startStandInProvider({})).rejects.toThrow("a stand-in provider is given a canary");

    const files = { address: join(scratch, "address"), state: join(scratch, "cli-state.json") };
    const run = (env, args = ["--address-file", files.address, "--state-file", files.state]) =>
      spawn(process.execPath, [PROVIDER_FILE, ...args], {
        env: { PATH: process.env.PATH, ...env },
        stdio: ["ignore", "pipe", "pipe"],
      });
    const refusal = async (env, args) => {
      const child = run(env, args);
      let said = "";
      child.stderr.on("data", (chunk) => (said += chunk));
      const [code] = await once(child, "exit");
      await expect(stat(files.address)).rejects.toThrow("ENOENT");
      return [code, said.trim()];
    };
    expect(await refusal({})).toEqual([2, `${STAND_IN_CANARY_ENV} is not set`]);
    expect((await refusal({ [STAND_IN_CANARY_ENV]: "a-key-in-a-test" }))[1]).toContain(
      "a stand-in provider is given a canary",
    );
    expect((await refusal({ [STAND_IN_CANARY_ENV]: CANARY }, ["--address-file", files.address]))[1]).toContain(
      "usage: node stand-in/provider.js",
    );

    const child = run({ [STAND_IN_CANARY_ENV]: CANARY });
    let output = "";
    child.stdout.on("data", (chunk) => (output += chunk));
    child.stderr.on("data", (chunk) => (output += chunk));
    try {
      let address = "";
      for (let i = 0; i < 100 && !address; i++) {
        await delay(50);
        address = await readFile(files.address, "utf8").then(
          (text) => text.trim(),
          () => "",
        );
      }
      expect(address).toMatch(/^http:\/\/127\.0\.0\.1:\d+$/);
      expect((await stat(files.address)).mode & 0o777).toBe(0o600);
      expect((await call({ address }, { body: ask("hello") })).status).toBe(200);
      if (process.platform === "linux")
        expect(await readFile(`/proc/${child.pid}/cmdline`, "utf8")).not.toContain(CANARY);
    } finally {
      child.kill("SIGTERM");
      await once(child, "exit");
    }
    expect(child.exitCode).toBe(0);
    expect(JSON.parse(await readFile(files.state, "utf8"))).toEqual({
      calls: { "/v1/messages": 1 },
      keys: { canary: 1, other: 0, none: 0 },
      notFound: 0,
    });
    expect(output).not.toContain(CANARY);
    for (const file of Object.values(files)) expect(await readFile(file, "utf8")).not.toContain(CANARY);
    // It does not write over an address file that is there.
    expect(
      await new Promise((resolve) => {
        const again = run({ [STAND_IN_CANARY_ENV]: CANARY });
        again.on("exit", (code) => resolve(code));
      }),
    ).toBe(2);
  });
});
