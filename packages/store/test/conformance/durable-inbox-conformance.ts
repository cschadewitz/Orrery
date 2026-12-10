/**
 * Conformance for the durable inbox base (`durable-inbox.ts`; #450, shared with #375's peer
 * mailboxes): append-unique by key, the per-inbox and per-stream sequence, consumer cursors and
 * fencing, run against every backend. `store-conformance.test.ts` calls it for memory, file and
 * SQLite. Two `inbox()` handles on one durable root stand in for two processes.
 */
import { appendFile, mkdir, readdir, readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { z } from "zod";
import { INBOX_MAX_RECORD_BYTES, inboxDigest, type InboxItem, type InboxRecord } from "@orrery/store";
import type { BackendInstance, ConformanceBackend } from "./backend.js";

const BodySchema = z.object({ text: z.string(), n: z.number().default(0) });
type Body = z.infer<typeof BodySchema>;
const body = (text: string, n = 0): Body => ({ text, n });

export function runDurableInboxConformance(backend: ConformanceBackend): void {
  const durable = backend.capabilities.capabilities.durable;
  const open: BackendInstance[] = [];
  const create = async () => {
    const instance = await backend.create();
    open.push(instance);
    return instance;
  };
  const inboxOf = (b: BackendInstance) => b.inbox("inbox", BodySchema);

  describe(`durable inbox conformance: ${backend.name}`, () => {
    afterEach(async () => {
      for (const instance of open.splice(0)) await instance.dispose();
    });

    it("appends once per key: the same content replays the stored item, other content is a conflict", async () => {
      const b = await create();
      const inbox = inboxOf(b);
      const first = await inbox.append("in", { key: "k1", body: body("a") });
      expect(first).toMatchObject({ fresh: true, item: { seq: 0, key: "k1", streamSeq: 0, body: { text: "a" } } });
      expect(first.item.digest).toBe(inboxDigest({ text: "a", n: 0 }));
      // From another handle too, and with the key order of the body changed.
      const again = await inboxOf(b).append("in", { key: "k1", body: { n: 0, text: "a" } });
      expect(again).toEqual({ fresh: false, item: first.item });
      await expect(inboxOf(b).append("in", { key: "k1", body: body("b") })).rejects.toMatchObject({
        code: "RETRY_CONFLICT",
        details: { reason: "key-conflict", seq: 0 },
      });
      // A caller digest decides what "the same" means: the original is returned, unchanged.
      await inbox.append("in", { key: "k2", body: body("x", 1), digest: "d-1" });
      const replay = await inbox.append("in", { key: "k2", body: body("x", 2), digest: "d-1" });
      expect(replay).toMatchObject({ fresh: false, item: { seq: 1, body: { n: 1 } } });
      expect((await inbox.read("in")).map((r) => r.seq)).toEqual([0, 1]);
    });

    it("lets exactly one of several concurrent appends under one key write, across handles", async () => {
      const b = await create();
      const results = await Promise.all(
        Array.from({ length: 6 }, (_, i) =>
          inboxOf(b)
            .append("in", { key: "same", body: body(`t`) })
            .then((r) => [i, r] as const),
        ),
      );
      expect(results.filter(([, r]) => r.fresh)).toHaveLength(1);
      expect(new Set(results.map(([, r]) => r.item.seq))).toEqual(new Set([0]));
      expect(await inboxOf(b).read("in")).toHaveLength(1);
    });

    it("sequences each inbox gap-free across handles, and each stream within it", async () => {
      const b = await create();
      const handles = [inboxOf(b), inboxOf(b)];
      await Promise.all(
        Array.from({ length: 8 }, (_, i) =>
          handles[i % 2]!.append(`in-${i % 2}`, {
            key: `k${i}`,
            body: body(`t${i}`),
            stream: i % 4 < 2 ? "alice" : "bob",
          }),
        ),
      );
      for (const id of ["in-0", "in-1"]) {
        const items = await inboxOf(b).items(id);
        expect(items.map((i) => i.seq)).toEqual([0, 1, 2, 3]);
        for (const stream of ["alice", "bob"])
          expect(items.filter((i) => i.stream === stream).map((i) => i.streamSeq)).toEqual([0, 1]);
      }
      expect((await inboxOf(b).items("in-0", { stream: "alice" })).every((i) => i.stream === "alice")).toBe(true);
      expect(await inboxOf(b).items("in-0", { after: 1, limit: 1 })).toMatchObject([{ seq: 2 }]);
      expect(await inboxOf(b).list()).toEqual(["in-0", "in-1"]);
      expect(await inboxOf(b).read("in-none")).toEqual([]);
      expect(await inboxOf(b).state("in-none")).toEqual({ nextSeq: 0, cursors: {} });
    });

    it("keeps a durable, forward-only cursor per named consumer", async () => {
      const b = await create();
      const inbox = inboxOf(b);
      for (const k of ["a", "b", "c"]) await inbox.append("in", { key: k, body: body(k) });
      expect((await inbox.pending("in", "router")).map((i) => i.key)).toEqual(["a", "b", "c"]);
      expect(await inbox.advance("in", "router", 1)).toEqual({ after: 1, fresh: true });
      // Another handle sees it; another consumer is not affected by it.
      expect((await inboxOf(b).pending("in", "router")).map((i) => i.key)).toEqual(["c"]);
      expect((await inboxOf(b).pending("in", "coordinator")).map((i) => i.key)).toEqual(["a", "b", "c"]);
      expect(await inboxOf(b).advance("in", "router", 1)).toEqual({ after: 1, fresh: false });
      await expect(inbox.advance("in", "router", 0)).rejects.toMatchObject({
        code: "REVISION_STALE",
        details: { reason: "cursor-behind", current: 1 },
      });
      // The log holds 4 records now (3 items, 1 cursor); a cursor never points past the last.
      await expect(inbox.advance("in", "router", 4)).rejects.toMatchObject({
        code: "INBOX_INVALID",
        details: { reason: "cursor-past-end" },
      });
      expect(await inbox.advance("in", "router", 3)).toEqual({ after: 3, fresh: true });
      expect(await inbox.pending("in", "router")).toEqual([]);
      expect(await inboxOf(b).state("in")).toEqual({ nextSeq: 5, cursors: { router: 3 } });
    });

    it("fences writes: once a fence exists only its current holder writes, a replay included", async () => {
      const b = await create();
      const inbox = inboxOf(b);
      await inbox.append("in", { key: "early", body: body("e") });
      await expect(
        inbox.append("in", { key: "x", body: body("x") }, { fence: { holder: "daemon-a", token: 1 } }),
      ).rejects.toMatchObject({ code: "REVISION_STALE", details: { reason: "fence-unknown" } });
      const a = await inbox.acquireFence("in", "daemon-a");
      expect(a).toEqual({ holder: "daemon-a", token: 1 });
      await expect(inbox.append("in", { key: "x", body: body("x") })).rejects.toMatchObject({
        details: { reason: "fence-required" },
      });
      await inbox.append("in", { key: "x", body: body("x") }, { fence: a });
      await expect(
        inbox.append("in", { key: "y", body: body("y") }, { fence: { holder: "daemon-b", token: 1 } }),
      ).rejects.toMatchObject({ details: { reason: "fence-stale" } });

      const fenceB = await inboxOf(b).acquireFence("in", "daemon-b");
      expect(fenceB.token).toBe(2);
      for (const write of [
        () => inbox.append("in", { key: "y", body: body("y") }, { fence: a }),
        () => inbox.append("in", { key: "x", body: body("x") }, { fence: a }),
        () => inbox.advance("in", "router", 0, { fence: a }),
      ])
        await expect(write()).rejects.toMatchObject({
          code: "REVISION_STALE",
          details: { reason: "fence-stale", token: 1, current: 2 },
        });
      await inboxOf(b).advance("in", "router", 0, { fence: fenceB });
      expect(await inbox.state("in")).toMatchObject({ fence: fenceB, cursors: { router: 0 } });
      // Racing acquisitions each get their own token.
      const tokens = await Promise.all([inboxOf(b).acquireFence("in", "c"), inboxOf(b).acquireFence("in", "d")]);
      expect(tokens.map((t) => t.token).sort()).toEqual([3, 4]);
    });

    it("runs the guard under the lock before a new record only, and writes nothing it refuses", async () => {
      const b = await create();
      const inbox = inboxOf(b);
      const refuse = () => {
        throw new Error("lease lost");
      };
      await expect(inbox.append("in", { key: "k", body: body("k") }, { guard: refuse })).rejects.toThrow("lease lost");
      await expect(inbox.acquireFence("in", "a", { guard: refuse })).rejects.toThrow("lease lost");
      expect(await inbox.read("in")).toEqual([]);
      await inbox.append("in", { key: "k", body: body("k") });
      let calls = 0;
      const replay = await inbox.append("in", { key: "k", body: body("k") }, { guard: () => void calls++ });
      expect({ fresh: replay.fresh, calls }).toEqual({ fresh: false, calls: 0 });
    });

    it("writes only at the caller's expected seq, so a check and its write cannot be split", async () => {
      const b = await create();
      const inbox = inboxOf(b);
      await inbox.append("in", { key: "a", body: body("a") }, { expectedSeq: 0 });
      await expect(inbox.append("in", { key: "b", body: body("b") }, { expectedSeq: 0 })).rejects.toMatchObject({
        code: "REVISION_STALE",
        details: { reason: "moved", nextSeq: 1 },
      });
      // A replay writes nothing, so it does not need the boundary.
      expect((await inbox.append("in", { key: "a", body: body("a") }, { expectedSeq: 7 })).fresh).toBe(false);
      expect(await inbox.read("in")).toHaveLength(1);
    });

    it("refuses ids, names, bodies and sizes it does not accept, writing nothing", async () => {
      const b = await create();
      const inbox = inboxOf(b);
      for (const id of ["../in", "a/b", "", "In", "con", "-in"])
        await expect(inbox.append(id, { key: "k", body: body("k") })).rejects.toMatchObject({ code: "INBOX_INVALID" });
      const refusals: [() => Promise<unknown>, string][] = [
        [() => inbox.append("in", { key: "", body: body("k") }), "key"],
        [() => inbox.append("in", { key: "k", body: { text: 1 } as never }), "body"],
        [() => inbox.append("in", { key: "k", body: body("k"), stream: "a/b" }), "stream"],
        [() => inbox.append("in", { key: "k", body: body("x".repeat(INBOX_MAX_RECORD_BYTES)) }), "too-large"],
        [() => inbox.advance("in", "../r", 0), "consumer"],
        [() => inbox.advance("in", "r", -1), "cursor"],
        [() => inbox.acquireFence("in", ""), "holder"],
      ];
      for (const [write, reason] of refusals)
        await expect(write()).rejects.toMatchObject({ code: "INBOX_INVALID", details: { reason } });
      expect(await inbox.list()).toEqual([]);
    });

    it("hands out copies: changing a returned item changes nothing stored", async () => {
      const b = await create();
      const inbox = inboxOf(b);
      const input = body("a");
      const { item } = await inbox.append("in", { key: "k", body: input });
      input.text = "changed";
      item.body.text = "changed";
      (await inbox.read("in"))[0]!.seq = 9;
      expect((await inbox.get("in", "k"))?.body.text).toBe("a");
      expect((await inbox.read("in"))[0]!.seq).toBe(0);
    });

    if (durable) {
      const fileOf = (b: BackendInstance, id: string) => join(b.dir!, "inbox", `${id}.jsonl`);
      const line = (record: InboxRecord<Body>) => JSON.stringify(record) + "\n";
      const item = (seq: number, key: string): InboxItem<Body> => ({
        type: "inbox.item",
        seq,
        at: "2026-12-10T00:00:00.000Z",
        key,
        digest: inboxDigest(body(key)),
        streamSeq: seq,
        body: body(key),
      });

      it("reads without writing: no directory, lock or repair comes from a read", async () => {
        const b = await create();
        const inbox = inboxOf(b);
        expect(await inbox.read("in")).toEqual([]);
        expect(await inbox.state("in")).toEqual({ nextSeq: 0, cursors: {} });
        expect(await inbox.list()).toEqual([]);
        expect(await readdir(b.dir!)).not.toContain("inbox");
        await inbox.append("in", { key: "a", body: body("a") });
        await appendFile(fileOf(b, "in"), '{"type":"inbox.item","se');
        const before = await readFile(fileOf(b, "in"));
        expect(await inbox.items("in")).toHaveLength(1);
        expect(await readFile(fileOf(b, "in"))).toEqual(before);
        // The next write drops the torn tail and continues the sequence.
        expect((await inbox.append("in", { key: "b", body: body("b") })).item.seq).toBe(1);
        expect((await readFile(fileOf(b, "in"), "utf8")).endsWith("}\n")).toBe(true);
      });

      it("returns, synced, an item a lost acknowledgement left on disk, finishing a missing newline", async () => {
        const b = await create();
        await mkdir(join(b.dir!, "inbox"), { recursive: true });
        await writeFile(fileOf(b, "in"), line(item(0, "a")) + JSON.stringify(item(1, "b")));
        expect(await inboxOf(b).items("in")).toHaveLength(1); // the unterminated record is not committed yet
        const replay = await inboxOf(b).append("in", { key: "b", body: body("b") });
        expect(replay).toMatchObject({ fresh: false, item: { seq: 1, key: "b" } });
        expect((await inboxOf(b).items("in")).map((i) => i.key)).toEqual(["a", "b"]);
        expect((await inboxOf(b).append("in", { key: "c", body: body("c") })).item.seq).toBe(2);
      });

      it("fails closed on a stored log that does not replay", async () => {
        const b = await create();
        await mkdir(join(b.dir!, "inbox"), { recursive: true });
        const cases: [string, string][] = [
          ["garbage", line(item(0, "a")) + "not json\n"],
          ["gap", line(item(0, "a")) + line(item(2, "b"))],
          ["duplicate key", line(item(0, "a")) + line({ ...item(1, "a"), streamSeq: 1 })],
          ["body", line({ ...item(0, "a"), body: { text: 5 } as never })],
          [
            "cursor back",
            line(item(0, "a")) +
              line({ type: "inbox.cursor", seq: 1, at: "t", consumer: "r", after: 0 }) +
              line({ type: "inbox.cursor", seq: 2, at: "t", consumer: "r", after: 0 }),
          ],
          ["fence skip", line({ type: "inbox.fence", seq: 0, at: "t", holder: "a", token: 2 })],
        ];
        for (const [name, content] of cases) {
          const id = name.replace(" ", "-");
          await writeFile(fileOf(b, id), content);
          await expect(inboxOf(b).read(id), name).rejects.toMatchObject({ code: "INBOX_INVALID" });
          await expect(inboxOf(b).append(id, { key: "z", body: body("z") }), name).rejects.toThrow();
          expect(await readFile(fileOf(b, id), "utf8"), name).toBe(content);
        }
      });
    }
  });
}
