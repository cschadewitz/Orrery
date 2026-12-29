#!/usr/bin/env node
/**
 * People update one machine at a time, and may do it while work that one machine gave the other still runs.
 * Two daemons over SSH: at a given moment of a delegation one of them, or both, stops and starts again as the
 * other language's daemon. Then a person does what the recovery panel offers, and the end must be the one
 * that TypeScript daemons reach when they only restart.
 *
 *   pnpm run build && (cd rust && cargo build -p orrery-daemon)
 *   node rust/conformance/delegation-takeover.mjs                      every case, under four minutes
 *   node rust/conformance/delegation-takeover.mjs question-parent      the cases whose name has this in it
 *   node rust/conformance/delegation-takeover.mjs --change node-rust   one change, beside the one it is held against
 *
 * `--bin <path>` takes another build of the Rust daemon, `--keep` leaves the stores.
 */
import { execFile } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir, userInfo } from "node:os";
import { dirname, join } from "node:path";
import { setTimeout as pause } from "node:timers/promises";
import { fileURLToPath } from "node:url";
import { isDeepStrictEqual, parseArgs, promisify } from "node:util";
import { loopbackSshd, startTestDaemon } from "../../packages/testing/dist/two-daemons.js";

const ROOT = fileURLToPath(new URL("../..", import.meta.url));
const CLI = join(ROOT, "packages/cli/dist/main.js");
const AGENT = join(ROOT, "packages/testing/dist/scripted-agent/main.js");
const { values: flags, positionals } = parseArgs({
  allowPositionals: true,
  options: {
    bin: { type: "string", default: join(ROOT, "rust/target/debug/orrery-daemon") },
    change: { type: "string", multiple: true, default: ["node-rust", "rust-node", "rust-rust"] },
    keep: { type: "boolean", default: false },
  },
});
if (!existsSync(flags.bin)) throw new Error(`${flags.bin} is missing: cargo build -p orrery-daemon`);

const execute = promisify(execFile);

/** The agent on the remote works this long, so that a daemon can stop in the middle. */
const WORK_MS = 4_000;
const TERMINAL = ["succeeded", "failed", "cancelled"];

/** The environment that makes `orrery serve` the daemon of `language`; the flag is on for both. */
const as = (language) => ({
  ORRERY_DAEMON_IMPL: language,
  ORRERY_DAEMON_BIN: flags.bin,
  ORRERY_INCUBATING: "rust-daemon",
});

function must(holds, what) {
  if (!holds) throw new Error(what);
}

async function call(daemon, method, params) {
  const answer = await daemon.call(method, params);
  if (!answer.ok)
    throw Object.assign(new Error(`${daemon.name} ${method}: ${answer.error.code}: ${answer.error.message}`), {
      code: answer.error.code,
    });
  return answer.result;
}

/** Reads until there is something. A read that meets a write of the run's log is refused, and is made again. */
async function until(what, read, ms = 45_000) {
  const end = Date.now() + ms;
  for (;;) {
    const value = await read().catch((error) => {
      if (error.code === "RUN_STATE") return undefined;
      throw error;
    });
    if (value !== undefined && value !== false) return value;
    if (Date.now() > end) throw new Error(`timed out waiting for ${what}`);
    await pause(100);
  }
}

const statusOf = async (daemon, runId) => (await call(daemon, "runs.get", { runId })).run.status;
const questions = async (daemon, runId) => (await call(daemon, "inputs.list", { runId })).inputs;
const eventsOf = (daemon, runId) =>
  readFileSync(join(daemon.dir, ".orrery/runs", `${runId}.jsonl`), "utf8")
    .split("\n")
    .filter(Boolean)
    .map((line) => JSON.parse(line));

const workflow = (id, nodes, edges) =>
  JSON.stringify({ id, name: id, start: "s", nodes: { s: { type: "start" }, done: { type: "end" }, ...nodes }, edges });
const report = (path) => [{ kind: "report", name: "report", path }];

