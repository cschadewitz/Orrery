/**
 * The view journal (#1966, incubating flag `agent-ui`): appends checked against the reducer for
 * the sequence they follow, purge and compaction by rewrite, and a store that is left as it was
 * until somebody writes a view.
 */
import { mkdtemp, readdir, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import {
  FakeClock,
  newId,
  OrreryError,
  sealUiSpec,
  UI_VIEW_LIMITS,
  uiViewRefusal,
  type UiViewAuthor,
  type UiViewEventInput,
} from "@orrery/core";
import {
  fileStores,
  InMemoryUiViewJournal,
  JsonlUiViewJournal,
  UI_VIEW_JOURNAL_DIR,
  UI_VIEW_PURGE_REMAINS,
  type UiViewJournal,
} from "@orrery/store";

const dirs: string[] = [];
afterEach(async () => {
  for (const d of dirs.splice(0)) await rm(d, { recursive: true, force: true });
});
async function tmp(): Promise<string> {
  const d = await mkdtemp(join(tmpdir(), "orrery-ui-views-"));
  dirs.push(d);
  return d;
}

const casey: UiViewAuthor = { kind: "person", principal: "casey" };
const agent: UiViewAuthor = { kind: "agent", principal: "casey" };
const spec = (title: string) => sealUiSpec({ title, root: { id: "root", kind: "stack" } });
const created = (viewId: string, title = "Active work", author: UiViewAuthor = agent): UiViewEventInput => ({
  type: "view.created",
  author,
  payload: { viewId, owner: "casey", title, ...spec(title) },
});
const revised = (number: number, extra: { note?: string; addresses?: string[] } = {}): UiViewEventInput => ({
  type: "view.revised",
  author: agent,
  payload: { number, ...spec(`Revision ${number}`), ...extra },
});

const reason = async (run: Promise<unknown>) => {
  try {
    await run;
  } catch (error) {
    expect(error).toBeInstanceOf(OrreryError);
    return uiViewRefusal(error) ?? (error as OrreryError).details?.["reason"];
  }
  return undefined;
};

const backends: [string, () => Promise<{ journal: UiViewJournal; clock: FakeClock; dir?: string }>][] = [
  [
    "in memory",
    async () => {
      const clock = new FakeClock();
      return { journal: new InMemoryUiViewJournal({ clock }), clock };
    },
  ],
  [
    "jsonl",
    async () => {
      const clock = new FakeClock();
      const dir = await tmp();
      return { journal: new JsonlUiViewJournal(dir, { clock }), clock, dir };
    },
  ],
];

describe.each(backends)("the view journal, %s", (_name, open) => {
  it("appends checked events and replays to the state it had", async () => {
    const { journal, clock } = await open();
    const id = newId("view", clock.now());
    const first = await journal.append(id, created(id));
    expect(first).toMatchObject({ seq: 0, type: "view.created", author: agent });
    expect(first.id).toMatch(/^vev_/);
    clock.advance(1000);
    await journal.append(id, revised(2, { note: "Added a table." }));
    await journal.append(id, { type: "view.activated", author: casey, payload: { revision: 2 } });
    await journal.append(id, { type: "view.pinned", author: casey, payload: {} });

    const state = await journal.state(id);
    expect(state.nextSeq).toBe(4);
    expect(state.view).toMatchObject({
      id,
      owner: "casey",
      status: "kept",
      pinned: true,
      currentRevision: 2,
      latestRevision: 2,
    });
    expect((await journal.read(id)).map((event) => event.seq)).toEqual([0, 1, 2, 3]);
    expect(await journal.list()).toEqual([id]);
    // A view never written reads as empty, and is not listed.
    const other = newId("view");
    expect(await journal.read(other)).toEqual([]);
    expect((await journal.state(other)).view).toBeUndefined();
    expect(await journal.list()).toEqual([id]);
  });

  it("refuses a change the reducer refuses and writes nothing", async () => {
    const { journal } = await open();
    const id = newId("view");
    await journal.append(id, created(id));
    expect(await reason(journal.append(id, { type: "view.activated", author: casey, payload: { revision: 7 } }))).toBe(
      "revision-missing",
    );
    expect(await reason(journal.append(id, revised(5)))).toBe("revision-stale");
    expect(await reason(journal.append(id, { type: "view.kept", author: agent, payload: {} }))).toBe("author");
    expect(await reason(journal.append(id, created(id)))).toBe("exists");
    await journal.append(id, { type: "view.deleted", author: casey, payload: {} });
    expect(await reason(journal.append(id, revised(2)))).toBe("deleted");
    expect(await journal.read(id)).toHaveLength(2);
  });

  it("refuses an event that is not one: another view's creation, a redacted event, bad data", async () => {
    const { journal } = await open();
    const id = newId("view");
    const other = newId("view");
    expect(await reason(journal.append(id, created(other)))).toBe("event");
    const redacted = {
      type: "view.redacted",
      author: casey,
      payload: { was: "view.created", viewId: id, owner: "casey", purgedAt: "x" },
    };
    expect(await reason(journal.append(id, redacted as never))).toBe("event");
    expect(await reason(journal.append(id, { type: "view.renamed", author: casey, payload: { title: "" } }))).toBe(
      "event",
    );
    expect(await reason(journal.append(id, { ...created(id), extra: () => 1 } as never))).toBe("event");
    expect(await journal.read(id)).toEqual([]);
    expect(await journal.list()).toEqual([]);
  });

  it("takes a view id in its one spelling only: no other case, device name or path", async () => {
    const { journal } = await open();
    const id = newId("view");
    for (const bad of [
      id.toLowerCase(),
      "con",
      "nul",
      "com1",
      "aux",
      `../${id}`,
      `${id}/x`,
      "",
      "view_",
      "run_01JEXAMP1E0000000000000000",
    ]) {
      expect(await reason(journal.append(bad, created(id))), bad).toBe("event");
      expect(await reason(journal.read(bad)), bad).toBe("event");
      expect(await reason(journal.state(bad)), bad).toBe("event");
      expect(await reason(journal.purge(bad)), bad).toBe("event");
      expect(await reason(journal.compact(bad)), bad).toBe("event");
    }
    expect(await journal.list()).toEqual([]);
  });

  it("keeps its own copy: changing an input or a returned event changes no history", async () => {
    const { journal } = await open();
    const id = newId("view");
    const input = created(id);
    const pending = journal.append(id, input);
    (input.payload as { title: string }).title = "Changed after the call";
    const event = await pending;
    (event.payload as { title: string }).title = "Changed after the answer";
    expect((await journal.state(id)).view!.title).toBe("Active work");
  });

  it("re-checks an append that lost its sequence number instead of landing it unchecked", async () => {
    const { journal } = await open();
    const id = newId("view");
    await journal.append(id, created(id));
    // Two writers both read latest = 1 and both propose revision 2: exactly one lands.
    const results = await Promise.allSettled([journal.append(id, revised(2)), journal.append(id, revised(2))]);
    expect(results.filter((result) => result.status === "fulfilled")).toHaveLength(1);
    const lost = results.find((result) => result.status === "rejected") as PromiseRejectedResult;
    expect(uiViewRefusal(lost.reason)).toBe("revision-stale");
    expect((lost.reason as OrreryError).details).toMatchObject({ latestRevision: 2 });
    // Many independent changes at once all land, each checked for the sequence it follows.
    const comments = await Promise.all(
      Array.from({ length: 12 }, (_, i) =>
        journal.append(id, {
          type: "view.feedback.added",
          author: casey,
          payload: { revision: 1, text: `comment ${i}` },
        }),
      ),
    );
    const events = await journal.read(id);
    expect(events.map((event) => event.seq)).toEqual(events.map((_, index) => index));
    expect(new Set(comments.map((event) => event.seq)).size).toBe(12);
    expect((await journal.state(id)).view!.feedback).toHaveLength(12);
  });

  it("runs the guard under the write lock and writes nothing when it refuses", async () => {
    const { journal } = await open();
    const id = newId("view");
    let calls = 0;
    await journal.append(id, created(id), { guard: () => void calls++ });
    expect(calls).toBe(1);
    await expect(
      journal.append(id, revised(2), {
        guard: () => {
          throw new OrreryError("RUN_STATE", "the credential was revoked");
        },
      }),
    ).rejects.toMatchObject({ code: "RUN_STATE" });
    expect(await journal.read(id)).toHaveLength(1);
  });

  it("purges a deleted view: no text left, and the id, owner and times still replay", async () => {
    const { journal, clock, dir } = await open();
    const id = newId("view");
    await journal.append(id, created(id, "Quarterly numbers"));
    clock.advance(1000);
    await journal.append(id, revised(2, { note: "A note nobody should keep." }));
    const comment = await journal.append(id, {
      type: "view.feedback.added",
      author: casey,
      payload: { revision: 2, nodeId: "secret-node", text: "The comment's own words." },
    });
    await journal.append(id, { type: "view.renamed", author: casey, payload: { title: "Renamed numbers" } });
    await journal.append(id, revised(3, { addresses: [comment.id] }));
    await journal.append(id, { type: "view.activated", author: casey, payload: { revision: 3 } });

    // Not deleted yet: refused, and nothing changes.
    expect(await reason(journal.purge(id))).toBe("not-deleted");
    expect((await journal.state(id)).view!.title).toBe("Renamed numbers");

    clock.advance(1000);
    await journal.append(id, { type: "view.deleted", author: casey, payload: {} });
    const before = await journal.state(id);
    const events = await journal.read(id);
    clock.advance(1000);
    const result = await journal.purge(id);
    expect(result).toEqual({ rewritten: 5, remains: UI_VIEW_PURGE_REMAINS });
    expect(result.remains).toEqual(["backups", "exported-copies"]);

    const after = await journal.read(id);
    const text = JSON.stringify(after);
    for (const secret of [
      "Quarterly",
      "Renamed",
      "nobody should keep",
      "own words",
      "secret-node",
      "Revision",
      "sha256:",
      "stack",
    ])
      expect(text, secret).not.toContain(secret);
    expect(after.map(({ id: eventId, seq, at, author }) => ({ eventId, seq, at, author }))).toEqual(
      events.map(({ id: eventId, seq, at, author }) => ({ eventId, seq, at, author })),
    );
    const state = await journal.state(id);
    expect(state).toEqual(before);
    expect(state.deleted).toMatchObject({
      id,
      owner: "casey",
      createdAt: events[0]!.at,
      deletedAt: events.at(-1)!.at,
      deletedBy: casey,
    });
    if (dir) {
      const file = await readFile(join(dir, UI_VIEW_JOURNAL_DIR, `${id}.jsonl`), "utf8");
      for (const secret of [
        "Quarterly",
        "Renamed",
        "nobody should keep",
        "own words",
        "secret-node",
        "Revision",
        "sha256:",
      ])
        expect(file, secret).not.toContain(secret);
      expect(file.trim().split("\n")).toHaveLength(events.length);
    }

    // Again: nothing left to remove. And a purged journal takes nothing new.
    expect(await journal.purge(id)).toEqual({ rewritten: 0, remains: UI_VIEW_PURGE_REMAINS });
    expect(await reason(journal.append(id, revised(4)))).toBe("deleted");
    expect(await journal.list()).toEqual([id]);
    // A view that was never written is not one to purge.
    expect(await reason(journal.purge(newId("view")))).toBe("not-deleted");
  });

  it("compacts the revisions the quota dropped out of the log, and the view replays the same", async () => {
    const { journal } = await open();
    const id = newId("view");
    await journal.append(id, created(id));
    expect(await journal.compact(id)).toBe(0);
    const extra = 4;
    for (let number = 2; number <= UI_VIEW_LIMITS.revisions + extra; number++)
      await journal.append(id, revised(number));
    const before = await journal.state(id);
    expect(before.view!.revisions).toHaveLength(UI_VIEW_LIMITS.revisions);
    expect(await journal.compact(id)).toBe(extra);
    expect(await journal.state(id)).toEqual(before);
    const kept = (await journal.read(id)).filter(
      (event) => event.type === "view.created" || event.type === "view.revised",
    );
    expect(kept).toHaveLength(UI_VIEW_LIMITS.revisions);
    expect(await journal.compact(id)).toBe(0);
    // The journal goes on from where it was.
    await journal.append(id, revised(UI_VIEW_LIMITS.revisions + extra + 1));
    expect((await journal.state(id)).view!.latestRevision).toBe(UI_VIEW_LIMITS.revisions + extra + 1);
    expect(await journal.compact(newId("view"))).toBe(0);
  });
});

describe("the view journal on disk", () => {
  it("is one file per view under ui-views/, and a second handle reads what the first wrote", async () => {
    const dir = await tmp();
    const id = newId("view");
    await new JsonlUiViewJournal(dir).append(id, created(id));
    expect(await readdir(join(dir, UI_VIEW_JOURNAL_DIR))).toContain(`${id}.jsonl`);
    const second = new JsonlUiViewJournal(dir);
    expect((await second.state(id)).view).toMatchObject({ id, title: "Active work", currentRevision: 1 });
    await second.append(id, revised(2));
    expect((await new JsonlUiViewJournal(dir).state(id)).view!.latestRevision).toBe(2);
  });

  it("re-checks across two handles on one store, as two processes would", async () => {
    const dir = await tmp();
    const id = newId("view");
    const a = new JsonlUiViewJournal(dir);
    const b = new JsonlUiViewJournal(dir);
    await a.append(id, created(id));
    const results = await Promise.allSettled([a.append(id, revised(2)), b.append(id, revised(2))]);
    expect(results.filter((result) => result.status === "fulfilled")).toHaveLength(1);
    expect(
      uiViewRefusal((results.find((result) => result.status === "rejected") as PromiseRejectedResult).reason),
    ).toBe("revision-stale");
    // Independent changes from both handles at once all land, each at its own sequence number.
    const comment = (journal: UiViewJournal, text: string) =>
      journal.append(id, { type: "view.feedback.added", author: casey, payload: { revision: 1, text } });
    await Promise.all([
      comment(a, "a1"),
      comment(b, "b1"),
      comment(a, "a2"),
      comment(b, "b2"),
      comment(a, "a3"),
      comment(b, "b3"),
    ]);
    const events = await a.read(id);
    expect(events.map((event) => event.seq)).toEqual([0, 1, 2, 3, 4, 5, 6, 7]);
    expect((await b.state(id)).view!.feedback.map((item) => item.text).sort()).toEqual([
      "a1",
      "a2",
      "a3",
      "b1",
      "b2",
      "b3",
    ]);
  });

  it("creates nothing until a view is written: constructing, reading, listing, purging", async () => {
    const dir = await tmp();
    const journal = new JsonlUiViewJournal(dir);
    const id = newId("view");
    expect(await journal.read(id)).toEqual([]);
    expect((await journal.state(id)).nextSeq).toBe(0);
    expect(await journal.list()).toEqual([]);
    expect(await journal.compact(id)).toBe(0);
    await expect(journal.purge(id)).rejects.toMatchObject({ code: "UI_VIEW_INVALID" });
    await expect(journal.append(id, { type: "view.kept", author: casey, payload: {} })).rejects.toMatchObject({
      code: "UI_VIEW_INVALID",
    });
    expect(await readdir(dir)).toEqual([]);
  });

  it("is not opened by the store itself: a file store that is read and listed has no ui-views/", async () => {
    const dir = await tmp();
    const stores = fileStores(dir);
    await stores.memory?.list();
    await stores.memory?.state("workspace");
    expect(await readdir(dir)).not.toContain(UI_VIEW_JOURNAL_DIR);
  });

  it("lists only journals named by a view id", async () => {
    const dir = await tmp();
    const journal = new JsonlUiViewJournal(dir);
    const id = newId("view");
    await journal.append(id, created(id));
    await writeFile(join(dir, UI_VIEW_JOURNAL_DIR, "notes.jsonl"), "{}\n");
    await writeFile(join(dir, UI_VIEW_JOURNAL_DIR, `${id.toLowerCase()}x.jsonl`), "{}\n");
    expect(await journal.list()).toEqual([id]);
  });

  it("holds the largest spec in one event under the journal's byte bound, however much of it is escaped", async () => {
    const dir = await tmp();
    const journal = new JsonlUiViewJournal(dir);
    const id = newId("view");
    // Every quote in a spec is escaped once in its canonical text and again inside the event's line.
    const quotes = Math.floor((UI_VIEW_LIMITS.specBytes - '{"text":""}'.length) / 2);
    const sealed = sealUiSpec({ text: '"'.repeat(quotes) });
    expect(Buffer.byteLength(sealed.spec)).toBeGreaterThan(UI_VIEW_LIMITS.specBytes - 2);
    await journal.append(id, {
      type: "view.created",
      author: agent,
      payload: { viewId: id, owner: "casey", title: "Quotes", ...sealed },
    });
    const line = await readFile(join(dir, UI_VIEW_JOURNAL_DIR, `${id}.jsonl`));
    expect(line.byteLength).toBeGreaterThan(2 * UI_VIEW_LIMITS.specBytes - 16);
    expect(line.byteLength).toBeLessThan(UI_VIEW_LIMITS.eventBytes);
    expect((await journal.state(id)).view!.revisions[0]!.spec).toBe(sealed.spec);
    // One byte more of spec is refused before anything is written.
    const over = { text: '"'.repeat(quotes + 1) };
    expect(() => sealUiSpec(over)).toThrowError(/over the/);
  });
});
