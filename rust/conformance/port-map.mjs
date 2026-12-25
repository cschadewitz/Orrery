/** Whether a TypeScript test has its Rust tests yet: `rust/port-map/<piece>.toml`. */
import { readdirSync, readFileSync } from "node:fs";

const DIR = new URL("../port-map/", import.meta.url);
const states = new Map();
for (const name of readdirSync(DIR).filter((entry) => entry.endsWith(".toml"))) {
  let file;
  for (const line of readFileSync(new URL(name, DIR), "utf8").split("\n")) {
    const [, key, value] = /^(ts|state) = "(.*)"$/.exec(line) ?? [];
    if (key === "ts") file = value;
    if (key === "state") states.set(file, value);
  }
}

/** "ported" once its Rust tests, or the ones that cover it, exist; "to port" until then. */
export const portState = (file) =>
  ["ported", "covered", "not-needed"].includes(states.get(file)) ? "ported" : "to port";
export const isMapped = (file) => states.has(file);
