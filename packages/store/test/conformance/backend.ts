/**
 * What the store conformance suite (#338) needs from a backend. A new backend (SQLite, #339)
 * implements `ConformanceBackend` and calls `runStoreConformance` with it; nothing in the suite
 * knows which backend it is testing beyond the capability matrix it declares.
 */
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { ZodType } from "zod";
import { FakeClock } from "@orrery/core";
import {
  fileStores,
  FILE_STORE_CAPABILITIES,
  InMemoryDocumentStore,
  InMemoryDurableInbox,
  JsonFileDocumentStore,
  JsonlDurableInbox,
  memoryStores,
  MEMORY_STORE_CAPABILITIES,
  sqliteCollection,
  sqliteStores,
  SQLITE_STORE_CAPABILITIES,
  type DocumentStore,
  type DurableInbox,
  type StoreCapabilityMatrix,
  type Stores,
} from "@orrery/store";

/** One empty store root, opened as often as a test needs. */
export interface BackendInstance {
  clock: FakeClock;
  /**
   * A handle on this root. A backend that is `crossProcess` returns a *new* handle each call,
   * with no state shared in memory, so two handles stand in for two processes; an in-process
   * backend returns the same one.
   */
  stores(): Stores;
  /** A document collection called `name` on this root; a new handle per call, as `stores()`. */
  collection<T extends { id: string }>(name: string, schema: ZodType<T>): DocumentStore<T>;
  /**
   * A durable inbox (`durable-inbox.ts`) called `name` on this root; a new handle per call, as
   * `stores()`. Every durable backend keeps it in files under the root, as the memory journal.
   */
  inbox<T>(name: string, schema: ZodType<T>): DurableInbox<T>;
  /** The root on disk, for a backend that has one; fault injection tests use it. */
  dir?: string;
  dispose(): Promise<void>;
}

export interface ConformanceBackend {
  name: string;
  capabilities: StoreCapabilityMatrix;
  create(): Promise<BackendInstance>;
}

export const memoryBackend: ConformanceBackend = {
  name: "memory",
  capabilities: MEMORY_STORE_CAPABILITIES,
  async create() {
    const clock = new FakeClock();
    const stores = memoryStores(clock);
    const collections = new Map<string, DocumentStore<never>>();
    const inboxes = new Map<string, DurableInbox<never>>();
    return {
      clock,
      stores: () => stores,
      collection<T extends { id: string }>(name: string) {
        if (!collections.has(name)) collections.set(name, new InMemoryDocumentStore<never>());
        return collections.get(name) as unknown as DocumentStore<T>;
      },
      inbox<T>(name: string, schema: ZodType<T>) {
        if (!inboxes.has(name)) inboxes.set(name, new InMemoryDurableInbox<never>(schema as ZodType<never>, clock));
        return inboxes.get(name) as unknown as DurableInbox<T>;
      },
      dispose: async () => {},
    };
  },
};

export const fileBackend: ConformanceBackend = {
  name: "file",
  capabilities: FILE_STORE_CAPABILITIES,
  async create() {
    const clock = new FakeClock();
    const dir = await mkdtemp(join(tmpdir(), "orrery-conformance-"));
    return {
      clock,
      dir,
      stores: () => fileStores(dir, clock),
      collection: <T extends { id: string }>(name: string, schema: ZodType<T>) =>
        new JsonFileDocumentStore<T>(join(dir, `${name}.json`), schema),
      inbox: <T>(name: string, schema: ZodType<T>) => new JsonlDurableInbox<T>(join(dir, name), schema, { clock }),
      dispose: () => rm(dir, { recursive: true, force: true }),
    };
  },
};

/**
 * The SQLite metadata backend (#339). Every `stores()` and `collection()` is a new connection, so
 * two handles contend the way two processes do; all of them are closed on dispose.
 */
export const sqliteBackend: ConformanceBackend = {
  name: "sqlite",
  capabilities: SQLITE_STORE_CAPABILITIES,
  async create() {
    const clock = new FakeClock();
    const dir = await mkdtemp(join(tmpdir(), "orrery-conformance-sqlite-"));
    const handles: { close(): void }[] = [];
    return {
      clock,
      dir,
      stores: () => {
        const stores = sqliteStores(dir, { clock });
        handles.push({ close: () => stores.close?.() });
        return stores;
      },
      collection: <T extends { id: string }>(name: string, schema: ZodType<T>) => {
        const collection = sqliteCollection<T>(dir, name, schema);
        handles.push({ close: () => collection.collection.db.close() });
        return collection;
      },
      // Files beside the database, not a table: the memory journal's precedent (no migration, no epoch).
      inbox: <T>(name: string, schema: ZodType<T>) => new JsonlDurableInbox<T>(join(dir, name), schema, { clock }),
      dispose: async () => {
        for (const handle of handles.splice(0)) handle.close();
        await rm(dir, { recursive: true, force: true });
      },
    };
  },
};
