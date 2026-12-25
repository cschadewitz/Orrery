/** The logs of runs while a daemon writes them, in a store of files or in one in SQLite. */
import { existsSync, readFileSync, readdirSync, statSync } from "node:fs";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";

/** What `read` says of the store's database, or nothing where the store is in files. */
function inDatabase(workspace, read) {
  const file = join(workspace, ".orrery/metadata.sqlite");
  if (!existsSync(file)) return undefined;
  const db = new DatabaseSync(file, { readOnly: true, timeout: 10_000 });
  try {
    return read(db);
  } finally {
    db.close();
  }
}

/** What the log of a run says so far. */
export function runLog(workspace, runId) {
  const file = join(workspace, ".orrery/runs", `${runId}.jsonl`);
  const rows = inDatabase(workspace, (db) =>
    db.prepare("SELECT body FROM events WHERE run_id = ? ORDER BY seq").all(runId),
  );
  if (rows) return rows.map(({ body }) => `${body}\n`).join("");
  return existsSync(file) ? readFileSync(file, "utf8") : "";
}

/** How much there is in all logs together. */
export function sizeOfLogs(workspace) {
  const runs = join(workspace, ".orrery/runs");
  const count = inDatabase(workspace, (db) => db.prepare("SELECT count(*) AS events FROM events").get().events);
  if (count !== undefined) return count;
  const logs = readdirSync(runs).filter((name) => name.endsWith(".jsonl"));
  return logs.reduce((sum, name) => sum + statSync(join(runs, name)).size, 0);
}
