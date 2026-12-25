// @vitest-environment happy-dom
/**
 * Files named in a coordinator's answer and in a peer message (#2541): whose files a path is, that
 * a text about nobody's in particular has no links, that agent text stays text, and that nothing
 * changes where files cannot be shown.
 */
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import {
  COORDINATOR_THREADS_GET_METHOD,
  COORDINATOR_THREADS_LIST_METHOD,
  type CoordinatorThreadView,
  type PeerMessageView,
  type PeerParticipantView,
} from "@orrery/protocol";
import type { ConnectionSnapshot } from "../../src/bridge.js";
import { onOpenFile, type OpenFileTarget } from "../src/files/open-file.js";
import { MessagesPanel } from "../src/peers/messages-panel.js";
import { coordinatorUrl } from "../src/route-table.js";
import type { FakeBridge } from "./fake-bridge.js";
import { SERVES_FILES, fakeFiles, type FakeFiles } from "./fake-files.js";
import { BUILDER, PARTICIPANTS, PEERS_AS_OF, PEER_METHODS, QUESTION, QUESTION_BODY } from "./fixtures-peers.js";
import { harness, installBridge, renderChrome, stubMatchMedia, type Harness } from "./harness.js";

const AT = "2026-12-10T09:00:00.000Z";
const LATER = "2026-12-10T09:00:05.000Z";
const RUN = "run_01M4M8A1WDAQMMX98Q6KJH7X8P";
const OTHER_RUN = "run_01M4M8A1WDAQMMX98Q6KJH7ZZZ";
const ART = "art_01M4M8A1WDAQMMX98Q6KJH7ABC";
const THREAD = "thr_01M4MA2C7QZ8Y5D3N0K6WXR4TB";

let fake: FakeBridge;
let files: FakeFiles;
let h: Harness;
let opened: OpenFileTarget[];
let off: () => void;

const start = (methods: readonly string[], base: ConnectionSnapshot = SERVES_FILES): void => {
  fake = installBridge({ connection: { ...base, methods: [...(base.methods ?? []), ...methods] } });
  fake.bridge.files = files.bridge;
  h = harness();
};
beforeEach(() => {
  stubMatchMedia(1440);
  files = fakeFiles();
  opened = [];
  off = onOpenFile(({ seq: _seq, from: _from, ...target }) => opened.push(target));
});
afterEach(() => {
  cleanup();
  off();
  h.dispose();
});
const settle = (): Promise<void> => act(async () => {});
const links = (inside: HTMLElement): string[] =>
  [...inside.querySelectorAll(".orrery-path")].map((link) => link.textContent);

describe("a coordinator's answer", () => {
  const METHODS = [COORDINATOR_THREADS_LIST_METHOD, COORDINATOR_THREADS_GET_METHOD];
  const said = "It fails in src/tests/login.ts:41, not in <b>src/app.ts</b>; /work/a.ts is unrelated.";
  const converse = async (refs: string[], more: Partial<CoordinatorThreadView> = {}): Promise<HTMLElement> => {
    const thread: CoordinatorThreadView = {
      ...{ id: THREAD, owner: "casey", status: "open", openedAt: AT, updatedAt: AT, lastSeq: 5 },
      ...{ messageCount: 2, pendingActions: 0 },
      messages: [
        { seq: 1, at: AT, role: "user", text: "Look at src/mine.ts", turnId: "turn_1" },
        { seq: 4, at: LATER, role: "agent", text: said, turnId: "turn_1" },
      ],
      turns: [{ id: "turn_1", changedSeq: 5, cause: "message", status: "completed", startedAt: AT, endedAt: LATER }],
      toolCalls: refs.map((ref, n) => ({
        id: `call_${n}`,
        changedSeq: 3,
        turnId: "turn_1",
        tool: "get_run",
        argsDigest: "sha256:aa",
        refs: [ref],
        calledAt: "2026-12-10T09:00:02.000Z",
      })),
      actions: [],
      ...more,
    };
    fake.script({
      "coordinator.threads.get": () => ({
        ok: true,
        result: { thread, nextCursor: "5", complete: true, asOf: AT },
      }),
    });
    renderChrome(h);
    await settle();
    act(() => fake.link(coordinatorUrl(THREAD)));
    const conversation = await screen.findByRole("region", { name: "Conversation" });
    await settle();
    return conversation;
  };

  it("links the relative paths of the one run its turn named, and says which run that is", async () => {
    start(METHODS);
    const conversation = await converse([RUN, RUN]);
    expect(links(conversation)).toEqual(["src/tests/login.ts:41", "src/app.ts"]);
    // Every character it wrote is still there, as text: the markup is not markup.
    expect(conversation.querySelector("b")).toBeNull();
    expect(within(conversation).getByText(/It fails in/).textContent).toBe(said);
    const link = within(conversation).getByRole("button", { name: "src/tests/login.ts:41" });
    expect(link.title).toBe(`Open this file of ${RUN}`);
    expect(files.opened).toEqual([]);

    fireEvent.click(link);
    expect(opened).toEqual([{ ref: { kind: "workspace", runId: RUN, path: "src/tests/login.ts" }, line: 41 }]);
  });

  it("links none when the turn named two runs, or none", async () => {
    start(METHODS);
    expect(links(await converse([RUN, OTHER_RUN, RUN]))).toEqual([]);
    cleanup();
    expect(links(await converse([]))).toEqual([]);
  });

  it("links the paths of a notification to the run it is about", async () => {
    start(METHODS);
    const conversation = await converse([], {
      notifications: [
        { seq: 5, at: LATER, title: "Done", body: "See docs/out.md", link: { kind: "run", id: RUN } },
      ] as never,
    });
    fireEvent.click(within(conversation).getByRole("button", { name: "docs/out.md" }));
    expect(opened).toEqual([{ ref: { kind: "workspace", runId: RUN, path: "docs/out.md" } }]);
  });

  it("opens an artifact a call named", async () => {
    start(METHODS);
    const conversation = await converse([ART]);
    fireEvent.click(within(conversation).getByRole("button", { name: `Open artifact ${ART}` }));
    expect(opened).toEqual([{ ref: { kind: "artifact", artifactId: ART } }]);
  });

  it("is text alone when the daemon does not send files", async () => {
    start(METHODS, { ...SERVES_FILES, methods: [] });
    const conversation = await converse([RUN, ART]);
    expect(links(conversation)).toEqual([]);
    expect(within(conversation).getByText(said)).toBeTruthy();
  });
});

