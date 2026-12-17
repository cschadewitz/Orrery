/** The store conformance suite (#338) against every backend Orrery ships: memory, file and SQLite (#339). */
import { describe, expect, it } from "vitest";
import { asVersionedDocumentStore, queryDocuments, InMemoryDocumentStore } from "@orrery/store";
import { fileBackend, memoryBackend, sqliteBackend } from "./backend.js";
import { runDurableInboxConformance } from "./durable-inbox-conformance.js";
import { runMailboxConformance } from "./mailbox-conformance.js";
import { runIntakeJournalConformance } from "./intake-journal-conformance.js";
import { plainDocumentStore, runStoreConformance } from "./store-conformance.js";

for (const backend of [memoryBackend, fileBackend, sqliteBackend]) {
  runStoreConformance(backend);
  runDurableInboxConformance(backend);
  runMailboxConformance(backend);
  runIntakeJournalConformance(backend);
}

describe("compatibility adapters for existing DocumentStore consumers", () => {
  type D = { id: string; kind: string };
  const docs: D[] = ["c", "a", "b", "d"].map((id, i) => ({ id, kind: i % 2 ? "x" : "y" }));

  it("a plain store gets the same query answers through the adapter as a native one", async () => {
    const plain = plainDocumentStore<D>();
    const native = new InMemoryDocumentStore<D>();
    await plain.putMany(docs);
    await native.putMany(docs);
    for (const q of [{}, { limit: 2 }, { limit: 2, after: "b" }, { where: { kind: "x" } }]) {
      expect(await queryDocuments(plain, q)).toEqual(await queryDocuments(native, q));
    }
  });

  it("a plain store is refused versioned access rather than given a racy emulation", () => {
    expect(() => asVersionedDocumentStore(plainDocumentStore<D>())).toThrow(
      expect.objectContaining({ code: "NOT_SUPPORTED", details: { capability: "document.versioned" } }),
    );
  });
});
