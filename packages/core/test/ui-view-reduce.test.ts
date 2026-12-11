/**
 * The view journal's reducer (#1966, incubating flag `agent-ui`): what a journal folds to, what
 * the reducer refuses with a typed error, the revision quota, and the two rewrites (purge and
 * compaction) that must replay to the state the journal had.
 */
import { describe, expect, it } from "vitest";
import {
  applyUiViewEvent,
  canonicalUiSpec,
  checkUiSpec,
  compactUiViewEvents,
  EMPTY_UI_VIEW_STATE,
  OrreryError,
  openUiViewFeedback,
  purgeUiViewEvents,
  reduceUiView,
  sealUiSpec,
  UI_VIEW_LIMITS,
  UiViewAuthorSchema,
  UiViewEventSchema,
  UiViewIdSchema,
  uiSpecDigest,
  uiViewRefusal,
  uiViewRevision,
  type UiViewAuthor,
  type UiViewEvent,
  type UiViewEventInput,
  type UiViewRefusal,
  type UiViewState,
} from "../src/index.js";

const VIEW = "view_01JEXAMP1E0000000000000000";
const casey: UiViewAuthor = { kind: "person", principal: "casey" };
const agent: UiViewAuthor = { kind: "agent", principal: "casey", via: { threadId: "thr_1", actionId: "act_1" } };
const system: UiViewAuthor = { kind: "system" };

const spec = (title: string, extra: Record<string, unknown> = {}) =>
  sealUiSpec({ title, spec: { major: 1, minor: 0 }, root: { id: "root", kind: "stack" }, ...extra });

/** Builds a journal the way the store does: each event checked against the state it follows. */
class Journal {
  events: UiViewEvent[] = [];
  state: UiViewState = EMPTY_UI_VIEW_STATE;
  private t = Date.UTC(2026, 11, 10);
  add(input: UiViewEventInput): UiViewEvent {
    const event = UiViewEventSchema.parse({
      ...input,
      id: `vev_${String(this.events.length).padStart(4, "0")}`,
      seq: this.state.nextSeq,
      at: new Date((this.t += 1000)).toISOString(),
    });
    this.state = applyUiViewEvent(this.state, event);
    this.events.push(event);
    return event;
  }
  create(author: UiViewAuthor = agent, title = "Active work"): this {
    this.add({ type: "view.created", author, payload: { viewId: VIEW, owner: "casey", title, ...spec(title) } });
    return this;
  }
  revise(author: UiViewAuthor = agent, extra: { note?: string; addresses?: string[] } = {}): UiViewEvent {
    const number = this.state.view!.latestRevision + 1;
    return this.add({
      type: "view.revised",
      author,
      payload: { number, ...spec(`Revision ${number}`), ...extra },
    });
  }
  get view() {
    return this.state.view!;
  }
}

const refusal = (run: () => unknown): UiViewRefusal | undefined => {
  try {
    run();
  } catch (error) {
    expect(error).toBeInstanceOf(OrreryError);
    expect((error as OrreryError).code).toBe("UI_VIEW_INVALID");
    return uiViewRefusal(error);
  }
  return undefined;
};

