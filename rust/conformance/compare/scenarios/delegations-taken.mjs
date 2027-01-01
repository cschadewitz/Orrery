/**
 * The other end of `delegations`: work that a TypeScript daemon gives to the daemon that is compared, over SSH, with
 * the same made-up workflows and the same moments. And this daemon is killed, or ends, while the other waits for it.
 */
import { existsSync, readdirSync, readFileSync, rmSync } from "node:fs";
import { join } from "node:path";
import { configure as withAgents, wait } from "../agents.mjs";
import { everyFeature } from "../features.mjs";
import { SSHD } from "../ssh.mjs";
import { bothEnds, nameless, offers } from "./delegations.mjs";
import { enrollAt, neighbours, wayTo } from "./wire-remotes.mjs";

export const about = "work that another daemon gives this one over SSH, made up at random, cut off, killed and ended";
export const env = everyFeature;
export const programs = [SSHD];

export async function session({ start, workspace, record }) {
  const { seeds, busy, there, here } = offers(workspace);
  withAgents(workspace, there.agents, there.workflows);
  const near = await neighbours(workspace, ["giver"], {
    there: {
      workflows: here.workflows,
      config: async (near) => {
        near.ways.builder = await wayTo("builder", 0);
        return { agents: here.agents, remotes: [near.remote("builder", near.ways.builder.port, workspace)] };
      },
    },
  });
  try {
    await taking({ start, record, near, seeds, busy });
  } finally {
    await near.close();
  }
}

/**
 * Whether `giver` waits for nothing any more that its ended runs gave. It looks for that every five seconds (#2606)
 * and then tells the daemon that is compared, which numbers all it is told. Without waiting for it the next run would
 * be numbered before that or after it, by chance.
 */
function allSettled(giver) {
  const dir = join(giver.dir, ".orrery", "delegations");
  return (existsSync(dir) ? readdirSync(dir) : []).every((name) => {
    if (!name.endsWith(".json")) return true;
    try {
      return JSON.parse(readFileSync(join(dir, name), "utf8")).state === "settled";
    } catch {
      return false;
    }
  });
}

async function taking({ start, record, near, seeds, busy }) {
  const { giver } = near.daemons;
  const way = near.ways.builder;
  let daemon;
  /** Serves again, on another port: the way there leads to it. */
  const serve = async () => {
    daemon = await start();
    way.target = Number(daemon.url.port);
  };
  await serve();
  const ends = bothEnds({
    giver: nameless(giver),
    taker: (method, params) => daemon.call(method, params, { quiet: true }),
    record,
    settled: (until) => until("the last word on what was given", () => allSettled(giver)),
  });
  const { over, admit, ended, asked, answer, story } = ends;
  const url = new URL(giver.url);
  await enrollAt({ url, record: () => undefined }, { id: "builder", hostKeys: near.hostKeys }, giver.token);
  record("what enrolling asked", way.sent());

  // One at a time: of several it is a matter of speed which one asks this daemon first.
  await ends.play(seeds, 1);
  record("what was asked here", way.sent());
  await daemon.stop();
  await serve();
  await ends.cancelled();
  await ends.byOthers();
  await ends.odd();
  await ends.cutOff(way);

  // This daemon is killed, or ends, while a question of its waits at the other one, which finds it again within
  // a second or two.
  for (const signal of ["SIGKILL", "SIGTERM"]) {
    const waits = await admit("give-asks");
    const question = await asked(waits);
    await daemon.stop(signal);
    await wait(1_500);
    await serve();
    await wait(2_500);
    await answer(question, "yes");
    await ended(waits);
    await story(`${signal} at a question`, waits);
  }
  // The same while an agent of its works. Somebody here has the step done once more.
  const works = await admit("give-works");
  const runId = await ends.working(works);
  await daemon.stop("SIGKILL");
  // The other end looks every second: a daemon that is back sooner was never away for it.
  await wait(1_500);
  await serve();
  await wait(2_500);
  await daemon.call("runs.recovery", { runId });
  const { steps } = await over("runs.get", { runId });
  const stepRunId = steps.find(({ nodeId }) => nodeId === "work").id;
  await daemon.call("runs.reviewEffect", { runId, stepRunId, decision: "run-again" });
  rmSync(busy);
  void daemon.call("runs.resume", { runId }, { quiet: true }).catch(() => undefined);
  for (let i = 0; i < 1_200 && !existsSync(busy); i++) await wait(50);
  rmSync(busy, { force: true });
  await ended(works);
  await story("SIGKILL at work", works);

  await daemon.stop();
}
