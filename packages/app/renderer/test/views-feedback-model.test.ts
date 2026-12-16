/**
 * Comments on a view, as words and arithmetic (#1972): the text a person typed checked as the
 * daemon will check it, where a comment sits in the revision on screen, what its chip says, and
 * what a refused call says. Held against the protocol's own canned answer
 * (`fixtures/agent-ui-v1/feedback/active-work.json`) and its manifest, so a second reading of
 * "which comments have lost their anchor" fails here.
 */
import { describe, expect, it } from "vitest";
import {
  UI_COMPONENTS,
  UI_FEEDBACK_REFUSALS,
  validateUiSpec,
  type ProtocolError,
  type UiViewFeedbackItem,
} from "@orrery/protocol";
import { KIND_WORDS, describeNode, nodeName, outlineOf, type NodeInfo } from "../src/agent-ui/outline.js";
import {
  anchorComments,
  anchorWords,
  checkComment,
  commentRefusal,
  commentState,
  commentSummary,
  commentText,
  isOpen,
  openCounts,
} from "../src/views/feedback-model.js";
import { commentedSpecs, feedbackFixture, specFixture } from "./fixtures-views.js";

const NBSP = "\u00a0";

function outline(spec: unknown): readonly NodeInfo[] {
  const read = validateUiSpec(spec, { newerMinor: "placeholder" });
  if (!read.ok) throw new Error("the fixture does not read");
  return outlineOf(read.spec.root);
}

describe("a view's outline", () => {
  it("has a word for every kind in the catalog, and no other", () => {
    expect(Object.keys(KIND_WORDS).sort()).toEqual(Object.keys(UI_COMPONENTS).sort());
    for (const word of Object.values(KIND_WORDS)) expect(word).toMatch(/^[a-z][a-z -]+$/);
  });

  it("lists every node in reading order, named by its kind and its label or its id", () => {
    const nodes = outline(specFixture("valid/active-work.json"));
    expect(nodes.slice(0, 5).map((node) => [node.id, node.depth])).toEqual([
      ["root", 1],
      ["top", 2],
      ["waiting-stat", 3],
      ["slots-stat", 3],
      ["week-status", 3],
    ]);
    const names = nodes.map(nodeName);
    expect(names).toContain("section In flight");
    expect(names).toContain("table active-table");
    expect(names).toContain("figure Waiting on you");
    expect(names).toContain("status counts Runs started in the last 7 days");
    expect(names).toContain("note failed-note");
  });

  it("calls a node of a kind this app does not draw a block, and takes nothing else from it", () => {
    const node = describeNode({ id: "heat", kind: "$placeholder", of: "heatmap" }, 2);
    expect(node).toEqual({ id: "heat", kind: undefined, word: "block", depth: 2 });
    expect(nodeName(node)).toBe("block heat");
  });
});

describe("checkComment", () => {
  it("sends what the person saw: line ends made plain, NFC, trimmed", () => {
    expect(commentText("  Too wide.\r\nDrop it.  \n")).toBe("Too wide.\nDrop it.");
    const checked = checkComment("  Cafe\u0301 column\r\n");
    expect(checked).toEqual({ ok: true, text: "Caf\u00e9 column" });
  });

  it("refuses nothing, too much, too many lines and what cannot be seen, each in a sentence", () => {
    expect(checkComment(" \n ")).toEqual({ ok: false, reason: "Write the comment first." });
    expect(checkComment("x".repeat(1000)).ok).toBe(true);
    expect(checkComment("x".repeat(1001))).toEqual({
      ok: false,
      reason: `A comment is 1000${NBSP}characters at most. This one is 1001.`,
    });
    expect(checkComment("1\n2\n3\n4\n5\n6\n7\n8").ok).toBe(true);
    expect(checkComment("1\n2\n3\n4\n5\n6\n7\n8\n9")).toEqual({
      ok: false,
      reason: `A comment is 8${NBSP}lines at most.`,
    });
    for (const hidden of ["a\tb", "a\u200bb", "a\u202eb", "a\u0007b"]) {
      const checked = checkComment(hidden);
      expect(checked.ok).toBe(false);
      expect(!checked.ok && checked.reason).toContain("plain visible text");
    }
  });
});

