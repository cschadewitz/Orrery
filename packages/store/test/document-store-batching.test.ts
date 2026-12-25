/** Verifies the write-coalescing of JsonFileDocumentStore by counting real file rewrites. */
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { basename, join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { z } from "zod";

let renames = 0;
vi.mock("node:fs/promises", async (importOriginal) => {
  const real = await importOriginal<typeof import("node:fs/promises")>();
  return {
    ...real,
    default: real,
    rename: async (...args: Parameters<typeof real.rename>) => {
      // The store's lock is taken and released by renames too; only the document's own counts.
      if (basename(String(args[1])) === "docs.json") renames++;
      return real.rename(...args);
    },
  };
});

const { JsonFileDocumentStore } = await import("@orrery/store");

const DocSchema = z.object({ id: z.string(), n: z.number() });
type Doc = z.infer<typeof DocSchema>;

const dirs: string[] = [];
afterEach(async () => {
  for (const d of dirs.splice(0)) await rm(d, { recursive: true, force: true });
});

const makeStore = async () => {
  const d = await mkdtemp(join(tmpdir(), "orrery-batch-"));
  dirs.push(d);
  renames = 0;
  return new JsonFileDocumentStore<Doc>(join(d, "docs.json"), DocSchema);
};

describe("JsonFileDocumentStore write batching", () => {
  it("takes a putMany too large to pass as call arguments, in one write", async () => {
    // Past the engine's argument limit: a spread of the batch used to overflow the stack.
    const store = await makeStore();
    const docs = Array.from({ length: 200_000 }, (_, i) => ({ id: `d${i}`, n: i }));
    await store.putMany(docs);
    expect(renames).toBe(1);
    expect((await store.list()).length).toBe(docs.length);
  });

  it("writes the file once for a putMany", async () => {
    const store = await makeStore();
    await store.putMany(Array.from({ length: 50 }, (_, i) => ({ id: `d${i}`, n: i })));
    expect(renames).toBe(1);
    expect((await store.list()).length).toBe(50);
  });

  it("coalesces concurrent puts into at most two writes", async () => {
    const store = await makeStore();
    await Promise.all(Array.from({ length: 50 }, (_, i) => store.put({ id: `d${i}`, n: i })));
    expect(renames).toBeLessThanOrEqual(2);
    expect((await store.list()).length).toBe(50);
  });

  it("still writes once per sequential put", async () => {
    const store = await makeStore();
    await store.put({ id: "a", n: 1 });
    await store.put({ id: "b", n: 2 });
    expect(renames).toBe(2);
  });
});
