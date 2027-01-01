/** The store of Orrery 0.6.0, as a person who upgrades has it: carried forward, read and used. */
import { cpSync, rmSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { needsPosix } from "../systems.mjs";

export const about =
  "a store from 0.6.0: the directory it moves to, what the owner is told, and what is in it afterwards";

const OLD = fileURLToPath(new URL("../../../../packages/app/test/fixtures/store-v0.6.0/store/", import.meta.url));

export function prepare(workspace) {
  needsPosix("Windows has to be restarted before Orrery changes the format of a store");
  rmSync(join(workspace, ".orrery"), { recursive: true });
  cpSync(OLD, join(workspace, ".orca"), { recursive: true });
}

export async function session({ workspace, start, attempt, cli }) {
  const here = ["--port", "0", "--cwd", workspace];
  const read = async ({ call }) => {
    await call("hello", { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" });
    const { result } = await call("runs.list", {});
    for (const { id: runId } of result?.runs ?? []) {
      await call("runs.get", { runId, operations: true });
      await call("runs.events", { runId });
      await call("artifacts.list", { runId });
    }
    await call("claims.list", {});
    await call("inputs.list", {});
    for (const { id: planId } of (await call("plans.list", {})).result?.plans ?? []) await call("plan.get", { planId });
    await call("search", { query: "login" });
  };
  // It moves the directory and says what the owner has to do. The command line does that, not the daemon.
  await attempt("the first serve", here);
  await attempt("the second serve", here);
  await cli(["store", "carry-forward"]);
  const daemon = await start();
  await read(daemon);
  await daemon.stop();
  const again = await start();
  await read(again);
  await again.stop();
}