describe("a view's spec is opaque, canonical and bounded", () => {
  it("has one text and one digest however its keys were ordered", () => {
    const a = sealUiSpec({ b: [1, { d: null, c: "x" }], a: true });
    const b = sealUiSpec({ a: true, b: [1, { c: "x", d: null }] });
    expect(a.spec).toBe('{"a":true,"b":[1,{"c":"x","d":null}]}');
    expect(b).toEqual(a);
    expect(a.digest).toBe(uiSpecDigest(a.spec));
    expect(a.digest).toMatch(/^sha256:[0-9a-f]{64}$/);
    expect(checkUiSpec(a.spec, a.digest)).toBeUndefined();
  });

  it("carries a key named __proto__ as data and never as a prototype", () => {
    const hostile = JSON.parse('{"__proto__":{"polluted":true},"a":1}') as Record<string, unknown>;
    const sealed = sealUiSpec(hostile);
    expect(sealed.spec).toBe('{"__proto__":{"polluted":true},"a":1}');
    expect(({} as { polluted?: boolean }).polluted).toBeUndefined();
    expect(checkUiSpec(sealed.spec, sealed.digest)).toBeUndefined();
  });

  it("refuses what is not plain JSON, with a typed error", () => {
    const cyclic: Record<string, unknown> = {};
    cyclic.self = cyclic;
    let deep: unknown = {};
    for (let i = 0; i < 100; i++) deep = { child: deep };
    for (const value of [undefined, 1, "text", [1], null, { a: undefined }, { a: () => 1 }, { a: NaN }, { a: 1n }])
      expect(refusal(() => sealUiSpec(value))).toBe("spec");
    for (const value of [cyclic, deep, { at: new Date(0) }, { list: new Array(2) }])
      expect(refusal(() => canonicalUiSpec(value))).toBe("spec");
  });

  it("refuses a spec over the byte bound as a quota, counting bytes and not characters", () => {
    expect(refusal(() => sealUiSpec({ text: "x".repeat(UI_VIEW_LIMITS.specBytes) }))).toBe("quota");
    // Under the bound in characters, over it in UTF-8.
    const wide = JSON.stringify({ text: "é".repeat(UI_VIEW_LIMITS.specBytes / 2) });
    expect(wide.length).toBeLessThan(UI_VIEW_LIMITS.specBytes);
    expect(checkUiSpec(wide, uiSpecDigest(wide))?.reason).toBe("quota");
  });

  it("names a text that is not canonical, not an object, or not its digest", () => {
    const check = (text: string, digest = uiSpecDigest(text)) => checkUiSpec(text, digest)?.reason;
    expect(check('{"b":1,"a":2}')).toBe("spec");
    expect(check('{"a": 1}')).toBe("spec");
    expect(check('{"a":1,"a":2}')).toBe("spec");
    expect(check("[1]")).toBe("spec");
    expect(check('"text"')).toBe("spec");
    expect(check("{not json")).toBe("spec");
    expect(check('{"a":1}', `sha256:${"0".repeat(64)}`)).toBe("spec");
    expect(check("[".repeat(20_000) + "]".repeat(20_000))).toBe("spec");
  });
});

describe("a view id", () => {
  it("has one spelling: what newId mints, never lower case, a device name or a path", () => {
    expect(UiViewIdSchema.safeParse(VIEW).success).toBe(true);
    for (const id of [VIEW.toLowerCase(), "view_01jEXAMP1E0000000000000000", "con", "nul", "com1", "lpt9", "aux"])
      expect(UiViewIdSchema.safeParse(id).success, id).toBe(false);
    for (const id of [
      "",
      "view_",
      `${VIEW}0`,
      `../${VIEW}`,
      `${VIEW}/x`,
      "VIEW_01JEXAMP1E0000000000000000",
      "run_01JEXAMP1E0000000000000000",
    ])
      expect(UiViewIdSchema.safeParse(id).success, id).toBe(false);
    // Crockford base32 has no I, L, O or U: a look-alike is not an id either.
    expect(UiViewIdSchema.safeParse("view_01JEXAMPLE0000000000000000").success).toBe(false);
  });
});

