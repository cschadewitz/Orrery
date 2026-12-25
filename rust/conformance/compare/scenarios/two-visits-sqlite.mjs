/** `two-visits` once more, with the store converted to SQLite before anybody comes. */
import { needsPosix } from "../systems.mjs";
import { session as visits } from "./two-visits.mjs";

export { prepare } from "./two-visits.mjs";

export const about = "reading a SQLite store between two daemons that work with it, as different principals";
export const inFiles = "it converts the store itself";

export async function session(played) {
  needsPosix("Orrery converts no store on Windows yet (#947)");
  await played.cli(["store", "sqlite", "convert"]);
  await visits(played, ".orrery-sqlite");
}
