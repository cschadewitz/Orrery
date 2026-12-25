/**
 * The cases a vector file already holds, for a recorder whose cases were captured from the TypeScript
 * tests (rust/tools/capture.mjs) and not written by hand: their inputs stay, and recording answers
 * them again.
 *
 *   import { kept } from "../../tools/vectors/kept.mjs";
 *   export default { reduce: { run: ([events]) => reduce(events), cases: kept(import.meta.url, "reduce") } };
 */
import { existsSync, readFileSync } from "node:fs";
import { decode } from "./codec.mjs";

export function kept(recorder, group) {
  const file = new URL(recorder.replace(/\.rec\.mjs(\?.*)?$/, `.${group}.jsonl`));
  if (!existsSync(file)) return [];
  return readFileSync(file, "utf8")
    .split("\n")
    .filter(Boolean)
    .map((line) => {
      const { case: name, input } = JSON.parse(line);
      return { name, input: decode(input) };
    });
}