describe("reduceUiView", () => {
  it("folds a journal into the view: a draft with revision 1 current", () => {
    const journal = new Journal().create();
    expect(journal.state.nextSeq).toBe(1);
    expect(journal.view).toMatchObject({
      id: VIEW,
      owner: "casey",
      title: "Active work",
      status: "draft",
      pinned: false,
      currentRevision: 1,
      latestRevision: 1,
      feedback: [],
    });
    expect(journal.view.revisions).toHaveLength(1);
    expect(journal.view.revisions[0]).toMatchObject({ number: 1, author: agent, addresses: [] });
    expect(journal.view.createdAt).toBe(journal.events[0]!.at);
  });

  it("keeps the credential an event came through, and it changes nothing an author may do", () => {
    const proposer: UiViewAuthor = { kind: "agent", principal: "casey", credentialId: "cred_proposer1" };
    const owner: UiViewAuthor = { kind: "person", principal: "casey", credentialId: "cred_owner001" };
    const journal = new Journal().create(proposer);
    journal.revise(proposer);
    journal.add({ type: "view.activated", author: owner, payload: { revision: 2 } });
    expect(journal.view.revisions.map((revision) => revision.author)).toEqual([proposer, proposer]);
    expect(reduceUiView(journal.events)).toEqual(journal.state);
    // An agent's event is an agent's whichever credential it names: it still cannot keep.
    expect(() =>
      journal.add({ type: "view.pinned", author: { ...proposer, credentialId: "cred_owner001" }, payload: {} }),
    ).toThrow();
    // An id is one bounded token, like every other id the journal holds.
    expect(UiViewAuthorSchema.safeParse({ ...owner, credentialId: "two words" }).success).toBe(false);
  });

  it("replays to the state it had, whole or in batches, and never changes a state it was given", () => {
    const journal = new Journal().create();
    journal.revise(agent, { note: "Added the failed runs table." });
    journal.add({ type: "view.activated", author: casey, payload: { revision: 2 } });
    journal.add({ type: "view.pinned", author: casey, payload: {} });
    journal.add({ type: "view.renamed", author: casey, payload: { title: "What is running" } });
    const comment = journal.add({
      type: "view.feedback.added",
      author: casey,
      payload: { revision: 2, nodeId: "active-table", text: "Drop the elapsed column." },
    });
    journal.revise(agent, { addresses: [comment.id] });
    journal.add({ type: "view.feedback.resolved", author: casey, payload: { feedbackId: comment.id } });
    journal.add({ type: "view.unpinned", author: casey, payload: {} });

    expect(reduceUiView(journal.events)).toEqual(journal.state);
    const half = reduceUiView(journal.events.slice(0, 4));
    const frozen = structuredClone(half);
    expect(reduceUiView(journal.events.slice(4), half)).toEqual(journal.state);
    expect(half).toEqual(frozen);
    // Through JSON, as the file backend stores it.
    const stored = journal.events.map((event) => UiViewEventSchema.parse(JSON.parse(JSON.stringify(event))));
    expect(reduceUiView(stored)).toEqual(journal.state);

    expect(journal.view).toMatchObject({
      title: "What is running",
      status: "kept",
      pinned: false,
      currentRevision: 2,
      latestRevision: 3,
    });
    expect(journal.view.feedback[0]).toMatchObject({
      id: comment.id,
      revision: 2,
      nodeId: "active-table",
      addressedIn: 3,
    });
    expect(journal.view.feedback[0]!.resolvedAt).toBeDefined();
    expect(openUiViewFeedback(journal.view)).toEqual([]);
    expect(uiViewRevision(journal.view, 2)?.note).toBe("Added the failed runs table.");
    expect(uiViewRevision(journal.view, 9)).toBeUndefined();
  });

  it("never makes a revision current by itself, whoever wrote it", () => {
    const journal = new Journal().create(casey);
    journal.revise(agent);
    journal.revise(casey);
    expect(journal.view).toMatchObject({ currentRevision: 1, latestRevision: 3, status: "draft" });
    journal.add({ type: "view.activated", author: casey, payload: { revision: 3 } });
    expect(journal.view).toMatchObject({ currentRevision: 3, status: "kept" });
  });

  it("keeps a draft when a person keeps it, activates a revision or pins it", () => {
    const kept = new Journal().create();
    kept.add({ type: "view.kept", author: casey, payload: {} });
    expect(kept.view.status).toBe("kept");
    const activated = new Journal().create();
    activated.add({ type: "view.activated", author: casey, payload: { revision: 1 } });
    expect(activated.view).toMatchObject({ status: "kept", currentRevision: 1 });
    const pinned = new Journal().create();
    pinned.add({ type: "view.pinned", author: casey, payload: {} });
    expect(pinned.view).toMatchObject({ status: "kept", pinned: true });
  });
});

