/** The store that both daemons are given and its runs' logs, whether it is in files or in SQLite. */
import { cpSync, existsSync, mkdtempSync, readFileSync, readdirSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, join } from "node:path";
import { setTimeout as pause } from "node:timers/promises";
import { DatabaseSync } from "node:sqlite";
import { fileStores, sqliteStores } from "../../../packages/store/dist/index.js";

const databaseOf = (workspace, store = ".orrery") => join(workspace, store, "metadata.sqlite");

const opened = [];
/** The TypeScript stores of a workspace, until `closeStores`. */
export function storesOf(workspace) {
  const stores = (existsSync(databaseOf(workspace)) ? sqliteStores : fileStores)(join(workspace, ".orrery"));
  opened.push(stores);
  return stores;
}

/** Closes them all. Else node does it whenever it likes, and the files beside a database go while they are read. */
export async function closeStores() {
  for (const stores of opened.splice(0)) await stores.close?.();
}

/** What `read` says of the store's database while a daemon writes it, or nothing where the store is in files. */
function inDatabase(workspace, read, store) {
  const file = databaseOf(workspace, store);
  if (!existsSync(file)) return undefined;
  const db = new DatabaseSync(file, { readOnly: true, timeout: 10_000 });
  try {
    return read(db);
  } finally {
    db.close();
  }
}

/**
 * Waits until a daemon writes no more, and keeps what it writes from then on in the log beside the database, until
 * the answer is called. A daemon copies its log into the database when it has written nothing for a second, so
 * what each of the two files holds is otherwise a matter of speed.
 */
export async function holdLog(workspace) {
  const file = databaseOf(workspace);
  if (!existsSync(file)) return () => {};
  const written = () => `${statSync(`${file}-wal`).size} ${statSync(`${file}-wal`, { bigint: true }).mtimeNs}`;
  for (let was; was !== written(); await pause(1_500)) was = written();
  const db = new DatabaseSync(file, { timeout: 10_000 });
  try {
    const { busy } = db.prepare("PRAGMA wal_checkpoint(TRUNCATE)").get();
    if (busy) throw new Error("the log of the database could not be copied into it");
  } finally {
    db.close();
  }
  // Nothing is copied past what a reader sees.
  const reader = new DatabaseSync(file, { readOnly: true, timeout: 10_000 });
  reader.exec("BEGIN");
  reader.prepare("SELECT count(*) FROM events").get();
  return () => reader.close();
}

/** What `read` says of a copy of the database `file`, because a reader changes the files beside a database. */
export function inCopy(file, read) {
  const dir = mkdtempSync(join(tmpdir(), "orrery-compare-db-"));
  let db;
  try {
    for (const end of ["", "-wal"]) if (existsSync(file + end)) cpSync(file + end, join(dir, `copy${end}`));
    db = new DatabaseSync(join(dir, "copy"));
    return read(db);
  } finally {
    db?.close();
    rmSync(dir, { recursive: true, force: true });
  }
}

const jsonl = (rows) => rows.map(({ body }) => `${body}\n`).join("");
const inFiles = (workspace) => {
  const runs = join(workspace, ".orrery/runs");
  const names = existsSync(runs) ? readdirSync(runs).filter((name) => name.endsWith(".jsonl")) : [];
  return names.map((name) => ({ id: basename(name, ".jsonl"), file: join(runs, name) }));
};

/** What the log of a run says so far. */
export function runLog(workspace, runId) {
  const rows = inDatabase(workspace, (db) =>
    db.prepare("SELECT body FROM events WHERE run_id = ? ORDER BY seq").all(runId),
  );
  if (rows) return jsonl(rows);
  const file = join(workspace, ".orrery/runs", `${runId}.jsonl`);
  return existsSync(file) ? readFileSync(file, "utf8") : "";
}

const RESTS = ["run.paused", "run.completed", "run.failed", "run.cancelled"];
/** Whether these events of a run say that nothing drives it any more: it ended, or it waits for a person. */
export const rests = (events) => RESTS.includes(events.at(-1)?.type);

/** Whether they end with a question that parks the run at once: any but those that an agent asks in its turn. */
function parks(events) {
  const { type, payload } = events.at(-1)?.type === "step.waiting" ? (events.at(-2) ?? {}) : (events.at(-1) ?? {});
  return type === "human.requested" && payload.agent === undefined;
}

/** The last two events of a run so far. */
function lastEvents(workspace, runId, store) {
  const last = "SELECT body FROM events WHERE run_id = ? ORDER BY seq DESC LIMIT 2";
  const rows = inDatabase(workspace, (db) => db.prepare(last).all(runId), store);
  const lines = rows
    ? rows.reverse().map(({ body }) => body)
    : readFileSync(join(workspace, store, "runs", `${runId}.jsonl`), "utf8")
        .trimEnd()
        .split("\n")
        .slice(-2);
  return lines.map((line) => JSON.parse(line));
}

