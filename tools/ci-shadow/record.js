/** Publish sanitized actual suite/retry reports; the job API distinguishes full and selected execution. */
import { join } from "node:path";
import { isPartial, unfinished } from "../partial-suite.js";
import { atomicJSON, normalizeVitest, readJSON, validateIdentity } from "./evidence.js";

const root = process.cwd();
const temp = process.env.RUNNER_TEMP;
const identity = validateIdentity(readJSON(join(temp, "ci-shadow-identity.json")));
const lane = (name) => {
  try {
    const report = readJSON(join(temp, name), 32 * 1024 * 1024);
    // A stopped run lists files that never started as failed.
    return isPartial(unfinished(report)) ? null : normalizeVitest(report, root);
  } catch {
    return null;
  } // Missing/partial/malformed result remains unknown in the consumer.
};
atomicJSON(join(temp, "ci-shadow-evidence", "evidence.json"), {
  artifact: "orrery-ci-full-evidence",
  schemaVersion: 1,
  identity,
  suite: lane("full-suite.json"),
  retry: lane("retry-acceptance.json"),
});