describe("anchorComments", () => {
  const manifest = specFixture("manifest.json") as unknown as {
    feedback: { file: string; spec: string; open: number; unanchored: string[] }[];
  };
  const entry = manifest.feedback[0]!;
  const items = feedbackFixture();

  it("agrees with the protocol's manifest about which comments have lost their node", () => {
    const anchored = anchorComments(items, outline(specFixture(entry.spec)));
    expect(anchored.filter((comment) => comment.lost).map((comment) => comment.item.id)).toEqual(entry.unanchored);
    expect(items.filter(isOpen)).toHaveLength(entry.open);
  });

  it("puts a comment on the node of the same id, and on the whole view when there is none", () => {
    const anchored = anchorComments(items, outline(commentedSpecs().second));
    expect(anchored.map((comment) => [anchorWords(comment), comment.lost])).toEqual([
      ["Whole view", false],
      ["Whole view", true],
      ["table active-table", false],
      ["note failed-note", false],
    ]);
    // The first revision still has the chart: the same comment sits on it there.
    const earlier = anchorComments(items, outline(commentedSpecs().first));
    expect(anchorWords(earlier[1]!)).toBe("bar list queue-chart");
    expect(earlier[1]!.lost).toBe(false);
  });

  it("counts the open comments where they sit, resolved ones left out", () => {
    const counts = openCounts(anchorComments(items, outline(commentedSpecs().second)));
    // One open comment lost its node and sits on the view; the resolved one is not counted.
    expect(counts.view).toBe(1);
    expect([...counts.nodes]).toEqual([
      ["active-table", 1],
      ["failed-note", 1],
    ]);
  });
});

describe("a comment's state", () => {
  const [resolved, open, addressed] = feedbackFixture() as [
    UiViewFeedbackItem,
    UiViewFeedbackItem,
    UiViewFeedbackItem,
    UiViewFeedbackItem,
  ];

  it("says nothing of a comment that is simply open", () => {
    expect(commentState(open, 2)).toBeUndefined();
  });

  it("says which revision addressed it, and that it stays open", () => {
    expect(commentState(addressed, 2)).toEqual({
      label: "addressed in revision 3",
      title: "Named as addressed by revision 3. It stays open until you resolve it.",
    });
    expect(commentState(addressed, 3)?.label).toBe("addressed in this revision");
    expect(isOpen(addressed)).toBe(true);
  });

  it("says resolved of a resolved one, whatever addressed it", () => {
    expect(resolved.addressedIn).toBe(2);
    expect(commentState(resolved, 2)?.label).toBe("resolved");
  });

  it("sums the list in one line", () => {
    expect(commentSummary(feedbackFixture())).toBe(`3${NBSP}open comments · 1 addressed · 1 resolved`);
    expect(commentSummary([open])).toBe(`1${NBSP}open comment`);
    expect(commentSummary([])).toBe(`0${NBSP}open comments`);
  });
});

describe("commentRefusal", () => {
  const refused = (reason: string): ProtocolError => ({
    code: "UI_VIEW_INVALID",
    message: "ui.feedback: refused",
    details: { reason },
  });

  it("has this app's words for every reason the protocol declares", () => {
    for (const reason of UI_FEEDBACK_REFUSALS) {
      const said = commentRefusal("comment", refused(reason));
      expect(said.startsWith("Could not add the comment: ")).toBe(true);
      expect(said).not.toContain("ui.feedback: refused");
    }
    expect(commentRefusal("comment", refused("node-missing"))).toBe(
      "Could not add the comment: that block is not in the revision the daemon holds.",
    );
    expect(commentRefusal("comment", refused("quota"))).toContain("Resolve one first.");
    expect(commentRefusal("resolve", refused("unchanged"))).toBe(
      "Could not resolve the comment: the comment is already resolved.",
    );
    expect(commentRefusal("resolve", refused("feedback-missing"))).toBe(
      "Could not resolve the comment: the comment is no longer there.",
    );
  });

  it("says text the daemon would not take, a denial, and anything else in the daemon's words", () => {
    expect(commentRefusal("comment", { code: "PROTOCOL_MESSAGE", message: "text: is not in Unicode NFC" })).toBe(
      "Could not add the comment: the daemon does not take that text.",
    );
    expect(commentRefusal("resolve", { code: "AUTH_FORBIDDEN", message: "no" })).toBe(
      "Could not resolve the comment: your access to this daemon does not include commenting on views.",
    );
    expect(commentRefusal("comment", { code: "INTERNAL", message: "The daemon could not write." })).toBe(
      "Could not add the comment: The daemon could not write.",
    );
  });
});
