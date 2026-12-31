/**
 * An experiment whose daemon ended after any of its steps. The TypeScript daemon plays one to its end, and its journal
 * and the logs of its runs are then cut where a kill would have left them: after each event, between a trial that is
 * written down and its run, in the middle of a line. The daemon under comparison goes on from each such store.
 */
import { chmodSync, cpSync, readdirSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { join, relative } from "node:path";
import { everyFeature } from "../features.mjs";
import { credentialsOf } from "./wire-auth.mjs";
import { at, evalsOf, judge, withSuites } from "./wire-evals.mjs";

export const about =
  "an experiment that goes on after its daemon ended at any of its steps, and with a damaged journal";
export const env = everyFeature;
export const inFiles = "it cuts the logs of runs";
/**
 * On Windows the TypeScript daemon cannot write to an experiment's journal any more once its last line was cut
 * off, and the experiment stands still (rust/DIFFERENCES.md).
 */
const MENDS_LINES = process.platform !== "win32";

const cut = {
  ...{ target: { workflow: "evals-note" }, workspace: "shared", repeats: 1 },
  cases: [at("good"), at("nothing")],
  graders: [
    { id: "ended", type: "outcome" },
    { id: "judged", ...judge },
  ],
};
export const prepare = (workspace) => withSuites(workspace, { cut });

/** A store that is not its owner's alone is refused, and `cpSync` gives a directory the mode of a new one. */
function copy(from, to) {
  cpSync(from, to, { recursive: true, verbatimSymlinks: true });
  for (const entry of readdirSync(from, { recursive: true, withFileTypes: true })) {
    if (!entry.isDirectory()) continue;
    const path = join(entry.parentPath, entry.name);
    chmodSync(join(to, relative(from, path)), statSync(path).mode);
  }
}

const linesOf = (file) => readFileSync(file, "utf8").split("\n").filter(Boolean);
const written = (lines) => lines.map((line) => `${line}\n`).join("");
const typeOf = (line) => {
  try {
    return JSON.parse(line).type;
  } catch {
    return "no event";
  }
};

export async function session({ workspace, start, record }) {
  const store = join(workspace, ".orrery");
  const kept = join(workspace, "kept-store");
  let daemon = await start({ by: "node" });
  const { token } = await credentialsOf(daemon, env).issue("ada", { preset: "owner" });
  let ada = evalsOf(daemon, token);
  const { id, sent } = await ada.begin("cut");
  await ada.over(id);
  await ada.call("regrade", { experimentId: id, trials: [{ trialId: "good.baseline.1", round: 1 }] });
  await ada.until(id, ({ experiment }) => !experiment.regrading);
  await daemon.stop("SIGTERM");
  copy(store, kept);

  const journal = join(store, "evals", `${id}.jsonl`);
  const events = linesOf(journal);
  const runs = events.map((line) => JSON.parse(line).runId);
  const logOf = (runId) => join(store, "runs", `${runId}.jsonl`);
  const inputsOf = (runId) => join(store, "private-execution", `${runId}.inputs.json`);

  /** Go on from the kept store with `lines` as its journal, once `edit` has done the rest. */
  const goOn = async (what, lines, { edit, ends = true, more } = {}) => {
    rmSync(store, { recursive: true });
    copy(kept, store);
    writeFileSync(journal, typeof lines === "string" ? lines : written(lines));
    const named = typeof lines === "string" ? lines : lines.join("\n");
    for (const runId of runs.filter((one) => one && !named.includes(one)))
      for (const file of [logOf(runId), inputsOf(runId)]) rmSync(file, { force: true });
    edit?.();
    record("an experiment is left", what);
    daemon = await start();
    ada = evalsOf(daemon, token);
    if (ends) await ada.over(id);
    const trials = await ada.story(id);
    await more?.();
    for (const { runId } of trials.filter((trial) => trial.runId)) {
      await daemon.call("runs.get", { runId });
      await daemon.call("runs.events", { runId, limit: 500 });
    }
    await daemon.stop("SIGTERM");
    record(
      "its journal",
      linesOf(journal).map((line) => (typeOf(line) === "no event" ? line : JSON.parse(line))),
    );
  };

  // After each event of the journal. A trial that had started has its whole run, or none, or only what it was given.
  for (const [last, line] of events.entries()) {
    const lines = events.slice(0, last + 1);
    const what = `after ${last}, ${typeOf(line)}`;
    await goOn(what, lines);
    const runId = runs[last];
    if (!runId) continue;
    await goOn(`${what}, without its run`, lines, {
      edit: () => [logOf(runId), inputsOf(runId)].forEach((file) => rmSync(file)),
    });
    await goOn(`${what}, with what its run was given`, lines, { edit: () => rmSync(logOf(runId)) });
  }

  // After each event of a trial's run.
  const started = events.findIndex((line) => typeOf(line) === "trial.started");
  const runId = runs[started];
  const log = linesOf(join(kept, "runs", `${runId}.jsonl`));
  for (let last = 0; last < log.length - 1; last++)
    await goOn(`its run after ${last}, ${typeOf(log[last])}`, events.slice(0, started + 1), {
      edit: () => writeFileSync(logOf(runId), written(log.slice(0, last + 1))),
    });

  // In the middle of a line, and once a person had stopped it.
  // Always at the same place: how long a line is depends on how long its trial took.
  const half = (line) => line.slice(0, line.indexOf('"type"') + 12);
  const finished = events.findIndex((line) => typeOf(line) === "trial.finished");
  for (const last of MENDS_LINES ? [started, finished, finished + 1] : [])
    await goOn(
      `in the middle of ${last}, ${typeOf(events[last])}`,
      written(events.slice(0, last)) + half(events[last]),
    );
  const created = JSON.parse(events[0]);
  const { actor, ...head } = created;
  const stopping = (seq) =>
    JSON.stringify({
      ...{ v: head.v, experimentId: id, seq, at: JSON.parse(events[seq - 1]).at, type: "experiment.cancelling", actor },
    });
  for (const last of [0, started, finished, finished + 1])
    await goOn(`stopped after ${last}, ${typeOf(events[last])}`, [...events.slice(0, last + 1), stopping(last + 1)]);
  await goOn("stopped while its agent worked", [...events.slice(0, started + 1), stopping(started + 1)], {
    edit: () =>
      writeFileSync(
        logOf(runId),
        written(
          log.slice(
            0,
            log.findIndex((line) => typeOf(line) === "agent.update"),
          ),
        ),
      ),
  });

  // Damaged: nothing goes on, and nobody may start it again.
  const other = `${id.slice(0, -1)}${id.endsWith("0") ? 1 : 0}`;
  const unnamed = JSON.stringify({ ...created, pins: { ...created.pins, workflows: {} } });
  const damaged = {
    ...(MENDS_LINES && { "only half of its first line": half(events[0]) }),
    "an empty journal": "",
    "a line that is missing": [...events.slice(0, 2), ...events.slice(3)],
    "a line that is there twice": [...events.slice(0, 3), ...events.slice(2)],
    "a line that is no event": [...events.slice(0, 2), "{}", ...events.slice(2)],
    "a line of zeros": `${written(events.slice(0, 2))}${"\0".repeat(64)}\n`,
    "half a line with more behind it": [...events.slice(0, 2), half(events[2]), events[3]],
    "a record that names no workflow": [unnamed],
    "a record that names no workflow, of one that has ended": [unnamed, ...events.slice(1)],
    "another experiment's line": [events[0], events[1].replace(id, other)],
  };
  for (const [what, lines] of Object.entries(damaged))
    await goOn(what, lines, {
      ends: false,
      more: async () => {
        await ada.call("experiments.list");
        await ada.call("cancel", { experimentId: id });
        await ada.call("regrade", { experimentId: id, trials: [{ trialId: "good.baseline.1", round: 1 }] });
        await ada.call("start", sent);
      },
    });
  rmSync(kept, { recursive: true });
}
