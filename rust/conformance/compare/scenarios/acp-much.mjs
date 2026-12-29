/**
 * Agents over ACP that say very much: thousands of messages at once, one of megabytes, errors without an end, and
 * hundreds of questions that wait side by side. A daemon must neither lose any of it nor stand still over it, for the
 * other runs and for whoever looks on, one of whom stops reading in the middle.
 */
import { asking, line, prepareAgents, step } from "../acp-agents.mjs";
import { wait } from "../agents.mjs";

export const about = "agents that say thousands of things at once, or one of megabytes, and somebody who stops reading";

const AGENTS = [
  ...["floods", "says-one-long-thing", "gives-much-back", "floods-its-errors", "breaks-off", "asks-for-much"],
  { id: "ends-on-go" },
];
/** More than a pipe holds, for an agent that does not read for a while. */
const LONG = `Read this. ${"Many wörds 👋. ".repeat(60_000)}`;
const READS_LATE = {
  id: "acp-long-prompt",
  name: "A long prompt",
  version: "1",
  ...line({ works: step("reads-late", { prompt: LONG }) }),
};

export const prepare = (workspace) => prepareAgents(workspace, [...AGENTS, "reads-late"], [READS_LATE]);

export async function run(daemon) {
  const { begin, story, talking } = asking(() => daemon);
  for (const agent of AGENTS.slice(1, -1)) await story(await begin(agent));
  await story(await begin("long-prompt"));

  // Another is at work and is asked about meanwhile. One reads along, and one stops reading before it begins.
  const other = await begin("ends-on-go");
  await talking(other, "ends-on-go");
  const [reads, stops] = [await daemon.socket("one that reads"), await daemon.socket("one that stops reading")];
  const runId = await begin("floods");
  const methods = ["event.appended"];
  await reads.request("all", "subscribe", { runId, since: 0, methods });
  await stops.request("all", "subscribe", { runId, since: 0, methods });
  stops.pause();
  await daemon.call("runs.get", { runId: other });
  await story(runId);
  await daemon.call("runs.cancel", { runId: other });
  await story(other);
  await wait(500);
  stops.resume();
  const ended = ({ params }) => params?.event?.type === "run.completed";
  for (const [name, socket] of Object.entries({ reads, stops })) {
    await socket.wait(ended, 30_000);
    socket.drain(`one that ${name} heard`);
    socket.close();
  }
  await daemon.call("runs.list", {});
}
