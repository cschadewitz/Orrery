// @vitest-environment happy-dom
/**
 * The Messages tab past its first page, and the `expired` delivery state (#2254, #377 leftovers;
 * experimental flag `peer-collaboration`): "Show more" reads the next 200 along the daemon's cursor,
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
    // Said in an effect, which may run just after the text is on screen.
    await waitFor(() => expect(said).toContain("200\u00a0more messages shown."));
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
    await waitFor(() => expect(said).toContain("30\u00a0more messages shown."));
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
    await waitFor(() => expect(said).toContain("1\u00a0new peer message."));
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

describe("one list across pages (#2254, Cal on PR 2359)", () => {
  /**
   * A daemon at 2.166 in miniature: the scope's messages in order, paged by the key of the last
   * message handed out (`after:<id>`), never by a row count.
   */
  function keysetDaemon(initial: PeerMessageSummaryView[]) {
    const rows = [...initial];
    return {
      rows,
      list: ({ cursor, limit }: { cursor?: string; limit?: number }) => {
        const from = cursor === undefined ? 0 : rows.findIndex((m) => m.messageId > cursor.slice("after:".length));
        const start = from === -1 ? rows.length : from;
        const page = rows.slice(start, start + (limit ?? 50));
        const last = page.at(-1);
        return {
          ok: true as const,
          result: {
            messages: page,
            ...(last && start + page.length < rows.length ? { nextCursor: `after:${last.messageId}` } : {}),
          },
        };
      },
    };
  }

  it("neither repeats nor skips a message written ahead of the cursor between two pages", async () => {
    // Ids 0, 2, 4, …: room to write one between two of them, ahead of the next page's cursor.
    const daemon = keysetDaemon(Array.from({ length: 205 }, (_, i) => many(i * 2, 1)[0]!));
    let between: (() => void) | undefined;
    mount({
      "peers.messages.list": async (params) => {
        const p = params as { cursor?: string; limit?: number };
        // The update between pages: once the first page of a read is out, a message lands ahead of it.
        if (p.cursor !== undefined && between) {
          between();
          between = undefined;
        }
        return daemon.list(p);
      },
    });
    await screen.findByText("First 200 messages");
    between = () => daemon.rows.splice(8, 0, many(15, 1)[0]!);
    fireEvent.click(screen.getByRole("button", { name: "Show more" }));
    // 205, none twice: the one written meanwhile ahead of the cursor is in the next read, not this one.
    await screen.findByText("205 messages");
    expect(screen.queryByText("206 messages")).toBeNull();

    // The write's own change re-reads from the start: all 206, each once.
    await act(async () => fake.notify(changed(3)));
    await screen.findByText("206 messages");
  });

  it("shows a message once even from a daemon that pages by row count", async () => {
    // A daemon before 2.166: offsets. A message written ahead of the offset between two pages of one
    // read pushes the last row of the first page onto the second.
    let rows = many(0, 205);
    let firsts = 0;
    mount({
      "peers.messages.list": ({ cursor }) => {
        const start = cursor === undefined ? 0 : Number(cursor);
        const page = rows.slice(start, start + 200);
        if (cursor === undefined && ++firsts === 2) rows = [many(900, 1)[0]!, ...rows];
        return {
          ok: true,
          result: { messages: page, ...(start + 200 < rows.length ? { nextCursor: String(start + 200) } : {}) },
        };
      },
    });
    await screen.findByText("First 200 messages");
    fireEvent.click(screen.getByRole("button", { name: "Show more" }));
    // The second page repeats the first page's last row; it is shown once (205, not 206).
    await screen.findByText("205 messages");
    expect(screen.queryByText("206 messages")).toBeNull();
  });

  it("finishes Show more while changes keep coming", async () => {
    // Each read of the second page waits for the test; a change lands while every one is out.
    const out: (() => void)[] = [];
    mount({
      "peers.messages.list": async ({ cursor }) => {
        if (cursor === undefined) return { ok: true, result: { messages: many(0, 200), nextCursor: "p2" } };
        await new Promise<void>((resolve) => out.push(resolve));
        return { ok: true, result: { messages: many(200, 7) } };
      },
    });
    await screen.findByText("First 200 messages");
    fireEvent.click(screen.getByRole("button", { name: "Show more" }));
    for (let round = 0; round < 3; round++) {
      await waitFor(() => expect(out.length).toBe(1));
      await act(async () => fake.notify(changed(20 + round)));
      await act(async () => out.shift()!());
      // Before, a read that a change overtook was thrown away, so with a change during every read
      // the next page never showed; now each read is shown, and the change reads again after it.
      await screen.findByText("207 messages");
    }
    await waitFor(() => expect(out.length).toBe(1));
    await act(async () => out.shift()!());
    expect(screen.queryByRole("button", { name: "Reading more…" })).toBeNull();
  });

  it("starts every filter at one page: A expanded, then B, then A again", async () => {
    mount({
      "peers.messages.list": ({ cursor }) =>
        cursor === undefined
          ? { ok: true, result: { messages: many(0, 200), nextCursor: "p2" } }
          : { ok: true, result: { messages: many(200, 3) } },
    });
    await screen.findByText("First 200 messages");
    fireEvent.click(screen.getByRole("button", { name: "Show more" }));
    await screen.findByText("203 messages");
    // B: the reviewer's list.
    fireEvent.click(screen.getByRole("button", { name: /^reviewer/ }));
    await screen.findByText("First 200 messages");
    // A again: one page, not the two it had.
    const mark = fake.calls.length;
    fireEvent.click(screen.getByRole("button", { name: /^reviewer/ }));
    await screen.findByText("First 200 messages");
    await waitFor(() =>
      expect(
        fake.calls
          .slice(mark)
          .filter((c) => c.method === "peers.messages.list")
          .map((c) => (c.params as { cursor?: string }).cursor),
      ).toEqual([undefined]),
    );
    expect(screen.getByRole("button", { name: "Show more" })).toBeTruthy();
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
    expect(screen.getByText("expired before delivery was confirmed")).toBeTruthy();
    // Nothing is left to cancel: an expired delivery is settled.
    expect(screen.queryByRole("button", { name: "Cancel undelivered" })).toBeNull();
    await waitFor(() => expect(fake.calls.some((c) => c.method === "peers.messages.cancel")).toBe(false));
  });
});
