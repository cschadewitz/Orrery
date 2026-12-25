/** `two-visits` once more, with the store converted to SQLite before anybody comes. */
import { session as visits } from "./two-visits.mjs";

export { prepare } from "./two-visits.mjs";

export const about = "reading a SQLite store between two daemons that work with it, as different principals";

export async function session(played) {
  await played.cli(["store", "sqlite", "convert"]);
  await visits(played, ".orrery-sqlite");
}
