// @vitest-environment happy-dom
/**
 * Presence follows presence-only changes (#2254, Cal on PR 2359; experimental flag
 * `peer-collaboration`): a `peers.changed` frame with `reason: "presence"` (2.166) re-reads the
 * participants and nothing else, so the Messages tab shows idle → busy → listening → busy with no
 * message written. A frame with no reason (or one a later minor added) still re-reads everything.
 */
import { afterEach, describe, expect, it } from "vitest";
import { act, cleanup, render, screen, waitFor } from "@testing-library/react";
import type { NotificationMessage, PeerParticipantView } from "@orrery/protocol";
import { MessagesPanel } from "../src/peers/messages-panel.js";
import type { FakeBridge } from "./fake-bridge.js";
import { BUILDER, MESSAGES, PARTICIPANTS, PEER_METHODS, PEERS_AS_OF, peerConnection } from "./fixtures-peers.js";
import { harness, installBridge, stubMatchMedia } from "./harness.js";

const teardown: (() => void)[] = [];
let fake: FakeBridge;

afterEach(() => {
  cleanup();
  while (teardown.length) teardown.pop()?.();
});

const frame = (seq: number, reason?: string): NotificationMessage => ({
  kind: "notification",
  method: "peers.changed",
  params: { subscriptionId: "sub-1", runId: "run-parent", mailboxSeq: seq, ...(reason ? { reason } : {}) },
});

function mount(presence: () => PeerParticipantView["presence"]): void {
  stubMatchMedia(1440);
  fake = installBridge({ connection: peerConnection(PEER_METHODS) });
  teardown.push(fake.install());
  fake.script({
    "peers.participants.list": () => ({
      ok: true,
      result: {
        participants: PARTICIPANTS.map((p) => (p.participantId === BUILDER ? { ...p, presence: presence() } : p)),
        observedAt: PEERS_AS_OF,
      },
    }),
    "peers.messages.list": () => ({ ok: true, result: { messages: MESSAGES } }),
  });
  const h = harness();
  teardown.push(h.dispose);
  const { Providers } = h;
  render(
    <Providers>
      <MessagesPanel runId="run-parent" participantId={undefined} onFilter={() => undefined} />
    </Providers>,
  );
}

const builderReads = async (word: string) =>
  waitFor(() =>
    expect(screen.getByRole("button", { name: /^builder/ }).getAttribute("title")).toMatch(new RegExp(`^${word} ·`)),
  );

const count = (method: string) => fake.calls.filter((c) => c.method === method).length;

describe("presence follows presence-only changes (#2254)", () => {
  it("shows idle → busy → listening → busy with no message traffic, re-reading only the participants", async () => {
    let now: PeerParticipantView["presence"] = "idle";
    mount(() => now);
    await screen.findByText("2 messages");
    await builderReads("idle");
    const messageReads = count("peers.messages.list");

    // The daemon sends the same mailboxSeq each time: nothing was written.
    for (const [i, next] of (["busy", "listening", "busy"] as const).entries()) {
      now = next;
      const before = count("peers.participants.list");
      await act(async () => fake.notify(frame(7, "presence")));
      await builderReads(next);
      expect(count("peers.participants.list")).toBe(before + 1);
      expect(count("peers.messages.list"), `after presence frame ${i + 1}`).toBe(messageReads);
    }
  });

  it("re-reads everything on a frame with no reason or one it does not know", async () => {
    let now: PeerParticipantView["presence"] = "busy";
    mount(() => now);
    await screen.findByText("2 messages");
    await builderReads("busy");
    const messageReads = count("peers.messages.list");

    now = "idle";
    await act(async () => fake.notify(frame(8)));
    await builderReads("idle");
    await waitFor(() => expect(count("peers.messages.list")).toBe(messageReads + 1));

    now = "listening";
    await act(async () => fake.notify(frame(8, "something-later")));
    await builderReads("listening");
    await waitFor(() => expect(count("peers.messages.list")).toBe(messageReads + 2));
  });
});
