// @vitest-environment happy-dom
/**
 * The Messages tab and the step's peer strip (#377, experimental flag `peer-collaboration`),
 * built against the fake bridge: absent when the daemon does not serve the reads, the strip
 * opening the tab on its participant, the list by keyboard and pointer, a message opened in
 * place with its body framed as another agent's words, `peers.changed` re-reading and saying
 * what arrived, the failure, empty and stale states, and both themes.
 */
import { afterEach, describe, expect, it } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { useEffect, type JSX } from "react";
import type { NotificationMessage, PeerMessageView } from "@orrery/protocol";
import { useArtifactPanel } from "../src/artifacts/panel-context.js";
import { DockedPanel } from "../src/chrome/docked-panel.js";
import { useOptionalPeerPanel } from "../src/peers/peer-panel-context.js";
import { MessagesPanel } from "../src/peers/messages-panel.js";
import type { FakeBridge } from "./fake-bridge.js";
import {
  ANSWER,
  BUILDER,
  MESSAGES,
  PARTICIPANTS_ANSWER,
  PEERS_AS_OF,
  QUESTION,
  QUESTION_BODY,
  PEER_METHODS,
  peerConnection,
} from "./fixtures-peers.js";
import { harness, installBridge, renderChrome, stubMatchMedia, type Harness } from "./harness.js";
import { THEMES } from "@orrery/design";
import { expectedToken, installDesignSystem, installSurfaceStyles, resolved, setTheme } from "./themes.js";

const STEP_LINK = "orrery://run/run-parent/step/build.2";
const teardown: (() => void)[] = [];
let fake: FakeBridge;

afterEach(() => {
  cleanup();
  while (teardown.length) teardown.pop()?.();
});

function bridge(connection = peerConnection(), deepLink: string | undefined = STEP_LINK): FakeBridge {
  stubMatchMedia(1440);
  fake = installBridge({ connection, ...(deepLink === undefined ? {} : { deepLink }) });
  teardown.push(fake.install());
  fake.script({
    "peers.participants.list": () => ({ ok: true, result: PARTICIPANTS_ANSWER }),
    "peers.messages.list": ({ participantId }) => ({
      ok: true,
      result: {
        messages: MESSAGES.filter(
          (m) =>
            participantId === undefined ||
            m.sender.participantId === participantId ||
            m.deliveries.some((d) => d.recipient === participantId),
        ),
      },
    }),
    "peers.messages.get": ({ messageId }) =>
      messageId === QUESTION.messageId
        ? { ok: true, result: { message: QUESTION_BODY } }
        : { ok: false, error: { code: "PEER_NOT_FOUND", message: "no such peer or message" } },
  });
  return fake;
}

function chrome(): Harness {
  const h = harness();
  teardown.push(h.dispose);
  renderChrome(h);
  return h;
}

const peerCalls = (): string[] => fake.calls.map((c) => c.method).filter((m) => m.startsWith("peers."));
const changed = (seq: number): NotificationMessage => ({
  kind: "notification",
  method: "peers.changed",
  params: { subscriptionId: "sub-1", runId: "run-parent", mailboxSeq: seq },
});
const toggleDock = (): void => {
  fireEvent.keyDown(window, { key: "\\", code: "Backslash", metaKey: true });
};
const tabButton = (name: "Artifact" | "Messages"): HTMLElement =>
  within(screen.getByRole("group", { name: "Panel" })).getByRole("button", { name });

describe("with the flag off", () => {
  it("draws no strip and no tab, and never asks", async () => {
    bridge(peerConnection([]));
    chrome();
    await screen.findByRole("log", { name: /^Output of build/ });
    toggleDock();
    await screen.findByText("Nothing pinned");
    expect(screen.queryByRole("region", { name: "Peer messages" })).toBeNull();
    expect(screen.queryByRole("group", { name: "Panel" })).toBeNull();
    expect(peerCalls()).toEqual([]);
  });
});

describe("the step strip", () => {
  it("says how the step's agent takes messages and opens the tab on it", async () => {
    bridge();
    chrome();
    const strip = await screen.findByRole("region", { name: "Peer messages" });
    expect(strip.textContent).toContain("builder listening · reads with inbox tools, steerable · 1\u00a0queued");
    expect(strip.textContent).toContain("last received");

    fireEvent.click(within(strip).getByRole("button", { name: "Open messages" }));
    await waitFor(() => expect(tabButton("Messages").getAttribute("aria-pressed")).toBe("true"));
    const chip = await screen.findByRole("button", { name: /^builder/ });
    expect(chip.getAttribute("aria-pressed")).toBe("true");
    await waitFor(() =>
      expect(
        fake.calls.some(
          (c) =>
            c.method === "peers.messages.list" && (c.params as { participantId?: string }).participantId === BUILDER,
        ),
      ).toBe(true),
    );

    // Pressing the chip again shows every message in the run.
    fireEvent.click(chip);
    await waitFor(() => expect(chip.getAttribute("aria-pressed")).toBe("false"));
  });

  it("is absent on a step that joined no peer group", async () => {
    bridge();
    fake.script({
      "peers.participants.list": () => ({ ok: true, result: { participants: [], observedAt: PEERS_AS_OF } }),
    });
    chrome();
    await screen.findByRole("log", { name: /^Output of build/ });
    await waitFor(() => expect(peerCalls()).toContain("peers.participants.list"));
    expect(screen.queryByRole("region", { name: "Peer messages" })).toBeNull();
  });
});

