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
import {
  INBOX_MAX_LOG_BYTES,
  INBOX_MAX_RECORD_BYTES,
  inboxDigest,
  type InboxItem,
  type InboxRecord,
} from "@orrery/store";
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
      // settleTail is authorized like a write, whether or not there is anything to settle.
      await expect(inbox.settleTail("in", { fence: a })).rejects.toMatchObject({
        code: "REVISION_STALE",
        details: { reason: "fence-stale", token: 1, current: 2 },
      });
      // Neither the current fence nor a takeover guard on a fenced inbox: refused (#1874 review).
      for (const options of [undefined, {}])
        await expect(inbox.settleTail("in", options)).rejects.toMatchObject({
          code: "REVISION_STALE",
          details: { reason: "fence-required", current: 2 },
        });
      // A takeover guard stands in for the fence only by passing.
      await expect(
        inbox.settleTail("in", {
          guard: () => {
            throw new Error("lease lost");
          },
        }),
      ).rejects.toThrow("lease lost");
      expect(await inbox.settleTail("in", { guard: () => {} })).toEqual({ settled: undefined });
      expect(await inbox.settleTail("in", { fence: fenceB })).toEqual({ settled: undefined });
      await inboxOf(b).advance("in", "router", 0, { fence: fenceB });
      expect(await inbox.state("in")).toMatchObject({ fence: fenceB, cursors: { router: 0 } });
      // Racing acquisitions each get their own token.
      const tokens = await Promise.all([inboxOf(b).acquireFence("in", "c"), inboxOf(b).acquireFence("in", "d")]);
      expect(tokens.map((t) => t.token).sort()).toEqual([3, 4]);
    });

    it("awaits the guard under the lock on every write, a replay included, and writes nothing it refuses", async () => {
      const b = await create();
      const inbox = inboxOf(b);
      const refuse = () => {
        throw new Error("lease lost");
      };
      // An async refusal counts as much as a sync one (a LeaseStore check is async).
      const refuseLater = async () => {
        await new Promise((resolve) => setTimeout(resolve, 1));
        throw new Error("lease lost later");
      };
      await expect(inbox.append("in", { key: "k", body: body("k") }, { guard: refuse })).rejects.toThrow("lease lost");
      await expect(inbox.append("in", { key: "k", body: body("k") }, { guard: refuseLater })).rejects.toThrow(
        "lease lost later",
      );
      await expect(inbox.acquireFence("in", "a", { guard: refuseLater })).rejects.toThrow("lease lost later");
      await expect(inbox.advance("in", "r", 0, { guard: refuseLater })).rejects.toThrow("lease lost later");
      await expect(inbox.settleTail("in", { guard: refuseLater })).rejects.toThrow("lease lost later");
      expect(await inbox.read("in")).toEqual([]);
      expect(await inbox.list()).toEqual([]);
      await inbox.append("in", { key: "k", body: body("k") });
      let calls = 0;
      const replay = await inbox.append("in", { key: "k", body: body("k") }, { guard: () => void calls++ });
      expect({ fresh: replay.fresh, calls }).toEqual({ fresh: false, calls: 1 });
      // A writer that lost its lease is not told its item is stored, either.
      await expect(inbox.append("in", { key: "k", body: body("k") }, { guard: refuseLater })).rejects.toThrow(
        "lease lost later",
      );
      expect(await inbox.read("in")).toHaveLength(1);
    });

    it("keeps one gap-free sequence while async guards hold writes open", async () => {
      const b = await create();
      const slow = async () => new Promise<void>((resolve) => setTimeout(resolve, 2));
      await Promise.all(
        Array.from({ length: 6 }, (_, i) =>
          inboxOf(b).append("in", { key: `k${i % 3}`, body: body(`t${i % 3}`) }, { guard: slow }),
        ),
      );
      expect((await inboxOf(b).read("in")).map((r) => r.seq)).toEqual([0, 1, 2]);
    });

    it("makes the stream part of an item's identity", async () => {
      const b = await create();
      const inbox = inboxOf(b);
      await inbox.append("in", { key: "k", body: body("k"), stream: "alice" });
      for (const stream of ["bob", undefined])
        await expect(
          inbox.append("in", { key: "k", body: body("k"), ...(stream ? { stream } : {}) }),
        ).rejects.toMatchObject({ code: "RETRY_CONFLICT", details: { reason: "key-conflict", seq: 0 } });
      expect((await inbox.append("in", { key: "k", body: body("k"), stream: "alice" })).fresh).toBe(false);
    });

    it("reads a cursor only from what the log holds, whatever the consumer's name", async () => {
      const b = await create();
      const inbox = inboxOf(b);
      for (const k of ["a", "b"]) await inbox.append("in", { key: k, body: body(k) });
      for (const consumer of ["constructor", "toString", "hasOwnProperty", "valueOf"]) {
        const state = await inbox.state("in");
        expect(state.cursors[consumer], consumer).toBeUndefined();
        expect(consumer in state.cursors, consumer).toBe(false);
        expect(
          (await inbox.pending("in", consumer)).map((i) => i.key),
          consumer,
        ).toEqual(["a", "b"]);
      }
      await inbox.advance("in", "constructor", 0);
      expect((await inbox.pending("in", "constructor")).map((i) => i.key)).toEqual(["b"]);
      expect((await inbox.state("in")).cursors).toEqual({ constructor: 0 });
      expect((await inbox.pending("in", "toString")).map((i) => i.key)).toEqual(["a", "b"]);
    });

    it("stores a body as given and parses it once per read, so a write returns what a read does", async () => {
      const b = await create();
      const shout = b.inbox(
        "shout",
        z.string().transform((s) => `${s}!`),
      );
      const { item } = await shout.append("in", { key: "k", body: "a" });
      expect(item.body).toBe("a!");
      expect(
        (
          await b
            .inbox(
              "shout",
              z.string().transform((s) => `${s}!`),
            )
            .get("in", "k")
        )?.body,
      ).toBe("a!");
      expect((await shout.items("in")).map((i) => i.body)).toEqual(["a!"]);
      expect(await shout.append("in", { key: "k", body: "a" })).toEqual({ fresh: false, item });
      expect(item.digest).toBe(inboxDigest("a"));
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
        v: 1,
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

      // Another writer wrote a whole record and lost its newline (and acknowledgement) before it
      // could finish. Committed means newline-terminated for readers and writers alike: no write
      // publishes such a record; only `settleTail`, authorized on its own, does.
      const fence = (seq: number, holder: string, token: number): InboxRecord<Body> => ({
        type: "inbox.fence",
        v: 1,
        seq,
        at: "t",
        holder,
        token,
      });
      const other = (seq: number, key: string, streamSeq = seq): InboxItem<Body> => ({
        ...item(seq, key),
        streamSeq,
        digest: "other",
        body: body("other"),
      });
      const seed = async (b: BackendInstance, content: string) => {
        await mkdir(join(b.dir!, "inbox"), { recursive: true });
        await writeFile(fileOf(b, "in"), content);
        return content;
      };
      const unsettled = (seq: number) => ({ code: "REVISION_STALE", details: { reason: "tail-unsettled", seq } });

      it("publishes another writer's unterminated record only through settleTail, never from a refused write", async () => {
        const b = await create();
        const content = await seed(b, line(item(0, "a")) + JSON.stringify(other(1, "k")));
        const visible = async () => ({
          keys: (await inboxOf(b).items("in")).map((i) => i.key),
          state: await inboxOf(b).state("in"),
          bytes: await readFile(fileOf(b, "in"), "utf8"),
        });
        const before = await visible();
        expect(before).toEqual({ keys: ["a"], state: { nextSeq: 1, cursors: {} }, bytes: content });
        // Every write that would append is refused, the conflicting one under the tail's own key
        // included, and readers see exactly what they saw before.
        for (const write of [
          () => inboxOf(b).append("in", { key: "k", body: body("k") }),
          () => inboxOf(b).append("in", { key: "k", body: body("other"), digest: "other" }),
          () => inboxOf(b).append("in", { key: "z", body: body("z") }, { expectedSeq: 1 }),
          () => inboxOf(b).advance("in", "r", 0),
          () => inboxOf(b).acquireFence("in", "h"),
        ]) {
          await expect(write()).rejects.toMatchObject(unsettled(1));
          expect(await visible()).toEqual(before);
        }
        // A replay of a committed record appends nothing, so it is answered.
        expect(await inboxOf(b).append("in", { key: "a", body: body("a") })).toMatchObject({ fresh: false });
        expect(await visible()).toEqual(before);

        // Settling is the operation that publishes it, and says so.
        expect(await inboxOf(b).settleTail("in")).toEqual({ settled: other(1, "k") });
        const after = await visible();
        expect(after.keys).toEqual(["a", "k"]);
        expect(after.state.nextSeq).toBe(2);
        expect(after.bytes).toBe(content + "\n");
        // From then on it is committed like any record: other content conflicts, the same replays.
        await expect(inboxOf(b).append("in", { key: "k", body: body("k") })).rejects.toMatchObject({
          code: "RETRY_CONFLICT",
          details: { reason: "key-conflict", seq: 1 },
        });
        expect(await visible()).toEqual(after);
        expect(await inboxOf(b).append("in", { key: "k", body: body("other"), digest: "other" })).toMatchObject({
          fresh: false,
          item: { seq: 1, digest: "other" },
        });
        // Nothing left to settle: nothing changes.
        expect(await inboxOf(b).settleTail("in")).toEqual({ settled: undefined });
        expect(await visible()).toEqual(after);
      });

      it("returns an item a lost acknowledgement left on disk once its writer settles it", async () => {
        const b = await create();
        await seed(b, line(item(0, "a")) + JSON.stringify(item(1, "b")));
        await expect(inboxOf(b).append("in", { key: "b", body: body("b") })).rejects.toMatchObject(unsettled(1));
        expect((await inboxOf(b).settleTail("in")).settled).toMatchObject({ seq: 1, key: "b" });
        const replay = await inboxOf(b).append("in", { key: "b", body: body("b") });
        expect(replay).toMatchObject({ fresh: false, item: { seq: 1, key: "b" } });
        expect((await inboxOf(b).append("in", { key: "c", body: body("c") })).item.seq).toBe(2);
      });

      it("never wedges a positional key behind another writer's tail: settle, then retry", async () => {
        const b = await create();
        await seed(b, line(item(0, "seq:0")) + JSON.stringify(other(1, "seq:1")));
        // A mailbox journal's writer: the next position, at the seq its own read saw.
        const appendNext = async () => {
          const at = (await inboxOf(b).state("in")).nextSeq;
          return inboxOf(b).append("in", { key: `seq:${at}`, body: body("mine") }, { expectedSeq: at });
        };
        await expect(appendNext()).rejects.toMatchObject(unsettled(1));
        expect((await inboxOf(b).settleTail("in")).settled).toMatchObject({ seq: 1, key: "seq:1" });
        expect(await appendNext()).toMatchObject({ fresh: true, item: { seq: 2, key: "seq:2" } });
        expect((await inboxOf(b).items("in")).map((i) => i.key)).toEqual(["seq:0", "seq:1", "seq:2"]);
      });

      it("authorizes settleTail like a write: a refused settle changes no byte and nothing a reader sees", async () => {
        const b = await create();
        const content = await seed(
          b,
          line(fence(0, "a", 1)) + line(fence(1, "b", 2)) + JSON.stringify({ ...other(2, "k"), streamSeq: 0 }),
        );
        const refuse = () => {
          throw new Error("lease lost");
        };
        for (const [options, expected] of [
          // Neither the current fence nor a takeover guard: a default settle on a fenced inbox.
          [{}, { code: "REVISION_STALE", details: { reason: "fence-required", current: 2 } }],
          [{ fence: { holder: "a", token: 1 } }, { code: "REVISION_STALE", details: { reason: "fence-stale" } }],
          [{ fence: { holder: "a", token: 2 } }, { code: "REVISION_STALE", details: { reason: "fence-stale" } }],
          [{ fence: { holder: "b", token: 2 }, guard: refuse }, { message: "lease lost" }],
          [{ guard: async () => refuse() }, { message: "lease lost" }],
        ] as const) {
          await expect(inboxOf(b).settleTail("in", options)).rejects.toMatchObject(expected);
          expect(await readFile(fileOf(b, "in"), "utf8")).toBe(content);
          expect(await inboxOf(b).items("in")).toEqual([]);
        }
        // The current holder settles it, its guard awaited under the lock.
        let guarded = 0;
        const guard = async () => void guarded++;
        expect(await inboxOf(b).settleTail("in", { fence: { holder: "b", token: 2 }, guard })).toMatchObject({
          settled: { seq: 2, key: "k" },
        });
        expect(guarded).toBe(1);
      });

      it("refuses a default-options settle on a fenced inbox, changing nothing; a takeover guard then settles it", async () => {
        const b = await create();
        // A fenced inbox whose current holder (b, token 2) crashed after writing a whole item and
        // before its newline: only its fence, or a takeover that passes its guard, may publish it.
        const content = await seed(
          b,
          line(fence(0, "a", 1)) + line(fence(1, "b", 2)) + JSON.stringify({ ...other(2, "k"), streamSeq: 0 }),
        );
        const visible = async () => ({
          bytes: await readFile(fileOf(b, "in"), "utf8"),
          records: await inboxOf(b).read("in"),
          items: await inboxOf(b).items("in"),
          get: await inboxOf(b).get("in", "k"),
          pending: await inboxOf(b).pending("in", "router"),
          state: await inboxOf(b).state("in"),
        });
        const before = await visible();
        expect(before).toEqual({
          bytes: content,
          records: [fence(0, "a", 1), fence(1, "b", 2)],
          items: [],
          get: undefined,
          pending: [],
          state: { nextSeq: 2, cursors: {}, fence: { holder: "b", token: 2 } },
        });
        for (const settle of [() => inboxOf(b).settleTail("in"), () => inboxOf(b).settleTail("in", {})]) {
          await expect(settle()).rejects.toMatchObject({
            code: "REVISION_STALE",
            details: { reason: "fence-required", current: 2 },
          });
          expect(await visible()).toEqual(before);
        }
        // The refused settle published nothing a later write could build on either.
        await expect(
          inboxOf(b).append("in", { key: "z", body: body("z") }, { fence: { holder: "b", token: 2 } }),
        ).rejects.toMatchObject(unsettled(2));
        expect(await visible()).toEqual(before);

        // The approved takeover: no fence, a guard that passes (awaited once, under the lock).
        let guarded = 0;
        const guard = async () => void guarded++;
        expect(await inboxOf(b).settleTail("in", { guard })).toEqual({ settled: { ...other(2, "k"), streamSeq: 0 } });
        expect(guarded).toBe(1);
        expect(await readFile(fileOf(b, "in"), "utf8")).toBe(content + "\n");
        expect((await inboxOf(b).items("in")).map((i) => i.key)).toEqual(["k"]);
        expect(await inboxOf(b).acquireFence("in", "c", { guard })).toEqual({ holder: "c", token: 3 });

        // Unfenced recovery is unchanged: a default settle publishes the tail.
        await seed(b, line(item(0, "a")) + JSON.stringify(other(1, "k")));
        expect(await inboxOf(b).settleTail("in")).toEqual({ settled: other(1, "k") });
      });

      it("lets a caller taking a fenced inbox over settle with its guard alone, then acquire", async () => {
        const b = await create();
        await seed(b, line(fence(0, "a", 1)) + JSON.stringify({ ...other(1, "k"), streamSeq: 0 }));
        const guard = () => {};
        await expect(inboxOf(b).acquireFence("in", "c", { guard })).rejects.toMatchObject(unsettled(1));
        expect((await inboxOf(b).settleTail("in", { guard })).settled).toMatchObject({ seq: 1 });
        expect(await inboxOf(b).acquireFence("in", "c", { guard })).toEqual({ holder: "c", token: 2 });

        // A fence whose acquirer crashed before its newline: settled, it is the current fence.
        await seed(b, line(fence(0, "a", 1)) + JSON.stringify(fence(1, "b", 2)));
        // Its old holder is still current for the committed log, so it is told to settle, not stale.
        await expect(
          inboxOf(b).append("in", { key: "z", body: body("z") }, { fence: { holder: "a", token: 1 } }),
        ).rejects.toMatchObject(unsettled(1));
        expect((await inboxOf(b).settleTail("in", { fence: { holder: "a", token: 1 } })).settled).toEqual(
          fence(1, "b", 2),
        );
        await expect(
          inboxOf(b).append("in", { key: "z", body: body("z") }, { fence: { holder: "a", token: 1 } }),
        ).rejects.toMatchObject({ code: "REVISION_STALE", details: { reason: "fence-stale", current: 2 } });
        expect((await inboxOf(b).state("in")).fence).toEqual({ holder: "b", token: 2 });

        // A cursor move: settled, then other consumers and appends go on, and the move is kept.
        await seed(
          b,
          line(item(0, "a")) + JSON.stringify({ type: "inbox.cursor", v: 1, seq: 1, at: "t", consumer: "r", after: 0 }),
        );
        await inboxOf(b).settleTail("in");
        expect((await inboxOf(b).append("in", { key: "z", body: body("z") })).item.seq).toBe(2);
        expect(await inboxOf(b).advance("in", "q", 2)).toEqual({ after: 2, fresh: true });
        expect((await inboxOf(b).state("in")).cursors).toEqual({ r: 0, q: 2 });
      });

      it("refuses, changing nothing, to settle an unterminated record that could not follow the log", async () => {
        const b = await create();
        for (const tail of [
          JSON.stringify(item(5, "k")),
          JSON.stringify({ ...item(1, "k"), body: { text: 5 } }),
          JSON.stringify(fence(1, "b", 3)),
          JSON.stringify({ hello: "world" }),
        ]) {
          const content = await seed(b, line(item(0, "a")) + tail);
          await expect(inboxOf(b).settleTail("in"), tail).rejects.toMatchObject({ code: "INBOX_INVALID" });
          for (const write of [
            () => inboxOf(b).append("in", { key: "z", body: body("z") }),
            () => inboxOf(b).acquireFence("in", "c"),
          ])
            await expect(write(), tail).rejects.toMatchObject(unsettled(1));
          expect(await readFile(fileOf(b, "in"), "utf8"), tail).toBe(content);
          expect(await inboxOf(b).items("in"), tail).toHaveLength(1);
        }
      });

      it("leaves a torn tail to the next append: settleTail does not touch it", async () => {
        const b = await create();
        const content = await seed(b, line(item(0, "a")) + '{"type":"inbox.item","se');
        expect(await inboxOf(b).settleTail("in")).toEqual({ settled: undefined });
        expect(await readFile(fileOf(b, "in"), "utf8")).toBe(content);
        expect((await inboxOf(b).append("in", { key: "b", body: body("b") })).item.seq).toBe(1);
      });

      it("bounds the log: a write that would take it past INBOX_MAX_LOG_BYTES is refused", async () => {
        const b = await create();
        const big = { ...item(0, "big"), body: body("x".repeat(INBOX_MAX_LOG_BYTES)) };
        const content = await seed(b, line(big));
        await expect(inboxOf(b).append("in", { key: "z", body: body("z") })).rejects.toMatchObject({
          code: "INBOX_INVALID",
          details: { reason: "too-large-log" },
        });
        expect((await readFile(fileOf(b, "in"))).length).toBe(Buffer.byteLength(content));
      });

      it("lists only inboxes holding a committed record", async () => {
        const b = await create();
        await mkdir(join(b.dir!, "inbox"), { recursive: true });
        await writeFile(fileOf(b, "torn"), '{"type":"inbox.item","se');
        await writeFile(fileOf(b, "empty"), "");
        await writeFile(fileOf(b, "kept"), line(item(0, "a")));
        expect(await inboxOf(b).list()).toEqual(["kept"]);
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
              line({ type: "inbox.cursor", v: 1, seq: 1, at: "t", consumer: "r", after: 0 }) +
              line({ type: "inbox.cursor", v: 1, seq: 2, at: "t", consumer: "r", after: 0 }),
          ],
          ["no version", JSON.stringify({ ...item(0, "a"), v: undefined }) + "\n"],
          ["fence skip", line({ type: "inbox.fence", v: 1, seq: 0, at: "t", holder: "a", token: 2 })],
        ];
        for (const [name, content] of cases) {
          const id = name.replace(" ", "-");
          await writeFile(fileOf(b, id), content);
          await expect(inboxOf(b).read(id), name).rejects.toMatchObject({ code: "INBOX_INVALID" });
          await expect(inboxOf(b).append(id, { key: "z", body: body("z") }), name).rejects.toMatchObject({
            code: "INBOX_INVALID",
          });
          expect(await readFile(fileOf(b, id), "utf8"), name).toBe(content);
        }
      });
    }
  });
}
