// @vitest-environment happy-dom
/**
 * The coordinator designs and revises a view (#1974, incubating flags `coordinator` and
 * `agent-ui`), the app's half: the approval card a first `propose_ui_view` asks with, drawn from
 * the daemon's reading of the spec (`proposed`, protocol 2.164) and never from the spec itself, in
 * the panel and in Attention; and the proposal's tool row, whose view is a link that opens the
 * Views surface with the panel still docked beside it.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import {
  COORDINATOR_ACTIONS_DECIDE_METHOD,
  COORDINATOR_ACTIONS_LIST_METHOD,
  COORDINATOR_PROPOSED_VIEW_KEY,
  COORDINATOR_SEND_METHOD,
  COORDINATOR_THREADS_GET_METHOD,
  COORDINATOR_THREADS_LIST_METHOD,
  type CoordinatorActionDetailView,
  type CoordinatorThreadView,
} from "@orrery/protocol";
import { ActionCard } from "../src/coordinator/action-card.js";
import {
  actionAlertItems,
  actionQuestion,
  bytesInWords,
  cardRows,
  proposalUnshown,
  proposedView,
  type BoundCoordinatorAction,
} from "../src/coordinator/actions-model.js";
import { toolRefs } from "../src/coordinator/coordinator-model.js";
import { coordinatorUrl, viewUrl } from "../src/route-table.js";
import { HELLO } from "./fixtures.js";
import { ACTIVE_ID, installViews, specFixture } from "./fixtures-views.js";
import { harness, installBridge, renderChrome, stubMatchMedia } from "./harness.js";
import type { FakeBridge } from "./fake-bridge.js";

const AT = "2026-12-10T09:00:00.000Z";
const LATER = "2026-12-10T09:00:05.000Z";
const EXPIRES = "2026-12-11T09:00:00.000Z";
const THREAD = "thr_01M4MA2C7QZ8Y5D3N0K6WXR4TB";
const VIEW = ACTIVE_ID;
const DIGEST = `sha256:${"c".repeat(64)}`;
const SPEC = specFixture("valid/active-work.json");
const TITLE = 'Active <b>work</b> "now"';

const NEW = {
  kind: "new" as const,
  title: TITLE,
  sources: [
    { source: "runs.list", permission: "runs.read" },
    { source: "inputs.list", permission: "inputs.read" },
  ],
  notes: 1,
  components: 7,
  addresses: 0,
  specBytes: 2345,
};
const REVISION = { ...NEW, kind: "revision" as const, viewId: VIEW, expectedRevision: 2, addresses: 2 };

const proposal = (
  proposed: unknown,
  args: Record<string, unknown> = {},
  extra: Partial<CoordinatorActionDetailView> = {},
): BoundCoordinatorAction => ({
  id: "act_v",
  changedSeq: 4,
  callId: "call_v",
  tool: "propose_ui_view",
  effect: "mutate",
  argsDigest: DIGEST,
  expiresAt: EXPIRES,
  status: "proposed",
  proposedAt: AT,
  threadId: THREAD,
  args: {
    spec: SPEC,
    note: "A first sketch of the active work.",
    ...args,
    ...(proposed !== undefined ? { [COORDINATOR_PROPOSED_VIEW_KEY]: proposed } : {}),
  },
  binding: { epoch: 1, grant: 1 },
  ...extra,
});
const revisionAction = (proposed: unknown = REVISION) =>
  proposal(proposed, { viewId: VIEW, expectedRevision: 2, addresses: ["vev_1", "vev_2"] });

const draw = (action: BoundCoordinatorAction) => {
  const onDecide = vi.fn();
  render(<ActionCard action={action} announce={false} pending={false} onDecide={onDecide} />);
  return onDecide;
};
const card = (): HTMLElement => screen.getByRole("region", { name: /coordinator action, Let the coordinator propose/ });
/** No string of the spec reaches the card: its node ids are the spec's own words. */
const specTexts = (): string[] => {
  const found: string[] = [];
  const walk = (value: unknown, key: string): void => {
    if (typeof value === "string" && key === "id") found.push(value);
    else if (Array.isArray(value)) value.forEach((item) => walk(item, ""));
    else if (value !== null && typeof value === "object")
      for (const [k, v] of Object.entries(value as Record<string, unknown>)) walk(v, k);
  };
  walk(SPEC, "");
  return found;
};

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("a proposal's card arithmetic (#1974)", () => {
  it("reads the daemon's reading of a proposal, and nothing from any other action", () => {
    expect(actionQuestion({ tool: "propose_ui_view" })).toBe("Let the coordinator propose a view");
    expect(proposedView(proposal(NEW))).toEqual(NEW);
    expect(proposedView(revisionAction())).toEqual(REVISION);
    expect(proposedView({ tool: "cancel_run", args: { [COORDINATOR_PROPOSED_VIEW_KEY]: NEW } })).toBeUndefined();
    expect(proposalUnshown(proposal(NEW))).toBeUndefined();
    expect(proposalUnshown({ tool: "cancel_run" })).toBeUndefined();
  });

  it("finds no reading in a missing, malformed or contradicting one", () => {
    expect(proposedView(proposal(undefined))).toBe("invalid");
    expect(proposedView({ tool: "propose_ui_view" })).toBe("invalid");
    expect(proposedView(proposal({ ...NEW, components: "seven" }))).toBe("invalid");
    expect(proposedView(proposal({ ...NEW, extra: true }))).toBe("invalid");
    // A revision that names no view, or a new view that names one, is not a reading.
    expect(proposedView(proposal({ ...NEW, kind: "revision" }))).toBe("invalid");
    // The reading names another view, or another revision, than the call does.
    expect(proposedView(proposal(REVISION))).toBe("invalid");
    expect(proposedView(proposal(REVISION, { viewId: VIEW, expectedRevision: 3 }))).toBe("invalid");
    expect(proposedView(proposal(NEW, { viewId: VIEW, expectedRevision: 2 }))).toBe("invalid");
    expect(proposalUnshown(proposal(undefined))).toMatch(/no reading of the view/);
  });

  it("never draws the spec or the reading as rows, and keeps every other argument", () => {
    const paths = cardRows(revisionAction()).map((row) => row.path);
    expect(paths).toEqual(["note", "viewId", "expectedRevision", "addresses[0]", "addresses[1]"]);
    expect(cardRows(proposal(undefined)).map((row) => row.path)).toEqual(["note"]);
  });

  it("says a size in words, and alerts in the app's words, never the title", () => {
    expect(bytesInWords(1)).toBe("1 byte");
    expect(bytesInWords(812)).toBe("812 bytes");
    expect(bytesInWords(2345)).toBe("2.3 KB");
    const [item] = actionAlertItems([proposal(NEW)]);
    expect(item?.body).toBe("Let the coordinator propose a view");
    expect(JSON.stringify(item)).not.toContain("Active");
  });
});