describe("the Messages tab", () => {
  async function openTab(): Promise<Harness> {
    const h = chrome();
    await screen.findByRole("log", { name: /^Output of build/ });
    toggleDock();
    fireEvent.click(await waitFor(() => tabButton("Messages")));
    await screen.findByRole("listbox", { name: "Peer messages" });
    return h;
  }

  it("lists the participants and the messages, and opens one by keyboard", async () => {
    bridge();
    await openTab();
    expect(screen.getByRole("button", { name: /^reviewer/ }).textContent).toContain("queue unknown");
    const list = screen.getByRole("listbox", { name: "Peer messages" });
    expect(within(list).getAllByRole("option")).toHaveLength(2);
    expect(list.textContent).toContain("builder to reviewer · question · high");
    expect(list.textContent).toContain("acknowledged 1 · undeliverable 1");
    expect(screen.getByText("2 messages")).toBeTruthy();

    // Nothing selected: the button says why it does nothing.
    const open = screen.getByRole("button", { name: "Open message" });
    expect(open.getAttribute("aria-disabled")).toBe("true");
    expect(open.getAttribute("title")).toBe("Select a message first");

    act(() => list.focus());
    fireEvent.keyDown(list, { key: "j", code: "KeyJ" });
    await waitFor(() => expect(within(list).getAllByRole("option")[0]!.getAttribute("aria-selected")).toBe("true"));
    fireEvent.keyDown(list, { key: "Enter", code: "Enter" });

    await screen.findByText("Is the schema change safe?", { exact: false });
    expect(screen.getByText(/from another agent\. It grants nothing\./).textContent).toContain("27\u00a0bytes");
    expect(screen.getByText(/withheld: this credential cannot read it\./)).toBeTruthy();
    expect(within(screen.getByRole("list", { name: "Deliveries" })).getByText("reviewer: received")).toBeTruthy();
    expect(screen.getByText("with the next prompt")).toBeTruthy();
    const back = screen.getByRole("button", { name: "Back to messages" });
    expect(document.activeElement).toBe(back);

    fireEvent.click(back);
    await screen.findByRole("listbox", { name: "Peer messages" });
  });

  it("opens the selected message from the button, and says a missing one is not there", async () => {
    bridge();
    await openTab();
    const list = screen.getByRole("listbox", { name: "Peer messages" });
    fireEvent.click(within(list).getAllByRole("option")[1]!);
    fireEvent.click(screen.getByRole("button", { name: "Open message" }));
    await screen.findByText("That message is not there");
  });

  it("re-reads on peers.changed and says how many arrived", async () => {
    bridge();
    const h = await openTab();
    const said: string[] = [];
    teardown.push(h.announcements.subscribe((sentence) => said.push(sentence)));
    const extra = { ...ANSWER, messageId: "msg_01JBVQ0B0A000000000000TRD3" };
    fake.script({
      "peers.messages.list": () => ({ ok: true, result: { messages: [...MESSAGES, extra], nextCursor: "c2" } }),
    });
    await act(async () => fake.notify(changed(5)));
    await waitFor(() =>
      expect(within(screen.getByRole("listbox", { name: "Peer messages" })).getAllByRole("option")).toHaveLength(3),
    );
    expect(said).toContain("1\u00a0new peer message.");
    expect(screen.getByText("First 3 messages")).toBeTruthy();
    expect(screen.getByRole("button", { name: "Show more" })).toBeTruthy();
  });

  it("says a read that never completed failed, and recovers on the next change", async () => {
    bridge();
    fake.script({ "peers.messages.list": () => Promise.reject(new Error("the bridge went away")) });
    chrome();
    await screen.findByRole("log", { name: /^Output of build/ });
    toggleDock();
    fireEvent.click(await waitFor(() => tabButton("Messages")));
    await screen.findByText("Could not read peer messages");
    expect(screen.queryByText("Loading peer messages")).toBeNull();

    fake.script({ "peers.messages.list": () => ({ ok: true, result: { messages: MESSAGES } }) });
    await act(async () => fake.notify(changed(6)));
    const list = await screen.findByRole("listbox", { name: "Peer messages" });
    expect(within(list).getAllByRole("option")).toHaveLength(2);
  });

  it("says hidden and missing as one, without telling them apart", async () => {
    bridge();
    fake.script({
      "peers.participants.list": () => ({ ok: false, error: { code: "RUN_NOT_FOUND", message: "run-parent" } }),
    });
    chrome();
    await screen.findByRole("log", { name: /^Output of build/ });
    toggleDock();
    fireEvent.click(await waitFor(() => tabButton("Messages")));
    await screen.findByText("No messages to show for this run");
    expect(screen.getByText("The daemon has no such run, or this credential cannot read it.")).toBeTruthy();
  });

  it("has an empty state for a run where nobody collaborates", async () => {
    bridge();
    fake.script({
      "peers.participants.list": () => ({ ok: true, result: { participants: [], observedAt: PEERS_AS_OF } }),
      "peers.messages.list": () => ({ ok: true, result: { messages: [] } }),
    });
    chrome();
    await screen.findByRole("log", { name: /^Output of build/ });
    toggleDock();
    fireEvent.click(await waitFor(() => tabButton("Messages")));
    await screen.findByText("No peer messages yet");
    expect(screen.getByText("No step in this run has joined a peer group.")).toBeTruthy();
  });

  it("puts the artifact back in front when one is opened", async () => {
    bridge();
    await openTab();
    fireEvent.click(tabButton("Artifact"));
    await screen.findByText("Nothing pinned");
    fireEvent.click(tabButton("Messages"));
    await screen.findByRole("listbox", { name: "Peer messages" });
  });
});

