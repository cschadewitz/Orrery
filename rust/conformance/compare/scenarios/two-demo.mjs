/** `orrery demo` in a workspace that a daemon serves: a whole program of runs beside it, and a new configuration. */
import { rmSync } from "node:fs";
import { join } from "node:path";
import { quietCli, steady } from "../../mixed/hands.mjs";

export const about = "the demo played again in a workspace that a daemon serves";

export async function session({ workspace, home, transcript, record, start }) {
  steady(transcript);
  const daemon = await start();
  /** Ask, and keep to oneself what came: its order is a matter of speed. */
  const ask = async (method, params) => {
    const { ok, result } = await daemon.call(method, params, { quiet: true });
    if (!ok) throw new Error(`${method} should have succeeded`);
    return result;
  };
  const before = new Set((await ask("runs.list", { limit: 200 })).runs.map(({ id }) => id));
  const demo = quietCli(workspace, home)(["demo", "--dir", workspace, "--quiet"]);
  // Asked all the while, it finds runs whose last line is only half there.
  let over = false;
  void demo.finally(() => (over = true));
  while (!over) {
    await ask("runs.list", { limit: 200 });
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
  record("the demo", (await demo).code);

  // The runs of its items go side by side, so what came out of them is the same each time, and the order is not.
  const runs = (await ask("runs.list", { limit: 200 })).runs.filter(({ id }) => !before.has(id));
  record("runs", runs.map(({ name, workflowId, status }) => `${workflowId} ${name} ${status}`).sort());
  const { claims } = await ask("claims.list", {});
  record("claims", claims.map(({ workItem, branch }) => `${workItem?.slug} ${branch}`).sort());
  const [{ id: planId }] = (await ask("plans.list", {})).plans;
  const { items } = await ask("items.list", { planId });
  record("the plan", items.map(({ slug, status }) => `${slug} ${status}`).sort());
  await daemon.call("config.get");
  await daemon.stop();
  // The files are in the order in which it wrote them, too. The other stories compare theirs.
  rmSync(join(workspace, ".orrery"), { recursive: true });
  rmSync(join(workspace, ".orrery-demo"), { recursive: true });
}