describe("what the reducer refuses, each with a typed reason", () => {
  const journal = () => {
    const j = new Journal().create();
    j.revise();
    return j;
  };
  const refused = (j: Journal, input: UiViewEventInput) => {
    const before = j.state;
    const reason = refusal(() => j.add(input));
    expect(j.state).toBe(before);
    return reason;
  };

  it("an event out of sequence, or before the view exists", () => {
    const j = journal();
    const event = UiViewEventSchema.parse({
      id: "vev_x",
      seq: 7,
      at: "2026-12-10T00:00:00.000Z",
      type: "view.kept",
      author: casey,
      payload: {},
    });
    expect(refusal(() => applyUiViewEvent(j.state, event))).toBe("sequence");
    expect(refused(new Journal(), { type: "view.kept", author: casey, payload: {} })).toBe("missing");
    expect(refused(new Journal(), { type: "view.revised", author: agent, payload: { number: 1, ...spec("x") } })).toBe(
      "missing",
    );
  });

  it("creating a view twice", () => {
    expect(
      refused(journal(), {
        type: "view.created",
        author: agent,
        payload: { viewId: VIEW, owner: "casey", title: "Again", ...spec("Again") },
      }),
    ).toBe("exists");
  });

  it("activating a revision that does not exist", () => {
    const j = journal();
    expect(refused(j, { type: "view.activated", author: casey, payload: { revision: 3 } })).toBe("revision-missing");
    expect(refused(j, { type: "view.feedback.added", author: casey, payload: { revision: 9, text: "?" } })).toBe(
      "revision-missing",
    );
  });

  it("a revision that does not follow the latest, naming the revisions it met", () => {
    const j = journal();
    for (const number of [1, 2, 4]) {
      try {
        j.add({ type: "view.revised", author: agent, payload: { number, ...spec("stale") } });
        expect.unreachable();
      } catch (error) {
        expect(uiViewRefusal(error)).toBe("revision-stale");
        expect((error as OrreryError).details).toMatchObject({ viewId: VIEW, latestRevision: 2, currentRevision: 1 });
      }
    }
  });

  it("anything after a delete: revising a deleted view, or deleting it again", () => {
    const j = journal();
    j.add({ type: "view.deleted", author: casey, payload: {} });
    expect(j.state.view).toBeUndefined();
    expect(refused(j, { type: "view.revised", author: agent, payload: { number: 3, ...spec("late") } })).toBe(
      "deleted",
    );
    expect(refused(j, { type: "view.deleted", author: casey, payload: {} })).toBe("deleted");
    expect(
      refused(j, {
        type: "view.created",
        author: agent,
        payload: { viewId: VIEW, owner: "casey", title: "x", ...spec("x") },
      }),
    ).toBe("deleted");
  });

  it("a spec over its bound, not canonical, or not its digest", () => {
    const j = journal();
    const big = JSON.stringify({ text: "é".repeat(UI_VIEW_LIMITS.specBytes / 2 + 1) });
    const revised = (text: string, digest = uiSpecDigest(text)): UiViewEvent => ({
      id: "vev_big",
      seq: j.state.nextSeq,
      at: "2026-12-10T00:00:00.000Z",
      type: "view.revised",
      author: agent,
      payload: { number: 3, spec: text, digest },
    });
    expect(refusal(() => applyUiViewEvent(j.state, revised(big)))).toBe("quota");
    expect(refusal(() => applyUiViewEvent(j.state, revised('{"b":1,"a":2}')))).toBe("spec");
    expect(refusal(() => applyUiViewEvent(j.state, revised('{"a":1}', `sha256:${"f".repeat(64)}`)))).toBe("spec");
  });

  it("a comment past the quota while every one is still open; a resolved one makes room", () => {
    const j = journal();
    const ids: string[] = [];
    for (let i = 0; i < UI_VIEW_LIMITS.feedback; i++)
      ids.push(
        j.add({ type: "view.feedback.added", author: casey, payload: { revision: 1, text: `comment ${i}` } }).id,
      );
    expect(refused(j, { type: "view.feedback.added", author: casey, payload: { revision: 1, text: "one more" } })).toBe(
      "quota",
    );
    j.add({ type: "view.feedback.resolved", author: casey, payload: { feedbackId: ids[3]! } });
    const added = j.add({ type: "view.feedback.added", author: casey, payload: { revision: 1, text: "one more" } });
    expect(j.view.feedback).toHaveLength(UI_VIEW_LIMITS.feedback);
    expect(j.view.feedback.some((item) => item.id === ids[3])).toBe(false);
    expect(j.view.feedback.at(-1)!.id).toBe(added.id);
    expect(reduceUiView(j.events)).toEqual(j.state);
  });

  it("an agent's or the daemon's event where only a person may act", () => {
    const j = journal();
    const personOnly: UiViewEventInput[] = [
      { type: "view.activated", author: agent, payload: { revision: 2 } },
      { type: "view.kept", author: agent, payload: {} },
      { type: "view.pinned", author: agent, payload: {} },
      { type: "view.renamed", author: agent, payload: { title: "Mine now" } },
      { type: "view.feedback.added", author: agent, payload: { revision: 1, text: "Looks good to me." } },
      { type: "view.deleted", author: agent, payload: {} },
    ];
    for (const input of personOnly) {
      expect(refused(j, input), input.type).toBe("author");
      // The daemon may delete a draft (below), and nothing else.
      if (input.type !== "view.deleted")
        expect(refused(j, { ...input, author: system }), `${input.type} by the system`).toBe("author");
    }
    expect(refused(journal(), { type: "view.revised", author: system, payload: { number: 3, ...spec("x") } })).toBe(
      "author",
    );
    expect(
      refused(new Journal(), {
        type: "view.created",
        author: system,
        payload: { viewId: VIEW, owner: "casey", title: "x", ...spec("x") },
      }),
    ).toBe("author");
  });

  it("another principal's event, a person's or an agent's: a journal is written by its owner", () => {
    const j = journal();
    const riley: UiViewAuthor = { kind: "person", principal: "riley" };
    expect(refused(j, { type: "view.activated", author: riley, payload: { revision: 2 } })).toBe("author");
    expect(refused(j, { type: "view.deleted", author: riley, payload: {} })).toBe("author");
    expect(
      refused(j, {
        type: "view.revised",
        author: { kind: "agent", principal: "riley" },
        payload: { number: 3, ...spec("x") },
      }),
    ).toBe("author");
    expect(
      refused(new Journal(), {
        type: "view.created",
        author: riley,
        payload: { viewId: VIEW, owner: "casey", title: "x", ...spec("x") },
      }),
    ).toBe("author");
  });

  it("the daemon deleting a view a person kept; it may remove a draft nobody kept", () => {
    const kept = journal();
    kept.add({ type: "view.kept", author: casey, payload: {} });
    expect(refused(kept, { type: "view.deleted", author: system, payload: { reason: "expired" } })).toBe("author");
    const draft = journal();
    draft.add({ type: "view.deleted", author: system, payload: { reason: "expired" } });
    expect(draft.state.deleted).toMatchObject({ id: VIEW, owner: "casey", deletedBy: system, reason: "expired" });
  });

  it("a change that changes nothing", () => {
    const j = journal();
    expect(refused(j, { type: "view.unpinned", author: casey, payload: {} })).toBe("unchanged");
    expect(refused(j, { type: "view.renamed", author: casey, payload: { title: "Active work" } })).toBe("unchanged");
    j.add({ type: "view.pinned", author: casey, payload: {} });
    expect(refused(j, { type: "view.pinned", author: casey, payload: {} })).toBe("unchanged");
    expect(refused(j, { type: "view.kept", author: casey, payload: {} })).toBe("unchanged");
    expect(refused(j, { type: "view.activated", author: casey, payload: { revision: 1 } })).toBe("unchanged");
  });

  it("a comment that is not there, resolved twice, or addressed when it is not open", () => {
    const j = journal();
    expect(refused(j, { type: "view.feedback.resolved", author: casey, payload: { feedbackId: "vev_none" } })).toBe(
      "feedback-missing",
    );
    const comment = j.add({ type: "view.feedback.added", author: casey, payload: { revision: 2, text: "Too wide." } });
    const stale = (addresses: string[]): UiViewEventInput => ({
      type: "view.revised",
      author: agent,
      payload: { number: 3, ...spec("r3"), addresses },
    });
    expect(refused(j, stale(["vev_none"]))).toBe("feedback-missing");
    expect(refused(j, stale([comment.id, comment.id]))).toBe("feedback-missing");
    j.add({ type: "view.feedback.resolved", author: casey, payload: { feedbackId: comment.id } });
    expect(refused(j, { type: "view.feedback.resolved", author: casey, payload: { feedbackId: comment.id } })).toBe(
      "unchanged",
    );
    expect(refused(j, stale([comment.id]))).toBe("feedback-missing");
  });

  it("text past its bounds never parses as an event", () => {
    const parse = (payload: unknown, type: string) =>
      UiViewEventSchema.safeParse({ id: "vev_x", seq: 0, at: "2026-12-10T00:00:00.000Z", type, author: casey, payload })
        .success;
    expect(parse({ title: "x".repeat(UI_VIEW_LIMITS.titleChars) }, "view.renamed")).toBe(true);
    expect(parse({ title: "x".repeat(UI_VIEW_LIMITS.titleChars + 1) }, "view.renamed")).toBe(false);
    expect(parse({ title: "two\nlines" }, "view.renamed")).toBe(false);
    expect(parse({ title: "" }, "view.renamed")).toBe(false);
    expect(parse({ number: 2, ...spec("x"), note: "n".repeat(UI_VIEW_LIMITS.noteChars + 1) }, "view.revised")).toBe(
      false,
    );
    expect(parse({ revision: 1, text: "t".repeat(UI_VIEW_LIMITS.feedbackChars + 1) }, "view.feedback.added")).toBe(
      false,
    );
    expect(
      parse(
        { number: 2, ...spec("x"), addresses: Array.from({ length: UI_VIEW_LIMITS.addresses + 1 }, (_, i) => `f${i}`) },
        "view.revised",
      ),
    ).toBe(false);
    expect(
      parse({ number: 2, spec: "x".repeat(UI_VIEW_LIMITS.specBytes + 1), digest: uiSpecDigest("x") }, "view.revised"),
    ).toBe(false);
  });
});

