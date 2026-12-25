/** A request that is made, refused and started again at the command line, and what a daemon beside it says of it. */
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { quietCli, steady } from "../../mixed/hands.mjs";
import { prepare as gated } from "./work.mjs";

export const about = "the command line's keyed requests and recovery beside a daemon";

/** `orrery submit` starts the short workflow, and not the demo's program. */
export function prepare(workspace) {
  gated(workspace);
  const config = join(workspace, "orrery.config.yaml");
  writeFileSync(config, readFileSync(config, "utf8").replace("workflow: program\n", "workflow: compare\n"));
}

export async function session({ workspace, home, transcript, record, start, cli }) {
  steady(transcript);
  const daemon = await start();
  const { call, must } = daemon;
  const topic = ["--var-json", 'topic={"slug":"whole","title":"the whole one"}'];
  /** Again while the daemon has the catalog of admissions locked, for which it waits a tenth of a second. */
  const submit = async (title) => {
    const words = ["submit", title, "--body", "All here.", ...topic, "--idempotency-key", "whole", "--quiet"];
    for (;;) {
      const answer = await quietCli(workspace, home)(words);
      if (!/STORE_LOCK_TIMEOUT.*catalog\.lock/.test(answer.stderr)) return record(`orrery submit "${title}"`, answer);
    }
  };

  await submit("Typed request");
  const whole = (await must("runs.list", { limit: 1 })).runs[0].id;
  await submit("Typed request");
  await submit("Another request");
  const { inputs } = await must("inputs.list", { runId: whole });
  await cli(["answer", inputs[0].id, "reject", "--quiet"]);
  await call("runs.recovery", { runId: whole });
  await cli(["recovery", whole]);
  await cli(["recovery", "start", whole, "--idempotency-key", "again", "--quiet"]);
  await call("runs.list", { limit: 5 });
  // It lists by id, and the id of a run made with a key is random.
  const { stdout } = await quietCli(workspace, home)(["runs"]);
  const at = (line) => /\d{4}-\d\d-\d\dT[\d:.]+Z/.exec(line)?.[0] ?? "";
  record(
    "orrery runs, the oldest first",
    stdout.split("\n").sort((a, b) => at(a).localeCompare(at(b))),
  );
  await cli(["admissions"]);
  await daemon.stop();
}
