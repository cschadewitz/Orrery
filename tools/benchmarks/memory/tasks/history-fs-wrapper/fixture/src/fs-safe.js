// notekeep: the one place files are read.
import { readFileSync } from "node:fs";

/** The text of a file: UTF-8, without a byte order mark, with `\n` line endings. */
export function readText(path) {
  return readFileSync(path, "utf8")
    .replace(/^\uFEFF/, "")
    .replace(/\r\n/g, "\n");
}
