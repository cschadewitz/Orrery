/** What speed.mjs makes of a daemon that stops answering, and of rounds that did not all complete. */
import assert from "node:assert/strict";
import { createServer } from "node:http";
import { createRequire } from "node:module";
import { test } from "node:test";
import { existsSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { work } from "./apps.mjs";
import { clientOf } from "./client.mjs";
import { kept } from "./long-report.mjs";
import { measureReads } from "./reads.mjs";
import { rowsOf } from "./report.mjs";
import { submit } from "./runs.mjs";
import { fromPs, fromWindows } from "./usage.mjs";

const { WebSocketServer } = createRequire(new URL("../../../packages/daemon/package.json", import.meta.url))("ws");

const LIMITS = { atOnce: 4, seconds: 0.2, patience: 1.5 };
const READS = ["hello", "stuck", "after"].map((name) => ({ name, method: name, params: {} }));

/** Serve and measure READS. `stalls` says whether a request for `stuck` is never answered. */
async function play(stalls) {
  const [servers, notes] = [[], {}];
  const serve = async () => {
    const counts = { since: 0, now: 0 };
    const server = createServer(async (asked, answer) => {
      let body = "";
      for await (const chunk of asked) body += chunk;
      const { method } = JSON.parse(body);
      counts.now++;
      answer.once("close", () => counts.now--);
      if (method === "stuck") {
        counts.since ||= performance.now();
        if (stalls({ now: counts.now, serving: performance.now() - counts.since })) return;
      }
      setTimeout(() => answer.end(JSON.stringify({ ok: true })), 5);
    });
    await new Promise((ready) => server.listen(0, "127.0.0.1", ready));
    servers.push(server);
    const client = clientOf({ hostname: "127.0.0.1", port: server.address().port, headers: {}, atOnce: LIMITS.atOnce });
    return { ...client, usage: () => undefined };
  };
  const stop = (server) => {
    server.closeAllConnections();
    return new Promise((end) => server.close(end));
  };
  const began = performance.now();
  const last = await measureReads(await serve(), READS, {
    ...LIMITS,
    note: (what, reading) => (notes[what] = reading),
    another: async () => {
      await stop(servers.at(-1));
      return serve();
    },
  });
  const took = performance.now() - began;
  last.close();
  await stop(servers.at(-1));
  return { notes, took, served: servers.length };
}
const statuses = (notes) => Object.fromEntries(Object.entries(notes).map(([what, { status }]) => [what, status]));

// What comes before the measure takes a second.
test("a read that answers at first and then stalls ends in time, and the next are measured", async () => {
  const { notes, took, served } = await play(({ serving }) => serving > 1_050);
  assert.ok(took < 12_000, `${took} ms`);
  assert.equal(served, 2);
  assert.deepEqual(statuses(notes), {
    hello: "completed",
    "hello, 4 at once": "completed",
    stuck: "timeout",
    "stuck, 4 at once": "not measured",
    after: "completed",
    "after, 4 at once": "completed",
  });
  assert.ok(notes.stuck.duration >= 1_400 && notes.stuck.duration < 2_500);
});

test("a read that stalls only when many ask at once ends in time, and the next are measured", async () => {
  const { notes, took, served } = await play(({ now }) => now > 1);
  assert.ok(took < 12_000, `${took} ms`);
  assert.equal(served, 2);
  assert.equal(notes.stuck.status, "completed");
  assert.equal(notes["stuck, 4 at once"].status, "timeout");
  assert.equal(notes["after, 4 at once"].status, "completed");
});

test("a submission whose answer is lost is not sent again, and its round is not compared", async () => {
  const methods = [];
  const server = createServer(async (asked, answer) => {
    let body = "";
    for await (const chunk of asked) body += chunk;
    const { method } = JSON.parse(body);
    methods.push(method);
    if (method === "requests.submit" && methods.length > 2) return asked.socket.destroy();
    answer.end(JSON.stringify({ ok: true, result: { runId: "run" } }));
  });
  const sockets = new WebSocketServer({ server });
  sockets.on("connection", (socket) =>
    socket.on("message", () => socket.send(JSON.stringify({ kind: "response", ok: true }))),
  );
  await new Promise((ready) => server.listen(0, "127.0.0.1", ready));
  const client = clientOf({ hostname: "127.0.0.1", port: server.address().port, headers: {}, atOnce: 1 });
  // So that a connection is there to be used again.
  await client.must("hello", {}, performance.now() + 1_000);
  const work = { count: 3, title: "Lost", workflowId: "speed", steps: ["step0"], patience: 2 };
  const runs = await submit(client, work);
  client.close();
  for (const socket of sockets.clients) socket.terminate();
  server.closeAllConnections();
  await new Promise((end) => server.close(end));
  assert.deepEqual(methods, ["hello", "requests.submit", "requests.submit"]);
  assert.equal(runs.status, "failed");
  const completed = { status: "completed", values: { "steps/s": 1 } };
  const rows = rowsOf({ TypeScript: [{ runs }], Rust: [{ runs: completed }] });
  assert.deepEqual(rows, [["runs, steps/s", "completed in 0 of 1 rounds", "1.00", "-"]]);
});

const done = (values) => ({ status: "completed", duration: 1, done: 200, expected: 200, values });
const cut = (steps, values) => ({ status: "timeout", duration: 1, done: steps, expected: 200, values });

test("only what every round of both daemons completed has a ratio", () => {
  const unanswered = { status: "timeout", duration: 120_000, done: 0, atLeast: { ms: 120_000 } };
  const round = (runs, list) => ({ runs, list });
  const rows = rowsOf({
    TypeScript: [round(cut(1, { "steps/s": 0.01 }), unanswered), round(cut(3, { "steps/s": 0.03 }), unanswered)],
    Rust: [round(done({ "steps/s": 2 }), done({ ms: 90 })), round(done({ "steps/s": 4 }), unanswered)],
  });
  assert.deepEqual(rows, [
    ["runs, steps/s", "0.02 (1 to 3 of 200)", "3.00", "-"],
    ["list, ms", ">120000", "completed in 1 of 2 rounds", "-"],
  ]);
});

test("a missing round or figure is not a number, and survives the artifact", () => {
  const not = { status: "not measured", why: "-" };
  const rounds = {
    TypeScript: [{ a: done({ ms: 2 }), b: done({ ms: 2 }) }, { a: done({ ms: 4 }) }],
    Rust: [
      { a: done({ ms: 1 }), b: not },
      { a: done({ ms: 2 }), b: not },
    ],
  };
  const expected = [
    ["a, ms", "3.00", "1.50", "0.50"],
    ["b, ms", "completed in 1 of 2 rounds", "-", "-"],
  ];
  assert.deepEqual(rowsOf(rounds), expected);
  assert.deepEqual(rowsOf(JSON.parse(JSON.stringify(rounds))), expected);
  const fewer = { ...rounds, Rust: rounds.Rust.slice(1) };
  assert.deepEqual(rowsOf(fewer)[0], ["a, ms", "3.00", "2.00", "-"]);
});

/** Two agents and two apps on a daemon that is none. `hears(app, beat)` says whether an app is told of a beat. */
async function loaded({ hears = () => true, answers = () => true }) {
  const dir = mkdtempSync(join(tmpdir(), "speed-load-"));
  const stop = join(dir, "stop");
  const apps = [];
  const timers = new Set();
  let runs = 0;
  const run = (runId) => {
    let beat = 0;
    const timer = setInterval(() => {
      const last = existsSync(stop);
      const title = `${last ? "last beat" : "beat"} ${beat} at ${Date.now()}`;
      for (const [app, seen] of apps.entries()) {
        if (hears(app, beat)) seen("agent.update", { runId, updates: [{ title }] });
        if (last) seen("event.appended", { runId, event: { type: "run.completed" } });
      }
      beat++;
      if (last) clearInterval(timer);
    }, 20);
    timers.add(timer);
  };
  const daemon = {
    usage: () => undefined,
    watch: async (_, seen) => (apps.push(seen), () => {}),
    async call(method) {
      if (!answers(method, runs)) return undefined;
      if (method !== "requests.submit") return "{}";
      const runId = `run${runs++}`;
      run(runId);
      return JSON.stringify({ result: { runId } });
    },
  };
  try {
    return await work(daemon, { agents: 2, apps: 2, steady: 0.2, stop, patience: 0.5 });
  } finally {
    timers.forEach(clearInterval);
    rmSync(dir, { recursive: true });
  }
}

test("a load is complete once every app has heard of every beat and every end", async () => {
  const figures = await loaded({});
  assert.deepEqual(new Set(Object.values(figures).map(({ status }) => status)), new Set(["completed"]));
  const { done, values } = figures["an update's age in an app"];
  assert.ok(done >= 2 * 2 * 5, `${done} updates`);
  assert.ok(values["median ms"] < 20);
});

test("a submission that the busy store refused is sent again and counted", async () => {
  let refusals = 2;
  const figures = await loaded({
    answers(method) {
      if (method !== "requests.submit" || refusals-- <= 0) return true;
      throw Object.assign(new Error("busy"), { refusal: "STORE_LOCK_TIMEOUT" });
    },
  });
  assert.equal(figures["submissions refused because the store was busy"].values[""], 2);
  assert.equal(figures["a submission's answer"].done, 2);
});

test("a load with an update that one app never hears of is a timeout, with no ratio", async () => {
  const figures = await loaded({ hears: (app, beat) => app === 0 || beat !== 3 });
  const what = "an update's age in an app";
  assert.equal(figures[what].status, "timeout");
  const whole = await loaded({});
  const row = rowsOf({ TypeScript: [whole], Rust: [figures] }).find(([name]) => name.startsWith(what));
  assert.equal(row.at(-1), "-");
});

test("a load whose agents do not all start is measured no further", async () => {
  const figures = await loaded({ answers: (method, runs) => method !== "requests.submit" || runs < 1 });
  assert.deepEqual(statuses(figures), {
    "a submission's answer": "timeout",
    "submissions refused because the store was busy": "timeout",
    "from a submission until its agent writes": "timeout",
  });
  assert.equal(figures["a submission's answer"].done, 1);
});

/** Nine readings of a daemon at rest, whose memory and connections are what the functions say. */
const rested = (memory, connections = () => 0) =>
  Array.from({ length: 9 }, (_, at) => ({
    ...{ memory: memory(at) * 1_048_576, helpers: 0, threads: 10, descriptors: 30 + connections(at) },
    ...{ connections: connections(at), children: 0 },
  }));
const fresh = (memory) => rested(() => memory)[0];

test("only what grew and a new daemon on the same store does not hold was kept", () => {
  const growing = rested((at) => 50 + at * 5);
  assert.deepEqual(kept({ readings: growing, again: fresh(50) }), ["memory"]);
  // The store grew, and a new daemon needs as much for it.
  assert.deepEqual(kept({ readings: growing, again: fresh(89) }), []);
  // A cache that is full.
  assert.deepEqual(kept({ readings: rested((at) => Math.min(70, 50 + at * 10)), again: fresh(50) }), []);
  const connected = rested(
    () => 50,
    (at) => at,
  );
  assert.deepEqual(kept({ readings: connected, again: fresh(50) }), ["descriptors", "connections"]);
});

test("what macOS and Windows print is read as megabytes and milliseconds", () => {
  assert.deepEqual(fromPs("  51200   1:02.50\n"), { memory: 50, processor: 62_500 });
  const one = (Name, ProcessId, ParentProcessId, megabytes) => ({
    ...{ Name, ProcessId, ParentProcessId, WorkingSetSize: megabytes * 1_048_576 },
    ...{ PeakWorkingSetSize: megabytes * 2048, KernelModeTime: 10_000, UserModeTime: 20_000 },
  });
  const cli = one("node.exe", 20, 10, 40);
  const agent = one("node.exe", 40, 30, 60);
  // The agents and other programs do not count. The command line that waits for the Rust daemon does.
  const rust = [one("node.exe", 7, 1, 500), cli, one("orrery-daemon.exe", 30, 20, 50), agent];
  assert.deepEqual(fromWindows(rust, 10), { memory: 90, peak: 180, processor: 6 });
  // One process alone is no list.
  assert.deepEqual(fromWindows(cli, 10), { memory: 40, peak: 80, processor: 3 });
  assert.equal(fromWindows([agent], 10), undefined);
});
