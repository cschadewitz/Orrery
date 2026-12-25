/**
 * Every moment a daemon can die in while its coordinator works. One daemon leaves the journal of a long conversation;
 * the other finds a copy of it for each of its lines, cut off there, or in the middle of the next.
 * It settles them all at its start, and then a person decides what is open and goes on with each.
 *
 * Each of the two takes every second line, and with `COORDINATOR_CUTS=all` every line.
 */
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { heard, person, prepareCoordinator, quiet, starts, still, talk, withoutExtras } from "../coordinating.mjs";
import { everyFeature } from "../features.mjs";

export const about = "a coordinator's journal cut off at every line, which the other daemon goes on with";
export const env = everyFeature;

const EVERY = process.env.COORDINATOR_CUTS === "all" ? 1 : 2;

export const prepare = (workspace, home) => prepareCoordinator(workspace, home, { maxLiveSessions: 16 });

const SPEC = JSON.parse(
  readFileSync(new URL("../../../../packages/protocol/fixtures/agent-ui-v1/valid/minimal.json", import.meta.url)),
);

/** A conversation with everything a journal may hold. Returns the run that its thread still watches. */
async function story({ daemon, home, transcript }, threadId, round) {
  const { call, must, until } = daemon();
  const { script, settled, play, use, decide } = talk({ daemon, home, threadId, transcript });
  /** A run that waits for an answer. */
  const begun = async (slug) => {
    const { runId } = await must("runs.start", { workflowId: "compare", vars: { topic: { slug, title: slug } } });
    await until("inputs.list", { runId }, ({ inputs }) => inputs.length > 0);
    return runId;
  };

  await play("hello");
  await use("list_runs", { workflowId: "ai-sdlc", limit: 1 });
  await use("nothing_like_it");
  await use("start_workflow", await starts(daemon(), `no-${round}`));
  await decide("deny");
  await use("start_workflow", await starts(daemon(), `yes-${round}`));
  await decide("approve");
  await still(daemon());

  const allowed = await begun(`allowed-${round}`);
  const mandate = { tools: ["cancel_run"], runs: [allowed], maxActions: 2, expiresInMinutes: 5 };
  await use("request_mandate", { summary: "End it.", ...mandate });
  await decide("approve");
  await use("cancel_run", { runId: allowed, reason: "Not needed." });
  await until("runs.get", { runId: allowed }, ({ run }) => run.status === "cancelled");

  await use("propose_ui_view", { spec: SPEC });
  await decide("approve");
  const { views } = await must("ui.views.list", {});
  await use("propose_ui_view", { viewId: views[0].id, expectedRevision: 1, spec: { ...SPEC, title: "Shorter" } });

  // A watch whose run ends while the agent is busy, so that a later turn answers it.
  const watched = await begun(`watched-${round}`);
  await use("watch_run", { runId: watched, until: ["finished"] });
  script("slow");
  const { turnId } = await must("coordinator.send", { threadId, text: "Take your time." });
  await must("runs.cancel", { runId: watched });
  await until("coordinator.threads.get", { threadId }, ({ thread }) => thread.watches?.every(({ endedAt }) => endedAt));
  withoutExtras(transcript.at(-1).value.result);
  script("hello");
  await call("coordinator.cancelTurn", { threadId, turnId });
  await settled((now) => quiet(now) && now.thread.turns.some(({ cause }) => cause === "watch"));

  await use("notify_user", { title: "Done", body: "It has ended." });
  const left = await begun(`left-${round}`);
  await use("watch_run", { runId: left, until: ["finished"] });
  await call("coordinator.threads.close", { threadId, reason: "done" });
  withoutExtras(transcript.at(-1).value.body.result);
  return left;
}

/** The ids that a journal gives out itself. Each copy has its own, told apart in the first six of their random letters. */
const OWN = /\b((?:act|call|cev|fire|mnd|sess|thr|turn|wch)_[0-9A-Z]{10})[0-9A-Z]{6}/g;

/** Whether both daemons go on after half a line: on Windows the TypeScript one refuses to (rust/DIFFERENCES.md). */
const MENDS = process.platform !== "win32";

/** Copies of the journal of `threadId`, each cut off `EVERY` lines later. Returns their threads. */
function cutOff(workspace, threadId, first) {
  const at = (id) => join(workspace, ".orrery", "coordinator", `${id}.jsonl`);
  const lines = readFileSync(at(threadId), "utf8").split("\n").filter(Boolean);
  const cuts = lines.map((_, i) => i).filter((i) => i % EVERY === first % EVERY);
  return cuts.map((i) => {
    const own = (text) => text.replace(OWN, `$1${String(i).padStart(6, "0")}`);
    const next = i % 4 < 2 || !MENDS ? "" : (lines[i + 1] ?? "").slice(0, 60);
    writeFileSync(at(own(threadId)), own(`${lines.slice(0, i + 1).join("\n")}\n${next}`), { mode: 0o600 });
    return own(threadId);
  });
}

/** The number of the thread whose watch a prompt names. */
const WATCH = /wch_[0-9A-Z]{10}(\d{6})/;
/**
 * Once a thread has heard of every run that its watches are about, but `left`. A watch that a daemon died over between
 * what it fired and its end stays armed.
 */
const caughtUp = (left) => (now) =>
  quiet(now) &&
  (now.thread.watches ?? []).every(
    ({ runId, state, fireCount }) => runId === left || state !== "armed" || fireCount > 0,
  );
/** So many threads go on at once. */
const SIDE_BY_SIDE = 8;

export async function session(opened) {
  const { workspace, home, record, transcript } = opened;
  const start = await person(opened);
  let current;
  const daemon = () => current;
  let round = 0;
  for (const [writer, reader] of [
    ["node", undefined],
    [undefined, "node"],
  ]) {
    current = await start({ by: writer });
    const { thread } = await current.must("coordinator.threads.open", { title: `Round ${++round}` });
    const left = await story({ daemon, home, transcript }, thread.id, round);
    await current.stop();

    const threads = cutOff(workspace, thread.id, round).map((threadId, i) => ({
      threadId,
      number: i,
      ...talk({ daemon, home, threadId, transcript }),
    }));
    heard(home);
    writeFileSync(join(home, "script"), "hello");
    current = await start({ by: reader });
    for (const { settled } of threads) await settled(caughtUp(left));
    // Several threads wake at once, each with a watch of its own number.
    record("what the agent was told of watches", heard(home, WATCH));

    // What was settled stays so when that daemon dies too.
    await current.stop("SIGKILL");
    current = await start({ by: reader });
    for (let i = 0; i < threads.length; i += SIDE_BY_SIDE) {
      const some = threads.slice(i, i + SIDE_BY_SIDE);
      for (const { threadId, number, decide } of some) {
        const { actions } = await current.must("coordinator.actions.list", { threadId, status: ["proposed"] });
        if (actions.length > 0) await decide(number % 3 === 0 ? "deny" : "approve");
        await still(current);
      }
      for (const { threadId, number } of some)
        await current.call("coordinator.send", { threadId, text: `Go on, number ${number}.` });
      for (const { settled } of some) await settled();
      record(`what the agent was told from number ${i} on`, heard(home, /Go on, number (\d+)\./));
    }
    await current.must("runs.cancel", { runId: left });
    for (const { settled } of threads) await settled(caughtUp());
    record("what the agent was told of the end of a run", heard(home, WATCH));
    await current.stop();
  }
}