/** Two machines, the first delegating to the second over SSH, with the credential one asked the other for. */
async function machines(language) {
  const work = mkdtempSync(join(tmpdir(), "orrery-takeover-"));
  const closing = [() => flags.keep || rmSync(work, { recursive: true, force: true })];
  const close = async () => {
    for (const end of closing.reverse()) await end();
  };
  try {
    const sshd = await loopbackSshd();
    must(sshd, "this needs sshd");
    closing.push(() => sshd.close());
    const write = (path, text, mode) => {
      mkdirSync(dirname(join(work, path)), { recursive: true });
      writeFileSync(join(work, path), text, { mode });
    };
    const worker = {
      type: "agent",
      agent: { id: "scripted" },
      prompt: "{{ vars.prompt }}",
      produces: report("out/report.md"),
    };
    const gate = { type: "gate", question: "Ship the report?", options: ["ship", "hold"] };
    write(
      "remote/works.yaml",
      workflow("works", { work: worker }, [
        { from: "s", to: "work" },
        { from: "work", to: "done" },
      ]),
    );
    write(
      "remote/asks.yaml",
      workflow("asks", { ask: gate, work: worker, held: { type: "end", outcome: "failure" } }, [
        { from: "s", to: "ask" },
        { from: "ask", to: "work", when: "choice == 'ship'" },
        { from: "ask", to: "held", when: "choice == 'hold'" },
        { from: "work", to: "done" },
      ]),
    );
    for (const id of ["works", "asks"])
      write(
        `parent/${id}.yaml`,
        workflow(
          `give-${id}`,
          {
            hand: {
              type: "agent",
              agent: { id: `remote-${id}` },
              prompt: "Look at {{ vars.city }}",
              produces: report("delegated/report.md"),
            },
          },
          [
            { from: "s", to: "hand" },
            { from: "hand", to: "done" },
          ],
        ),
      );
    const playbook = {
      kinds: { report: [{ data: { status: "done" }, body: "Report for: {prompt}", delayMs: WORK_MS }] },
    };
    const remote = await startTestDaemon({
      name: "remote",
      env: as(language),
      config: JSON.stringify({
        version: 1,
        workflows: [join(work, "remote/*.yaml")],
        templates: [],
        agents: [
          {
            id: "scripted",
            command: process.execPath,
            args: [AGENT],
            env: { ORRERY_PLAYBOOK_JSON: JSON.stringify(playbook) },
            permissions: { default: "allow" },
          },
        ],
      }),
    });
    closing.push(() => remote.close());
    const parent = await startTestDaemon({
      name: "parent",
      env: as(language),
      config: JSON.stringify({
        version: 1,
        workflows: [join(work, "parent/*.yaml")],
        templates: [],
        remotes: [
          {
            id: "box",
            name: "Box",
            destination: `${userInfo().username}@127.0.0.1`,
            sshPort: sshd.port,
            identityFile: sshd.identity,
            remotePort: remote.port,
          },
        ],
        agents: ["works", "asks"].map((id) => ({
          id: `remote-${id}`,
          type: "orrery-daemon",
          profile: "box",
          workflow: id,
        })),
      }),
    });
    closing.push(() => parent.close());
    const orrery = async (daemon, ...args) => {
      const env = { PATH: process.env.PATH, HOME: join(daemon.dir, "../home") };
      return (await execute(process.execPath, [CLI, ...args], { cwd: daemon.dir, env })).stdout;
    };
    const { token } = JSON.parse(
      await orrery(remote, "auth", "issue", "parent-daemon", "--preset", "client", "--json"),
    );
    const remotes = join(parent.dir, "auth/remotes");
    mkdirSync(remotes, { recursive: true });
    writeFileSync(join(remotes, "box.token"), `${token}\n`, { mode: 0o600 });
    await orrery(parent, "remote", "enroll", "box", "--host-key", sshd.hostKeyFingerprint);
    return { parent, remote, close };
  } catch (error) {
    await close();
    throw error;
  }
}

/** Stops a daemon, at once or in peace, and starts it as `language`'s. */
async function stop(daemon, how) {
  if (how === "killed") process.kill(daemon.pid, "SIGKILL");
  await daemon.stop();
}
const start = (daemon, language) => daemon.start({ env: as(language) });

/** Which daemon really runs: the environment only asks for one. */
function isA(daemon, language) {
  const command = readFileSync(`/proc/${daemon.pid}/maps`, "utf8").includes(flags.bin) ? "rust" : "node";
  must(command === language, `${daemon.name} runs the ${command} daemon, not the ${language} one`);
}

/**
 * A run that its daemon left in the middle goes on only when a person says so. They read what the recovery panel
 * says, vouch for the steps nobody can confirm, and resume. Returns what they read, or undefined for a run that
 * has ended, is driven, or is paused: one that waits at its own gate goes on with the answer.
 */
