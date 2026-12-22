// @vitest-environment happy-dom
/**
 * The Messages tab past its first page, and the `expired` delivery state (#2254, #377 leftovers;
 * incubating flag `peer-collaboration`): "Show more" reads the next 200 along the daemon's cursor,
 * says how many more are shown (never that they are new), and a later change re-reads every page
 * shown from the start. An expired delivery is marked and explained, and is not cancellable.
 */
import { afterEach, describe, expect, it } from "vitest";
import { useState, type JSX } from "react";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { PEER_DELIVERY_PRESENTATION } from "@orrery/design";
import type { NotificationMessage, PeerMessageSummaryView, PeerMessageView } from "@orrery/protocol";
import { MessagesPanel } from "../src/peers/messages-panel.js";
import type { FakeBridge } from "./fake-bridge.js";
import {
  ANSWER,
  PARTICIPANTS_ANSWER,
  PEER_METHODS,
  QUESTION,
  QUESTION_BODY,
  REVIEWER,
  peerConnection,
} from "./fixtures-peers.js";
import { harness, installBridge, stubMatchMedia } from "./harness.js";

const teardown: (() => void)[] = [];
let fake: FakeBridge;

afterEach(() => {
  cleanup();
  while (teardown.length) teardown.pop()?.();
});

const changed = (seq: number): NotificationMessage => ({
  kind: "notification",
  method: "peers.changed",
  params: { subscriptionId: "sub-1", runId: "run-parent", mailboxSeq: seq },
});

/** `n` synthetic messages, ids in the daemon's order. */
const many = (from: number, n: number): PeerMessageSummaryView[] =>
  Array.from({ length: n }, (_, i) => ({
    ...ANSWER,
    messageId: `msg_01JBVQ0B0A00000000000${String(from + i).padStart(5, "0")}`,
  }));

/** The tab on its own, its filter held as the docked panel holds it. */
function Filterable(): JSX.Element {
  const [participantId, setParticipantId] = useState<string | undefined>(undefined);
  return <MessagesPanel runId="run-parent" participantId={participantId} onFilter={setParticipantId} />;
}

function mount(script: Parameters<FakeBridge["script"]>[0], methods: readonly string[] = PEER_METHODS): string[] {
  stubMatchMedia(1440);
  fake = installBridge({ connection: peerConnection(methods) });
  teardown.push(fake.install());
  fake.script({ "peers.participants.list": () => ({ ok: true, result: PARTICIPANTS_ANSWER }), ...script });
  const h = harness();
  teardown.push(h.dispose);
  const said: string[] = [];
  teardown.push(h.announcements.subscribe((sentence) => said.push(sentence)));
  const { Providers } = h;
  render(
    <Providers>
      <Filterable />
    </Providers>,
  );
  return said;
}

const listCalls = () =>
  fake.calls.filter((c) => c.method === "peers.messages.list").map((c) => (c.params as { cursor?: string }).cursor);

