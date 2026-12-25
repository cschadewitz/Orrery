/** Writes one captured call down (rust/tools/capture.mjs). */
import { appendFileSync } from "node:fs";
import { encode } from "./codec.mjs";

export function keep(out, group, testName, args) {
  let test = "";
  try {
    test = testName() ?? "";
  } catch {
    // Called while the test file was loading.
  }
  let input;
  try {
    input = encode(args);
  } catch {
    input = undefined;
  }
  appendFileSync(out, `${JSON.stringify({ group, test, input })}\n`);
}
