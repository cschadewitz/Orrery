/**
 * TypeScript's own switch of a store between files and SQLite, for ../serve_sqlite.rs. Prints how it ended.
 *
 *   node --import tsx rust/crates/orrery-daemon/tests/serve_sqlite/switch.mjs sqlite|files <store> <version>
 */
import { switchStoreToFiles, switchStoreToSqlite } from "@orrery/store";

const [to, store, appVersion] = process.argv.slice(2);
const change = to === "files" ? switchStoreToFiles : switchStoreToSqlite;
const ended = await change(store, { appVersion }).then(
  ({ status }) => ({ status }),
  ({ code, message, details }) => ({ code, message, details }),
);
console.log(JSON.stringify(ended));
