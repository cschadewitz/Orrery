/**
 * The memory benchmark's stand-in provider (#1392; tools/benchmarks/memory/stand-in/provider.js):
 * what a stand-in proxy can have for an upstream, so that the way a call takes through a proxy
 * can be taken with no key. It answers as a provider's host does, counts every request that
 * reached it once and with what where a key goes, says whether its state is its last, and writes
 * down nothing of a request. No test here has a key, and no job starts it.
 */
import { spawn } from "node:child_process";
import { once } from "node:events";
import { chmod, mkdir, mkdtemp, readFile, rm, stat, writeFile } from "node:fs/promises";
import { request } from "node:http";
import { connect } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { setTimeout as delay } from "node:timers/promises";
import { afterAll, afterEach, describe, expect, it } from "vitest";

import { STAND_IN_CANARY_ENV, startStandInProxy } from "../benchmarks/memory/provider-proxy.js";
import { saidOf, startStandInProvider } from "../benchmarks/memory/stand-in/provider.js";

const PROVIDER_FILE = fileURLToPath(new URL("../benchmarks/memory/stand-in/provider.js", import.meta.url));
const CANARY = "orrery-canary-3c1f7a90d2e64b58a7c0e9f15b2d4a61";
const OTHER = "orrery-canary-00000000000000000000000000000000";
/** A job, as the runner names one (job.js). */
const JOB = {
  repository: "someone/Some.Repo",
  workflow: "someone/Some.Repo/.github/workflows/memory-benchmark-agents.yml@refs/pull/7/merge",
  runId: "46654791303",
  runAttempt: "1",
  sha: "985cbf4e5d6c7b8a9f0e1d2c3b4a5968778695a4",
  ref: "refs/pull/7/merge",
  event: "pull_request",
};
const MESSAGES = "/v1/messages";
const COUNT = "/v1/messages/count_tokens";
const scratch = await mkdtemp(join(tmpdir(), "orrery-memory-provider-test-"));
afterAll(() => rm(scratch, { recursive: true, force: true }));

/** Resolves to what `promise` does, or rejects where that takes longer than a test waits for anything. */
const soon = (promise) =>
  Promise.race([
    promise,
    delay(10_000).then(() => {
      throw new Error("not within 10 seconds");
    }),
  ]);
const open = [];
/** The connections and processes a test started: none is left behind, whatever the test made of it. */
const sockets = [];
const children = [];
afterEach(async () => {
  for (const socket of sockets.splice(0)) socket.destroy();
  for (const child of children.splice(0)) child.kill("SIGKILL");
  for (const each of open.splice(0)) await soon(each.close({ settleMs: 0 }));
});
let files = 0;
/** A provider, and with `written` the state file it writes: `{ ...provider, written() }`. */
async function providerWith(options = {}) {
  const stateFile = join(scratch, `state-${files++}.json`);
  const provider = await startStandInProvider({ canary: CANARY, stateFile, ...options });
  open.push(provider);
  return { ...provider, stateFile, written: async () => JSON.parse(await readFile(stateFile, "utf8")) };
}
/** A state: what it is said to hold, of no job and with nothing counted otherwise. */
const stateOf = ({ job = null, closed = false, keys = {}, calls = {}, broken = 0, notFound = 0 } = {}) => ({
  job,
  closed,
  keys: { canary: 0, other: 0, none: 0, ...keys },
  calls: { [MESSAGES]: 0, [COUNT]: 0, ...calls },
  broken,
  notFound,
});
async function until(holds) {
  for (let i = 0; i < 500 && !holds(); i++) await delay(10);
  expect(holds()).toBe(true);
}

/**
 * One call to `to` (`{ address }` or `{ socketPath }`), on a connection of its own. `key` is what
 * goes where a key goes (`null` for nothing, a list for more than one). Resolves to
 * `{ status, type, text, json() }`.
 */
