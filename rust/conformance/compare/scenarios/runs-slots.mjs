/** More work than the configuration lets agents do at once: who waits, for what, and who is told that it is no use. */
import { begin, configure, hello, hire, launch, line, rest, seen, stage, story } from "./runs-nodes.mjs";
import { family } from "./runs-loops.mjs";

export const about = "one agent session for all runs, the queue for it, and sessions that last for a whole run";

const step = (agent, kind) => ({
  type: "agent",
  agent,
  prompt: `Write ${kind}.`,
  produces: [{ kind, path: `.orrery/slots/${kind}.md` }],
});
const WORKFLOWS = [
  line("holding", { write: step("asker", "asked"), done: { type: "end" } }),
  line("next", { write: step("plain", "next"), done: { type: "end" } }),
  line("twice", { one: step("kept", "one"), two: step("kept", "two"), done: { type: "end" } }),
  // The second agent waits for what the first one keeps until the run is over.
  line("both", { one: step("kept", "one"), two: step("other", "two"), done: { type: "end" } }),
  line("nested", {
    one: step("kept", "one"),
    below: { type: "subworkflow", workflow: "next" },
    done: { type: "end" },
  }),
];

export function prepare(workspace) {
  stage(workspace, {
    workflows: WORKFLOWS,
    playbook: { kinds: { asked: [{ askPermission: true, permissionPath: "/elsewhere/asked.md", body: "Allowed." }] } },
    edit(config) {
      config.limits = { maxAgentSessions: 1 };
      for (const id of ["asker", "plain"]) hire(config, id);
      for (const id of ["kept", "other"]) hire(config, id, { sessionMode: "per-run" });
    },
  });
}

/** Start the run that has the only session until its question is answered. */
async function hold(daemon) {
  const { runId } = (await launch(daemon, "runs.admit", { workflowId: "holding", vars: {} })).result;
  const { result } = await daemon.until("inputs.list", { runId }, ({ inputs }) => inputs.length > 0);
  return { runId, input: result.inputs[0] };
}

export async function session({ start, workspace }) {
  const daemon = await start();
  const { call } = daemon;
  await hello(daemon);
  const wait = async () => {
    const { runId } = (await launch(daemon, "runs.admit", { workflowId: "next", vars: {} })).result;
    await seen(daemon, runId, (events) => events.at(-1)?.payload.on === "agent-slot");
    return runId;
  };
  const holder = await hold(daemon);
  const [second, third] = [await wait(), await wait()];
  await hello(daemon);
  await call("runs.get", { runId: second });
  // One gives up its place, the other gets the session once the holder is done.
  await call("runs.cancel", { runId: second, reason: "It takes too long." });
  await rest(daemon, second);
  await hello(daemon);
  await call("inputs.answer", { requestId: holder.input.id, optionId: "allow", live: holder.input.live.target });
  for (const runId of [holder.runId, third]) await rest(daemon, runId);
  for (const runId of [holder.runId, second, third]) await story(daemon, runId);
  for (const id of ["twice", "both"]) await story(daemon, await begin(daemon, id));
  await hello(daemon);
  await daemon.stop();

  // Now nobody waits for long.
  configure(workspace, (config) => {
    config.limits.agentSlotWaitMs = 500;
  });
  const strict = await start();
  await hello(strict);
  const other = await hold(strict);
  await story(strict, await begin(strict, "next"));
  await strict.call("runs.cancel", { runId: other.runId });
  await rest(strict, other.runId);
  await family(strict, await begin(strict, "nested"));
  await hello(strict);
  await strict.stop();
}