describe("the Messages tab past its first page (#2254)", () => {
  it("shows more along the daemon's cursor, says how many more, and re-reads every page shown", async () => {
    let pages: Record<string, { messages: PeerMessageSummaryView[]; nextCursor?: string }> = {
      first: { messages: many(0, 200), nextCursor: "p2" },
      p2: { messages: many(200, 200), nextCursor: "p3" },
      p3: { messages: many(400, 30) },
    };
    const said = mount({
      "peers.messages.list": ({ cursor, limit }) => {
        expect(limit).toBe(200);
        return { ok: true, result: pages[cursor ?? "first"]! };
      },
    });
    await screen.findByText("First 200 messages");
    expect(listCalls()).toEqual([undefined]);

    fireEvent.click(screen.getByRole("button", { name: "Show more" }));
    await screen.findByText("First 400 messages");
    expect(said).toContain("200\u00a0more messages shown.");
    expect(said.some((s) => s.includes("new peer message"))).toBe(false);

    const before = fake.calls.length;
    fireEvent.click(screen.getByRole("button", { name: "Show more" }));
    await screen.findByText("430 messages");
    // The read went back to the start and followed the cursor to the end.
    expect(
      fake.calls
        .slice(before)
        .filter((c) => c.method === "peers.messages.list")
        .map((c) => (c.params as { cursor?: string }).cursor),
    ).toEqual([undefined, "p2", "p3"]);
    expect(said).toContain("30\u00a0more messages shown.");
    expect(screen.queryByRole("button", { name: "Show more" })).toBeNull();

    // A change re-reads all three pages; one new message at the end is news, said as such.
    pages = { ...pages, p3: { messages: many(400, 31) } };
    const mark = fake.calls.length;
    await act(async () => fake.notify(changed(2)));
    await screen.findByText("431 messages");
    expect(
      fake.calls
        .slice(mark)
        .filter((c) => c.method === "peers.messages.list")
        .map((c) => (c.params as { cursor?: string }).cursor),
    ).toEqual([undefined, "p2", "p3"]);
    expect(said).toContain("1\u00a0new peer message.");
  });

  it("keeps the list on screen while the next page is read, and says why the button waits", async () => {
    let release!: () => void;
    const held = new Promise<void>((resolve) => (release = resolve));
    mount({
      "peers.messages.list": async ({ cursor }) => {
        if (cursor === undefined) return { ok: true, result: { messages: many(0, 200), nextCursor: "p2" } };
        await held;
        return { ok: true, result: { messages: many(200, 5) } };
      },
    });
    await screen.findByText("First 200 messages");
    fireEvent.click(screen.getByRole("button", { name: "Show more" }));
    const waiting = await screen.findByRole("button", { name: "Reading more…" });
    expect(waiting.getAttribute("aria-disabled")).toBe("true");
    expect(waiting.getAttribute("title")).toBe("Reading the next messages");
    expect(screen.getByRole("listbox", { name: "Peer messages" })).toBeTruthy();
    await act(async () => release());
    await screen.findByText("205 messages");
  });

  it("asks for one page again for another participant", async () => {
    mount({
      "peers.messages.list": ({ cursor }) =>
        cursor === undefined
          ? { ok: true, result: { messages: many(0, 200), nextCursor: "p2" } }
          : { ok: true, result: { messages: many(200, 1) } },
    });
    await screen.findByText("First 200 messages");
    fireEvent.click(screen.getByRole("button", { name: "Show more" }));
    await screen.findByText("201 messages");
    const mark = fake.calls.length;
    // Narrowed to one participant: a different list, read from its first page only.
    fireEvent.click(screen.getByRole("button", { name: /^reviewer/ }));
    await screen.findByText("First 200 messages");
    expect(
      fake.calls
        .slice(mark)
        .filter((c) => c.method === "peers.messages.list")
        .map((c) => c.params),
    ).toEqual([{ runId: "run-parent", participantId: REVIEWER, limit: 200 }]);
  });
});

describe("an expired delivery (#377)", () => {
  const EXPIRED: PeerMessageView = {
    ...QUESTION_BODY,
    deliveries: [
      {
        ...QUESTION_BODY.deliveries[0]!,
        state: "expired" as const,
        receivedVia: undefined,
        updatedAt: QUESTION.expiresAt,
      },
    ],
  };

  it("marks the row expired, says why in the message, and offers no cancel", async () => {
    const summary: PeerMessageSummaryView = { ...EXPIRED };
    mount(
      {
        "peers.messages.list": () => ({ ok: true, result: { messages: [summary] } }),
        "peers.messages.get": () => ({ ok: true, result: { message: EXPIRED } }),
      },
      [...PEER_METHODS, "peers.messages.cancel"],
    );
    const list = await screen.findByRole("listbox", { name: "Peer messages" });
    const [row] = within(list).getAllByRole("option");
    expect(row!.textContent).toContain(PEER_DELIVERY_PRESENTATION.expired.glyph);
    expect(row!.textContent).toContain("expired");
    expect(row!.textContent).toContain("builder to reviewer · question · high");

    fireEvent.click(row!);
    fireEvent.click(screen.getByRole("button", { name: "Open message" }));
    await screen.findByText("reviewer: expired");
    expect(screen.getByText("its time to live passed before it was received")).toBeTruthy();
    // Nothing is left to cancel: an expired delivery is settled.
    expect(screen.queryByRole("button", { name: "Cancel undelivered" })).toBeNull();
    await waitFor(() => expect(fake.calls.some((c) => c.method === "peers.messages.cancel")).toBe(false));
  });
});
