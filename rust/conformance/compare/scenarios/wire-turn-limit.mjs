/**
 * The limit on the agent turns of a one-off run (#2443). The TypeScript program leaves each run at a gate before
 * its first turn; the daemon takes the turns, counts them, asks at the limit and does as a person says.
 */
import { execFileSync } from "node:child_process";
import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { everyFeature } from "../features.mjs";
import { homeEnv, inOrder } from "../workspace.mjs";
import { graph, line, stage } from "./runs-nodes.mjs";
import { credentialsOf, HELLO } from "./wire-auth.mjs";

export const about =
  "one-off runs at the limit of their agent turns: gone on with, stopped, over a restart and a retry";
export const env = everyFeature;

const PROGRAM = fileURLToPath(new URL("../one-off-runs.mjs", import.meta.url));
const end = { type: "end" };
/** A step that has its agent write one `kind`, in one turn and `maxFollowUps` more. */
const writes = (kind, maxFollowUps = 0) => ({
  type: "agent",
  agent: { role: "builder" },
  prompt: `Write the ${kind}`,
  produces: [{ kind, path: `.orrery/limits/${kind}.md` }],
  completion: { maxFollowUps },
});
/** The gate at which the TypeScript program leaves a run, then `steps`. */
const begun = (steps, edges) =>
  graph({ begin: { type: "gate", question: "Begin?", options: ["yes", "no"] }, ...steps, end }, edges);
const note = writes("note");
const twice = begun({ first: note, second: note });
const child = begun({ first: note, below: { type: "subworkflow", workflow: "one-note" }, last: note });
const branch = { graph: graph({ work: note, end }) };
const both = begun({
  first: note,
  both: { type: "parallel", concurrency: 1, branches: { a: branch, b: branch } },
});

/** Each run: what it does, how many turns it may take, and what a person says each time that it asks. */
const RUNS = {
  "goes-on": { graph: twice, max: 1, says: ["continue"] },
  "is-stopped": { graph: twice, max: 1, says: ["stop"] },
  "has-enough": { graph: twice, max: 2, says: [] },
  "is-cancelled": { graph: twice, max: 1, says: [], cancel: true },
  // The daemon stops while the question is open.
  "goes-on-later": { graph: twice, max: 1, says: ["continue"], restart: true },
  "is-stopped-later": { graph: twice, max: 1, says: ["stop"], restart: true },
  // A step that is stopped between two of its own prompts starts over.
  "follows-up": { graph: begun({ late: writes("late", 1) }), max: 1, says: ["continue"] },
  "follows-up-no-more": { graph: begun({ late: writes("later", 1) }), max: 1, says: ["stop"] },
  // A run below another one counts with it.
  "has-a-child": { graph: child, max: 1, says: ["continue", "continue"] },
  "has-a-stopped-child": { graph: child, max: 1, says: ["stop"] },
  // Both branches ask at the same limit: two answers add its turns once.
  "asks-twice": { graph: both, max: 1, says: ["continue", "continue"], together: true },
  "stops-both": { graph: both, max: 1, says: ["stop"] },
  // It has no end but the one that a person makes.
  "goes-round": {
    graph: begun({ work: note }, [{ from: "work", to: "work", when: "true" }]),
    max: 2,
    says: ["continue", "continue", "stop"],
  },
  // What is tried again goes on with the count of the run that failed.
  "is-recovered": { graph: begun({ first: note, falls: writes("falls") }), max: 2, says: [], recover: ["continue"] },
};
const PLAYBOOK = {
  kinds: {
    note: [{ data: { title: "Note" }, body: "Written." }],
    late: [{ skip: true }, { data: { title: "Late" }, body: "Written at last." }],
    later: [{ skip: true }],
    falls: [{ skip: true }, { data: { title: "Falls" }, body: "Written when tried again." }],
  },
};

export function prepare(workspace, home) {
  stage(workspace, { workflows: [line("one-note", { work: note, end })], playbook: PLAYBOOK });
  const tasks = Object.entries(RUNS).map(([name, { graph, max }]) => [name, { graph, max, until: "paused" }]);
  writeFileSync(join(home, "tasks.json"), JSON.stringify(Object.fromEntries(tasks)));
}

export async function session({ start, record, workspace, home }) {
  const said = execFileSync(process.execPath, [PROGRAM, workspace, join(home, "tasks.json")], {
    env: { PATH: process.env.PATH, LANG: "C.UTF-8", ...homeEnv(home), ...everyFeature },
    stdio: ["ignore", "pipe", "inherit"],
    encoding: "utf8",
  });
  const { runs } = JSON.parse(said.trim().split("\n").at(-1));
  record("the runs", runs);
  let daemon = await start();
  await daemon.call("hello", HELLO);
  // Only the person who had them started may have one tried again.
  const { token } = await credentialsOf(daemon, everyFeature).issue("dana", { preset: "owner" });

  const answered = new Set();
  /** The next question of `runId` or of a run below it, once there are `count`. */
  const asked = async (runId, count = 1) => {
    const { result: about } = await daemon.call("runs.list", {}, { quiet: true });
    const below = (id) => [id, ...about.runs.filter((run) => run.parentRunId === id).flatMap((run) => below(run.id))];
    const open = ({ inputs }) =>
      inputs.filter((input) => !answered.has(input.id) && below(runId).includes(input.runId));
    const { result } = await daemon.until("inputs.list", {}, (all) => open(all).length >= count);
    return open(result)[0];
  };
  const say = async ({ id: requestId }, optionId) => {
    answered.add(requestId);
    await daemon.call("inputs.answer", { requestId, optionId });
  };
  const ends = async (runId) => {
    await daemon.until("runs.get", { runId }, ({ run }) => ["succeeded", "failed", "cancelled"].includes(run.status));
    const { result } = await daemon.call("runs.events", { runId, limit: 500 }, { quiet: true });
    record("its events", inOrder(result.events));
  };

  for (const [name, { says, together, restart, cancel, recover }] of Object.entries(RUNS)) {
    const { runId } = runs[name];
    record("the run", name);
    await daemon.call("runs.get", { runId });
    await say(await asked(runId), "yes");
    for (const [at, optionId] of says.entries()) {
      const question = await asked(runId, together ? says.length - at : 1);
      if (restart) {
        await daemon.stop();
        daemon = await start();
      }
      await say(question, optionId);
    }
    if (cancel) {
      await asked(runId);
      await daemon.call("runs.cancel", { runId });
    }
    await ends(runId);
    if (!recover) continue;
    const { result: failed } = await daemon.call("runs.get", { runId }, { quiet: true });
    const step = Object.values(failed.steps).find(({ nodeId }) => nodeId === "falls");
    await daemon.call("runs.reviewEffect", { runId, stepRunId: step.id, decision: "run-again" });
    const { result: next } = await daemon.call("runs.recover", { runId, idempotencyKey: name }, { as: token });
    for (const optionId of recover) await say(await asked(next.runId), optionId);
    await ends(next.runId);
  }
  await daemon.call("runs.list", {});
  await daemon.stop();
}