describe("the revision quota", () => {
  it("drops the oldest revision that is neither current nor the latest", () => {
    const journal = new Journal().create();
    for (let i = 2; i <= UI_VIEW_LIMITS.revisions; i++) journal.revise();
    expect(journal.view.revisions).toHaveLength(UI_VIEW_LIMITS.revisions);
    // Revision 1 is current, so the next one past the quota drops revision 2.
    journal.revise();
    const numbers = () => journal.view.revisions.map((revision) => revision.number);
    expect(numbers()).toHaveLength(UI_VIEW_LIMITS.revisions);
    expect(numbers().slice(0, 3)).toEqual([1, 3, 4]);
    expect(numbers().at(-1)).toBe(UI_VIEW_LIMITS.revisions + 1);
    // Once another revision is current, revision 1 is the oldest and goes next.
    journal.add({ type: "view.activated", author: casey, payload: { revision: 10 } });
    journal.revise();
    expect(numbers().slice(0, 2)).toEqual([3, 4]);
    journal.revise();
    journal.revise();
    expect(numbers()[0]).toBe(5);
    expect(numbers()).toContain(10);
    expect(journal.view.currentRevision).toBe(10);
    expect(refusal(() => journal.add({ type: "view.activated", author: casey, payload: { revision: 2 } }))).toBe(
      "revision-missing",
    );
    expect(reduceUiView(journal.events)).toEqual(journal.state);
  });
});

