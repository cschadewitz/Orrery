#!/usr/bin/env node
/**
 * What a daemon keeps that it should have let go: the same work over and over, and after each batch the
 * daemon's memory, open files, threads, watches and child processes, while it has nothing to do.
 *
 *   node rust/conformance/soak.mjs                       every kind of work on the Rust daemon
 *   node rust/conformance/soak.mjs --impl node runs      one kind on the TypeScript daemon
 *
 * `--batch <n>` is how much work each batch is (60), `--batches <n>` how many are measured after the first,
 * `--bin <path>` takes another build. A figure that grows by the same amount with every batch is a leak, or
 * something the TypeScript daemon keeps as well: compare the two. The memory of a daemon is more than it holds,
 * because what it freed is kept for its next use: `--heap` asks a Rust daemon what it holds (it needs gdb), and
 * the TypeScript one is always asked. (Linux only.)
 */
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdtempSync, readdirSync, readFileSync, readlinkSync, rmSync, writeFileSync } from "node:fs";
import { request } from "node:http";
import { connect } from "node:net";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { setTimeout as pause } from "node:timers/promises";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";
import { prepareCoordinator, quiet as still } from "./compare/coordinating.mjs";
import { openSession } from "./compare/daemon.mjs";
import { everyFeature } from "./compare/features.mjs";
import { pair } from "./compare/phone.mjs";
import { closeStores, storesOf } from "./compare/stores.mjs";
import { demoStore } from "./compare/workspace.mjs";

const ROOT = fileURLToPath(new URL("../../", import.meta.url));
const WebSocket = createRequire(join(ROOT, "packages/daemon/package.json"))("ws");
const { values: flags, positionals } = parseArgs({
  allowPositionals: true,
  options: {
    impl: { type: "string", default: "rust" },
    bin: { type: "string", default: join(ROOT, "rust/target/debug/orrery-daemon") },
    batch: { type: "string", default: "60" },
    batches: { type: "string", default: "3" },
    dir: { type: "string" },
    heap: { type: "boolean", default: false },
  },
});

const start = { type: "start" };
const end = { type: "end", outcome: "success" };
const line = (nodes) => {
  const ids = ["start", ...Object.keys(nodes), "end"];
  return {
    start: "start",
    nodes: { start, ...nodes, end },
    edges: ids.slice(1).map((to, i) => ({ from: ids[i], to })),
  };
};
const WORKFLOWS = {
  "soak-set": line({
    names: { type: "set", vars: { word: "=run.id" } },
    each: {
      type: "loop",
      mode: "forEach",
      items: "[1, 2, 3]",
      itemVar: "item",
      body: { graph: line({ note: { type: "set", vars: { word: "=item" } } }) },
    },
  }),
  "soak-agent": line({
    write: {
      type: "agent",
      agent: { role: "builder" },
      prompt: "Write for {{ run.id }}.",
      produces: [{ kind: "note", name: "note", path: ".orrery/soak/{{ run.id }}.md" }],
    },
  }),
  "soak-claude": line({ say: { type: "agent", agent: "standin", prompt: "hello" } }),
  "soak-gate": line({
    ask: {
      type: "gate",
      question: "Go on?",
      options: [
        { id: "approve", label: "Yes" },
        { id: "reject", label: "No" },
      ],
    },
  }),
  "soak-fail": {
    start: "start",
    nodes: { start, failed: { type: "end", outcome: "failure", message: "No." } },
    edges: [{ from: "start", to: "failed" }],
  },
};

/** A file of three pieces, which a run made. */
const FILE = { id: "soak-file", body: Buffer.alloc(3 * 1024 * 1024 - 5, "What a daemon keeps.\n") };
const contentHash = createHash("sha256").update(FILE.body).digest("hex");