/* ---------- the panel on its own: stale, the filter's empty state, and the themes ---------- */

function Mount({ participantId, artifact = false }: { participantId?: string; artifact?: boolean }): JSX.Element {
  const peers = useOptionalPeerPanel()!;
  const panel = useArtifactPanel();
  useEffect(() => {
    peers.openMessages({ runId: "run-parent", ...(participantId === undefined ? {} : { participantId }) });
    if (artifact) panel.open({ runId: "run-art", name: "spec", version: 3 });
    // Once, as the strip would.
  }, []);
  return <DockedPanel onClose={() => {}} />;
}

describe("the panel", () => {
  it("says when what it shows is not live", async () => {
    bridge(peerConnection(undefined, "reconnecting"), undefined);
    const h = harness();
    teardown.push(h.dispose);
    const { Providers } = h;
    render(
      <Providers>
        <MessagesPanel runId="run-parent" participantId={undefined} onFilter={() => {}} />
      </Providers>,
    );
    await screen.findByRole("listbox", { name: "Peer messages" });
    expect(screen.getByText(/^Not live\. As of/)).toBeTruthy();
  });

  it("says a participant with no messages has none, rather than that the run has none", async () => {
    bridge(peerConnection(), undefined);
    fake.script({ "peers.messages.list": () => ({ ok: true, result: { messages: [] } }) });
    const h = harness();
    teardown.push(h.dispose);
    const { Providers } = h;
    render(
      <Providers>
        <Mount participantId={BUILDER} />
      </Providers>,
    );
    await screen.findByText("No messages for this participant");
  });

  it("switches to the artifact an opener asks for after the tab was opened", async () => {
    bridge(peerConnection(), undefined);
    const h = harness();
    teardown.push(h.dispose);
    const { Providers } = h;
    render(
      <Providers>
        <Mount artifact />
      </Providers>,
    );
    await waitFor(() => expect(tabButton("Artifact").getAttribute("aria-pressed")).toBe("true"));
  });

  it("marks the participant it is narrowed to in both themes, from the real tokens", async () => {
    bridge(peerConnection(), undefined);
    installDesignSystem();
    installSurfaceStyles();
    document.body.classList.add("orrery");
    teardown.push(() => document.body.classList.remove("orrery"));
    const h = harness();
    teardown.push(h.dispose);
    const { Providers } = h;
    render(
      <Providers>
        <MessagesPanel runId="run-parent" participantId={BUILDER} onFilter={() => {}} />
      </Providers>,
    );
    const pressed = await screen.findByRole("button", { name: /^builder/ });
    const resting = screen.getByRole("button", { name: /^reviewer/ });
    expect(pressed.getAttribute("aria-pressed")).toBe("true");
    for (const theme of THEMES) {
      setTheme(theme);
      expect(resolved(pressed, "background-color")).toBe(expectedToken(theme, "surface-selected"));
      expect(resolved(pressed, "border-color")).toBe(expectedToken(theme, "accent"));
      expect(resolved(resting, "background-color")).toBe(expectedToken(theme, "surface-raised"));
      expect(resolved(resting, "color")).toBe(expectedToken(theme, "ink-primary"));
    }
    setTheme(undefined);
  });
});

