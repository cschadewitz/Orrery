/**
 * Agents that the end of their input does not end, when their daemon stops: at a turn, between two turns of a run
 * that keeps its session, and before they have answered at all. A daemon that is told to stop takes them all with it
 * (#2656). One that is killed outright leaves them, as it always did.
 */
import { existsSync, readdirSync, readFileSync, rmSync } from "node:fs";
import { join } from "node:path";
import { asking, line, prepareAgents, step } from "../acp-agents.mjs";
import { alive, wait } from "../agents.mjs";
import { needsPosix } from "../systems.mjs";

export const about = "agents that go on when their input ends, and what a daemon that stops does with them";

const AGENTS = [
  "stays-until-told",
  "stays-for-good",
  { id: "kept", does: "stays-between-turns", sessionMode: "per-run" },
  { id: "beside-it", does: "stays-until-told" },
  "stays-unanswering",
  { id: "left-behind", does: "stays-for-good" },
];
/** One session rests here while the next step works. */
const RESTS = { id: "acp-rests", name: "rests", version: "1" };

export function prepare(workspace) {
  needsPosix("a daemon that is told to stop there is ended, and its job ends its agents");
  prepareAgents(workspace, AGENTS, [{ ...RESTS, ...line({ first: step("kept"), works: step("beside-it") }) }]);
}

export async function session({ start, workspace, record }) {
  let daemon = await start();
  const { begin, talking } = asking(() => daemon);
  const logs = join(workspace, "acp");
  const pidOf = (id) => Number(readFileSync(join(logs, `${id}.jsonl.pid`), "utf8"));
  const left = () => readdirSync(logs).flatMap((name) => /^(.*)\.jsonl\.pid$/.exec(name)?.[1] ?? []);
  const living = () => left().filter((id) => alive(pidOf(id)));
  try {
    const runs = [];
    for (const id of ["stays-until-told", "stays-for-good"]) {
      runs.push(await begin(id));
      await talking(runs.at(-1), id);
    }
    runs.push(await begin("rests"));
    await talking(runs.at(-1), "beside-it");
    runs.push(await begin("stays-unanswering"));
    const heard = join(logs, "stays-unanswering.jsonl");
    while (!(existsSync(heard) && readFileSync(heard, "utf8").includes('"session/new"'))) await wait(50);
    record("agents of the daemon", living());

    await daemon.stop();
    // The last of them are killed as it exits.
    for (let tries = 0; living().length > 0 && tries < 20; tries++) await wait(50);
    record("agents that outlived it", living());

    daemon = await start();
    for (const runId of runs) {
      await daemon.call("runs.events", { runId });
      await daemon.call("runs.recovery", { runId });
    }

    await talking(await begin("left-behind"), "left-behind");
    await daemon.stop("SIGKILL");
    await wait(1_000);
    record("agents that outlived one that was killed", living());
  } finally {
    for (const id of left()) {
      if (alive(pidOf(id))) process.kill(pidOf(id), "SIGKILL");
      rmSync(join(logs, `${id}.jsonl.pid`));
    }
  }
}