describe("purge: a deleted view's journal emptied of its text", () => {
  const SECRETS = [
    "Active work",
    "What is running",
    "Drop the elapsed column.",
    "Added the failed runs table.",
    "active-table",
    "Revision 2",
  ];
  const deleted = () => {
    const journal = new Journal().create();
    journal.revise(agent, { note: "Added the failed runs table." });
    const comment = journal.add({
      type: "view.feedback.added",
      author: casey,
      payload: { revision: 2, nodeId: "active-table", text: "Drop the elapsed column." },
    });
    journal.add({ type: "view.activated", author: casey, payload: { revision: 2 } });
    journal.add({ type: "view.renamed", author: casey, payload: { title: "What is running" } });
    journal.revise(agent, { addresses: [comment.id] });
    journal.add({ type: "view.feedback.resolved", author: casey, payload: { feedbackId: comment.id } });
    journal.add({ type: "view.pinned", author: casey, payload: {} });
    journal.add({ type: "view.deleted", author: casey, payload: {} });
    return journal;
  };

  it("refuses a view that is not deleted", () => {
    const journal = new Journal().create();
    expect(refusal(() => purgeUiViewEvents(journal.events, "2026-12-11T00:00:00.000Z"))).toBe("not-deleted");
    expect(refusal(() => purgeUiViewEvents([], "2026-12-11T00:00:00.000Z"))).toBe("not-deleted");
  });

  it("leaves no title, spec, note or comment, and replays to the same tombstone", () => {
    const journal = deleted();
    const text = JSON.stringify(journal.events);
    for (const secret of SECRETS) expect(text).toContain(secret);
    const purged = purgeUiViewEvents(journal.events, "2026-12-11T00:00:00.000Z")!;
    const after = JSON.stringify(purged);
    for (const secret of SECRETS) expect(after).not.toContain(secret);
    expect(after).not.toContain("sha256:");
    expect(purged.every((event) => UiViewEventSchema.safeParse(event).success)).toBe(true);

    // Same events at the same places, by the same authors at the same times.
    expect(purged.map(({ id, seq, at, author }) => ({ id, seq, at, author }))).toEqual(
      journal.events.map(({ id, seq, at, author }) => ({ id, seq, at, author })),
    );
    const state = reduceUiView(purged);
    expect(state).toEqual(journal.state);
    expect(state.deleted).toEqual({
      id: VIEW,
      owner: "casey",
      createdAt: journal.events[0]!.at,
      deletedAt: journal.events.at(-1)!.at,
      deletedBy: casey,
    });
    expect(state.view).toBeUndefined();
    // Purging again finds nothing to empty.
    expect(purgeUiViewEvents(purged, "2026-12-12T00:00:00.000Z")).toBeUndefined();
  });

  it("takes nothing new after a purge, and a redacted event is not one a live view takes", () => {
    const journal = deleted();
    const purged = purgeUiViewEvents(journal.events, "2026-12-11T00:00:00.000Z")!;
    const beforeDelete = reduceUiView(purged.slice(0, -1));
    expect(beforeDelete.view).toBeUndefined();
    expect(beforeDelete.purged).toEqual({ id: VIEW, owner: "casey", createdAt: journal.events[0]!.at });
    const next = (type: string, payload: unknown): UiViewEvent =>
      ({
        id: "vev_new",
        seq: beforeDelete.nextSeq,
        at: "2026-12-12T00:00:00.000Z",
        type,
        author: casey,
        payload,
      }) as UiViewEvent;
    expect(refusal(() => applyUiViewEvent(beforeDelete, next("view.renamed", { title: "Back again" })))).toBe(
      "redacted",
    );
    expect(refusal(() => applyUiViewEvent(beforeDelete, next("view.revised", { number: 4, ...spec("x") })))).toBe(
      "redacted",
    );

    const live = new Journal().create();
    const redacted = (payload: unknown): UiViewEvent =>
      ({
        id: "vev_r",
        seq: live.state.nextSeq,
        at: "2026-12-12T00:00:00.000Z",
        type: "view.redacted",
        author: casey,
        payload,
      }) as UiViewEvent;
    expect(refusal(() => applyUiViewEvent(live.state, redacted({ was: "view.renamed", purgedAt: "x" })))).toBe(
      "redacted",
    );
    expect(
      refusal(() => applyUiViewEvent(live.state, redacted({ was: "view.feedback.added", revision: 1, purgedAt: "x" }))),
    ).toBe("redacted");
  });
});

