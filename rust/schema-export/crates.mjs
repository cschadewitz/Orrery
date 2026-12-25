/** Which crate has the types and schemas of a TypeScript file. */
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { ROOT } from "./load.mjs";

const rules = readFileSync(join(ROOT, "rust/port-map/crates.txt"), "utf8")
  .split("\n")
  .map((line) => line.replace(/#.*$/, "").trim().split(/\s+/))
  .filter(([pattern, crate]) => pattern && crate)
  .map(([pattern, crate]) => ({ matches: glob(pattern), crate }));

function glob(pattern) {
  const source = pattern
    .replace(/[.+^${}()|[\]\\]/g, "\\$&")
    .replaceAll("**", "\0")
    .replaceAll("*", "[^/]*")
    .replaceAll("\0", ".*");
  const expression = new RegExp(`^${source}$`);
  return (file) => expression.test(file);
}

/** Every schema of core is in orrery-model, whichever crate has the logic of its file. */
export function crateOf(file) {
  if (file.startsWith("packages/core/")) return "orrery-model";
  if (file.startsWith("packages/protocol/")) return "orrery-protocol";
  return rules.find((rule) => rule.matches(file)).crate;
}
