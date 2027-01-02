/**
 * The list of commands that an agent sends as it opens a session, with a scripted agent that sends it at a known moment.
 * A real one sends it while the step begins to listen, so whether a run's log has it is left to chance (`onlyOpenings`
 * in ../asides.mjs). Here nothing is: one that comes in time is in the log of both daemons, at the place where that one
 * is, and one that comes too early is in neither. A comparison excuses a real agent's list only after this one.
 */
import { openingsIn } from "../asides.mjs";
import { asking, prepareAgents } from "../acp-agents.mjs";

export const about = "the list of commands of a session that opens, before a step listens to it and as soon as it does";

const IN_TIME = "lists-in-time";
const EARLY = ["lists-before", "lists-behind", "lists-for-another"];

export const prepare = (workspace) => prepareAgents(workspace, [IN_TIME, ...EARLY]);

export async function run(daemon) {
  const { begin, story } = asking(() => daemon);
  for (const id of [IN_TIME, ...EARLY]) {
    const runId = await begin(id);
    await story(runId);
    // What neither daemon hears is no difference, and would prove nothing.
    const { run } = await daemon.must("runs.get", { runId });
    if (run.status !== "succeeded") throw new Error(`the run of ${id} is ${run.status}, not succeeded`);
    const { events } = await daemon.must("runs.events", { runId });
    const lists = events.filter(
      ({ type, payload }) => type === "agent.update" && payload.update.kind === "available_commands_update",
    );
    const sent = id === IN_TIME ? 1 : 0;
    // One anywhere else in the log counts too, whichever session it is of.
    if (lists.length !== sent) throw new Error(`the log of ${id} has ${lists.length} lists of commands, not ${sent}`);
    const heard = openingsIn(events).length;
    if (heard !== sent) throw new Error(`the log of ${id} has ${heard} lists of commands where it opened, not ${sent}`);
  }
}