async function prepare({ workspace, home }) {
  prepareCoordinator(workspace, home, { maxLiveSessions: 8 });
  const { artifacts, events } = storesOf(workspace);
  const [runId] = await events.listRuns();
  await artifacts.put(
    {
      id: FILE.id,
      kind: "generic",
      name: "soak",
      mediaType: "text/plain",
      contentHash,
      size: FILE.body.length,
      version: 1,
      producedBy: { runId, stepRunId: "s-1", agentId: "claude" },
      parents: [],
      data: {},
      createdAt: new Date(0).toISOString(),
    },
    FILE.body,
  );
  await closeStores();
  const files = Object.entries(WORKFLOWS).map(([id, graph]) => {
    const file = join(workspace, `${id}.yaml`);
    writeFileSync(file, JSON.stringify({ id, name: id, version: "1", ...graph }));
    return `  - ${file}\n`;
  });
  const config = join(workspace, "orrery.config.yaml");
  writeFileSync(config, readFileSync(config, "utf8").replace(/^workflows:\n/m, `workflows:\n${files.join("")}`));
}

/** Calls `one(i)` `count` times, four at a time. */
async function many(count, one) {
  let next = 0;
  const lane = async () => {
    while (next < count) await one(next++);
  };
  await Promise.all([lane(), lane(), lane(), lane()]);
}

const quiet = { quiet: true };
async function submit({ must }, workflowId) {
  return (await must("requests.submit", { title: "Soak", body: "Soak.", labels: [], workflowId }, quiet)).runId;
}
async function settled({ must }, runId, states = ["succeeded", "failed", "cancelled"]) {
  for (const until = Date.now() + 60_000; Date.now() < until; await pause(50)) {
    const { run } = await must("runs.get", { runId }, quiet);
    if (states.includes(run.status)) return;
  }
  throw new Error(`${runId} did not settle`);
}
const question = async ({ must }, runId) => {
  for (const until = Date.now() + 60_000; Date.now() < until; await pause(50)) {
    const { inputs } = await must("inputs.list", { runId }, quiet);
    if (inputs.length > 0) return inputs[0].id;
  }
  throw new Error(`${runId} asked nothing`);
};
const socket = (daemon, token = daemon.token) =>
  new Promise((resolve, reject) => {
    const opened = new WebSocket(`ws://${daemon.url.host}/socket`, [], {
      headers: { authorization: `Bearer ${token}` },
    });
    opened.once("error", reject);
    opened.once("open", () => resolve(opened));
  });
const ask = (opened, id, method, params) =>
  new Promise((resolve) => {
    const heard = (data) => {
      const message = JSON.parse(data);
      if (message.kind !== "response" || message.id !== id) return;
      opened.off("message", heard);
      resolve(message);
    };
    opened.on("message", heard);
    opened.send(JSON.stringify({ kind: "request", id, method, params }));
  });
const closed = (opened) => new Promise((resolve) => opened.once("close", resolve));
/** Say goodbye, or be cut off. */
async function leave(opened, politely) {
  const over = closed(opened);
  if (politely) opened.close(1000);
  else opened.terminate();
  await over;
}

/** What the dashboard's page sends. Resolves with the answer once its head is there. */
const page = (daemon, method, path, { cookie, body } = {}) =>
  new Promise((resolve, reject) => {
    const { hostname: host, port, origin } = daemon.url;
    const headers = {
      origin,
      "x-orrery-dashboard": "1",
      "content-type": "application/json",
      "sec-fetch-site": "same-origin",
      ...(cookie && { cookie }),
    };
    const sent = request({ host, port, method, path: `/dashboard/api${path}`, headers, agent: false }, (answer) => {
      if (answer.statusCode >= 300) reject(new Error(`${method} ${path}: ${answer.statusCode}`));
      resolve(answer);
    });
    sent.once("error", reject);
    sent.end(body && JSON.stringify(body));
  });
const read = async (answer) => {
  for await (const _ of answer);
};

let last = Promise.resolve();
/** Does `one` once everything that was to be done alone before it is over. */
const alone = (one) => (last = last.then(one));

