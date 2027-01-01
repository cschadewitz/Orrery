// Runs in every test process of the runner, before the test file.
import { expect } from "vitest";
import { join, relative, sep } from "node:path";
import { witness } from "./program.mjs";
import { note, watchStarts } from "./starts.mjs";
import { ROOT } from "./suites.mjs";

const suite = relative(ROOT, expect.getState().testPath ?? "")
  .split(sep)
  .join("/");
const log = process.env.ORRERY_CONFORMANCE_LOG;
if (process.env.ORRERY_DAEMON_IMPL === "rust" && log) {
  // Set by the runner: the program every suite's own witness becomes.
  const dir = join(process.env.ORRERY_CONFORMANCE_DIR, suite.replaceAll("/", "+"));
  const lead = process.env.ORRERY_CONFORMANCE_LEAD;
  Object.assign(process.env, witness(process.env.ORRERY_CONFORMANCE_BIN, { suite, log, dir, lead }));
}
watchStarts(suite);
note({ worker: process.pid });
