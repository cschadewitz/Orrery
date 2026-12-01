// notekeep: every note in one string, for the old export.
import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";

export function exportAll(dir) {
  return readdirSync(dir)
    .sort()
    .map((name) => readFileSync(join(dir, name), "utf8"))
    .join("\n");
}
