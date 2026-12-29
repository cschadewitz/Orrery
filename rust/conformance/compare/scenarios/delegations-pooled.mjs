/**
 * Steps that go to whichever daemon of a pool has room: which one is taken, who waits for a turn and what is said of
 * it, one that is not enrolled or cannot be reached, and a step that goes back to the daemon it was with, after a
 * failure and after this daemon was killed, even when nothing new is given to that one. The daemons of the pool are
 * the TypeScript one both times.
 */
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { configure as withAgents } from "../agents.mjs";
import { everyFeature } from "../features.mjs";
import { SSHD } from "../ssh.mjs";
import { YES_OR_NO, bothEnds, gate, nameless } from "./delegations.mjs";
import { line } from "./runs-nodes.mjs";
import { configured, endOf, enrollAt, neighbours } from "./wire-remotes.mjs";

export const about =
  "work given to a pool of daemons over SSH: turns, members out of reach, going back to the same one";
export const env = everyFeature;
export const programs = [SSHD];

const MEMBERS = ["builder", "spare"];
const POOL = { id: "both", name: "Either of them", remotes: MEMBERS };

const THERE = [
  line("there-asks", { ask: gate("Ship it?", YES_OR_NO), done: { type: "end" } }),
  line("there-fails", { done: { type: "end", outcome: "failure", message: "Not good enough." } }),
];
const agents = [
  { id: "asks", workflow: "there-asks" },
  { id: "fails", workflow: "there-fails" },
  { id: "unknown", workflow: "there-is-none" },
].map((one) => ({ ...one, type: "orrery-daemon", pool: POOL.id }));
const HERE = agents.map(({ id }) =>
  line(`give-${id}`, {
    give: { type: "agent", agent: { id }, prompt: "Go on.", completion: { maxFollowUps: 0, maxAttempts: 2 } },
    done: { type: "end" },
  }),
);

export async function session({ start, workspace, record }) {
  const near = await neighbours(workspace, MEMBERS, {
    // One run at a time each: the third step waits for its turn.
    there: { workflows: THERE, config: { limits: { maxAgentSessions: 1 } } },
  });
  try {
    withAgents(workspace, agents, HERE);
    configured(workspace, { remotes: near.remotes, pools: [POOL] });
    await pooled({ start, workspace, record, near });
  } finally {
    await near.close();
  }
}

/** Asks the daemon that has the run, and all of them for the list of runs. */
function membersOf({ daemons }) {
  const asks = MEMBERS.map((name) => nameless(daemons[name], `/${name}`));
  const has = new Map();
  return async (method, params) => {
    if (method !== "runs.list") return has.get(params.runId)(method, params);
    const runs = [];
    for (const ask of asks)
      for (const run of (await ask(method, params)).result.runs) {
        has.set(run.id, ask);
        runs.push(run);
      }
    return { result: { runs } };
  };
}

async function pooled({ start, workspace, record, near }) {
  const { builder, spare } = near.ways;
  let daemon = await start();
  const giver = (method, params) => daemon.call(method, params, { quiet: true });
  const ends = bothEnds({ giver, taker: membersOf(near), record });
  const { admit, ended, asked, answer, story } = ends;
  const enroll = (id) => enrollAt(daemon, { id, hostKeys: near.hostKeys }, daemon.token);
  const queued = (runId) =>
    ends.until("its place in the queue", async () =>
      (await ends.eventsOf(ends.quiet, runId)).some(({ payload }) => payload.on === "agent-slot"),
    );
  const pools = async (what) => {
    const { pools, sessionSlots } = await ends.quiet("agents.list", {});
    record(`the pools ${what}`, { pools, sessionSlots });
  };
  const whole = async (what, id) => {
    const runId = await admit(`give-${id}`);
    await ends.seeThrough(runId);
    await story(what, runId);
  };

  await pools("before anybody is enrolled");
  await whole("nobody enrolled", "asks");
  // Only the second of them: it is not the first that the pool names.
  await enroll("spare");
  await whole("one enrolled", "asks");
  await enroll("builder");
  await whole("both enrolled", "asks");
  await whole("a failure there", "fails");
  await whole("a workflow nobody has", "unknown");
  await pools("at rest");

  // Four at once: two have their turn, the others wait and go where one comes free.
  const four = [];
  for (let i = 0; i < 4; i++) {
    four.push(await admit("give-asks"));
    await (i < 2 ? asked : queued)(four[i]);
  }
  await pools("with two at work");
  await answer(await asked(four[1]), "yes");
  await asked(four[2]);
  await answer(await asked(four[0]), "no");
  await asked(four[3]);
  for (const runId of [four[2], four[3]]) {
    await answer(await asked(runId), "yes");
    await ended(runId);
  }
  for (const [i, runId] of four.entries()) await story(`one of four, ${i + 1}`, runId);
  record("what was asked", { builder: builder.sent(), spare: spare.sent() });

  // The one that would be taken is out of reach.
  await builder.offline();
  await whole("the first out of reach", "asks");
  await builder.online();

  // A step goes back to where it was: this daemon is killed, and nothing new is given to that member any more.
  const bound = await admit("give-asks");
  const before = await asked(bound);
  await daemon.stop("SIGKILL");
  const config = join(workspace, "orrery.config.yaml");
  const drained = { ...POOL, draining: ["builder"] };
  writeFileSync(config, readFileSync(config, "utf8").replace(JSON.stringify([POOL]), JSON.stringify([drained])));
  daemon = await start();
  await pools("with one draining");
  await whole("while the first drains", "asks");
  const { steps } = await ends.quiet("runs.get", { runId: bound });
  const stepRunId = steps.find(({ nodeId }) => nodeId === "give").id;
  await daemon.call("runs.reviewEffect", { runId: bound, stepRunId, decision: "run-again" });
  void daemon.call("runs.resume", { runId: bound }, { quiet: true }).catch(() => undefined);
  await answer(await asked(bound, new Set([before.id])), "yes");
  await ended(bound);
  await story("back to the one that drains", bound);

  for (const name of MEMBERS) record(`what the ${name} issued`, near.issued(name));
  await daemon.stop();
  endOf(workspace, record);
}