/**
 * The runs of the workspace that came to rest, or are about to, by their logs, while a living daemon still holds the
 * lease on them: which, whether it rests already, and the id of its last event. A store that was converted has a
 * directory of its own.
 */
function stillHeld(workspace) {
  return [".orrery", ".orrery-sqlite"].flatMap((store) => {
    const leases = join(workspace, store, "leases");
    const names = existsSync(leases) ? readdirSync(leases) : [];
    return names
      .filter((name) => /^run%3A.+\.json$/.test(name))
      .flatMap((name) => {
        const runId = decodeURIComponent(name.slice(0, -".json".length)).slice("run:".length);
        try {
          process.kill(JSON.parse(readFileSync(join(leases, name), "utf8")).pid, 0);
          const events = lastEvents(workspace, runId, store);
          return rests(events) || parks(events) ? [{ runId, resting: rests(events), last: events.at(-1).id }] : [];
        } catch {
          return []; // It was let go meanwhile, its daemon was killed, or a scenario has damaged one of the files.
        }
      });
  });
}

/** The last events after which a run was waited for in vain: it is not waited for again until it has another. */
const inVain = new Set();
/** So long is a question of a branch the last event of a run in which nothing else is at work. */
const PARKS_MS = 2_000;

/**
 * Waits until the runs that come to rest, or `runId` alone, are let go by their daemon. It writes that a run pauses or
 * ends a moment before, and what it says when it is stopped or asked in between is a matter of speed. The answer is
 * what it held for longer than that.
 */
export async function letGo(workspace, runId, timeoutMs = 10_000) {
  const start = Date.now();
  for (;;) {
    const held = stillHeld(workspace).filter((one) => runId === undefined || one.runId === runId);
    const waited = Date.now() - start;
    for (const { resting, last } of held) if (waited > (resting ? timeoutMs : PARKS_MS)) inVain.add(last);
    if (held.every(({ last }) => inVain.has(last)))
      return held.filter(({ resting }) => resting).map((one) => one.runId);
    await pause(20);
  }
}

/** How much there is in all logs together. */
export function sizeOfLogs(workspace) {
  const count = inDatabase(workspace, (db) => db.prepare("SELECT count(*) AS events FROM events").get().events);
  return count ?? inFiles(workspace).reduce((sum, { file }) => sum + statSync(file).size, 0);
}

/** The log of a run as it is now, to be changed behind a daemon's back. */
export function storedLog(workspace, runId) {
  const lines = runLog(workspace, runId).split("\n").slice(0, -1);
  const file = join(workspace, ".orrery/runs", `${runId}.jsonl`);
  if (!existsSync(databaseOf(workspace)))
    return {
      lines,
      write: (now) => writeFileSync(file, now.map((line) => `${line}\n`).join(""), { mode: 0o600 }),
      remove: () => rmSync(file, { force: true }),
    };
  const change = (act) => {
    const db = new DatabaseSync(databaseOf(workspace), { timeout: 10_000 });
    try {
      db.exec("BEGIN IMMEDIATE");
      db.prepare("DELETE FROM events WHERE run_id = ?").run(runId);
      act(db);
      db.exec("COMMIT");
    } finally {
      db.close();
    }
  };
  const rows = inDatabase(workspace, (db) =>
    db.prepare("SELECT * FROM events WHERE run_id = ? ORDER BY seq").all(runId),
  );
  const columns = Object.keys(rows[0]);
  const insert = `INSERT INTO events (${columns.join()}) VALUES (${columns.map(() => "?").join()})`;
  return {
    lines,
    write: (now) =>
      change((db) => {
        for (const [i, body] of now.entries()) {
          // A line more than there were.
          const { seq, id, type } = rows[i] ?? JSON.parse(body);
          db.prepare(insert).run(...Object.values({ ...(rows[i] ?? rows.at(-1)), seq, id, type, body }));
        }
      }),
    remove: () => change(() => {}),
  };
}

/** The runs of a store that no daemon has open: a function for each that reads its log. */
export function logsOf(workspace) {
  const file = databaseOf(workspace);
  if (!existsSync(file))
    return new Map(inFiles(workspace).map(({ id, file }) => [id, () => readFileSync(file, "utf8")]));
  try {
    const rows = inCopy(file, (db) => db.prepare("SELECT run_id, body FROM events ORDER BY run_id, seq").all());
    return new Map([...Map.groupBy(rows, (row) => row.run_id)].map(([id, events]) => [id, () => jsonl(events)]));
  } catch {
    return new Map(); // A scenario may have damaged it.
  }
}