describe("a peer message", () => {
  const show = async (
    from: Partial<PeerParticipantView>,
    message: Partial<PeerMessageView> = {},
  ): Promise<HTMLElement> => {
    fake.script({
      "peers.participants.list": () => ({
        ok: true,
        result: {
          participants: PARTICIPANTS.map((p) => (p.participantId === BUILDER ? { ...p, ...from } : p)),
          observedAt: PEERS_AS_OF,
        },
      }),
      "peers.messages.list": () => ({ ok: true, result: { messages: [QUESTION] } }),
      "peers.messages.get": () => ({
        ok: true,
        result: {
          message: { ...QUESTION_BODY, body: "See src/a.ts and /work/tree/b.ts, not /etc/hosts\n", ...message },
        },
      }),
    });
    const { Providers } = h;
    render(
      <Providers>
        <MessagesPanel runId="run-parent" root="/work/tree" participantId={undefined} onFilter={() => {}} />
      </Providers>,
    );
    fireEvent.click(within(await screen.findByRole("listbox", { name: "Peer messages" })).getByRole("option"));
    fireEvent.click(screen.getByRole("button", { name: "Open message" }));
    await screen.findByText("Deliveries");
    await settle();
    return document.querySelector<HTMLElement>(".orrery-peers__body")!;
  };

  it("links the paths of the step that sent it, inside that step's own folder", async () => {
    start(PEER_METHODS);
    const body = await show({});
    expect(links(body)).toEqual(["src/a.ts", "/work/tree/b.ts"]);
    fireEvent.click(within(body).getByRole("button", { name: "src/a.ts" }));
    expect(opened).toEqual([
      { ref: { kind: "workspace", runId: "run-parent", stepRunId: "s-build-2", path: "src/a.ts" } },
    ]);
  });

  it("is about the sender's run, which may not be the one on screen", async () => {
    start(PEER_METHODS);
    const body = await show({ runId: "run-child" });
    // The folder of that run is not known here, so an absolute path is not known to be in it.
    expect(links(body)).toEqual(["src/a.ts"]);
    fireEvent.click(within(body).getByRole("button", { name: "src/a.ts" }));
    expect(opened).toMatchObject([{ ref: { runId: "run-child" } }]);
  });

  it.each([
    ["from an earlier attempt of the step", { generation: 3 }],
    ["from another daemon", { bridgedFrom: { workspaceId: "ws-2" } }],
    ["from someone not in the list", { participantId: "peer_unknown" as never }],
  ])("has no links when it is %s", async (_, from) => {
    start(PEER_METHODS);
    expect(links(await show(from))).toEqual([]);
  });

  it("opens an artifact it names", async () => {
    start(PEER_METHODS);
    await show({});
    fireEvent.click(screen.getByRole("button", { name: "Open artifact art-spec-3" }));
    expect(opened).toEqual([{ ref: { kind: "artifact", artifactId: "art-spec-3" } }]);
  });

  it("is text alone for a credential that may not read a workspace", async () => {
    start(PEER_METHODS);
    files.workspaces.allowed = false;
    expect(links(await show({}))).toEqual([]);
  });
});
