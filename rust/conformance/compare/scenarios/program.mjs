/** The shipped program: a request broken into work items, planned, decided and run piece by piece. */
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

export const about = "a program from its request to its summary, its plan and its child runs";

const SHIPPED = fileURLToPath(new URL("../../../../workflows/program.yaml", import.meta.url));

/** The shipped workflow, one item at a time: two at once would write to the plan in either order. */
export function prepare(workspace) {
  const text = readFileSync(SHIPPED, "utf8");
  const one = text.replace(/^id: program$/m, "id: program-in-line").replaceAll(/^( *concurrency:) 2$/gm, "$1 1");
  if (one.match(/concurrency: 1$/gm)?.length !== 2) throw new Error("workflows/program.yaml has changed");
  writeFileSync(join(workspace, "program-in-line.yaml"), one);
  const config = join(workspace, "orrery.config.yaml");
  writeFileSync(
    config,
    readFileSync(config, "utf8").replace(
      /^workflows:\n/m,
      `workflows:\n  - ${join(workspace, "program-in-line.yaml")}\n`,
    ),
  );
}

/** What a reader of an entry would call it, of which there is one in a plan. */
const nameOf = ({ slug, key, fromSlug, target, type }) =>
  slug ?? key ?? [fromSlug, type, target.slug ?? target.key ?? JSON.stringify(target)].join(" ");
const byName = (entries) => entries.toSorted((a, b) => (nameOf(a) < nameOf(b) ? -1 : nameOf(a) > nameOf(b) ? 1 : 0));

const settled = ({ run }) => ["succeeded", "failed", "cancelled"].includes(run.status);

export async function run(daemon) {
  const { call, must, until } = daemon;
  await call("hello", { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" });
  await call("workflows.get", { id: "program-in-line" });

  const program = async (title, vars, optionId) => {
    const { runId } = await must("requests.submit", {
      title,
      body: "People sign in with a password.",
      labels: ["auth"],
      workflowId: "program-in-line",
      vars,
    });
    if (optionId) {
      const { inputs } = (await until("inputs.list", { runId }, ({ inputs }) => inputs.length > 0)).result;
      await call("inputs.answer", { requestId: inputs[0].id, optionId });
    }
    await until("runs.get", { runId }, settled);
    await call("runs.events", { runId });
    await call("artifacts.list", { runId });
    const { runs } = await must("runs.list", { limit: 20 });
    for (const child of runs.filter(({ parentRunId }) => parentRunId === runId)) {
      await call("runs.get", { runId: child.id, operations: true });
      await call("runs.events", { runId: child.id });
    }
    return runId;
  };
  const plans = async () => {
    for (const { id: planId } of (await must("plans.list", {})).plans) {
      await call("plan.get", { planId });
      for (const list of ["items", "dependencies", "risks", "decisions"]) {
        const { [list]: entries, ...rest } = await must(`${list}.list`, { planId }, { quiet: true });
        // They come in the order of their ids, and two ids made in one millisecond have either order.
        daemon.record(`${list}.list ${JSON.stringify({ planId })} by name`, { ...rest, [list]: byName(entries) });
      }
    }
    await call("claims.list", {});
  };

  // Its title is long so that the beginning of a prompt, which is kept, does not end inside a run's id.
  const runId = await program("Add sign-in with a password of one's own", { plan: "compare" });
  await plans();
  // The same breakdown again: its items, risks and decisions are in the plan already.
  await program("Add sign-in again", { plan: "compare" });
  // A breakdown that may not approve itself waits for a person, who refuses one and accepts another.
  // Each in a plan of its own: how long an item has waited beside the others counts in its score.
  await program("Add sign-in by hand", { plan: "refused", maxAutoApproveItems: 0 }, "reject");
  await program("Add sign-in by hand after all", { plan: "accepted", maxAutoApproveItems: 0 }, "approve");
  await plans();
  await call("search", { query: "sign-in", runId });
}
