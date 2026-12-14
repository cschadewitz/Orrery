/**
 * The Views surface's words (#1971): grouping, what an author is called, the bar under a
 * view's header, and what a refused call says. Plain functions, plain tests.
 */
import { describe, expect, it } from "vitest";
import type { ProtocolError, UiViewSummary } from "@orrery/protocol";
import {
  agentAuthored,
  authorWords,
  checkTitle,
  deleteConsequence,
  deletedSentence,
  groupViews,
  isMissing,
  listOrder,
  refusalSentence,
  rowBadge,
  viewNotice,
  type ViewAuthor,
} from "../src/views/views-model.js";

const PERSON: ViewAuthor = { kind: "person", principal: "person:local" };
const AGENT: ViewAuthor = { kind: "agent", principal: "agent:helper" };
const COORDINATOR: ViewAuthor = {
  kind: "agent",
  principal: "agent:coordinator",
  via: { route: "coordinator", threadId: "thread_1" },
};
const SYSTEM: ViewAuthor = { kind: "system" };

const AT = "2026-12-01T10:00:00.000Z";

function view(over: Partial<UiViewSummary> = {}): UiViewSummary {
  return {
    id: "view_01M4M9J2Q7T3ZC5H8XN4W6KD2B",
    title: "Active work",
    status: "kept",
    pinned: false,
    currentRevision: 1,
    latestRevision: 1,
    latest: { author: PERSON, at: AT },
    seq: 1,
    createdAt: AT,
    updatedAt: AT,
    ...over,
  };
}

const day = (at: Date): string => at.toISOString().slice(0, 10);

describe("groupViews", () => {
  it("lists pinned, then drafts, then the rest, and no empty group", () => {
    const pinned = view({ id: "view_a", pinned: true });
    const draft = view({ id: "view_b", status: "draft" });
    const kept = view({ id: "view_c" });
    expect(groupViews([kept, draft, pinned]).map((group) => [group.id, group.label, group.views])).toEqual([
      ["pinned", "Pinned", [pinned]],
      ["drafts", "Drafts", [draft]],
      ["kept", "Views", [kept]],
    ]);
    expect(groupViews([kept]).map((group) => group.id)).toEqual(["kept"]);
    expect(groupViews([])).toEqual([]);
    expect(listOrder([kept, draft, pinned])).toEqual([pinned, draft, kept]);
  });

  it("lists a view a daemon calls both pinned and a draft once, under Pinned", () => {
    const both = view({ pinned: true, status: "draft" });
    expect(groupViews([both])).toEqual([{ id: "pinned", label: "Pinned", views: [both] }]);
  });
});

describe("authorWords", () => {
  it("says who saved a revision from the daemon's record alone", () => {
    expect(authorWords(PERSON)).toBe("you");
    expect(authorWords(AGENT)).toBe("an agent");
    expect(authorWords(COORDINATOR)).toBe("the coordinator");
    /* The route the daemon verified decides, not whether the record names a thread. */
    expect(authorWords({ kind: "agent", principal: "agent:coordinator", via: { route: "coordinator" } })).toBe(
      "the coordinator",
    );
    expect(authorWords({ kind: "agent", principal: "agent:x", via: { route: "credential" } })).toBe("an agent");
    expect(authorWords({ kind: "agent", principal: "agent:x", via: { threadId: "thread_1" } })).toBe("an agent");
    expect(authorWords({ kind: "agent", principal: "agent:x", via: { actionId: "action_1" } })).toBe("an agent");
    expect(authorWords(SYSTEM)).toBe("Orrery");
    expect([PERSON, AGENT, COORDINATOR, SYSTEM].map(agentAuthored)).toEqual([false, true, true, false]);
  });
});

describe("rowBadge", () => {
  it("labels an agent's draft as an agent's, and a person's as theirs", () => {
    expect(rowBadge(view({ status: "draft", latest: { author: AGENT, at: AT } }))).toEqual({
      label: "agent draft",
      title: "Draft from an agent, not kept",
    });
    expect(rowBadge(view({ status: "draft" }))).toEqual({ label: "draft", title: "Your draft, not kept" });
  });

  it("labels a kept view with a newer revision waiting, and nothing otherwise", () => {
    expect(rowBadge(view({ latestRevision: 3, latest: { author: COORDINATOR, at: AT } }))).toEqual({
      label: "agent proposal",
      title: "Revision 3 from the coordinator waits; you see revision 1",
    });
    expect(rowBadge(view({ currentRevision: 1, latestRevision: 2 }))?.label).toBe("proposal");
    expect(rowBadge(view())).toBeUndefined();
  });
});

