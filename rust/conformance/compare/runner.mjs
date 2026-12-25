/** Programs that a daemon starts by one path, as it does an installed one. */
import { writeFileSync } from "node:fs";

/** What such a program does is in the file beside it, so that no path has to be written into code. */
const RUNS = `
const { module, given } = JSON.parse(require("node:fs").readFileSync(__filename + ".json", "utf8"));
import(module).then(({ run }) => run(given));
`;

/**
 * Makes `file` a program that calls `run(given)` of `module`. It is one of its own, not a shell script: what a
 * process runs must not change while a daemon reads its image.
 */
export function makeProgram(file, module, given) {
  writeFileSync(`${file}.json`, JSON.stringify({ module, given }));
  writeFileSync(file, `#!${process.execPath}${RUNS}`, { mode: 0o755 });
}
