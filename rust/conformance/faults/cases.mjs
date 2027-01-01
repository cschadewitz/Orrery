/**
 * What goes wrong, when, and what a person does then. Each case works with
 *
 * - `daemon`: the one under test, as compare/daemon.mjs gives it;
 * - `disk`, `clock`: machine.mjs has what they can do;
 * - `workspace`, `home`;
 * - `later`: the calls that the next daemon is to be asked, `[method, params]`.
 *
 * `ruined` says that no daemon can do anything with the store after it, `forgets` that its runs are gone, and
 * `whole` that nothing cuts a write short.
 *
 * What it leaves is read, and worked with, by a daemon of the other language afterwards (faults.mjs).
 */
import {
  appendFileSync,
  chmodSync,
  chownSync,
  existsSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  renameSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { connect } from "node:net";
import { join, relative } from "node:path";
import { ask, boundary, ends, goOn, pause, question, reaches, start, story, wait } from "../runs-takeover/cases.mjs";
import { everyFeature } from "../compare/features.mjs";
import { configure, letFinish } from "../runs-takeover/workspace.mjs";
import { asNobody, Clock, descriptors, giveToNobody, limit, NOBODY } from "./machine.mjs";

const PATIENCE_MS = 1_000;
/** A little more than the time after which a daemon looks again for continuations to recover. */
const LOOKS_MS = 5_500;
const HELLO = { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" };

/** Whether it still serves what takes no lock. */
async function serves(daemon, runId) {
  await daemon.call("runs.list", {});
  if (runId) await daemon.call("runs.events", { runId, limit: 500 });
}

/** Whether it says all that it has. */
async function reads(daemon, runId) {
  await serves(daemon);
  await daemon.call("inputs.list", {});
  if (runId) await story(daemon, runId);
}

/** A run that asks a person something. */
async function asking(daemon, topic) {
  const runId = await start(daemon, "asking", { topic });
  await reaches(daemon, runId, "run.paused");
  return runId;
}

const sizeOf = (daemon, runId) =>
  statSync(join(daemon.workspace, ".orrery/runs", `${runId}.jsonl`), { throwIfNoEntry: false })?.size ?? 0;

/** Wait until nothing is added to a run's log any more, and nobody works on it as far as the daemon knows. */
export async function rests(daemon, runId, patienceMs = 8_000) {
  if (!runId) return pause(500);
  for (let [size, since] = [-1, Date.now()]; ; await pause(100)) {
    if (sizeOf(daemon, runId) !== size) [size, since] = [sizeOf(daemon, runId), Date.now()];
    const quietMs = Date.now() - since;
    if (quietMs < 1_000) continue;
    const { runs } = await ask(daemon, "runs.list", {});
    const status = runs.find(({ id }) => id === runId)?.status;
    // One that was admitted a moment ago has not begun, and looks like one that nobody works on any more.
    const enough = { running: patienceMs, waiting: 0, succeeded: 0, failed: 0, cancelled: 0 }[status] ?? 3_000;
    if (quietMs > enough) return;
  }
}

/**
 * Wait until the daemon has just looked for continuations to recover. It does so every five seconds, under the
 * lock that every admission takes first, and says in its log whether it could.
 */
async function lookedAfter({ workspace }) {
  const changed = () => statSync(join(workspace, ".orrery/admission-retries")).mtimeMs;
  const before = changed();
  await wait("the recovery of continuations", () => changed() !== before);
  await pause(100);
}

/** Wait until it must have looked once more since then. */
const looked = (since) => pause(Math.max(0, since + LOOKS_MS - Date.now()));

/** Do what is in trouble while the daemon does not look, or say that this took too long to compare. */
async function between(stage, work) {
  await lookedAfter(stage);
  const began = Date.now();
  const done = await work();
  if (Date.now() - began > LOOKS_MS - 1_000) throw new TooSlow("the disk was full for longer than five seconds");
  return done;
}

/** The machine had too much else to do, so the case has to be played again. */
export class TooSlow extends Error {}

/**
 * A lock whose holder could not write who it is stays, for a person to clear (docs/storage/file-locks.md).
 * Be that person: say which there are, and take them away.
 */
async function clearLocks({ daemon, workspace }) {
  const left = [];
  for (const entry of readdirSync(workspace, { recursive: true, withFileTypes: true })) {
    const path = join(entry.parentPath, entry.name);
    if (!entry.isDirectory() || !entry.name.endsWith(".lock")) continue;
    if (!readdirSync(path).every((token) => readFileSync(join(path, token)).length === 0)) continue;
    left.push(relative(workspace, path));
    rmSync(path, { recursive: true });
  }
  daemon.record("locks that nobody holds", left.sort());
}

/**
 * Ask `calls` while the disk is full, see that the daemon still serves, free the disk and ask them again:
 * at once, and when the locks are cleared.
 */
async function whileFull(stage, runId, ...calls) {
  const { daemon, disk } = stage;
  await between(stage, async () => {
    disk.fill();
    for (const [method, params] of calls) await daemon.call(method, params);
    await serves(daemon, runId);
    disk.free();
    await serves(daemon, runId);
    // Many a lock is waited for a minute.
    for (const [method, params] of calls) await daemon.call(method, params, { patienceMs: PATIENCE_MS });
    await clearLocks(stage);
  });
  // The daemon goes on with what the person no longer waits for.
  await rests(daemon, runId);
  await reads(daemon, runId);
  const answers = [];
  for (const [method, params] of calls) answers.push(await daemon.call(method, params));
  return answers;
}

/** Make one call with room for so many pages, let what it began fail, and see that it is made good. */
async function whileNearlyFull(stage, pages, run, call, look) {
  const { daemon, disk } = stage;
  const unsure = ({ error, result }) => error?.details?.operationId ?? (result?.failure && result.operationId);
  // Whether the daemon looks for continuations before or after the last page is taken is a matter of speed.
  // So it finds their lock taken each time, and says so once.
  const lock = join(stage.workspace, ".orrery/admission-retries/catalog.lock");
  const hold = async () => {
    for (let tries = 0; tries < 50; tries++, await pause(10))
      try {
        return mkdirSync(lock);
      } catch (error) {
        if (error.code !== "EEXIST") throw error;
      }
    daemon.record("the daemon has left it taken", true);
  };
  const make = async () => {
    disk.fill(pages);
    daemon.record("pages left", pages);
    const { result } = await daemon.call(...call);
    return run ?? result?.runId;
  };
  // An admission takes this lock itself, and is quick.
  if (run) await hold();
  const begun = run ? await make() : await between(stage, make);
  if (!run) await hold();
  const held = Date.now();
  await rests(daemon, begun);
  await looked(held);
  await serves(daemon, begun);
  look?.();
  disk.free();
  await clearLocks(stage);
  const cleared = Date.now();
  let again = await daemon.call(...call);
  if (unsure(again)) {
    // An admission of which nobody knows how far it came is for a person to look into.
    await daemon.call("admissions.reconcile", { operationId: unsure(again) });
    again = await daemon.call(...call);
  }
  if (unsure(again)) stage.later.push(call);
  const runId = begun ?? again.result?.runId;
  if (!runId) return looked(cleared);
  await rests(daemon, runId);
  const { error } = await goOn(daemon, runId);
  await rests(daemon, runId);
  const asked = await daemon.call("inputs.list", { runId }, { quiet: true });
  if (!asked.ok || (error && error.code !== "RUN_NOT_WAITING")) {
    // What was cut short bars the way, and this daemon does nothing about it. Perhaps the next one does.
    daemon.record("what it asks", asked);
    stage.later.push(["runs.resume", { runId }], ["runs.cancel", { runId }]);
    return looked(cleared);
  }
  // It may ask once more what was answered while it could not write.
  const [question] = asked.result.inputs;
  if (question) {
    daemon.record("it asks again", question.question);
    await daemon.call("inputs.answer", { requestId: question.id, optionId: "approve" });
  }
  await ends(daemon, runId);
  await story(daemon, runId);
  await looked(cleared);
}

/** An agent works while the disk is full, which the daemon notices by itself, and goes on after that. */
async function whileItWorks(stage, fullMs) {
  const { daemon, disk } = stage;
  const runId = await start(daemon, "turn", { topic: "a turn" });
  await reaches(daemon, runId, "step.completed", "agent.turn.started", "step.completed", "agent.turn.started");
  disk.fill();
  await pause(fullMs);
  await serves(daemon, runId);
  disk.free();
  await serves(daemon, runId);
  letFinish(stage.workspace);
  await clearLocks(stage);
  await lookedAfter(stage);
  await rests(daemon, runId, 30_000);
  await reads(daemon, runId);
  await goOn(daemon, runId);
  await ends(daemon, runId);
  await story(daemon, runId);
}

/** Delete one directory of the store after the other, and see what can still be done. */
async function withoutDirectories({ daemon, workspace }, ...names) {
  const runId = await asking(daemon, "a deleted directory");
  for (const name of names) {
    rmSync(join(workspace, ".orrery", name), { recursive: true });
    await reads(daemon, runId);
    const admitted = await daemon.call("runs.admit", { workflowId: "quick", vars: { topic: `without ${name}` } });
    if (!admitted.ok || admitted.result.failure) continue;
    await ends(daemon, admitted.result.runId);
    await story(daemon, admitted.result.runId);
  }
}

const answer = async (daemon, runId, optionId = "approve") => {
  const { id: requestId } = await question(daemon, runId);
  return ["inputs.answer", { requestId, optionId }];
};

/** The disk has room for so many more pages of 4 KB, so that it is another write that fails each time. */
const ROOM = {
  "a new run": [1, 3, 5, 7, 9, 12, 14, 18, 22, 25, 30, 36, 40, 44],
  "an answer": [1, 2, 3, 4, 7, 9, 10, 12, 14, 16, 18, 22, 25, 27],
};
const littleRoom = {
  "a new run": {
    about: "the disk becomes full in the middle of a run's admission or work",
    async play(stage, pages) {
      await ask(stage.daemon, "hello", HELLO);
      const run = { workflowId: "quick", vars: { topic: "little room" }, idempotencyKey: "little room" };
      await whileNearlyFull(stage, pages, undefined, ["runs.admit", run]);
    },
  },
  "an answer": {
    about: "the disk becomes full in the middle of what an answer makes a run do",
    async play(stage, pages) {
      const runId = await asking(stage.daemon, "little room");
      await whileNearlyFull(stage, pages, runId, await answer(stage.daemon, runId));
    },
  },
};
const nearlyFull = Object.fromEntries(
  Object.entries(ROOM).flatMap(([what, room]) =>
    room.map((pages) => [
      `room for ${pages}: ${what}`,
      { ...littleRoom[what], play: (stage) => littleRoom[what].play(stage, pages) },
    ]),
  ),
);

export const cases = {
  ...nearlyFull,
  "full: a new run": {
    about: "a run is started on a full disk",
    async play(stage) {
      const { daemon } = stage;
      const [admitted] = await whileFull(stage, undefined, [
        "runs.admit",
        { workflowId: "quick", vars: { topic: "x" } },
      ]);
      await ends(daemon, admitted.result.runId);
      await story(daemon, admitted.result.runId);
    },
  },
  "full: a run to its end": {
    about: "the same through runs.start, which answers when the run rests",
    async play(stage) {
      const { daemon } = stage;
      const [started] = await whileFull(stage, undefined, [
        "runs.start",
        { workflowId: "quick", vars: { topic: "x" } },
      ]);
      await story(daemon, started.result.runId);
    },
  },
  "full: a retry key": {
    about: "an admission and a request with an idempotency key, which must make one run each",
    async play(stage) {
      const { daemon } = stage;
      const run = { workflowId: "asking", vars: { topic: "once" }, idempotencyKey: "a run" };
      const request = { title: "Once", body: "Once.", labels: [], workflowId: "asking", idempotencyKey: "a request" };
      await ask(daemon, "hello", HELLO);
      const calls = [
        ["runs.admit", run],
        ["requests.submit", request],
      ];
      const answers = await whileFull(stage, undefined, ...calls);
      for (const [method, params] of calls) await daemon.call(method, params);
      for (const { result } of answers) if (result) await reaches(daemon, result.runId, "run.paused");
      await daemon.call("runs.list", {});
      await daemon.call("requests.admissions", {});
    },
  },
  "full: an answer": {
    about: "a person answers a question on a full disk",
    async play(stage) {
      const { daemon } = stage;
      const runId = await asking(daemon, "an answer");
      await whileFull(stage, runId, await answer(daemon, runId));
      await goOn(daemon, runId);
      await ends(daemon, runId);
      await story(daemon, runId);
    },
  },
  "full: an answer with a key": {
    about: "the same with an idempotency key, which the daemon goes on with by itself",
    async play(stage) {
      const { daemon } = stage;
      await ask(daemon, "hello", HELLO);
      const runId = await asking(daemon, "an answer");
      const { id: requestId } = await question(daemon, runId);
      const expectedBoundary = await boundary(daemon, runId);
      const command = { runId, expectedBoundary, decision: { requestId, optionId: "approve" } };
      const calls = [["runs.continue", { command, retry: { idempotencyKey: "an answer" } }]];
      await whileFull(stage, runId, ...calls);
      await ends(daemon, runId);
      await daemon.call(...calls[0]);
      await story(daemon, runId);
    },
  },
  "full: a cancel": {
    about: "a run that waits is cancelled on a full disk",
    async play(stage) {
      const { daemon } = stage;
      const runId = await asking(daemon, "a cancel");
      await whileFull(stage, runId, ["runs.cancel", { runId, reason: "No longer needed." }]);
      await story(daemon, runId);
    },
  },
  "room for little: other stores": {
    about: "a draft, a note, grants and a phone's pairing are written with room for 0 to 4 more pages",
    env: everyFeature,
    async play(stage) {
      const { daemon, disk } = stage;
      const revisionOf = async (document) =>
        (await ask(daemon, "config.get", { flatSchema: false }))[document].revision;
      const writes = {
        "workflowDrafts.create": (name) => ({ workflowId: name, name }),
        "memory.add": (name) => ({ kind: "convention", text: `Tabs, ${name}.` }),
        "config.set": async (name) => ({
          document: "permissions",
          expectedRevision: await revisionOf("permissions"),
          text: JSON.stringify({ rules: [{ decision: "deny", tool: name }] }),
        }),
        "devices.pairBegin": (name) => ({ label: name, endpoint: String(daemon.url).replace(/\/$/, "") }),
      };
      for (const [method, paramsOf] of Object.entries(writes))
        await between(stage, async () => {
          for (let pages = 0; pages <= 4; pages++) {
            const params = await paramsOf(`little-room-${pages}`);
            disk.fill(pages);
            await daemon.call(method, params);
            // What it writes to its audit log comes after the answer.
            await pause(200);
            disk.free();
            await clearLocks(stage);
            await daemon.call(method, params);
          }
        });
    },
  },
  "full: a read": {
    about: "a person looks at a run that waits, for which the daemon locks its log",
    async play(stage) {
      const { daemon, disk } = stage;
      const runId = await asking(daemon, "a read");
      await between(stage, async () => {
        disk.fill();
        await daemon.call("inputs.list", {});
        disk.free();
        await daemon.call("runs.get", { runId }, { patienceMs: PATIENCE_MS });
        await serves(daemon, runId);
        await clearLocks(stage);
      });
      await rests(daemon, runId);
      await reads(daemon, runId);
      await daemon.call(...(await answer(daemon, runId)));
      await goOn(daemon, runId);
      await ends(daemon, runId);
      await story(daemon, runId);
    },
  },
  "full: an agent's turn": {
    about: "the disk is full when an agent's turn ends, and free again when a person resumes the run",
    turnMs: 9_000,
    play: (stage) => whileItWorks(stage, 11_000),
  },
  "full for a while": {
    about: "the disk is full while an agent works, longer than a lease lasts without being renewed, and then free",
    turnMs: 75_000,
    play: (stage) => whileItWorks(stage, 65_000),
  },
  "full: configuration": {
    about: "a configuration is written and applied, and a workflow published, on a full disk",
    async play(stage) {
      const { daemon } = stage;
      const expectedRevision = async () => (await ask(daemon, "config.get", { flatSchema: false })).config.revision;
      const patch = [{ path: "humanInput.mode", value: "auto" }];
      await whileFull(stage, undefined, [
        "config.set",
        { document: "config", expectedRevision: await expectedRevision(), patch },
      ]);
      const { generation } = await ask(daemon, "config.get", { flatSchema: false });
      const expectedGeneration = generation.activeGeneration;
      await whileFull(stage, undefined, [
        "config.apply",
        { expectedRevision: await expectedRevision(), expectedGeneration },
      ]);
      await daemon.call("config.get", { flatSchema: false });
    },
  },
  "full: a draft": {
    about: "a workflow is changed and published on a full disk",
    async play(stage) {
      const { daemon } = stage;
      const workflowId = "asking";
      const step = async (method, params) => (await daemon.must(method, { workflowId, ...params })).revision;
      const opened = await step("workflowDrafts.open", {});
      const ops = [{ op: "updateNode", graph: [], id: "ask", set: { question: "Sure?" } }];
      await whileFull(stage, undefined, ["workflowDrafts.apply", { workflowId, expectedRevision: opened, ops }]);
      // The change that the person gave up on was made when the lock was gone.
      const { revision } = await ask(daemon, "workflowDrafts.open", { workflowId });
      const review = await daemon.must("workflowDrafts.review", { workflowId, expectedRevision: revision });
      const publish = { workflowId, expectedRevision: revision, reviewToken: review.reviewToken };
      await whileFull(stage, undefined, ["workflowDrafts.publish", publish]);
      await daemon.call("workflows.get", { id: workflowId });
    },
  },
  "full: its own log": {
    about: "the daemon's log is a file on the same disk, and there is something to say when it is full",
    through: (workspace) => ["sh", "-c", 'exec "$@" 2>>"$0"', join(workspace, "../daemon.log")],
    async play(stage) {
      const { daemon, disk } = stage;
      const runId = await asking(daemon, "its own log");
      const log = join(stage.workspace, "../daemon.log");
      // Its next line needs a page of its own.
      appendFileSync(log, `${"-".repeat(disk.slack(log) - 1)}\n`);
      disk.fill();
      // It says that it cannot look for continuations.
      await pause(LOOKS_MS);
      // The TypeScript daemon serves nobody then. That it cannot write to its log is an uncaught exception, which
      // it writes to its log, for as long as the disk is full.
      const served = await daemon.call("runs.list", {}, { quiet: true, patienceMs: PATIENCE_MS });
      if (daemon.impl !== "node" && !served.ok) throw new Error("it serves nobody while its log is full");
      disk.free();
      await clearLocks(stage);
      await lookedAfter(stage);
      await reads(daemon, runId);
      await daemon.call(...(await answer(daemon, runId)));
      await ends(daemon, runId);
      await story(daemon, runId);
      const said = readFileSync(log, "utf8").split("\n");
      daemon.record(
        "the log",
        said.filter((line) => !/^-*$|uncaught exception/.test(line)),
      );
    },
  },
  "a torn line": {
    about: "a disk that is nearly full has room for the first bytes of a run's next event, and no more",
    async play(stage) {
      const { daemon, disk, workspace } = stage;
      const log = (runId) => join(workspace, ".orrery/runs", `${runId}.jsonl`);
      const isTorn = (runId) => !readFileSync(log(runId), "utf8").endsWith("\n");
      // The topic is in the log a few times over: let the log end just before a page does.
      const [short, longer] = [await asking(daemon, "x".repeat(10)), await asking(daemon, "x".repeat(11))];
      const [size, more] = [short, longer].map((runId) => statSync(log(runId)).size);
      let letters = 12;
      while ((size + (letters - 10) * (more - size)) % 4096 < 4096 - 80) letters++;
      for (let [pages, torn] = [1, false]; !torn; pages++) {
        if (pages > 8) throw new Error("no event was cut short");
        const runId = await asking(daemon, "x".repeat(letters));
        daemon.record("room in the log's last page", disk.slack(log(runId)) <= 120);
        await whileNearlyFull(stage, pages, runId, await answer(daemon, runId), () => {
          daemon.record("the log has a torn line", (torn = isTorn(runId)));
        });
        const lines = readFileSync(log(runId), "utf8").split("\n");
        daemon.record("lines that nobody can read", lines.filter((line) => line && !isJson(line)).length);
      }
    },
  },
  "read-only": {
    about: "the store's file system turns read-only, as after an error of its disk, and is mounted again",
    whole: true,
    async play({ daemon, disk }) {
      const runId = await asking(daemon, "read-only");
      const call = await answer(daemon, runId);
      const runs = ["runs.admit", { workflowId: "quick", vars: { topic: "x" } }];
      disk.readOnly();
      for (const [method, params] of [call, runs]) await daemon.call(method, params);
      await reads(daemon, runId);
      disk.writable();
      await reads(daemon, runId);
      const { runId: another } = (await daemon.call(...runs)).result;
      await ends(daemon, another);
      await story(daemon, another);
      await daemon.call(...call);
      await goOn(daemon, runId);
      await ends(daemon, runId);
      await story(daemon, runId);
    },
  },
  "a file it may not read": {
    about: "a daemon that is not root, and a run's log, state and question that belong to somebody else for a while",
    whole: true,
    through: () => asNobody,
    prepare: (workspace) => giveToNobody(join(workspace, "..")),
    async play({ daemon, workspace }) {
      const [runId, other] = [await asking(daemon, "a closed file"), await asking(daemon, "an open one")];
      const call = await answer(daemon, runId);
      for (const file of [`runs/${runId}.jsonl`, `state/${runId}.json`]) {
        const path = join(workspace, ".orrery", file);
        if (!existsSync(path)) {
          daemon.record(`${file} is not there`, null);
          continue;
        }
        chmodSync(path, 0o600);
        chownSync(path, 0, 0);
        await daemon.call(...call);
        await reads(daemon, runId);
        await story(daemon, other);
        chownSync(path, NOBODY, NOBODY);
        await reads(daemon, runId);
      }
      for (const id of [runId, other]) {
        await daemon.call(...(await answer(daemon, id)));
        await goOn(daemon, id);
        await ends(daemon, id);
        await story(daemon, id);
      }
    },
  },
  "few descriptors": {
    about: "clients hold as many sockets as the daemon may have files open, and let go of them",
    whole: true,
    async play({ daemon }) {
      const runId = await asking(daemon, "descriptors");
      const call = await answer(daemon, runId);
      const lift = limit(daemon.pid, "nofile", descriptors(daemon.pid) + 40);
      const sockets = [];
      for (let i = 0; i < 60; i++) sockets.push(connect(daemon.url.port, daemon.url.hostname).on("error", () => {}));
      await pause(1_000);
      await daemon.call(...call, { patienceMs: PATIENCE_MS });
      for (const socket of sockets) socket.destroy();
      await pause(1_500);
      await reads(daemon, runId);
      lift();
      await daemon.call(...call);
      await goOn(daemon, runId);
      await ends(daemon, runId);
      await story(daemon, runId);
    },
  },
  "no more processes": {
    about: "an agent cannot be started, because the account may have no more processes",
    whole: true,
    through: () => asNobody,
    prepare: (workspace) => giveToNobody(join(workspace, "..")),
    async play({ daemon }) {
      await reads(daemon);
      // Fewer than it has: other cases have processes of this account too, which come and go.
      const lift = limit(daemon.pid, "nproc", 1, asNobody);
      // Threads that found nothing to do for ten seconds end, and there can be no new ones.
      await pause(12_000);
      await reads(daemon);
      const runId = await start(daemon, "quick", { topic: "no process" });
      await ends(daemon, runId);
      await reads(daemon, runId);
      lift();
      const again = await start(daemon, "quick", { topic: "a process" });
      await ends(daemon, again);
      await story(daemon, again);
    },
  },
  "no agent program": {
    about: "the agent's program is gone when a run needs it, and there again",
    whole: true,
    prepare(workspace) {
      writeFileSync(join(workspace, "agent.sh"), `#!/bin/sh\nexec "${process.execPath}" "$@"\n`, { mode: 0o755 });
      configure(workspace, ({ agents }) => {
        for (const agent of agents) agent.command = join(workspace, "agent.sh");
      });
    },
    async play({ daemon, workspace }) {
      renameSync(join(workspace, "agent.sh"), join(workspace, "agent.away"));
      const runId = await start(daemon, "quick", { topic: "no program" });
      await ends(daemon, runId);
      await story(daemon, runId);
      renameSync(join(workspace, "agent.away"), join(workspace, "agent.sh"));
      const again = await start(daemon, "quick", { topic: "a program" });
      await ends(daemon, again);
      await story(daemon, again);
    },
  },
  "a small file limit": {
    about: "no file may grow past the size a run's log has, so that its next event is cut short",
    async play({ daemon, workspace }) {
      const runId = await asking(daemon, "a small limit");
      const call = await answer(daemon, runId);
      const log = join(workspace, ".orrery/runs", `${runId}.jsonl`);
      const lift = limit(daemon.pid, "fsize", readFileSync(log).length + 40);
      await daemon.call(...call);
      daemon.record("the log has a torn line", !readFileSync(log, "utf8").endsWith("\n"));
      await reads(daemon, runId);
      lift();
      await reads(daemon, runId);
      await daemon.call(...call);
      await goOn(daemon, runId);
      await ends(daemon, runId);
      await story(daemon, runId);
    },
  },
  "a deleted directory": {
    about: "somebody deletes directories of the store while the daemon serves",
    whole: true,
    forgets: true,
    play: (stage) => withoutDirectories(stage, "leases", "admission-retries", "artifacts", "runs"),
  },
  "a deleted key": {
    about: "somebody deletes what the daemon trusts: who may call it, and the key of its protected records",
    whole: true,
    ruined: true,
    play: (stage) => withoutDirectories(stage, "private-execution", "../auth"),
  },
  "the clock": {
    about: "the clock is set an hour forward and two hours back while a run waits and another one works",
    whole: true,
    needs: () => (Clock.library ? undefined : "faketime"),
    clock: true,
    turnMs: 3_000,
    async play({ daemon, clock, later }) {
      const waits = await asking(daemon, "the clock");
      const works = await start(daemon, "turn", { topic: "the clock" });
      await reaches(daemon, works, "step.completed", "agent.turn.started", "step.completed", "agent.turn.started");
      clock.move("+1h");
      // The turn ends in the new time, and before anything else is done.
      await pause(6_000);
      await reads(daemon, waits);
      await daemon.call("runs.cancel", { runId: waits });
      const next = await asking(daemon, "an hour later");
      clock.move("-1h");
      await reads(daemon, next);
      await daemon.call(...(await answer(daemon, next)));
      await ends(daemon, next);
      // Its lease ran out when the clock went forward, and by the new clock it is still held for an hour, by
      // this daemon itself. The next one sees that its holder is gone.
      await rests(daemon, works);
      const resume = ["runs.resume", { runId: works }];
      const { stepRunId } = (await daemon.call(...resume)).error.details;
      const review = ["runs.reviewEffect", { runId: works, stepRunId, decision: "run-again" }];
      await daemon.call(...review);
      later.push(review, resume);
      for (const runId of [waits, works, next]) await story(daemon, runId);
      clock.move("+0");
      const last = await asking(daemon, "as it was");
      await daemon.call(...(await answer(daemon, last)));
      await ends(daemon, last);
      await story(daemon, last);
    },
  },
};

export const isJson = (line) => {
  try {
    JSON.parse(line);
    return true;
  } catch {
    return false;
  }
};
