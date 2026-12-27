/**
 * A process that starts a trial and dies, for experiment-store.test.ts: `<dir> <runId>`. It says
 * `started` or why it was refused, and then SIGKILLs itself, so the store holds exactly what an
 * append had made durable when it returned.
 */
import { writeSync } from "node:fs";
import { experimentRefusal } from "@orrery/core";
import { JsonlExperimentJournal } from "@orrery/store";
import { EVALS_ON, EXPERIMENT, started, TRIALS } from "./experiments.js";

const [dir, runId] = process.argv.slice(2) as [string, string];
let said = "started";
try {
  await new JsonlExperimentJournal(dir, { features: EVALS_ON }).append(EXPERIMENT, started(TRIALS[0], runId));
} catch (error) {
  said = experimentRefusal(error) ?? String(error);
}
writeSync(1, said);
if (process.platform === "win32") process.exit(87);
process.kill(process.pid, "SIGKILL");
