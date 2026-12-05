/**
 * Adding the memory journal (#1394, incubating flag `project-memory`) changes no store format:
 * the journal is a new directory of JSONL files, `memory/`, on the file and the SQLite backend
 * alike, so the store format epoch, the format marker and the SQLite schema stay exactly as a
 * released Orrery wrote them, and a store holding memory data opens and works as before. Nothing
 * creates `memory/` until something writes memory.
 */
import { readdir, readFile } from "node:fs/promises";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { describe, expect, it } from "vitest";
import { RequestSchema, type MemoryEventInput } from "@orrery/core";
import {
  convertedStoreDir,
  convertStoreToSqlite,
  enterStoreFormat,
  fileStores,
  MEMORY_JOURNAL_DIR,
  readStoreFormat,
  SQLITE_METADATA_FILE,
  sqliteStores,
  STORE_FORMAT_EPOCH,
  STORE_FORMAT_FILE,
} from "@orrery/store";
import { expectedSchemaObjects, schemaObjects, SQLITE_MIGRATIONS } from "../src/sqlite/schema.js";
import { populated, store } from "./fixtures/sqlite-store-fixture.js";

const added = (id: string): MemoryEventInput => ({
  type: "memory.added",
  origin: { kind: "agent" },
  payload: {
    entry: {
      id,
      kind: "lesson",
      owner: { kind: "shared" },
      place: { kind: "everywhere" },
      text: `text of ${id}`,
      sources: [{ kind: "run", ref: "run_a" }],
      trust: "inferred",
      level: "L1",
      status: "proposed",
      visibility: "private",
      validFrom: "2026-12-01T00:00:00Z",
      supersedes: [],
      copies: [],
      origin: { kind: "agent" },
      createdAt: "2026-12-01T00:00:00Z",
      updatedAt: "2026-12-01T00:00:00Z",
    },
  },
});

const request = (id: string) =>
  RequestSchema.parse({
    id,
    title: id,
    body: "",
    createdAt: "2026-12-01T00:00:00.000Z",
    updatedAt: "2026-12-01T00:00:00.000Z",
  });

describe("the memory journal changes no store format (#1394)", () => {
  it("is not created by opening a store or by ordinary work", async () => {
    const dir = await populated();
    const stores = fileStores(dir);
    await stores.requests.put(request("req_2"));
    await stores.plan.journal.append({
      type: "request.linked",
      planId: "plan_1",
      origin: { kind: "api" },
      payload: { requestId: "req_2" },
    });
    expect(await readdir(dir)).not.toContain(MEMORY_JOURNAL_DIR);
  });

  it("leaves a file store's marker and epoch alone, and the store opens and works as before", async () => {
    const dir = await populated();
    const marker = await readFile(join(dir, STORE_FORMAT_FILE));
    await fileStores(dir).memory!.append("ws-1", added("mem_1"));
    expect(await readdir(join(dir, MEMORY_JOURNAL_DIR))).toContain("ws-1.jsonl");
    expect(await enterStoreFormat(dir, { appVersion: "0.8.0", mode: "write" })).toMatchObject({ status: "current" });
    expect(await readFile(join(dir, STORE_FORMAT_FILE))).toEqual(marker);
    expect((await readStoreFormat(dir))?.epoch).toBe(STORE_FORMAT_EPOCH);
    const stores = fileStores(dir);
    await stores.requests.put(request("req_2"));
    expect((await stores.requests.list()).map((r) => r.id).sort()).toEqual(["req_1", "req_2"]);
    expect(await stores.memory!.read("ws-1")).toHaveLength(1);
  });

  it("adds nothing to a SQLite store's schema, and survives conversion from files", async () => {
    const dir = await populated();
    await fileStores(dir).memory!.append("ws-1", added("mem_1"));
    await convertStoreToSqlite(dir, { appVersion: "0.8.0", publish: async () => {} });
    const target = convertedStoreDir(dir);
    const stores = sqliteStores(target);
    try {
      expect((await stores.memory!.read("ws-1")).map((e) => e.payload)).toHaveLength(1);
      await stores.memory!.append("ws-1", added("mem_2"));
      expect(Object.keys((await stores.memory!.state("ws-1")).entries).sort()).toEqual(["mem_1", "mem_2"]);
    } finally {
      stores.close?.();
    }
    const db = new DatabaseSync(join(target, SQLITE_METADATA_FILE), { readOnly: true });
    try {
      const version = Number((db.prepare("PRAGMA user_version").get() as { user_version: number }).user_version);
      expect(version).toBe(SQLITE_MIGRATIONS.length);
      expect(schemaObjects(db)).toEqual(expectedSchemaObjects(DatabaseSync, version));
    } finally {
      db.close();
    }
  });

  it("works on a fresh SQLite store without touching its database", async () => {
    const dir = await store();
    const stores = sqliteStores(dir, { unselected: true });
    try {
      await stores.memory!.append("ws-1", added("mem_1"));
      expect(await readdir(join(dir, MEMORY_JOURNAL_DIR))).toContain("ws-1.jsonl");
    } finally {
      stores.close?.();
    }
  });
});
