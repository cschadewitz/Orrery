// @vitest-environment happy-dom
/**
 * Ask the coordinator to revise (#1974, incubating `agent-ui` with the coordinator), through the
 * chrome that mounts the Views surface and against the scripted store of `fixtures-views.ts`.
 *
 * The control sends a plain message, the person's own, to the coordinator thread the daemon bound
 * the view to: the view by title and id, and its open comments by id and text, read again at the
 * press. It carries the binding of the revision on screen, and is refused without a send once the
 * connection has moved. It is off, saying why, without a coordinator, a thread or a connection,
 * and absent where there is neither a coordinator nor a thread.
 */
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { act, cleanup, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { COORDINATOR_SEND_METHOD, UI_METHODS, type UiViewFeedbackItem } from "@orrery/protocol";
import { FAKE_UI_BINDING, type FakeBridge } from "./fake-bridge.js";
import { ACTIVE_ID, connectionWithViews, installViews, seedCommented } from "./fixtures-views.js";
import { harness, installBridge, renderChrome, stubMatchMedia } from "./harness.js";
import { REVISE_COMMENTS_MAX, reviseBlocked, reviseMessage } from "../src/views/revise-model.js";

const THREAD = "thr_01M4MA2C7QZ8Y5D3N0K6WXR4TB";
const AT = "2026-12-10T14:02:00.000Z";
const teardown: (() => void)[] = [];
let fake: FakeBridge;

/** "Active work" belongs to the thread; "Plan board" is the person's own and belongs to none. */
function mount({ coordinator = true }: { coordinator?: boolean } = {}): void {
  fake = installBridge();
  teardown.push(fake.install());
  const seed = seedCommented();
  seed[0]!.summary = { ...seed[0]!.summary, threadId: THREAD };
  installViews(fake, seed);
  if (coordinator) fake.connect(connectionWithViews(fake, [COORDINATOR_SEND_METHOD]));
  fake.script({
    "coordinator.send": ({ threadId }) => ({ ok: true, result: { threadId, seq: 12, turnId: "turn_2", asOf: AT } }),
  });
  const h = harness();
  teardown.push(h.dispose);
  renderChrome(h);
}

beforeEach(() => stubMatchMedia(1440));
afterEach(() => {
  cleanup();
  while (teardown.length) teardown.pop()?.();
});

const sends = () => fake.calls.filter((call) => call.method === "coordinator.send").map((call) => call.params);
const ASK = "Ask the coordinator to revise";

async function open(title: string): Promise<void> {
  fireEvent.click(await screen.findByRole("button", { name: "Views" }));
  const list = await screen.findByRole("region", { name: "Your views" });
  fireEvent.click(within(list).getByRole("button", { name: new RegExp(`^${title}`) }));
  await screen.findByRole("article", { name: title });
  await waitFor(() => expect(document.querySelector(".orrery-views__actions")).not.toBeNull());
}

const item = (n: number, extra: Partial<UiViewFeedbackItem> = {}): UiViewFeedbackItem => ({
  id: `vev_${n}`,
  revision: 2,
  text: `Comment ${n}`,
  author: { kind: "person", principal: "owner" },
  at: AT,
  ...extra,
});

describe("the message (#1974)", () => {
  const view = { id: ACTIVE_ID, title: 'Active "work"\nnow', currentRevision: 2 };

  it("names the view, the revision on screen and each open comment, every daemon string quoted", () => {
    const text = reviseMessage(view, 3, [
      item(1, { nodeId: "active-table", text: 'Too wide.\nDrop "workflow".' }),
      item(2, { resolvedAt: AT }),
      item(3, { addressedIn: 3 }),
    ]);
    expect(text).toBe(
      [
        `Please revise my view "Active \\"work\\"\\nnow" (${ACTIVE_ID}).`,
        "I am looking at revision 3; I use revision 2.",
        "",
        "Its open comments:",
        '- vev_1, on active-table, revision 2: "Too wide.\\nDrop \\"workflow\\"."',
        '- vev_3, on the whole view, revision 2 (revision 3 says it addresses this): "Comment 3"',
      ].join("\n"),
    );
  });

  it("says when there are none, when they could not be read, and counts what it does not list", () => {
    expect(reviseMessage(view, 2, [])).toContain(
      "I am looking at revision 2, the one I use.\nIt has no open comments.",
    );
    expect(reviseMessage(view, 2, undefined)).toContain("I could not include its comments from here");
    const many = Array.from({ length: REVISE_COMMENTS_MAX + 3 }, (_, n) => item(n));
    const text = reviseMessage(view, 2, many);
    expect(text.split("\n").filter((line) => line.startsWith("- "))).toHaveLength(REVISE_COMMENTS_MAX);
    expect(text).toContain("3 more open comments are not listed here.");
  });

  it("is off for each reason, in order, and on otherwise", () => {
    const on = { threadId: THREAD, coordinator: true, blocked: undefined, sending: false };
    expect(reviseBlocked(on)).toBeUndefined();
    expect(reviseBlocked({ ...on, coordinator: false })).toMatch(/not available/);
    expect(reviseBlocked({ ...on, threadId: undefined })).toMatch(/No coordinator thread proposed this view/);
    expect(reviseBlocked({ ...on, blocked: "the daemon is not answering" })).toBe("the daemon is not answering");
    expect(reviseBlocked({ ...on, sending: true })).toMatch(/on its way/);
  });
});

describe("Ask the coordinator to revise on the Views surface (#1974)", () => {
  it("sends the person's message to the view's thread, under the view's binding, and opens the thread beside it", async () => {
    mount();
    await open("Active work");
    fireEvent.click(screen.getByRole("button", { name: ASK }));
    await waitFor(() => expect(sends()).toHaveLength(1));
    const sent = sends()[0] as { threadId: string; text: string; binding: string };
    expect(sent.threadId).toBe(THREAD);
    expect(sent.binding).toBe(FAKE_UI_BINDING);
    expect(sent.text).toContain(`Please revise my view "Active work" (${ACTIVE_ID}).`);
    // The open comments, read again at the press: ids and text, never the resolved one.
    expect(sent.text).toContain(
      'vev_01JZ0000000000000000000002, on queue-chart, revision 1: "This chart is hard to read."',
    );
    expect(sent.text).toContain("vev_01JZ0000000000000000000003");
    expect(sent.text).not.toContain("vev_01JZ0000000000000000000001");
    expect(fake.calls.some((call) => call.method === "ui.feedback.list")).toBe(true);
    // The coordinator's answer arrives in the docked panel, beside the view.
    expect(await screen.findByRole("region", { name: "Coordinator" })).toBeTruthy();
    expect(screen.getByRole("article", { name: "Active work" })).toBeTruthy();
  });

  it("is off with its reason for a view no thread proposed, and when the coordinator is not here", async () => {
    mount();
    await open("Plan board");
    const ask = screen.getByRole("button", { name: ASK });
    expect(ask.getAttribute("aria-disabled")).toBe("true");
    expect(ask.getAttribute("title")).toMatch(/No coordinator thread proposed this view/);
    fireEvent.click(ask);
    expect(sends()).toEqual([]);
    cleanup();
    while (teardown.length) teardown.pop()?.();

    mount({ coordinator: false });
    await open("Active work");
    const off = screen.getByRole("button", { name: ASK });
    expect(off.getAttribute("aria-disabled")).toBe("true");
    expect(off.getAttribute("title")).toMatch(/not available/);
  });

  it("is absent where there is neither a coordinator nor a thread", async () => {
    mount({ coordinator: false });
    await open("Plan board");
    expect(screen.queryByRole("button", { name: ASK })).toBeNull();
  });

  it("is off, saying why, while the daemon is not answering", async () => {
    mount();
    await open("Active work");
    act(() => fake.connect({ ...connectionWithViews(fake, []), state: "reconnecting", methods: [...UI_METHODS] }));
    await waitFor(() => expect(screen.getByRole("button", { name: ASK }).getAttribute("aria-disabled")).toBe("true"));
    expect(sends()).toEqual([]);
  });

  it("sends nothing once the main process has moved to another grant the window has not heard of", async () => {
    mount();
    await open("Active work");
    fake.rebind({ authority: 2 });
    fireEvent.click(screen.getByRole("button", { name: ASK }));
    await waitFor(() => expect(document.querySelector(".orrery-views__refusal")?.textContent).toMatch(/^Not sent/));
    expect(sends()).toEqual([]);
  });
});
