// @vitest-environment happy-dom
/**
 * The Messages tab's reads (#377 review): a hook answers only with what was read for the
 * selection on screen now, in every render, including the one that changes it; and a bridge
 * call that rejects ends the read like a refusal, so the next change reads again.
 */
import { afterEach, describe, expect, it } from "vitest";
import { act, cleanup, render, waitFor } from "@testing-library/react";
import type { JSX } from "react";
import type { NotificationMessage } from "@orrery/protocol";
import {
  usePeerMessage,
  usePeerMessages,
  type PeerMessageState,
  type PeerMessagesState,
} from "../src/peers/use-peers.js";
import type { FakeBridge } from "./fake-bridge.js";
import { ANSWER, MESSAGES, QUESTION, QUESTION_BODY, peerConnection } from "./fixtures-peers.js";
import { harness, installBridge, stubMatchMedia, type Harness } from "./harness.js";

const teardown: (() => void)[] = [];
let fake: FakeBridge;

afterEach(() => {
  cleanup();
  while (teardown.length) teardown.pop()?.();
});

/** Run `run-a` holds the question, `run-b` the answer; each message reads as itself. */
function setup(): Harness {
  stubMatchMedia(1440);
  fake = installBridge({ connection: { ...peerConnection(), generation: 1 } });
  teardown.push(fake.install());
  fake.script({
    "peers.messages.list": ({ runId }) => ({
      ok: true,
      result: { messages: runId === "run-a" ? [QUESTION] : [ANSWER] },
    }),
    "peers.messages.get": ({ messageId }) => ({
      ok: true,
      result: { message: { ...QUESTION_BODY, messageId } },
    }),
  });
  const h = harness();
  teardown.push(h.dispose);
  return h;
}

const changed = (seq: number): NotificationMessage => ({
  kind: "notification",
  method: "peers.changed",
  params: { subscriptionId: "sub-1", runId: "run-a", mailboxSeq: seq },
});

/** Every render's selection beside what the hook answered in that render. */
function listProbe(seen: { runId: string; state: PeerMessagesState }[]) {
  return function Probe({ runId }: { runId: string }): JSX.Element {
    const state = usePeerMessages(runId, undefined, true);
    seen.push({ runId, state });
    return <span />;
  };
}

function detailProbe(seen: { messageId: string; state: PeerMessageState }[]) {
  return function Probe({ messageId }: { messageId: string }): JSX.Element {
    const state = usePeerMessage("run-a", messageId);
    seen.push({ messageId, state });
    return <span />;
  };
}

const ids = (state: PeerMessagesState): string[] => state.messages.map((m) => m.messageId);

describe("a peer read's identity", () => {
  it("never answers a new run with the old run's rows, even while the new read is out", async () => {
    const { Providers } = setup();
    const seen: { runId: string; state: PeerMessagesState }[] = [];
    const Probe = listProbe(seen);
    const view = render(
      <Providers>
        <Probe runId="run-a" />
      </Providers>,
    );
    await waitFor(() => expect(ids(seen.at(-1)!.state)).toEqual([QUESTION.messageId]));

    const release = fake.hold("peers.messages.list");
    const from = seen.length;
    view.rerender(
      <Providers>
        <Probe runId="run-b" />
      </Providers>,
    );
    const during = seen.slice(from);
    expect(during.length).toBeGreaterThan(0);
    for (const { runId, state } of during) {
      expect(runId).toBe("run-b");
      expect(state).toMatchObject({ loading: true, messages: [] });
    }
    await act(async () => release());
    await waitFor(() => expect(ids(seen.at(-1)!.state)).toEqual([ANSWER.messageId]));
    expect(seen.slice(from).some(({ state }) => ids(state).includes(QUESTION.messageId))).toBe(false);
  });

  it("starts over on a new subscription generation rather than showing the last one's rows", async () => {
    const { Providers } = setup();
    const seen: { runId: string; state: PeerMessagesState }[] = [];
    const Probe = listProbe(seen);
    render(
      <Providers>
        <Probe runId="run-a" />
      </Providers>,
    );
    await waitFor(() => expect(ids(seen.at(-1)!.state)).toEqual([QUESTION.messageId]));

    const release = fake.hold("peers.messages.list");
    await act(async () => fake.connect({ ...peerConnection(), generation: 2 }));
    expect(seen.at(-1)!.state).toMatchObject({ loading: true, messages: [] });
    await act(async () => release());
    await waitFor(() => expect(seen.at(-1)!.state).toMatchObject({ loading: false, messages: MESSAGES.slice(0, 1) }));
  });

  it("never shows one message's body under another's id", async () => {
    const { Providers } = setup();
    const seen: { messageId: string; state: PeerMessageState }[] = [];
    const Probe = detailProbe(seen);
    const view = render(
      <Providers>
        <Probe messageId={QUESTION.messageId} />
      </Providers>,
    );
    await waitFor(() => expect(seen.at(-1)!.state.message?.messageId).toBe(QUESTION.messageId));

    const release = fake.hold("peers.messages.get");
    const from = seen.length;
    view.rerender(
      <Providers>
        <Probe messageId={ANSWER.messageId} />
      </Providers>,
    );
    await act(async () => release());
    await waitFor(() => expect(seen.at(-1)!.state.message?.messageId).toBe(ANSWER.messageId));
    for (const { messageId, state } of seen.slice(from))
      expect(state.message === undefined || state.message.messageId === messageId).toBe(true);
  });
});

describe("a rejected bridge call", () => {
  it("ends the read with an error, and the next change reads again and succeeds", async () => {
    const { Providers } = setup();
    fake.script({ "peers.messages.list": () => Promise.reject(new Error("the bridge went away")) });
    const seen: { runId: string; state: PeerMessagesState }[] = [];
    const Probe = listProbe(seen);
    render(
      <Providers>
        <Probe runId="run-a" />
      </Providers>,
    );
    await waitFor(() =>
      expect(seen.at(-1)!.state).toMatchObject({
        loading: false,
        error: { code: "AGENT_TRANSPORT", message: "the bridge went away" },
      }),
    );

    fake.script({ "peers.messages.list": () => ({ ok: true, result: { messages: [QUESTION] } }) });
    await act(async () => fake.notify(changed(7)));
    await waitFor(() =>
      expect(seen.at(-1)!.state).toEqual({ loading: false, messages: [QUESTION], more: false, pages: 1 }),
    );
  });

  it("re-reads when a change arrived while the rejected read was out", async () => {
    const { Providers } = setup();
    let fail = true;
    let reject: (cause: Error) => void = () => {};
    fake.script({
      "peers.messages.list": () =>
        fail
          ? new Promise((_, rejectWith: (cause: Error) => void) => {
              reject = rejectWith;
            })
          : { ok: true, result: { messages: [ANSWER] } },
    });
    const seen: { runId: string; state: PeerMessagesState }[] = [];
    const Probe = listProbe(seen);
    render(
      <Providers>
        <Probe runId="run-a" />
      </Providers>,
    );
    await waitFor(() => expect(fake.calls.filter((c) => c.method === "peers.messages.list")).toHaveLength(1));
    await act(async () => fake.notify(changed(8)));
    fail = false;
    await act(async () => reject(new Error("lost")));
    await waitFor(() => expect(ids(seen.at(-1)!.state)).toEqual([ANSWER.messageId]));
    expect(fake.calls.filter((c) => c.method === "peers.messages.list")).toHaveLength(2);
  });
});