const WORK = {
  /** A client that connects, asks, subscribes and leaves: half of them say goodbye, half are cut off. */
  async sockets(daemon, i) {
    const opened = await socket(daemon);
    await ask(opened, 1, "hello", { protocol: { major: 2, minor: 0 }, client: "soak/1.0.0" });
    await ask(opened, 2, "subscribe", { methods: ["event.appended"] });
    await ask(opened, 3, "runs.list", { limit: 5 });
    await leave(opened, i % 2 === 0);
  },
  /**
   * A browser that signs in, listens, reads and signs out. Half of them were cut off from the events before that, and
   * most others go right after it. The rest hear the daemon end them, which it does within five seconds.
   */
  async pages(daemon, i) {
    const signedIn = await page(daemon, "POST", "/session", { body: { credential: daemon.token } });
    await read(signedIn);
    const cookie = signedIn.headers["set-cookie"][0].split(";")[0];
    const events = await page(daemon, "GET", "/events", { cookie });
    const over = new Promise((resolve) => events.once("end", resolve).once("close", resolve));
    events.on("error", () => {}).resume();
    const overview = { kind: "request", id: 1, method: "dashboard.overview", params: {} };
    await read(await page(daemon, "POST", "/rpc", { cookie, body: overview }));
    if (i % 2) events.destroy();
    await read(await page(daemon, "DELETE", "/session", { cookie }));
    if (i % 8) events.destroy();
    await over;
  },
  /** A client that watches what the dashboard shows while a run changes it. */
  async watches(daemon, i) {
    const opened = await socket(daemon);
    await ask(opened, 1, "dashboard.watch", {});
    if (i % 10 === 0) await settled(daemon, await submit(daemon, "soak-fail"));
    await leave(opened, i % 2 === 0);
  },
  /** A phone that is paired, watches, reads and is revoked. As with a page, some hear the daemon end the watch. */
  async phones(daemon, i) {
    const { enrollmentId, token } = await pair(daemon, `phone ${i}`, { confirming: true, quiet: true });
    const opened = await socket(daemon, token);
    await ask(opened, 1, "mobile.watch", {});
    await ask(opened, 2, "mobile.runs", {});
    if (i % 2) await leave(opened, i % 4 === 1);
    const over = i % 8 ? undefined : closed(opened);
    await daemon.must("devices.revoke", { enrollmentId });
    if (i % 8) opened.terminate();
    await over;
  },
  /** A request whose client goes away in the middle of its body, or before its answer. */
  async "cut-off"(daemon, i) {
    const wire = connect(Number(daemon.url.port), daemon.url.hostname);
    const over = new Promise((resolve) => wire.once("close", resolve));
    wire.on("error", () => {});
    const body = JSON.stringify({ kind: "request", id: 1, method: "runs.list", params: {} });
    const head = `POST /rpc HTTP/1.1\r\nhost: ${daemon.url.host}\r\nauthorization: Bearer ${daemon.token}\r\ncontent-type: application/json\r\ncontent-length: ${body.length}\r\n\r\n`;
    wire.write(head + (i % 2 ? body : body.slice(0, 10)), () => setTimeout(() => wire.destroy(), i % 3));
    await over;
  },
  async reads({ call }) {
    for (const [method, params] of [
      ["runs.list", { limit: 20 }],
      ["workflows.list", {}],
      ["inputs.list", {}],
      ["agents.list", {}],
      ["status", {}],
      ["plan.get", {}],
    ])
      await call(method, params, quiet);
  },
  /** Another configuration, which a new generation of the engine takes up. */
  settings: ({ must }, i) =>
    alone(async () => {
      const { config, generation } = await must("config.get", { flatSchema: i % 2 === 0 });
      const patch = [{ path: "planning.planName", value: `Plan ${i} of ${generation.activeGeneration}` }];
      await must("config.set", { document: "config", expectedRevision: config.revision, patch });
      const { revision: expectedRevision } = (await must("config.get", {})).config;
      await must("config.apply", { expectedRevision, expectedGeneration: generation.activeGeneration });
    }),
  /** A draft of a workflow that is changed, reviewed and published. */
  drafts: ({ must }, i) =>
    alone(async () => {
      const workflowId = "soak-fail";
      let { revision } = await must("workflowDrafts.open", { workflowId });
      const step = async (method, params) => {
        const answer = await must(`workflowDrafts.${method}`, { workflowId, expectedRevision: revision, ...params });
        revision = answer.revision ?? revision;
        return answer;
      };
      await step("apply", { ops: [{ op: "setWorkflow", description: `Change ${i} of ${revision}.` }] });
      const { reviewToken } = await step("review");
      await step("publish", { reviewToken });
    }),
  async memory({ must }, i) {
    const { entry } = await must("memory.add", { kind: "lesson", text: `Lesson ${i}. ${"x".repeat(2_000)}` });
    await must("memory.list", {});
    await must("memory.forget", { id: entry.id });
  },
  /** A file that is read whole, in pieces. */
  async files({ must }) {
    const ref = { kind: "artifact", artifactId: FILE.id };
    const { file } = await must("files.stat", { ref });
    const length = 1024 * 1024;
    for (let offset = 0; offset < file.size; offset += length)
      await must("files.read", { ref, contentHash: file.contentHash, offset, length });
  },
  /** A thread of the coordinator with two turns, whose Claude ends with it. */
  async coordinator({ must }) {
    const { id: threadId } = (await must("coordinator.threads.open", { title: "Soak" })).thread;
    for (const text of ["Hello.", "Hello again."]) {
      await must("coordinator.send", { threadId, text });
      while (!still(await must("coordinator.threads.get", { threadId }))) await pause(50);
    }
    await must("coordinator.threads.close", { threadId, reason: "done" });
  },
  async claude(daemon) {
    await settled(daemon, await submit(daemon, "soak-claude"));
  },
  async runs(daemon) {
    await settled(daemon, await submit(daemon, "soak-set"));
  },
  async agents(daemon) {
    await settled(daemon, await submit(daemon, "soak-agent"));
  },
  async failures(daemon) {
    await settled(daemon, await submit(daemon, "soak-fail"));
  },
  async questions(daemon) {
    const runId = await submit(daemon, "soak-gate");
    await daemon.must("inputs.answer", { requestId: await question(daemon, runId), optionId: "approve" }, quiet);
    await settled(daemon, runId);
  },
  async cancelled(daemon) {
    const runId = await submit(daemon, "soak-gate");
    await question(daemon, runId);
    await daemon.must("runs.cancel", { runId, reason: "Soak." }, quiet);
    await settled(daemon, runId);
  },
};

