/** What speed.mjs makes of a daemon that stops answering, and of rounds that did not all complete. */
import assert from "node:assert/strict";
import { createServer } from "node:http";
import { createRequire } from "node:module";
import { test } from "node:test";
import { clientOf } from "./client.mjs";
import { measureReads } from "./reads.mjs";
import { rowsOf } from "./report.mjs";
import { submit } from "./runs.mjs";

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
