/** The commands that look after the store itself, given while a daemon serves it. */
import { join } from "node:path";
import { steady } from "../../mixed/hands.mjs";

export const about = "the command line's store and judge commands beside a daemon";
export const inFiles = "it converts the store itself";

export async function session({ home, transcript, start, cli }) {
  steady(transcript);
  const daemon = await start();
  const { call, must } = daemon;
  const [{ id: planId }] = (await must("plans.list", {})).plans;
  await cli(["store", "format"]);
  await cli(["store", "carry-forward"]);
  await cli(["store", "retries"]);
  await cli(["store", "retries", "reclaim", "5"]);
  await cli(["store", "sqlite", "import"]);
  await cli(["store", "sqlite", "verify"]);
  await cli(["store", "sqlite", "backup", join(home, "copy.sqlite")]);
  await cli(["store", "sqlite", "restore", join(home, "copy.sqlite")]);
  await cli(["store", "sqlite", "switch"]);
  await cli(["store", "sqlite", "convert"]);
  await cli(["judge", "budget"]);
  await cli(["judge", "budget", "init"]);
  await cli(["judge", "budget", "reset"]);
  // The daemon goes on with the files.
  await call("risks.update", { planId, key: "token-leak", status: "mitigating" });
  await call("plan.get", { planId });
  await daemon.stop();
}
