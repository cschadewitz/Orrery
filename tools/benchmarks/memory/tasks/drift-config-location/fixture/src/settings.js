// uploadd: reading settings.
import { readFileSync } from "node:fs";

const read = (file) => JSON.parse(readFileSync(new URL(`../config/${file}`, import.meta.url), "utf8"));

/** A value from config/app.json. */
export function readSetting(name) {
  return read("app.json")[name];
}
