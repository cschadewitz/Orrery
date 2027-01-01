/** Agents over ACP that cannot be started, or that get the start of a session wrong. */
import { join } from "node:path";
import { asking, prepareAgents } from "../acp-agents.mjs";

export const about =
  "agents that are not there, die, refuse, want a sign-in or answer nonsense at the start of a session";

const PLAYED = [
  ...["exits", "ends", "refuses", "refuses-oddly", "is-old", "is-newer", "says-nonsense", "says-null"],
  ...["has-wrong-types", "wants-sign-in", "wants-sign-in-with-data", "gives-null", "gives-an-empty-session"],
  "gives-bad-options",
];
const MISSING = ["is-not-there", "is-not-on-the-path", "is-not-a-program"];

export const prepare = (workspace) =>
  prepareAgents(workspace, [
    ...PLAYED,
    "never-starts",
    { id: "is-not-there", command: "/no/such/agent", args: [] },
    { id: "is-not-on-the-path", command: "no-such-agent-anywhere", args: [] },
    { id: "is-not-a-program", command: join(workspace, "not-a-program"), args: [] },
  ]);

export async function run(daemon) {
  const { begin, story } = asking(() => daemon);
  await daemon.call("agents.list");
  // It takes its whole time to give up, so the others go on meanwhile. On a slow machine they take as long.
  const never = await begin("never-starts");
  const [first, ...others] = [...MISSING, ...PLAYED];
  await story(await begin(first));
  await daemon.call("agents.list");
  for (const id of others) await story(await begin(id));
  await story(never);
  await daemon.call("agents.list");
  for (const agentId of [first, ...others, "nobody"]) await daemon.call("agents.ping", { agentId });
  await daemon.call("agents.list");
}