describe("a proposal's card (#1974)", () => {
  it("draws a new view from the reading: its title as text, each source with its permission, counts and size", () => {
    const onDecide = draw(proposal(NEW));
    const drawn = within(card()).getByLabelText("The view it would propose");
    expect(drawn.querySelector('[data-proposal-part="kind"]')?.textContent).toContain("a new view");
    // The title is the agent's text: drawn exactly, as a text node, never markup.
    expect(drawn.querySelector('[data-proposal-part="title"] dd')?.textContent).toBe(TITLE);
    expect(drawn.querySelector("b")).toBeNull();
    const sources = within(drawn).getByRole("list", { name: "Data it reads" });
    expect([...sources.querySelectorAll("li")].map((li) => li.textContent)).toEqual([
      "runs.list, which needs runs.read",
      "inputs.list, which needs inputs.read",
    ]);
    expect(drawn.textContent).toContain("as the person looking at it");
    const counts = drawn.querySelector('[data-proposal-part="counts"] dd')?.textContent ?? "";
    expect(counts.replace(/\u00a0/g, " ")).toBe(
      "7 components, 1 note in the coordinator's own words, addresses 0 open comments",
    );
    expect(drawn.querySelector('[data-proposal-part="size"] dd')?.textContent).toBe("spec of 2.3 KB");
    // What a proposal means, in the app's words: a draft the person keeps or not, and what approving covers.
    const meaning = card().querySelector('[data-proposal-part="meaning"]')?.textContent ?? "";
    expect(meaning).toMatch(/A proposal is a draft/);
    expect(meaning).toMatch(/unless you keep it/);
    expect(meaning).toMatch(/revise this view again from this thread without asking/);
    // Never the spec: none of its node ids is on the card.
    expect(specTexts().length).toBeGreaterThan(0);
    for (const id of specTexts()) expect(card().textContent).not.toContain(id);
    expect(within(card()).queryByText(/^spec\./)).toBeNull();
    expect(card().textContent).toContain("Approving binds exactly this proposal, its whole spec included");
    fireEvent.click(within(card()).getByRole("button", { name: "Approve" }));
    expect(onDecide).toHaveBeenCalledWith(expect.objectContaining({ argsDigest: DIGEST }), "approve", "");
  });

  it("draws a revision as a revision of which view, made from which revision", () => {
    draw(revisionAction());
    const kind = card().querySelector('[data-proposal-part="kind"] dd');
    expect(kind?.textContent).toContain("a revision of");
    expect(kind?.textContent).toContain("made from revision 2");
    // The view is an ObjectId: its glyph and tail, the whole id in its title.
    expect(kind?.querySelector(`[title*="${VIEW}"]`)).not.toBeNull();
    const counts = card().querySelector('[data-proposal-part="counts"] dd')?.textContent ?? "";
    expect(counts.replace(/\u00a0/g, " ")).toContain("addresses 2 open comments");
    expect(card().querySelector('[data-proposal-part="meaning"]')?.textContent).toMatch(
      /does not change until you use the new one/,
    );
  });

  it("offers Deny only for a proposal whose reading is missing or does not parse", () => {
    for (const reading of [undefined, { ...NEW, sources: "everything" }]) {
      const onDecide = draw(proposal(reading));
      const approve = within(card()).getByRole("button", { name: "Approve" });
      expect(approve.getAttribute("aria-disabled")).toBe("true");
      fireEvent.click(approve);
      expect(onDecide).not.toHaveBeenCalled();
      expect(card().textContent).toMatch(/no reading of the view this app can show/);
      expect(card().querySelector('[aria-label="The view it would propose"]')).toBeNull();
      // Even then the spec is not rows.
      expect(within(card()).queryByText(/^spec\./)).toBeNull();
      fireEvent.click(within(card()).getByRole("button", { name: "Deny" }));
      expect(onDecide).toHaveBeenCalledWith(expect.anything(), "deny", "");
      cleanup();
    }
  });

  it("offers Deny only for a proposal with no arguments at all", () => {
    const { args: _none, ...bare } = proposal(NEW);
    draw(bare);
    expect(within(card()).getByRole("button", { name: "Approve" }).getAttribute("aria-disabled")).toBe("true");
    expect(card().textContent).toContain("Proposed without its arguments");
  });
});