describe("compaction: the specs of dropped revisions leave the log", () => {
  it("has nothing to do while a view holds every revision it was given", () => {
    const journal = new Journal().create();
    journal.revise();
    expect(compactUiViewEvents(journal.events, "2026-12-11T00:00:00.000Z")).toBeUndefined();
    journal.add({ type: "view.deleted", author: casey, payload: {} });
    expect(compactUiViewEvents(journal.events, "2026-12-11T00:00:00.000Z")).toBeUndefined();
  });

  it("empties exactly the dropped revisions and replays to the same view, revision 1 included", () => {
    const journal = new Journal().create();
    const comment = journal.add({
      type: "view.feedback.added",
      author: casey,
      payload: { revision: 1, text: "Needs a table." },
    });
    journal.revise(agent, { addresses: [comment.id] });
    journal.add({ type: "view.activated", author: casey, payload: { revision: 2 } });
    journal.add({ type: "view.feedback.added", author: casey, payload: { revision: 2, text: "Better." } });
    for (let i = 0; i < UI_VIEW_LIMITS.revisions + 5; i++) journal.revise();
    journal.add({ type: "view.activated", author: casey, payload: { revision: journal.view.latestRevision } });
    for (let i = 0; i < 3; i++) journal.revise();

    const held = new Set(journal.view.revisions.map((revision) => revision.number));
    expect(held.has(1)).toBe(false);
    expect(held.has(2)).toBe(false);
    const compacted = compactUiViewEvents(journal.events, "2026-12-11T00:00:00.000Z")!;
    expect(reduceUiView(compacted)).toEqual(journal.state);
    expect(reduceUiView(compacted).hollow).toEqual([]);

    const specs = compacted.filter((event) => event.type === "view.created" || event.type === "view.revised");
    expect(specs).toHaveLength(UI_VIEW_LIMITS.revisions);
    const first = compacted[0]!;
    expect(first.type === "view.redacted" && first.payload.was === "view.created" && first.payload.title).toBe(
      "Active work",
    );
    expect(JSON.stringify(compacted)).not.toContain(JSON.stringify(spec("Revision 2").spec));
    expect(JSON.stringify(compacted)).toContain(JSON.stringify(spec("Revision 20").spec));
    // Mid-replay the compacted revisions are hollow: counted, current when they were, never whole.
    const early = reduceUiView(compacted.slice(0, 4));
    expect(early.hollow).toEqual([1, 2]);
    expect(early.view).toMatchObject({ currentRevision: 2, latestRevision: 2, revisions: [] });
    expect(early.view!.feedback[0]).toMatchObject({ addressedIn: 2 });
    // Compacting again finds nothing; a compacted journal still purges once the view is deleted.
    expect(compactUiViewEvents(compacted, "2026-12-12T00:00:00.000Z")).toBeUndefined();
    const whole = new Journal();
    whole.events = [...compacted];
    whole.state = reduceUiView(compacted);
    whole.add({ type: "view.deleted", author: casey, payload: {} });
    const purged = purgeUiViewEvents(whole.events, "2026-12-13T00:00:00.000Z")!;
    expect(reduceUiView(purged)).toEqual(whole.state);
    expect(JSON.stringify(purged)).not.toContain("Active work");
    expect(JSON.stringify(purged)).not.toContain("Needs a table.");
  });
});
