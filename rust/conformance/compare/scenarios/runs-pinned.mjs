/** Runs that wait while their workflow's file changes: each ends as the workflow was when it began. */
import { readdirSync, rmSync } from "node:fs";
import { join } from "node:path";
import { begin, configure, hello, launch, line, publish, rest, stage, story } from "./runs-nodes.mjs";

export const about = "a workflow with a new version, with other steps under the same version, removed, and lost";

const steps = (extra) => ({
  ask: { type: "gate", question: "Go on?", options: ["go", "stop"] },
  first: { type: "set", vars: { first: true } },
  ...extra,
  done: { type: "end" },
});
const extra = { extra: { type: "set", vars: { extra: true } } };
const OLD = line("pinned", steps(extra));
const NEW = line("pinned", steps());

export function prepare(workspace) {
  stage(workspace, { workflows: [OLD] });
}

export async function session({ start, workspace }) {
  const open = async () => {
    const daemon = await start();
    await hello(daemon);
    await daemon.call("workflows.get", { id: "pinned" });
    return daemon;
  };
  /** Answer the run's gate and go on with it. */
  const go = async (daemon, runId) => {
    const { result } = await daemon.call("inputs.list", { runId });
    await daemon.call("inputs.answer", { requestId: result?.inputs[0]?.id ?? "none", optionId: "go" });
    await daemon.call("runs.resume", { runId });
    await rest(daemon, runId, 5_000);
    await story(daemon, runId);
  };

  let daemon = await open();
  const waiting = [];
  for (let n = 0; n < 4; n++) waiting.push(await begin(daemon, "pinned"));
  await daemon.stop();

  publish(workspace, { ...NEW, version: "2" });
  daemon = await open();
  await go(daemon, waiting[0]);
  await go(daemon, await begin(daemon, "pinned"));
  for (const workflowVersion of ["1", "2", "3"]) await begin(daemon, "pinned", {}, { workflowVersion });
  await daemon.stop();

  // Other steps under the number that the store knows already.
  publish(workspace, NEW);
  daemon = await open();
  await launch(daemon, "runs.start", { workflowId: "pinned" });
  await launch(daemon, "runs.admit", { workflowId: "pinned", vars: {} });
  await go(daemon, waiting[1]);
  await daemon.stop();

  // Not configured any more.
  configure(workspace, (config) => {
    config.workflows = config.workflows.filter((path) => !path.endsWith("pinned.yaml"));
  });
  daemon = await open();
  await launch(daemon, "runs.start", { workflowId: "pinned" });
  await go(daemon, waiting[2]);
  await daemon.stop();

  // And no copy in the store either.
  const copies = join(workspace, ".orrery", "private-workflows");
  for (const name of readdirSync(copies)) if (name.startsWith("pinned")) rmSync(join(copies, name));
  daemon = await open();
  await go(daemon, waiting[3]);
  await daemon.call("runs.cancel", { runId: waiting[3] });
  await story(daemon, waiting[3]);
  await daemon.stop();
}