/* ------------------------------------------------------------------ through the chrome */

const CALL = {
  id: "call_v",
  changedSeq: 3,
  turnId: "turn_1",
  tool: "propose_ui_view",
  argsDigest: DIGEST,
  refs: [],
  calledAt: "2026-12-10T09:00:02.000Z",
};
const THREAD_VIEW: CoordinatorThreadView = {
  id: THREAD,
  owner: "casey",
  title: "Dashboards",
  status: "open",
  openedAt: AT,
  updatedAt: AT,
  messageCount: 2,
  pendingActions: 0,
  lastSeq: 9,
  messages: [{ seq: 1, at: AT, role: "user", text: "Show me a dashboard of active work." }],
  turns: [{ id: "turn_1", changedSeq: 6, cause: "message", status: "completed", startedAt: AT, endedAt: LATER }],
  toolCalls: [
    // The first proposal, approved and executed: its answer names the view and the receipt.
    {
      ...CALL,
      result: { outcome: "ok", refs: [VIEW, `ui-view:${VIEW}`], at: "2026-12-10T09:00:03.000Z" },
    },
    // A later revision of the same view, covered by that approval: no card, the view in its answer.
    {
      ...CALL,
      id: "call_w",
      calledAt: "2026-12-10T09:00:04.000Z",
      result: { outcome: "ok", refs: [VIEW], at: LATER },
    },
  ],
  actions: [],
};

const teardown: (() => void)[] = [];
let fake: FakeBridge;

