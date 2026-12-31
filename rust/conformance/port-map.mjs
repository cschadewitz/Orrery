/** Which Rust tests stand for a TypeScript test: `rust/port-map/<piece>.toml`. */
import { readdirSync, readFileSync } from "node:fs";

const DIR = new URL("../port-map/", import.meta.url);
const entries = new Map();
for (const name of readdirSync(DIR).filter((entry) => entry.endsWith(".toml"))) {
  let entry = {};
  for (const line of readFileSync(new URL(name, DIR), "utf8").split("\n")) {
    const [, key, value] = /^([a-z]+) = (.+)$/.exec(line) ?? [];
    if (key === "ts") entries.set(JSON.parse(value), (entry = {}));
    else if (key) entry[key] = JSON.parse(value);
  }
}

const DONE = ["ported", "covered", "not-needed"];

/** "ported" once its Rust tests, or the ones that cover it, exist; "to port" until then. */
export const portState = (file) => (DONE.includes(entries.get(file)?.state) ? "ported" : "to port");

/** What stands for a test, in words: its Rust files, or why it needs none. Nothing until then. */
export function standIn(file) {
  const { state, rust = [], note } = entries.get(file) ?? {};
  if (!DONE.includes(state)) return undefined;
  return [rust.map((path) => `\`${path}\``).join(", "), note].filter(Boolean).join(": ");
}