function call(to, { path = MESSAGES, method = "POST", key = CANARY, body = {} } = {}) {
  return new Promise((resolve, reject) => {
    const sent = typeof body === "string" ? body : JSON.stringify(body);
    const where = to.socketPath ? { socketPath: to.socketPath } : { host: "127.0.0.1", port: new URL(to.address).port };
    const outgoing = request(
      {
        ...where,
        agent: false,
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
/**
 * A call of which only the first half of the body is sent: `rest()` sends the other half, `cut()`
 * ends the connection, and `over` resolves to what was answered once the connection has ended.
 */
function held(to) {
  const body = JSON.stringify(ask("held"));
  const half = Math.floor(body.length / 2);
  const socket = connect({ host: "127.0.0.1", port: new URL(to.address).port });
  sockets.push(socket);
  let text = "";
  socket.setEncoding("utf8");
  socket.on("data", (chunk) => (text += chunk));
  socket.on("error", () => {});
  socket.write(
    [
      `POST ${MESSAGES} HTTP/1.1`,
      "host: stand-in",
      "connection: close",
      "content-type: application/json",
      `x-api-key: ${CANARY}`,
      `content-length: ${Buffer.byteLength(body)}`,
      "",
      body.slice(0, half),
    ].join("\r\n"),
  );
  return {
    rest: () => socket.write(body.slice(half)),
    cut: () => socket.destroy(),
    over: once(socket, "close").then(() => text),
  };
}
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
    // With a query, as an agent sends it, it is the same call.
    expect((await call(provider, { path: `${MESSAGES}?beta=true`, body: ask("hello") })).json().model).toBe(
      "model-plain",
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

    const counted = await call(provider, { path: COUNT, body: ask("hello") });
    expect([counted.status, counted.json()]).toEqual([200, { input_tokens: 2 }]);
    expect(provider.state()).toEqual(stateOf({ keys: { canary: 5 }, calls: { [MESSAGES]: 4, [COUNT]: 1 } }));
  });

  it("writes the files a step of the benchmark's workflows is asked to deliver, and nothing of a task", async () => {
    const provider = await providerWith();
    const prompt = [
      "<!-- memory-bench step=work -->",
      "Do the work in the repository at `/work/main`.",
      "- **report** at `.orrery/out/report.md`",
    ].join("\n");
    const tools = [{ name: "write_file", input_schema: { type: "object" } }];
    const first = (await call(provider, { body: ask(prompt, { tools }) })).json();
    expect(first.stop_reason).toBe("tool_use");
    // The step's deliverable and no more: it says the step, and nothing of how any task's work went.
    expect(first.content.filter((block) => block.type === "tool_use").map((block) => block.input)).toEqual([
      { path: ".orrery/out/report.md", content: "---\nstatus: done\n---\n# report\n\nStand-in model: work.\n" },
    ]);
    expect(first.content[0]).toEqual({ type: "text", text: "Stand-in model: work." });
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

  it("counts every request once: with what where a key goes, and as a call, a broken one or one not found", async () => {
    const limit = Buffer.byteLength(JSON.stringify(ask("exactly")));
    const provider = await providerWith({ maxBodyBytes: limit });
    // Its first state is there before any request, and is not its last.
    expect(await provider.written()).toEqual(stateOf());
    expect((await stat(provider.stateFile)).mode & 0o777).toBe(0o600);

    // Where a key goes: the canary, something else (another canary, the canary and more, the canary twice), nothing.
    expect((await call(provider, { body: ask("one") })).status).toBe(200);
    for (const key of [OTHER, `${CANARY}0`, CANARY.slice(0, -1), [CANARY, CANARY]])
      expect((await call(provider, { body: ask("two"), key })).status).toBe(200);
    expect((await call(provider, { body: ask("three"), key: null })).status).toBe(200);
    expect((await call(provider, { path: COUNT, body: ask("four") })).status).toBe(200);
    expect(await provider.written()).toEqual(
      stateOf({ keys: { canary: 2, other: 4, none: 1 }, calls: { [MESSAGES]: 6, [COUNT]: 1 } }),
    );

    // Anything but the two calls is not found. It is counted, with what it carried, and not as a call.
    for (const each of [
      { method: "GET" },
      { method: "PUT" },
      { path: "/v1/responses" },
      { path: "/v1/models", key: null },
      { path: `${MESSAGES}/` },
      { path: `/${MESSAGES}` },
      { path: "/", key: OTHER },
    ]) {
      const answer = await call(provider, { body: ask("five"), ...each });
      expect([answer.status, answer.json().error.type]).toEqual([404, "not_found_error"]);
    }
    expect(await provider.written()).toEqual(
      stateOf({ keys: { canary: 7, other: 5, none: 2 }, calls: { [MESSAGES]: 6, [COUNT]: 1 }, notFound: 7 }),
    );

    // A request for a call's path that is no call is broken: no JSON, or nothing the model can answer.
    for (const body of ["{", "", JSON.stringify({ messages: [null] })]) {
      const answer = await call(provider, { body });
      expect([answer.status, answer.json().error.type]).toEqual([400, "invalid_request_error"]);
    }
    // A body of the largest size is taken, and one a byte larger is not: it is refused as a provider refuses it.
    expect((await call(provider, { body: ask("exactly") })).status).toBe(200);
    const large = await call(provider, { path: COUNT, body: ask("exactly!"), key: null });
    expect([large.status, large.json().error.type]).toEqual([413, "request_too_large"]);
    // One that is cut off is answered nothing.
    const half = held(provider);
    await until(() => provider.state().keys.canary === 12);
    half.cut();
    expect(await half.over).toBe("");
    await until(() => provider.state().broken === 5);

    const expected = stateOf({
      keys: { canary: 12, other: 5, none: 3 },
      calls: { [MESSAGES]: 7, [COUNT]: 1 },
      broken: 5,
      notFound: 7,
    });
    expect(provider.state()).toEqual(expected);
    expect(await provider.written()).toEqual(expected);
    // Every request is in `keys` once and in one of the other three once.
    const sum = (counts) => Object.values(counts).reduce((a, b) => a + b, 0);
    expect(sum(expected.keys)).toBe(sum(expected.calls) + expected.broken + expected.notFound);
    // Nothing of a request is written: no key, no path that was asked for, no model and no text.
    const text = await readFile(provider.stateFile, "utf8");
    for (const word of [CANARY, OTHER, "orrery-canary", "responses", "models", "three", "model-plain", "beta"])
      expect(text).not.toContain(word);
  });

  it("says its state is its last only once every request it took is over", async () => {
    const provider = await providerWith();
    const call1 = held(provider);
    await until(() => provider.state().keys.canary === 1);
    // What a request carried is counted and written when it comes: until it is over, `keys` holds one more.
    expect(await provider.written()).toEqual(stateOf({ keys: { canary: 1 } }));

    const closing = provider.close({ settleMs: 60_000 });
    let closed = null;
    void closing.then((last) => (closed = last));
    await delay(100);
    expect([closed, (await provider.written()).closed]).toEqual([null, false]);
    // No new connection is taken while it closes.
    await expect(call(provider, { body: ask("late") })).rejects.toThrow("ECONNREFUSED");
    // The request it has is let come to its end, and is answered and counted.
    call1.rest();
    expect(await soon(closing)).toBe(true);
    expect(await call1.over).toMatch(/^HTTP\/1\.1 200 OK\r\n/);
    const last = stateOf({ closed: true, keys: { canary: 1 }, calls: { [MESSAGES]: 1 } });
    expect([provider.state(), await provider.written()]).toEqual([last, last]);
    // Called again, it gives what it gave, whatever it is given.
    expect(await soon(provider.close({ settleMs: 0 }))).toBe(true);
    for (const settleMs of [-1, 1.5, "5", Infinity])
      expect(() => provider.close({ settleMs })).toThrow("how long closing waits is a whole number of milliseconds");
  });

  it("leaves a state that is not its last where a request was not over when the wait ran out", async () => {
    const provider = await providerWith();
    const call1 = held(provider);
    await until(() => provider.state().keys.canary === 1);
    expect(await soon(provider.close({ settleMs: 30 }))).toBe(false);
    // The connection was ended, so the request is over now, as a broken one. The state stays as it was said.
    expect(await call1.over).toBe("");
    await until(() => provider.state().broken === 1);
    const left = stateOf({ closed: false, keys: { canary: 1 }, broken: 1 });
    expect([provider.state(), await provider.written()]).toEqual([left, left]);
    expect(await soon(provider.close())).toBe(false);

    // One with no request is closed at once, whatever the wait.
    const idle = await providerWith();
    expect(await soon(idle.close({ settleMs: 0 }))).toBe(true);
    expect(await idle.written()).toEqual(stateOf({ closed: true }));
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
    const counted = await call(proxy, { path: COUNT, body: ask("hello"), key: null });
    expect(counted.json()).toEqual({ input_tokens: 2 });
    // The proxy is closed first, as the one that calls, and then the provider: both leave their last state.
    expect(await soon(proxy.close())).toBe(true);
    expect(await soon(provider.close())).toBe(true);
    expect(proxy.state()).toMatchObject({ standIn: true, closed: true, stopped: null, forwarded: 3, refused: {} });
    // 2 tokens in at $1 and 4 out at $2 a million, each billed call rounded up to a millionth of a dollar.
    expect(proxy.state().spentMicroUsd).toBe(2 * 10);
    expect(provider.state()).toEqual(
      stateOf({ closed: true, keys: { canary: 3 }, calls: { [MESSAGES]: 2, [COUNT]: 1 } }),
    );
  });

  it("names the job it was started in, in every state it writes", async () => {
    const given = { ...JOB };
    const provider = await providerWith({ job: given });
    expect(await provider.written()).toEqual(stateOf({ job: JOB }));
    // The job as it was given: what is done to it afterwards, or to a state that was read, changes no state.
    given.sha = "0".repeat(40);
    provider.state().job.runId = "1";
    expect((await call(provider, { body: ask("one") })).status).toBe(200);
    expect(await provider.written()).toEqual(stateOf({ job: JOB, keys: { canary: 1 }, calls: { [MESSAGES]: 1 } }));
    expect(await soon(provider.close())).toBe(true);
    const last = stateOf({ job: JOB, closed: true, keys: { canary: 1 }, calls: { [MESSAGES]: 1 } });
    expect([provider.state(), await provider.written()]).toEqual([last, last]);
    // It is given a job or none: not half of one, one with more to it, or anything else.
    for (const job of [{}, { ...JOB, sha: "main" }, { ...JOB, more: "of it" }, "a job", [JOB], 7, false]) {
      const stateFile = join(scratch, `state-${files++}.json`);
      await expect(startStandInProvider({ canary: CANARY, stateFile, job })).rejects.toThrow(
        "a stand-in provider is given the job it is started in (job.js), or none",
      );
      await expect(stat(stateFile)).rejects.toThrow("ENOENT");
    }
  });

  it("is given a canary of the one shape and a state file that is not there yet", async () => {
    for (const canary of [undefined, "", "a-key-in-a-test", `${CANARY}0`, CANARY.toUpperCase(), 7, [CANARY]])
      await expect(startStandInProvider({ canary })).rejects.toThrow(
        "a stand-in provider is given a canary (orrery-canary- and 32 hex digits)",
      );
    await expect(startStandInProvider()).rejects.toThrow("a stand-in provider is given a canary");
    // It does not write over a state that is there, and then does not listen either.
    const first = await providerWith();
    expect((await call(first, { body: ask("one") })).status).toBe(200);
    await expect(startStandInProvider({ canary: CANARY, stateFile: first.stateFile })).rejects.toMatchObject({
      code: "EEXIST",
    });
    expect(await first.written()).toEqual(stateOf({ keys: { canary: 1 }, calls: { [MESSAGES]: 1 } }));
    // Without a state file it counts all the same.
    const none = await startStandInProvider({ canary: CANARY });
    open.push(none);
    expect((await call(none, { body: ask("one") })).status).toBe(200);
    expect(none.state()).toEqual(stateOf({ keys: { canary: 1 }, calls: { [MESSAGES]: 1 } }));
  });

  it("runs from the command line until it is told to end, and says nothing of what it was given", async () => {
    let runs = 0;
    const filesOf = () => {
      const dir = join(scratch, `cli-${runs++}`);
      return { dir, address: join(dir, "address"), state: join(dir, "state.json") };
    };
    const argsOf = (files) => ["--address-file", files.address, "--state-file", files.state];
    const run = (env, args) => {
      const child = spawn(process.execPath, [PROVIDER_FILE, ...args], {
        env: { PATH: process.env.PATH, ...env },
        stdio: ["ignore", "pipe", "pipe"],
      });
      children.push(child);
      return child;
    };
    /** How a start that is refused ends: `[status, what it said]`. */
    const refusal = async (env, args) => {
      const child = run(env, args);
      let said = "";
      child.stdout.on("data", (chunk) => (said += chunk));
      child.stderr.on("data", (chunk) => (said += chunk));
      const [code] = await soon(once(child, "exit"));
      return [code, said.trim()];
    };
    const USAGE = "usage: node stand-in/provider.js --address-file <file> --state-file <file> [--job <file>]";
    const given = { [STAND_IN_CANARY_ENV]: CANARY };

    // What is wrong with how it was started is a sentence of its own, and nothing is written.
    const refused = filesOf();
    await mkdir(refused.dir);
    expect(await refusal({}, argsOf(refused))).toEqual([2, `${STAND_IN_CANARY_ENV} is not set`]);
    expect(await refusal({ [STAND_IN_CANARY_ENV]: "a-key-in-a-test" }, argsOf(refused))).toEqual([
      2,
      "a stand-in provider is given a canary (orrery-canary- and 32 hex digits)",
    ]);
    for (const args of [
      [],
      ["--address-file", refused.address],
      ["--state-file", refused.state],
      [...argsOf(refused), "--state-file"],
      [...argsOf(refused), "--job"],
      [...argsOf(refused), "--settle-ms", "30"],
      [...argsOf(refused), "--canary", CANARY],
      [...argsOf(refused), "extra", "word"],
      ["--address-file", "", "--state-file", refused.state],
    ])
      expect([args, await refusal(given, args)]).toEqual([args, [2, USAGE]]);
    // A job that is not there, or a file that names none, is said in the words job.js has for it.
    const jobFile = join(refused.dir, "job.json");
    expect(await refusal(given, [...argsOf(refused), "--job", jobFile])).toEqual([
      2,
      "the file could not be read as a job (ENOENT)",
    ]);
    await writeFile(jobFile, JSON.stringify({ ...JOB, sha: "main" }));
    expect(await refusal(given, [...argsOf(refused), "--job", jobFile])).toEqual([
      2,
      "the file does not name a job: the job's sha is not one",
    ]);
    for (const file of [refused.address, refused.state]) await expect(stat(file)).rejects.toThrow("ENOENT");

    // An error of the system's is its code alone: not the path it was given, and nothing of the error's text.
    const missing = filesOf();
    const [code, said] = await refusal(given, argsOf(missing));
    expect([code, said]).toEqual([2, "the stand-in provider did not start (ENOENT)"]);
    // A code is said because it is one of a fixed list, and not for its shape. Nothing else of an error is.
    const error = (code) => Object.assign(new Error(`no such thing as ${refused.state}`), { code });
    expect(
      ["ENOENT", "ERR_A_CODE_OF_ANOTHER_KIND", `EACCES ${refused.state}`, undefined, 7].map(error).map(saidOf),
    ).toEqual([
      "the stand-in provider did not start (ENOENT)",
      ...Array(4).fill("the stand-in provider did not start (OTHER)"),
    ]);
    expect([saidOf(null), saidOf("a word")]).toEqual(Array(2).fill("the stand-in provider did not start (OTHER)"));
    // It writes over no file that is there: not a state, and not an address.
    const taken = filesOf();
    await mkdir(taken.dir);
    await writeFile(taken.state, "a state that is there\n");
    expect(await refusal(given, argsOf(taken))).toEqual([2, "the stand-in provider did not start (EEXIST)"]);
    expect(await readFile(taken.state, "utf8")).toBe("a state that is there\n");
    await expect(stat(taken.address)).rejects.toThrow("ENOENT");
    const named = filesOf();
    await mkdir(named.dir);
    await writeFile(named.address, "an address that is there\n");
    expect(await refusal(given, argsOf(named))).toEqual([2, "the stand-in provider did not start (EEXIST)"]);
    expect(await readFile(named.address, "utf8")).toBe("an address that is there\n");

    /** Start one, and wait for its address. */
    const started = async (args = []) => {
      const files = filesOf();
      await mkdir(files.dir);
      const child = run(given, [...argsOf(files), ...args]);
      let output = "";
      child.stdout.on("data", (chunk) => (output += chunk));
      child.stderr.on("data", (chunk) => (output += chunk));
      const ended = once(child, "exit");
      let address = "";
      for (let i = 0; i < 200 && !address; i++) {
        await delay(50);
        address = await readFile(files.address, "utf8").then(
          (text) => text.trim(),
          () => "",
        );
      }
      return {
        files,
        child,
        address,
        output: () => output,
        written: async () => JSON.parse(await readFile(files.state, "utf8")),
        end: async () => {
          child.kill("SIGTERM");
          return (await soon(ended))[0];
        },
      };
    };

    // Told to end with nothing left to do, it leaves its last state, of the job it was given, and ends with 0.
    await writeFile(jobFile, JSON.stringify(JOB));
    const one = await started(["--job", jobFile]);
    try {
      expect(one.address).toMatch(/^http:\/\/127\.0\.0\.1:\d+$/);
      for (const file of [one.files.address, one.files.state]) expect((await stat(file)).mode & 0o777).toBe(0o600);
      expect((await call(one, { body: ask("hello") })).status).toBe(200);
      if (process.platform === "linux")
        expect(await readFile(`/proc/${one.child.pid}/cmdline`, "utf8")).not.toContain(CANARY);
    } finally {
      expect(await one.end()).toBe(0);
    }
    expect(await one.written()).toEqual(
      stateOf({ job: JOB, closed: true, keys: { canary: 1 }, calls: { [MESSAGES]: 1 } }),
    );
    expect(one.output()).toBe("");
    for (const file of Object.values(one.files).slice(1)) expect(await readFile(file, "utf8")).not.toContain(CANARY);

    // Told to end with a request that is not over, it waits its 2 seconds, says so and ends with 1.
    const two = await started();
    const call1 = held(two);
    try {
      for (let i = 0; i < 200 && (await two.written()).keys.canary !== 1; i++) await delay(10);
    } finally {
      expect(await two.end()).toBe(1);
    }
    expect(await call1.over).toBe("");
    expect(two.output().trim()).toBe(
      "the stand-in provider was shut with a request that was not over: its state is not its last",
    );
    expect(await two.written()).toMatchObject({ job: null, closed: false, keys: { canary: 1, other: 0, none: 0 } });
  });
});