function mount(actions: CoordinatorActionDetailView[], thread: CoordinatorThreadView = THREAD_VIEW): void {
  stubMatchMedia(1440);
  fake = installBridge({
    connection: {
      state: "live",
      since: AT,
      orreryVersion: HELLO.orreryVersion,
      capabilities: HELLO.capabilities,
      authority: 1,
      methods: [
        ...(HELLO.methods ?? []),
        COORDINATOR_THREADS_LIST_METHOD,
        COORDINATOR_THREADS_GET_METHOD,
        COORDINATOR_SEND_METHOD,
        COORDINATOR_ACTIONS_LIST_METHOD,
        COORDINATOR_ACTIONS_DECIDE_METHOD,
      ],
    },
  });
  teardown.push(fake.install());
  installViews(fake);
  fake.script({
    "inputs.list": () => ({ ok: true, result: { inputs: [], waiting: 0, asOf: AT } }),
    "coordinator.threads.list": () => ({ ok: true, result: { threads: [], total: 0, asOf: AT } }),
    "coordinator.threads.get": () => ({ ok: true, result: { thread, nextCursor: "9", complete: true, asOf: AT } }),
    "coordinator.actions.list": () => ({ ok: true, result: { actions, total: actions.length, asOf: AT } }),
  });
  const h = harness();
  teardown.push(h.dispose);
  renderChrome(h);
}

afterEach(() => {
  while (teardown.length) teardown.pop()?.();
});

describe("a proposal through the chrome (#1974)", () => {
  it("draws the same card in Attention's coordinator section, from the reading, with Deny only when it has none", async () => {
    const { binding: _b, ...good } = proposal(NEW);
    const { binding: _c, ...bad } = proposal(undefined, {}, { id: "act_w", callId: "call_w" });
    mount([good, bad]);
    const section = await screen.findByRole("region", { name: "Coordinator actions" });
    const cards = await within(section).findAllByRole("region", { name: /Let the coordinator propose a view/ });
    expect(cards).toHaveLength(2);
    const [first, second] = cards as [HTMLElement, HTMLElement];
    expect(first.querySelector('[data-proposal-part="title"] dd')?.textContent).toBe(TITLE);
    expect(within(first).getByRole("button", { name: "Approve" }).getAttribute("aria-disabled")).toBeNull();
    expect(within(first).queryByText(/^spec\./)).toBeNull();
    expect(within(second).getByRole("button", { name: "Approve" }).getAttribute("aria-disabled")).toBe("true");
    expect(second.textContent).toMatch(/no reading of the view this app can show/);
  });

  it("names the view on its card alone: the notification, the title bar and the rail say only that something waits", async () => {
    const { binding: _b, ...good } = proposal(NEW);
    mount([good]);
    const section = await screen.findByRole("region", { name: "Coordinator actions" });
    await waitFor(() => expect(section.textContent).toContain(TITLE));
    await waitFor(() => expect(fake.alerts.at(-1)?.waiting).toBe(1));
    const [alert] = fake.alerts.at(-1)!.items.filter((item) => item.tier === "action");
    expect(alert).toMatchObject({ body: "Let the coordinator propose a view" });
    expect(JSON.stringify(fake.alerts)).not.toContain(JSON.stringify(TITLE).slice(1, -1));
    expect(document.querySelector(".orrery-titlebar")!.textContent).toMatch(/\b1\s+waiting/);
    expect(document.querySelector(".orrery-titlebar")!.textContent).not.toContain(TITLE);
    expect(screen.getByRole("navigation", { name: "Surfaces" }).textContent).not.toContain(TITLE);
  });

  it("links the view a proposal named, gated or covered, to Views, with the panel still docked beside it", async () => {
    mount([]);
    await screen.findByTestId("attention");
    act(() => fake.link(coordinatorUrl(THREAD)));
    const region = await screen.findByRole("region", { name: "Coordinator" });
    const conversation = await within(region).findByRole("region", { name: "Conversation" });
    const rows = within(conversation).getAllByText("propose_ui_view");
    expect(rows).toHaveLength(2);
    // The receipt is the view: one link per row, never a second token for `ui-view:`.
    expect(conversation.textContent).not.toContain("ui-view:");
    const links = within(conversation).getAllByRole("button", { name: /view/ });
    expect(links).toHaveLength(2);
    fireEvent.click(links[1]!);
    await screen.findByRole("article", { name: "Active work" });
    // The panel did not move: it is docked beside the view, on the same thread.
    expect(
      within(await screen.findByRole("region", { name: "Coordinator" })).getByRole("region", {
        name: "Conversation",
      }),
    ).toBeTruthy();
  });
});

describe("a proposal's tool refs (#1974)", () => {
  it("open the view on Views, and read a receipt as its view", () => {
    expect(toolRefs([VIEW, `ui-view:${VIEW}`])).toEqual([{ id: VIEW, kind: "view", url: viewUrl(VIEW) }]);
    // A receipt that does not name a view is machine text, as any unknown ref is.
    expect(toolRefs(["ui-view:nope"])).toEqual([{ id: "ui-view:nope" }]);
  });
});