async function resume(daemon, runId) {
  const read = async () => {
    const { status, options, uncertain } = (await call(daemon, "runs.recovery", { runId })).assessment;
    const { blockers } = options.find(({ kind }) => kind === "resume");
    const left = status !== "paused" && !blockers.includes("terminal") && !blockers.includes("leased");
    return left && { status, options, uncertain };
  };
  // A run whose gate was answered this moment has no lease until its daemon takes it again. It was not left.
  if (!(await read())) return undefined;
  await pause(500);
  const left = await read();
  if (!left) return undefined;
  const { status, options, uncertain } = left;
  for (const { stepRunId } of uncertain)
    await call(daemon, "runs.reviewEffect", { runId, stepRunId, decision: "run-again" });
  // It answers only when the run stops again; how it ends is read from the run.
  void daemon.call("runs.resume", { runId }).catch(() => {});
  await until("the run to be driven again", async () => {
    const next = (await call(daemon, "runs.recovery", { runId })).assessment;
    const now = next.options.find(({ kind }) => kind === "resume").blockers;
    return next.status === "paused" || now.includes("terminal") || now.includes("leased");
  });
  return {
    status,
    options: options.map((option) => [option.kind, option.readiness, ...option.blockers].join(" ")),
    uncertain: uncertain.map(({ nodeId }) => nodeId),
  };
}

/** The moments at which a daemon stops. Each gives the parent's run and the remote's. */
const moments = {
  /** The remote's gate waits, and the parent shows its question. */
  async question({ parent, remote }) {
    const runId = await admit(parent, "give-asks");
    await until("the forwarded question", async () => (await questions(parent, runId)).length > 0);
    return { runId, remoteId: await delegated(remote, runId) };
  },
  /** The remote's agent works: from its first turn on, nobody can say what it has done. */
  async work({ parent, remote }) {
    const runId = await admit(parent, "give-works");
    const remoteId = await delegated(remote, runId);
    await until("the agent's turn", async () =>
      eventsOf(remote, remoteId).some((event) => event.type === "agent.turn.started"),
    );
    return { runId, remoteId };
  },
};

async function admit(daemon, workflowId) {
  const params = { workflowId, vars: { city: "Oslo" }, idempotencyKey: crypto.randomUUID() };
  const receipt = await until("the admission", () =>
    call(daemon, "runs.admit", params).catch((error) => {
      if (error.code === "STORE_LOCK_TIMEOUT") return undefined;
      throw error;
    }),
  );
  must(receipt.state === "accepted", `not admitted: ${JSON.stringify(receipt)}`);
  return receipt.runId;
}

/** The remote's run for `runId`, by the origin it was told. */
const delegated = (remote, runId) =>
  until("the remote's run", async () => {
    for (const { id } of (await call(remote, "runs.list", {})).runs)
      if ((await call(remote, "runs.get", { runId: id })).run.origin?.runId === runId) return id;
  });

/** Answers what is asked. A question whose daemon is gone takes no answer until the run is resumed. */
async function answer(daemon, runId) {
  for (const { id, live } of await questions(daemon, runId))
    await call(daemon, "inputs.answer", {
      requestId: id,
      runId,
      optionId: "ship",
      ...(live ? { live: live.target } : {}),
    }).catch((error) => {
      if (error.code !== "RUN_STATE") throw error;
    });
}

/** What a person does until both runs have ended: resumes what was left, and answers what is asked. */
async function goOn({ parent, remote }, { runId, remoteId }) {
  const said = [];
  const end = Date.now() + 60_000;
  for (;;) {
    const statuses = [await statusOf(parent, runId), await statusOf(remote, remoteId)];
    if (statuses.every((status) => TERMINAL.includes(status))) return said;
    if (Date.now() > end) return [...said, { stuck: statuses }];
    for (const [daemon, id] of [
      [remote, remoteId],
      [parent, runId],
    ]) {
      const read = await resume(daemon, id);
      if (read) said.push({ [daemon.name]: read });
    }
    await answer(parent, runId);
    await pause(500);
  }
}

/** How it ended, for a person and for the next daemon that reads the stores. */
async function outcome({ parent, remote }, { runId, remoteId }, said) {
  const { run, artifacts } = await call(parent, "runs.get", { runId });
  const runs = (await call(remote, "runs.list", {})).runs;
  let mine = 0;
  for (const { id } of runs) if ((await call(remote, "runs.get", { runId: id })).run.origin?.runId === runId) mine++;
  const steps = (daemon, id) =>
    eventsOf(daemon, id)
      .filter((event) => /^(run|step)\./.test(event.type) && !/lease|progress/.test(event.type))
      .map((event) => event.type);
  const kept = artifacts.find((artifact) => artifact.name === "report");
  const receipts = join(parent.dir, ".orrery/delegations");
  return {
    said,
    parent: run.status,
    error: run.error?.code ?? null,
    remote: await statusOf(remote, remoteId),
    "runs of it on the remote": mine,
    report: kept ? (await call(parent, "artifacts.get", { artifactId: kept.id })).text.split("\n").slice(0, 4) : null,
    "events of the parent": steps(parent, runId),
    "events of the remote": steps(remote, remoteId),
    "locks left on receipts": existsSync(receipts)
      ? readdirSync(receipts, { recursive: true }).filter((name) => name.endsWith(".lock")).length
      : 0,
  };
}