/** The process that serves `workspace`: the command line hands over to a Rust daemon. */
function serving(workspace) {
  const pids = readdirSync("/proc").filter((name) => /^\d+$/.test(name));
  for (const pid of pids)
    try {
      const args = readFileSync(`/proc/${pid}/cmdline`, "utf8").split("\0");
      if (args.includes("serve") && args.includes(workspace)) return pid;
    } catch {
      // It ended.
    }
  throw new Error("no daemon found");
}

/** V8 frees what nobody holds when it likes: for its true size, ask it to, over its inspector. */
async function heapOf(inspector) {
  const opened = new WebSocket(inspector);
  await new Promise((resolve, reject) => opened.once("open", resolve).once("error", reject));
  let id = 0;
  const tell = (method) =>
    new Promise((resolve) => {
      const own = ++id;
      const heard = (data) => {
        const message = JSON.parse(data);
        if (message.id !== own) return;
        opened.off("message", heard);
        resolve(message.result);
      };
      opened.on("message", heard);
      opened.send(JSON.stringify({ id: own, method }));
    });
  await tell("HeapProfiler.collectGarbage");
  await tell("HeapProfiler.collectGarbage");
  const { usedSize } = await tell("Runtime.getHeapUsage");
  opened.close();
  return Math.round(usedSize / 1024);
}

/** What a Rust daemon has allocated and not freed: glibc says so, asked with gdb. Its memory is more, for that is kept. */
function allocated(pid) {
  const file = join(work, "malloc.xml");
  const told = [
    `set $file = ((void *(*)(const char *, const char *)) fopen)("${file}", "w")`,
    "call ((int (*)(int, void *)) malloc_info)(0, $file)",
    "call ((int (*)(void *)) fclose)($file)",
  ];
  execFileSync("gdb", ["-p", pid, "-batch", "-nx", ...told.flatMap((one) => ["-ex", one])], { stdio: "ignore" });
  const sums = readFileSync(file, "utf8").split("</heap>").at(-1);
  const size = (kind) => Number(new RegExp(`<${kind}[^>]* size="(\\d+)"`).exec(sums)[1]);
  const free = size('total type="fast"') + size('total type="rest"');
  return Math.round((size('system type="current"') + size('total type="mmap"') - free) / 1024);
}

