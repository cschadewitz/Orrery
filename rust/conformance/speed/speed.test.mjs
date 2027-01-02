/** What speed.mjs makes of a daemon that stops answering, and of rounds that did not all complete. */
import assert from "node:assert/strict";
import { createServer } from "node:http";
import { createRequire } from "node:module";
import { spawn, spawnSync } from "node:child_process";
import { test } from "node:test";
import { setTimeout as sleep } from "node:timers/promises";
import { fileURLToPath } from "node:url";
import { existsSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { work } from "./apps.mjs";
import { clientOf, patiently } from "./client.mjs";
import { endsOf } from "./daemon.mjs";
import { kept, longMarkdown } from "./long-report.mjs";
import { longRun } from "./long-run.mjs";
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

/**
 * Two agents and two apps on a daemon that is none. `hears(app, beat)` says whether an app is told of a beat, or gives
 * the number that it is told instead. `answers(method, runs, stopped)` says whether a request is answered, perhaps later.
 */
async function loaded({ hears = () => true, answers = () => true, connects = () => true }) {
  const dir = mkdtempSync(join(tmpdir(), "speed-load-"));
  const stop = join(dir, "stop");
  const apps = [];
  const timers = new Set();
  let [runs, closed] = [0, 0];
  const run = (runId) => {
    let beat = 0;
    const timer = setInterval(() => {
      const last = existsSync(stop);
      for (const [app, seen] of apps.entries()) {
        const told = hears(app, beat);
        const title = `${last ? "last beat" : "beat"} ${told === true ? beat : told} at ${Date.now()}`;
        if (told !== false) seen("agent.update", { runId, updates: [{ title }] });
        if (last) seen("event.appended", { runId, event: { type: "run.completed" } });
      }
      beat++;
      if (last) clearInterval(timer);
    }, 20);
    timers.add(timer);
  };
  const daemon = {
    usage: () => ({ processor: performance.now() / 2, memory: 1, peak: 1, at: performance.now() }),
    watch: async (_, seen) => (connects(apps.length) ? (apps.push(seen), () => closed++) : undefined),
    async call(method) {
      if (!(await answers(method, runs, () => existsSync(stop)))) return undefined;
      if (method !== "requests.submit") return "{}";
      const runId = `run${runs++}`;
      run(runId);
      return JSON.stringify({ result: { runId } });
    },
  };
  try {
    return await work(daemon, { agents: 2, apps: 2, steady: 0.2, stop, patience: 0.5 });
  } finally {
    assert.equal(closed, apps.length, "every app that was connected is closed");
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

test("a store that stays busy is asked until time is up and no longer", async () => {
  const began = performance.now();
  const figures = await loaded({
    answers() {
      throw Object.assign(new Error("busy"), { refusal: "STORE_LOCK_TIMEOUT" });
    },
  });
  assert.ok(performance.now() - began < 1_000);
  assert.equal(figures["a submission's answer"].status, "timeout");
  assert.equal(figures["a submission's answer"].done, 0);
});

test("a lost answer to a submission is not asked for again, also where a busy store is", async () => {
  let asked = 0;
  const call = async () => {
    asked++;
    throw Object.assign(new Error("gone"), { code: "ECONNRESET" });
  };
  await assert.rejects(patiently({ call }, "requests.submit", {}, performance.now() + 500), /gone/);
  assert.equal(asked, 1);
});

test("nothing is sent once time is up", async () => {
  const client = clientOf({ hostname: "127.0.0.1", port: 1, headers: {}, atOnce: 1 });
  assert.equal(await client.call("requests.submit", {}, performance.now() - 1), undefined);
});

test("a subscription that is never confirmed ends in time, and one that is cut off fails", async () => {
  const sockets = new WebSocketServer({ port: 0, host: "127.0.0.1" });
  await new Promise((ready) => sockets.once("listening", ready));
  const client = clientOf({ hostname: "127.0.0.1", port: sockets.address().port, headers: {}, atOnce: 1 });
  const watch = () => client.watch(["event.appended"], () => {}, performance.now() + 300);
  assert.equal(await watch(), undefined);
  sockets.on("connection", (socket) => socket.on("message", () => socket.close()));
  await assert.rejects(watch(), /closed before it was subscribed/);
  await new Promise((ended) => sockets.close(ended));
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

/** No figure of what was measured under the load may have a ratio. */
async function incomparable(figures) {
  const names = [
    "an update's age in an app",
    "an app's read",
    "processors in use",
    "all runs ended after the last beat",
  ];
  assert.deepEqual(new Set(names.map((name) => figures[name].status)), new Set(["timeout"]));
  const rows = rowsOf({ TypeScript: [await loaded({})], Rust: [figures] });
  for (const name of names)
    for (const row of rows.filter(([what]) => what.startsWith(name))) assert.equal(row.at(-1), "-", row[0]);
}

test("a load with a beat that one app never hears of has no ratio, not for its reads and processors either", async () => {
  await incomparable(await loaded({ hears: (app, beat) => app === 0 || beat !== 3 }));
});

test("a beat that is none of the agent's does not stand in for a missing one", async () => {
  await incomparable(await loaded({ hears: (app, beat) => (app === 1 && beat === 3 ? 999 : true) }));
});

test("the agents go on until the last read is answered", async () => {
  let under;
  const figures = await loaded({
    async answers(method, _, stopped) {
      if (method === "requests.submit") return true;
      await sleep(300); // Longer than is measured.
      under ??= !stopped();
      return true;
    },
  });
  assert.equal(under, true);
  assert.equal(figures["an app's read"].status, "completed");
});

test("a load with a read that is never answered has no ratio", async () => {
  await incomparable(await loaded({ answers: (method) => method !== "runs.list" }));
});

test("a load that an app cannot connect to says so and is not begun", async () => {
  const figures = await loaded({ connects: (app) => app < 1 });
  assert.deepEqual(statuses(figures), { "apps that could connect": "timeout" });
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
  assert.deepEqual(fromWindows(rust, 20), { memory: 90, peak: 180, processor: 6 });
  // One process alone is no list.
  assert.deepEqual(fromWindows(cli, 20), { memory: 40, peak: 80, processor: 3 });
  assert.equal(fromWindows([agent], 20), undefined);
});

/** Six short minutes on daemons that are none. `starts(nth)` and `stops(nth)` say how the nth daemon does. */
async function steady({
  starts = () => true,
  stops = () => true,
  rests = () => {},
  refuses = () => false,
  minutes = 6,
}) {
  let served = 0;
  const killed = [];
  const result = await longRun({
    ...{ minutes, every: 2, apps: 2, patience: 0.3, minuteMs: 20, save() {} },
    rest: async (_, minute) => (rests(minute), { minute, ...fresh(50) }),
    async serve() {
      const nth = ++served;
      if (!starts(nth)) throw new Error("no port");
      const apps = new Set();
      let runs = 0;
      return {
        watch: async (_, seen) => (apps.add(seen), () => apps.delete(seen)),
        async call(method) {
          if (refuses()) throw Object.assign(new Error("busy"), { refusal: "STORE_LOCK_TIMEOUT" });
          if (method !== "requests.submit") return "{}";
          const runId = `run${runs++}`;
          setTimeout(() => apps.forEach((seen) => seen("run.changed", { runId, event: "run.completed" })), 10);
          return JSON.stringify({ result: { runId } });
        },
        stop: async () => ({ ms: 1, forced: !stops(nth) }),
        kill: async () => killed.push(nth),
      };
    },
  });
  return { result, killed, text: longMarkdown({ Rust: result }, { minutes }) };
}

test("a long run that got to its end says whether there was a leak", async () => {
  const { result, killed, text } = await steady({ minutes: 60 });
  assert.equal(result.status, "completed");
  assert.equal(result.readings.at(-1).minute, 60);
  assert.deepEqual(result.verdict, { status: "completed", kept: [] });
  assert.deepEqual(killed, []);
  assert.match(text, /No leak was found in Rust under this work/);
});

test("a long run in which the daemons still warm up has no verdict, in the file neither", async () => {
  const { result, text } = await steady({ minutes: 6 });
  assert.equal(result.status, "completed");
  assert.equal(result.verdict.status, "not measured");
  assert.equal("kept" in result.verdict, false);
  assert.match(text, /Leaks were not measured/);
  assert.doesNotMatch(text, /No leak|keeps/);
});

test("a long run that did not get to its end says why, and nothing about leaks", async () => {
  const wrong = {
    "the new daemon on the same store: no port": { starts: (nth) => nth === 1 },
    "the new daemon on the same store: it did not stop": { stops: (nth) => nth === 1 },
    "the end: it did not stop": { stops: () => false },
    "minute 4: no /proc": {
      rests(minute) {
        if (minute === 4) throw new Error("no /proc");
      },
    },
    "minute 1: requests.submit had no answer": { refuses: () => true },
  };
  for (const [why, how] of Object.entries(wrong)) {
    const { result, text } = await steady(how);
    assert.equal(result.status, "incomplete");
    assert.ok(result.why.startsWith(why), result.why);
    assert.match(text, /did not get to the end, so nothing is said about leaks/);
    assert.doesNotMatch(text, /No leak|keeps/);
  }
});

test("a long run whose last reading would not be at its end is refused", () => {
  const program = fileURLToPath(new URL("../long.mjs", import.meta.url));
  const { status, stderr } = spawnSync(process.execPath, [program, "--minutes", "7", "--every", "2"], {
    encoding: "utf8",
  });
  assert.equal(status, 1);
  assert.match(stderr, /the last reading is at the end/);
});

/** A program in the place of a daemon, started as `serve` starts one, and what ends it (daemon.mjs). */
function disposable(script, { windows, patience }) {
  const child = spawn(process.execPath, ["-e", script], { stdio: ["pipe", "pipe", "inherit"] });
  const exited = new Promise((end) => child.once("close", end));
  const ready = new Promise((said) => child.stdout.once("data", said));
  return { child, exited, ready, ...endsOf(child, { exited, patience, windows }) };
}
const STAYS = "setInterval(() => {}, 1000); console.log('ready');";

test("a daemon on Windows closes when its input ends, and says so if it had to end itself", async () => {
  for (const [code, forced] of [
    [0, false],
    [1, true],
  ]) {
    const one = disposable(`${STAYS} process.stdin.resume().on("end", () => process.exit(${code}))`, {
      windows: true,
      patience: 20,
    });
    await one.ready;
    const stopped = await one.stop();
    assert.equal(stopped.forced, forced);
    assert.ok(stopped.ms < 15_000);
  }
});

test("a daemon that does not close is ended when time is up, and that is said", async () => {
  const one = disposable(STAYS, { windows: true, patience: 0.3 });
  await one.ready;
  const { ms, forced } = await one.stop();
  assert.equal(forced, true);
  assert.ok(ms >= 250);
});

test("once a daemon has ended by itself nothing is ended, whoever has its process id now", async () => {
  const one = disposable("console.log('ready')", { windows: true, patience: 0.2 });
  await one.exited;
  const kill = process.kill;
  const signalled = [];
  process.kill = (...given) => signalled.push(given);
  try {
    // Node holds the process, not its number, and knows that it is over.
    assert.equal((await one.stop()).forced, false);
    await one.kill();
    assert.equal(one.child.kill("SIGKILL"), false);
    await sleep(300);
  } finally {
    process.kill = kill;
  }
  assert.deepEqual(signalled, []);
});