/** Every case: a moment, who stops, and how. Then what happens before anybody starts again. */
const cases = {};
for (const moment of ["question", "work"])
  for (const who of [["parent"], ["remote"], ["parent", "remote"]])
    for (const how of ["stopped", "killed"]) cases[`${moment}-${who.join("-and-")}-${how}`] = { moment, who, how };
// The remote ends the work while nobody is there to be told.
cases["work-parent-late"] = {
  moment: "work",
  who: ["parent"],
  how: "killed",
  meanwhile: ({ remote }, { remoteId }) =>
    until("the remote's end", async () => TERMINAL.includes(await statusOf(remote, remoteId))),
};
// The parent's run is cancelled while the remote is away, so the remote hears of it only when it is back.
cases["question-remote-cancelled"] = {
  moment: "question",
  who: ["remote"],
  how: "killed",
  async meanwhile({ parent }, { runId }) {
    void parent.call("runs.cancel", { runId, reason: "changed my mind" }).catch(() => {});
    await pause(1_500);
  },
};

async function play(both, { moment, who, how, meanwhile }, from, to) {
  const daemons = who.map((name) => both[name]);
  for (const daemon of Object.values({ parent: both.parent, remote: both.remote })) isA(daemon, from);
  const ids = await moments[moment](both);
  await Promise.all(daemons.map((daemon) => stop(daemon, how)));
  await meanwhile?.(both, ids);
  await Promise.all(daemons.map((daemon) => start(daemon, to)));
  for (const daemon of daemons) isA(daemon, to);
  const ended = await outcome(both, ids, await goOn(both, ids));
  // Back to where the next case begins: that daemon reads what the other one has written since.
  for (const daemon of daemons) {
    await stop(daemon, "stopped");
    await start(daemon, from);
  }
  same(
    [await statusOf(both.parent, ids.runId), await statusOf(both.remote, ids.remoteId)],
    [ended.parent, ended.remote],
    "read the same after one more change",
  );
  return ended;
}

function same(actual, expected, what) {
  if (!isDeepStrictEqual(actual, expected))
    throw new Error(`${what}\n  found    ${JSON.stringify(actual)}\n  expected ${JSON.stringify(expected)}`);
}

const names = Object.keys(cases).filter(
  (name) => positionals.length === 0 || positionals.some((part) => name.includes(part)),
);
must(names.length > 0, `no such case; there are ${Object.keys(cases).join(", ")}`);
const changes = ["node-node", ...flags.change.filter((change) => change !== "node-node")];

/** One change goes through some of the cases, on machines of its own. */
async function lane(change, some) {
  const [from, to] = change.split("-");
  const found = {};
  let both;
  for (const name of some) {
    both ??= await machines(from);
    try {
      found[name] = await play(both, cases[name], from, to);
    } catch (error) {
      found[name] = { failed: error.message };
      await both.close();
      both = undefined;
    }
  }
  await both?.close();
  return found;
}

// Two lanes for each change, all side by side: most of the time a daemon waits.
const ends = Object.fromEntries(
  await Promise.all(
    changes.map(async (change) => {
      const halves = [0, 1].map((half) => names.filter((_, at) => at % 2 === half));
      return [change, Object.assign({}, ...(await Promise.all(halves.map((some) => lane(change, some)))))];
    }),
  ),
);

let failed = 0;
for (const name of names) {
  const expected = ends["node-node"][name];
  console.log(`${name}: ${expected.failed ?? `${expected.parent} here, ${expected.remote} there`}`);
  if (expected.failed) failed++;
  for (const change of changes.slice(1)) {
    const actual = ends[change][name];
    const keys = Object.keys({ ...expected, ...actual }).filter(
      (key) => !isDeepStrictEqual(actual[key], expected[key]),
    );
    if (keys.length === 0) continue;
    failed++;
    console.log(`  FAILED ${change}`);
    for (const key of keys)
      console.log(
        `    ${key}\n      ${change}: ${JSON.stringify(actual[key])}\n      node-node: ${JSON.stringify(expected[key])}`,
      );
  }
}
console.log(failed === 0 ? `${names.length} cases, ${changes.length} changes: the same end` : `${failed} failed`);
process.exitCode = failed > 0 ? 1 : 0;
