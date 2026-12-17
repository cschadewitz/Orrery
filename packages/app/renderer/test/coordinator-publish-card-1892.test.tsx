// @vitest-environment happy-dom
/**
 * A publish's approval card (#1892, incubating flag `coordinator`): `publish_workflow_draft` is an
 * always-asked action whose stored arguments carry the daemon's review of the draft. The card draws
 * that review as a diff, inside the card the approval binds, and keeps the other arguments as rows.
 * A publish whose review it cannot draw is not offered for approval.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { COORDINATOR_REVIEWED_KEY, type CoordinatorActionDetailView } from "@orrery/protocol";
import { ActionCard } from "../src/coordinator/action-card.js";
import {
  actionQuestion,
  cardRows,
  publishUnshown,
  reviewedPublish,
  type BoundCoordinatorAction,
} from "../src/coordinator/actions-model.js";

afterEach(cleanup);

const AT = "2026-12-10T09:00:00.000Z";
const EXPIRES = "2026-12-11T09:00:00.000Z";
const DIGEST = `sha256:${"a".repeat(64)}`;
const BASE = 'id: gated\nname: Gated\nversion: "1"\n';
const NEXT = 'id: gated\nname: Gated, <b>renamed</b>\nversion: "2"\n';
const REVIEWED = {
  workflowId: "gated",
  revision: 1,
  draftCreatedAt: AT,
  baseVersion: "1",
  nextVersion: "2",
  baseText: BASE,
  text: NEXT,
  reviewToken: "tok",
  writes: {
    path: "workflows/gated.yaml",
    templates: [] as { id: string; path: string; text: string }[],
    layout: { path: "workflows/.layout/gated.json", before: null as string | null, after: '{\n  "v": 1\n}\n' },
  },
};
const HELLO = "---\nid: mine/hello\n---\nHello, <i>person</i>.\n";
const LAYOUT_BEFORE = '{\n  "v": 1,\n  "s": { "x": 1 }\n}\n';
const LAYOUT_AFTER = '{\n  "v": 1,\n  "s": { "x": 1 },\n  "done": { "x": 120 }\n}\n';

const publish = (reviewed: unknown, extra: Partial<CoordinatorActionDetailView> = {}): BoundCoordinatorAction => ({
  id: "act_1",
  changedSeq: 4,
  callId: "call_1",
  tool: "publish_workflow_draft",
  effect: "mutate",
  argsDigest: DIGEST,
  expiresAt: EXPIRES,
  status: "proposed",
  proposedAt: AT,
  threadId: "thr_01M4MA2C7QZ8Y5D3N0K6WXR4TB",
  args: {
    workflowId: "gated",
    expectedRevision: 1,
    reviewToken: "tok",
    ...(reviewed !== undefined ? { [COORDINATOR_REVIEWED_KEY]: reviewed } : {}),
  },
  binding: { epoch: 1, grant: 1 },
  ...extra,
});

const draw = (action: BoundCoordinatorAction) => {
  const onDecide = vi.fn();
  render(<ActionCard action={action} announce={false} pending={false} onDecide={onDecide} />);
  return onDecide;
};

describe("a publish's card arithmetic (#1892)", () => {
  it("reads the review a publish carries, and nothing from any other action", () => {
    expect(actionQuestion({ tool: "publish_workflow_draft" })).toBe("Publish a workflow");
    expect(reviewedPublish(publish(REVIEWED))).toEqual(REVIEWED);
    expect(reviewedPublish(publish(undefined))).toBe("invalid");
    expect(reviewedPublish(publish({ ...REVIEWED, text: 3 }))).toBe("invalid");
    // A review that does not say what else publish writes is not drawable.
    const { writes: _unsaid, ...withoutWrites } = REVIEWED;
    expect(reviewedPublish(publish(withoutWrites))).toBe("invalid");
    expect(reviewedPublish({ tool: "publish_workflow_draft" })).toBeUndefined();
    expect(reviewedPublish({ tool: "cancel_run", args: { [COORDINATOR_REVIEWED_KEY]: REVIEWED } })).toBeUndefined();
  });

  it("leaves the two texts the diff draws out of the rows, and keeps every other argument", () => {
    const paths = cardRows(publish(REVIEWED)).map((row) => row.path);
    expect(paths).toContain("reviewToken");
    expect(paths).toContain("reviewed.nextVersion");
    expect(paths).not.toContain("reviewed.baseText");
    expect(paths).not.toContain("reviewed.text");
    expect(paths).toContain("reviewed.writes.path");
    expect(paths).toContain("reviewed.writes.layout.path");
    expect(paths).not.toContain("reviewed.writes.layout.before");
    expect(paths).not.toContain("reviewed.writes.layout.after");
    const starter = cardRows(
      publish({
        ...REVIEWED,
        writes: { ...REVIEWED.writes, templates: [{ id: "mine/hello", path: "t/h.md", text: HELLO }] },
      }),
    ).map((row) => row.path);
    expect(starter).toEqual(
      expect.arrayContaining(["reviewed.writes.templates[0].id", "reviewed.writes.templates[0].path"]),
    );
    expect(starter).not.toContain("reviewed.writes.templates[0].text");
    // Undrawable: every row stays, and the card offers no approval.
    expect(cardRows(publish({ ...REVIEWED, text: 3 })).map((row) => row.path)).toContain("reviewed.text");
    expect(cardRows({ tool: "cancel_run" })).toEqual([]);
  });
});

describe("a publish's card (#1892)", () => {
  it("draws the reviewed diff inside the card, as text, and approves the digest it drew", () => {
    const onDecide = draw(publish(REVIEWED));
    const card = screen.getByRole("region", { name: /coordinator action, Publish a workflow/ });
    const review = within(card).getByRole("figure", { name: "The reviewed diff it would publish" });
    expect(review.textContent).toContain("gated v1 to v2");
    expect(review.textContent).toContain("Runs already started keep v1");
    // The changed lines carry their gutters; the agent-authored markup is text, never markup.
    expect(review.textContent).toContain("− name: Gated\n");
    expect(review.textContent).toContain("+ name: Gated, <b>renamed</b>\n");
    expect(review.querySelector("b")).toBeNull();
    expect(review.querySelectorAll(".orrery-diff__line--add")).toHaveLength(2);
    expect(review.querySelectorAll(".orrery-diff__line--del")).toHaveLength(2);
    expect(within(card).getByText(DIGEST)).toBeTruthy();
    fireEvent.click(within(card).getByRole("button", { name: "Approve" }));
    expect(onDecide).toHaveBeenCalledWith(expect.objectContaining({ argsDigest: DIGEST }), "approve", "");
  });

  it("says when a publish creates the workflow", () => {
    draw(publish({ ...REVIEWED, baseText: "", baseVersion: "0", nextVersion: "1" }));
    const review = screen.getByRole("figure", { name: "The reviewed diff it would publish" });
    expect(review.textContent).toContain("Creates gated at v1");
    expect(review.querySelectorAll(".orrery-diff__line--del")).toHaveLength(0);
  });

  it("says when the two files are too far apart to line up", () => {
    const lines = (tag: string) => Array.from({ length: 2100 }, (_, i) => `${tag}${i}`).join("\n");
    draw(publish({ ...REVIEWED, baseText: lines("a"), text: lines("b") }));
    const review = screen.getByRole("figure", { name: "The reviewed diff it would publish" });
    expect(review.textContent).toContain("too far apart to line up");
  });

  it("offers no approval for a publish whose review it cannot draw", () => {
    const onDecide = draw(publish({ ...REVIEWED, reviewToken: undefined }));
    expect(screen.queryByRole("figure", { name: "The reviewed diff it would publish" })).toBeNull();
    const approve = screen.getByRole("button", { name: "Approve" });
    expect(approve.getAttribute("aria-disabled")).toBe("true");
    fireEvent.click(approve);
    expect(onDecide).not.toHaveBeenCalled();
    expect(screen.getByText("This publish carries no diff this app can show. Deny it, or let it expire.")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Deny" }));
    expect(onDecide).toHaveBeenCalledWith(expect.anything(), "deny", "");
  });

  it("draws a starter's new template whole and the layout change, inside the card it approves", () => {
    const onDecide = draw(
      publish({
        ...REVIEWED,
        baseText: "",
        baseVersion: "0",
        nextVersion: "1",
        writes: {
          path: "workflows/fresh.yaml",
          templates: [{ id: "mine/hello", path: "templates/mine/hello.md", text: HELLO }],
          layout: { path: "workflows/.layout/fresh.json", before: null, after: LAYOUT_AFTER },
        },
      }),
    );
    const card = screen.getByRole("region", { name: /coordinator action, Publish a workflow/ });
    expect(within(card).getByRole("figure", { name: "The reviewed diff it would publish" }).textContent).toContain(
      "in workflows/fresh.yaml",
    );
    const template = within(card).getByRole("figure", { name: "A new template it would write, mine/hello" });
    expect(template.textContent).toContain("Creates the template mine/hello at templates/mine/hello.md: 4\u00a0lines.");
    expect(template.textContent).toContain("+ Hello, <i>person</i>.\n");
    expect(template.querySelector("i")).toBeNull();
    expect(template.querySelectorAll(".orrery-diff__line--add")).toHaveLength(4);
    const layout = within(card).getByRole("figure", { name: "The layout it would write" });
    expect(layout.textContent).toContain("Creates the layout file workflows/.layout/fresh.json.");
    expect(layout.textContent).toContain('+   "done": { "x": 120 }\n');
    fireEvent.click(within(card).getByRole("button", { name: "Approve" }));
    expect(onDecide).toHaveBeenCalledWith(expect.objectContaining({ argsDigest: DIGEST }), "approve", "");
  });

  it("draws a layout-only change: the version line and the layout file's diff", () => {
    const bumped = BASE.replace('version: "1"', 'version: "2"');
    draw(
      publish({
        ...REVIEWED,
        text: bumped,
        writes: {
          ...REVIEWED.writes,
          layout: { ...REVIEWED.writes.layout, before: LAYOUT_BEFORE, after: LAYOUT_AFTER },
        },
      }),
    );
    const review = screen.getByRole("figure", { name: "The reviewed diff it would publish" });
    expect(review.querySelectorAll(".orrery-diff__line--add")).toHaveLength(1);
    const layout = screen.getByRole("figure", { name: "The layout it would write" });
    expect(layout.textContent).toContain(
      "Changes the layout file workflows/.layout/gated.json: 2\u00a0added, 1\u00a0removed.",
    );
    expect(layout.textContent).toContain('−   "s": { "x": 1 }\n');
    expect(layout.textContent).toContain('+   "done": { "x": 120 }\n');
    expect(screen.queryByRole("figure", { name: /A new template/ })).toBeNull();
  });

  it("says when the layout file is written unchanged, and draws no diff for it", () => {
    draw(
      publish({
        ...REVIEWED,
        writes: {
          ...REVIEWED.writes,
          layout: { ...REVIEWED.writes.layout, before: LAYOUT_AFTER, after: LAYOUT_AFTER },
        },
      }),
    );
    const layout = screen.getByRole("figure", { name: "The layout it would write" });
    expect(layout.textContent).toBe("Rewrites the layout file workflows/.layout/gated.json unchanged.");
  });

  it("offers no approval for a publish that writes more than the card draws", () => {
    const writes = {
      ...REVIEWED.writes,
      templates: Array.from({ length: 30 }, (_, i) => ({
        id: `mine/t${i}`,
        path: `templates/mine/t${i}.md`,
        text: "x\n",
      })),
    };
    const action = publish({ ...REVIEWED, writes });
    // Not a review this app accepts (more templates than a card draws) ...
    expect(reviewedPublish(action)).toBe("invalid");
    // ... and even one that parses is refused when its rows overflow.
    expect(publishUnshown(action)).toBe("This publish carries no diff this app can show. Deny it, or let it expire.");
    const rows = Array.from({ length: 70 }, (_, i) => [`k${i}`, "v"]);
    const crowded = publish(REVIEWED);
    crowded.args = { ...crowded.args, ...Object.fromEntries(rows) };
    expect(publishUnshown(crowded)).toBe(
      "This publish writes more than this card can show. Deny it, and publish the draft in the workflow editor.",
    );
    const onDecide = draw(crowded);
    fireEvent.click(screen.getByRole("button", { name: "Approve" }));
    expect(onDecide).not.toHaveBeenCalled();
    expect(publishUnshown(publish(REVIEWED))).toBeUndefined();
    expect(publishUnshown({ tool: "cancel_run", args: {} })).toBeUndefined();
  });
});