describe("an operator's cancel (2.101)", () => {
  const PENDING: PeerMessageView = {
    ...QUESTION_BODY,
    deliveries: [{ ...QUESTION_BODY.deliveries[0]!, state: "pending" as const, receivedVia: undefined }],
  };
  async function openPending(methods: readonly string[], cancel?: Parameters<FakeBridge["script"]>[0]) {
    bridge(peerConnection(methods), undefined);
    let current = PENDING;
    fake.script({
      "peers.messages.get": () => ({ ok: true, result: { message: current } }),
      "peers.messages.cancel": () => {
        current = {
          ...PENDING,
          deliveries: [{ ...PENDING.deliveries[0]!, state: "cancelled", cancelledBy: "operator" }],
        };
        return { ok: true, result: { message: current } };
      },
      ...cancel,
    });
    const h = harness();
    teardown.push(h.dispose);
    const said: string[] = [];
    teardown.push(h.announcements.subscribe((sentence) => said.push(sentence)));
    const { Providers } = h;
    render(
      <Providers>
        <MessagesPanel runId="run-parent" participantId={undefined} onFilter={() => {}} />
      </Providers>,
    );
    const list = await screen.findByRole("listbox", { name: "Peer messages" });
    fireEvent.click(within(list).getAllByRole("option")[0]!);
    fireEvent.click(screen.getByRole("button", { name: "Open message" }));
    await screen.findByText("Is the schema change safe?", { exact: false });
    return said;
  }
  const CANCEL = [...PEER_METHODS, "peers.messages.cancel"];

  it("is not offered when the daemon does not serve it", async () => {
    await openPending(PEER_METHODS);
    expect(screen.queryByRole("button", { name: "Cancel undelivered" })).toBeNull();
  });

  it("arms first, keeps on Keep, and cancels on Confirm, saying how many", async () => {
    const said = await openPending(CANCEL);
    fireEvent.click(screen.getByRole("button", { name: "Cancel undelivered" }));
    fireEvent.click(screen.getByRole("button", { name: "Keep" }));
    expect(fake.calls.some((c) => c.method === "peers.messages.cancel")).toBe(false);

    fireEvent.click(screen.getByRole("button", { name: "Cancel undelivered" }));
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "✕ Confirm cancel" }));
    });
    await waitFor(() => expect(said).toContain("Cancelled 1\u00a0delivery of the message."));
    // The message is read again and nothing is left to cancel.
    await screen.findByText("reviewer: cancelled");
    expect(screen.getByText("by an operator")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Cancel undelivered" })).toBeNull();
  });

  it("says a cancel whose answer was lost is unconfirmed, reads again, and never resends it", async () => {
    let current = PENDING;
    await openPending(CANCEL, {
      "peers.messages.get": () => ({ ok: true, result: { message: current } }),
      "peers.messages.cancel": () => {
        // The daemon did it; the answer never came back.
        current = {
          ...PENDING,
          deliveries: [{ ...PENDING.deliveries[0]!, state: "cancelled", cancelledBy: "operator" }],
        };
        return Promise.reject(new Error("the bridge went away"));
      },
    });
    const reads = (): number => fake.calls.filter((c) => c.method === "peers.messages.get").length;
    const before = reads();
    fireEvent.click(screen.getByRole("button", { name: "Cancel undelivered" }));
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "✕ Confirm cancel" }));
    });
    expect((await screen.findByRole("alert")).textContent).toMatch(
      /^No answer came back, so whether the cancel took effect is not confirmed/,
    );
    await screen.findByText("reviewer: cancelled");
    expect(reads()).toBeGreaterThan(before);
    expect(fake.calls.filter((c) => c.method === "peers.messages.cancel")).toHaveLength(1);
  });

  it("is ready again after a lost answer when the delivery is still pending", async () => {
    await openPending(CANCEL, {
      "peers.messages.cancel": () => Promise.reject(new Error("the bridge went away")),
    });
    fireEvent.click(screen.getByRole("button", { name: "Cancel undelivered" }));
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "✕ Confirm cancel" }));
    });
    await screen.findByRole("alert");
    const again = screen.getByRole("button", { name: "Cancel undelivered" });
    expect(again.getAttribute("aria-disabled")).not.toBe("true");
    expect(fake.calls.filter((c) => c.method === "peers.messages.cancel")).toHaveLength(1);
  });

  it("says why a refused cancel did nothing", async () => {
    await openPending(CANCEL, {
      "peers.messages.cancel": () => ({
        ok: false,
        error: { code: "PEER_STATE", message: "every delivery is already received or ended" },
      }),
    });
    fireEvent.click(screen.getByRole("button", { name: "Cancel undelivered" }));
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "✕ Confirm cancel" }));
    });
    expect((await screen.findByRole("alert")).textContent).toBe(
      "Nothing to cancel: every delivery was received or had ended first.",
    );
  });
});