async function measure(pid, inspector) {
  const status = readFileSync(`/proc/${pid}/status`, "utf8");
  const files = readdirSync(`/proc/${pid}/fd`).map((fd) => {
    try {
      return [fd, readlinkSync(`/proc/${pid}/fd/${fd}`)];
    } catch {
      return [fd, "closed"];
    }
  });
  const watches = files
    .filter(([, target]) => target.includes("inotify"))
    .map(
      ([fd]) =>
        readFileSync(`/proc/${pid}/fdinfo/${fd}`, "utf8")
          .split("\n")
          .filter((text) => text.startsWith("inotify")).length,
    );
  return {
    memoryKiB: Number(/RssAnon:\s+(\d+)/.exec(status)[1]),
    ...(inspector && { heapKiB: await heapOf(inspector) }),
    ...(flags.heap && !inspector && { heapKiB: allocated(pid) }),
    files: files.length,
    threads: Number(/Threads:\s+(\d+)/.exec(status)[1]),
    watches: watches.reduce((sum, count) => sum + count, 0),
    children: readFileSync(`/proc/${pid}/task/${pid}/children`, "utf8").split(" ").filter(Boolean).length,
  };
}

const work = flags.dir ?? mkdtempSync(join(tmpdir(), "orrery-soak-"));
const store = demoStore(work);
store.restore();
await prepare(store);
const impl = flags.impl === "node" ? "node" : flags.bin;
const env = {
  ...everyFeature,
  ...(impl === "node" && { NODE_OPTIONS: "--inspect=127.0.0.1:0" }),
  // glibc counts what each thread keeps for its next use as allocated.
  ...(flags.heap && { GLIBC_TUNABLES: "glibc.malloc.tcache_count=0" }),
};
const session = openSession({ impl, workspace: store.workspace, home: store.home, notes: work, env });
const batch = Number(flags.batch);
try {
  const daemon = await session.start({ args: ["--dashboard"] });
  const pid = serving(store.workspace);
  const inspector = impl === "node" ? /ws:\/\/\S+/.exec(daemon.output.stderr)[0] : undefined;
  await daemon.call("hello", { protocol: { major: 2, minor: 0 }, client: "soak/1.0.0" }, quiet);
  // The store lets a submission wait 100 ms for others. On a slow disk that is too short, and a client asks again.
  let busy = 0;
  daemon.must = async (method, params, more) => {
    const answer = await daemon.call(method, params, { ...more, ...quiet });
    const { code, details } = answer.error ?? {};
    if (["STORE_LOCK_TIMEOUT", "RETRY_CONFLICT"].includes(code) || details?.reason === "turn-running") {
      busy += 1;
      return daemon.must(method, params, more);
    }
    // A refusal ends the soak, so it says which one.
    if (!answer.ok) throw new Error(`${method} ${JSON.stringify(params)}: ${JSON.stringify(answer)}`);
    return answer.result;
  };
  for (const name of positionals.length > 0 ? positionals : Object.keys(WORK)) {
    const seen = [];
    busy = 0;
    const began = performance.now();
    for (let round = 0; round <= Number(flags.batches); round += 1) {
      await many(batch, (i) => WORK[name](daemon, i));
      await pause(1_500);
      seen.push(await measure(pid, inspector));
    }
    const text = Object.keys(seen[0]).map((key) => `${key} ${seen.map((one) => one[key]).join(" ")}`);
    const kept = seen.map((one) => one.heapKiB ?? one.memoryKiB);
    const each = (kept.at(-1) - kept[0]) / (batch * Number(flags.batches));
    console.log(
      `${name.padEnd(10)} ${each.toFixed(1).padStart(7)} KiB each   ${text.join("   ")}   ${Math.round((performance.now() - began) / 1000)} s, ${busy} busy`,
    );
  }
  await daemon.stop();
} finally {
  session.close();
  if (!flags.dir) rmSync(work, { recursive: true, force: true });
}