describe("viewNotice", () => {
  it("says a revision other than the current one is a preview, newer or earlier", () => {
    const held = view({ currentRevision: 2, latestRevision: 3 });
    expect(viewNotice(held, { number: 3, author: COORDINATOR }, day)).toBe(
      "Proposed revision 3 from the coordinator. You see revision 2 until you use this one.",
    );
    expect(viewNotice(held, { number: 1, author: PERSON }, day)).toBe(
      "Earlier revision 1 from you. You see revision 2 until you use this one.",
    );
  });

  it("says a draft is not kept, whose it is, and when it is removed", () => {
    const draft = view({ status: "draft", expiresAt: "2026-12-17T10:00:00.000Z" });
    expect(viewNotice(draft, { number: 1, author: AGENT }, day)).toBe(
      "Draft from an agent, not kept. It is removed on 2026-12-17 unless you keep it.",
    );
    expect(viewNotice(view({ status: "draft" }), { number: 1, author: AGENT }, day)).toBe(
      "Draft from an agent, not kept.",
    );
    // A date the app cannot read is not printed as "Invalid Date".
    expect(viewNotice(view({ status: "draft", expiresAt: "soon" }), { number: 1, author: PERSON }, day)).toBe(
      "Draft from you, not kept.",
    );
  });

  it("says a newer revision waits on a kept view, and nothing when none does", () => {
    const waiting = view({ latestRevision: 2, latest: { author: COORDINATOR, at: AT } });
    expect(viewNotice(waiting, { number: 1, author: PERSON }, day)).toBe(
      "The coordinator proposed revision 2. Choose it under Revisions to look at it.",
    );
    expect(viewNotice(view(), { number: 1, author: PERSON }, day)).toBeUndefined();
  });
});

describe("delete's sentences", () => {
  it("says what a delete removes, with the count when it is in hand", () => {
    // `counted` joins the number to its noun with a no-break space.
    expect(deleteConsequence(view(), 2)).toMatch(
      /^Deletes Active work and its 2\srevisions from this daemon\. It cannot be brought back\.$/,
    );
    expect(deleteConsequence(view(), 1)).toMatch(/its 1\srevision from/);
    expect(deleteConsequence(view(), undefined)).toContain("and its revisions from");
  });

  it("says where copies may remain after a delete, when the daemon names any", () => {
    expect(deletedSentence("Active work", [])).toBe("Deleted Active work.");
    expect(deletedSentence("Active work", ["exported-copies"])).toBe(
      "Deleted Active work. Copies may remain in exported copies, which this daemon cannot reach.",
    );
    expect(deletedSentence("Active work", ["backups", "exported-copies"])).toContain("in backups and exported copies,");
  });
});

describe("checkTitle", () => {
  it("accepts a name the daemon will accept, trimmed", () => {
    expect(checkTitle("  Plan board ")).toEqual({ ok: true, title: "Plan board" });
  });

  it("refuses an empty name and one the protocol refuses, in a sentence", () => {
    expect(checkTitle("   ")).toEqual({ ok: false, reason: "A view needs a name." });
    const long = checkTitle("x".repeat(500));
    expect(long.ok).toBe(false);
    expect(long.ok ? "" : long.reason).toMatch(/^[A-Z]/);
    expect(checkTitle("two\nlines").ok).toBe(false);
  });
});

describe("refusalSentence", () => {
  const refused = (reason: string): ProtocolError => ({
    code: "UI_VIEW_INVALID",
    message: "ui.views: refused",
    details: { reason },
  });

  it("says the daemon's reason in Orrery's words for every reason this app knows", () => {
    expect(refusalSentence("activate", refused("revision-missing"))).toBe(
      "Could not use that revision: this daemon no longer holds that revision.",
    );
    expect(refusalSentence("pin", refused("missing"))).toBe("Could not pin the view: the view is no longer there.");
    expect(refusalSentence("unpin", refused("revision-stale"))).toContain("Could not unpin the view: the view changed");
    expect(refusalSentence("pin", refused("quota"))).toContain("as many views as this daemon keeps");
    expect(refusalSentence("rename", refused("unchanged"))).toBe("Could not rename the view: nothing would change.");
  });

  it("says a rate limit and a denial plainly", () => {
    expect(
      refusalSentence("delete", { code: "UI_RATE_LIMITED", message: "slow", details: { retryAfterMs: 500 } }),
    ).toBe("Could not delete the view: this daemon is being asked too often. Try again in a moment.");
    const denied = "Could not pin the view: your access to this daemon does not include changing views.";
    expect(refusalSentence("pin", { code: "AUTH_FORBIDDEN", message: "no" })).toBe(denied);
    expect(refusalSentence("pin", { code: "SOMETHING", message: "no", details: { permission: "ui:write" } })).toBe(
      denied,
    );
  });

  it("falls back to the daemon's own message for a refusal it does not know", () => {
    expect(refusalSentence("rename", refused("spec"))).toBe("Could not rename the view: ui.views: refused");
    expect(refusalSentence("rename", { code: "INTERNAL", message: "The daemon could not write." })).toBe(
      "Could not rename the view: The daemon could not write.",
    );
    expect(refusalSentence("rename", { code: "UI_VIEW_INVALID", message: "No reason given." })).toBe(
      "Could not rename the view: No reason given.",
    );
  });
});

describe("isMissing", () => {
  it("is true only for a view or a revision the daemon says is not there", () => {
    expect(isMissing({ code: "UI_VIEW_INVALID", message: "m", details: { reason: "missing" } })).toBe(true);
    expect(isMissing({ code: "UI_VIEW_INVALID", message: "m", details: { reason: "revision-missing" } })).toBe(true);
    expect(isMissing({ code: "UI_VIEW_INVALID", message: "m", details: { reason: "quota" } })).toBe(false);
    expect(isMissing({ code: "UI_VIEW_INVALID", message: "m" })).toBe(false);
    expect(isMissing({ code: "INTERNAL", message: "m", details: { reason: "missing" } })).toBe(false);
  });
});
