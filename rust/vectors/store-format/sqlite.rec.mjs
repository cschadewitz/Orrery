// A store on SQLite as TypeScript writes it, and one that it switched from files to SQLite and back, with what is in
// every file and every table. See rust/crates/orrery-store-format/tests/with_typescript.rs.
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { FakeClock } from "@orrery/core";
import {
  enterStoreFormat,
  fileStores,
  SQLITE_METADATA_FILE,
  SQLITE_SWITCH_DIR,
  sqliteStores,
  switchStoreToFiles,
  switchStoreToSqlite,
} from "@orrery/store";
import { calls, readAll, writes } from "../store/whole-store.rec.mjs";
import { inNewDirectory, tree } from "../store/written.mjs";

const appVersion = "0.11.0";

/** What every connection to the database finds, because it is kept in the file. */
const PRAGMAS = ["application_id", "user_version", "page_size", "encoding", "auto_vacuum", "journal_mode"];

/** Everything in a database: its settings, its schema, and its tables with their rows in the order of their keys. */
function contentsOf(file) {
  const db = new DatabaseSync(file);
  try {
    const pragmas = PRAGMAS.map((name) => [name, Object.values(db.prepare(`PRAGMA ${name}`).get())[0]]);
    const schema = db.prepare("SELECT type, name, tbl_name, rootpage, sql FROM sqlite_schema ORDER BY rowid").all();
    const tables = db.prepare("PRAGMA main.table_list").all();
    const rows = ({ name, wr }) => {
      // The rowid is data: the documents of a collection are listed in its order.
      const select = db.prepare(
        wr ? `SELECT * FROM ${name}` : `SELECT rowid AS "rowid", * FROM ${name} ORDER BY rowid`,
      );
      select.setReturnArrays(true);
      return { columns: select.columns().map((column) => column.name), rows: select.all() };
    };
    const own = tables.filter(({ name }) => !name.startsWith("sqlite_")).sort((a, b) => (a.name < b.name ? -1 : 1));
    return {
      pragmas: Object.fromEntries(pragmas),
      schema,
      tables: Object.fromEntries(own.map((table) => [table.name, rows(table)])),
    };
  } finally {
    db.close();
  }
}

/** Bytes without the zeros that most of a database is: `[where, base64]` for everything else. */
function partsOf(bytes) {
  const parts = [];
  // A part ends where this many zeros begin: naming the next one costs about as much.
  const gap = 12;
  for (let start = 0; start < bytes.length; start++) {
    if (bytes[start] === 0) continue;
    let end = start + 1;
    for (let at = end; at < bytes.length && at < end + gap; at++) if (bytes[at] !== 0) end = at + 1;
    parts.push([start, bytes.subarray(start, end).toString("base64")]);
    start = end;
  }
  return { size: bytes.length, parts };
}

/**
 * The trees of a store, `{ [name]: { mode, holds | is } }`: a directory `holds` more of them, a file `is` one of
 * `contents`. Each content is kept once, because the backups of a switch hold the whole store again.
 *
 * What another run or computer writes differently has a name here instead, and the test puts the same name to it:
 * - `{store}`: the path of the store, in its marker and in the journal of a switch;
 * - `{database}`: the device, the inode and the birth time by which that journal knows the database;
 * - `{owner}`: who holds the lock during a switch, which says in its name and its text which computer that is, since
 *   which boot, and when.
 * The number of the SQLite library that wrote a database last is 0. It changes with Node, and nothing reads it.
 */
class Trees {
  contents = [];
  #seen = new Map();

  constructor(dir) {
    this.dir = dir;
  }

  async #content(name, bytes) {
    if (name === SQLITE_METADATA_FILE) {
      bytes.writeUInt32BE(0, 96);
      const scratch = await mkdtemp(join(tmpdir(), "orrery-vectors-database-"));
      try {
        const copy = join(scratch, name);
        await writeFile(copy, bytes);
        return { ...partsOf(bytes), database: contentsOf(copy) };
      } finally {
        await rm(scratch, { recursive: true, force: true });
      }
    }
    const text = bytes.toString();
    if (!Buffer.from(text).equals(bytes)) return partsOf(bytes);
    return text.replaceAll(this.dir, "{store}").replace(/("database":")\d+:\d+(:\d+)?"/, '$1{database}"');
  }

  async #keep(name, bytes) {
    const key = bytes.toString("base64");
    if (!this.#seen.has(key)) {
      this.#seen.set(key, this.contents.length);
      this.contents.push(await this.#content(name, bytes));
    }
    return this.#seen.get(key);
  }

  async read() {
    const root = {};
    for (const { path, mode, bytes } of await tree(this.dir)) {
      const names = path.split("/");
      const name = names.pop();
      const parent = names.reduce((holds, directory) => holds[directory].holds, root);
      if (bytes === undefined) parent[name] = { mode, holds: {} };
      else if (/^owner\..*\.json$/.test(name))
        parent["{owner}"] = { mode, is: await this.#keep(name, Buffer.from("{owner}")) };
      else parent[name] = { mode, is: await this.#keep(name, Buffer.from(bytes, "base64")) };
    }
    return root;
  }
}

async function write(stores, clock) {
  const call = calls(stores, clock);
  for (const [what, input] of writes) await call[what](input);
}

export default {
  store: {
    async run() {
      return inNewDirectory(async (dir) => {
        const clock = new FakeClock();
        await enterStoreFormat(dir, { appVersion, mode: "write" });
        await switchStoreToSqlite(dir, { appVersion });
        const stores = sqliteStores(dir, { clock });
        await write(stores, clock);
        stores.close();
        const trees = new Trees(dir);
        const files = await trees.read();
        // Another connection, so nothing comes from memory.
        const again = sqliteStores(dir);
        const reads = await readAll(again);
        again.close();
        return { files, contents: trees.contents, reads };
      });
    },
    cases: [{ name: "something of everything", input: null }],
  },
  switch: {
    async run() {
      return inNewDirectory(async (dir) => {
        const clock = new FakeClock();
        await enterStoreFormat(dir, { appVersion, mode: "write" });
        await write(fileStores(dir, clock), clock);
        const trees = new Trees(dir);
        const steps = { files: await trees.read() };
        const read = (step) => async () => {
          steps[step] = await trees.read();
        };
        // The stops halfway are what a start finds after a crash, whichever of the two daemons it is.
        await switchStoreToSqlite(dir, { appVersion, beforeMarker: read("fenced") });
        await read("sqlite")();
        await switchStoreToFiles(dir, { appVersion, beforeMarker: read("restored") });
        await read("files-again")();
        return { steps, contents: trees.contents };
      });
    },
    cases: [{ name: "to SQLite and back", input: null }],
  },
};
