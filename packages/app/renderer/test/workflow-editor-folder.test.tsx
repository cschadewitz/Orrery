// @vitest-environment happy-dom
/**
 * The editor's offer to add a new workflow's folder, or its starter's templates, to the
 * configuration (#1373, #1377): it is made from the draft on screen, so it is written on the
 * daemon that draft was read from and on no other, and a refusal is said in the draft bar.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, screen, waitFor } from "@testing-library/react";
import type { WorkflowDraftView } from "@orrery/protocol";
import type { WorkflowDraftBridge } from "../../src/workflow-draft-bridge.js";
import { movableDaemonTarget } from "./fake-bridge.js";
import { CONFIG_GET } from "./fixtures-config.js";
import { draftBridge } from "./fixtures-workflow-drafts.js";
import { harness, installBridge, renderChrome, stubMatchMedia } from "./harness.js";

const teardown: (() => void)[] = [];
beforeEach(() => stubMatchMedia(1440));
afterEach(() => {
  cleanup();
  while (teardown.length) teardown.pop()?.();
});

const COPY = { epoch: 2, identity: { workspaceId: "workspace", instanceId: "other" } };
const GRAPH = {
  id: "ai-sdlc",
  name: "Mine",
  version: "1",
  start: "start",
  nodes: { start: { type: "start" }, done: { type: "end" } },
  edges: [{ from: "start", to: "done" }],
};
const OFFERS = [
  { key: "workflows", pattern: "flows/*.yaml" },
  { key: "templates", pattern: "prompts/*.md" },
] as const;

async function openEditor() {
  const fake = installBridge({ deepLink: "orrery://workflow/ai-sdlc" });
  const daemon = movableDaemonTarget();
  fake.bridge.daemonConnection = daemon.bridge;
  teardown.push(fake.install());
  draftBridge(fake); // advertises the draft methods on the connection
  const added = new Set<string>();
  /** What the daemon in front offers: a copied store has the same draft, under its own patterns. */
  const front = { workflows: "flows/*.yaml", templates: "prompts/*.md" };
  const view = (): WorkflowDraftView => ({
    workflowId: "ai-sdlc",
    owner: { principalId: "local", you: true },
    revision: 1,
    createdAt: "2026-12-29T12:00:00.000Z",
    updatedAt: "2026-12-29T12:00:00.000Z",
    base: { version: "1", revision: "sha256:base", current: true, text: "", document: GRAPH },
    created: {
      path: "flows/ai-sdlc.yaml",
      covered: added.has(front.workflows),
      ...(added.has(front.workflows) ? {} : { pattern: front.workflows }),
      ...(added.has(front.templates) ? {} : { templatePattern: front.templates }),
    },
    text: "",
    document: structuredClone(GRAPH),
    layout: { graphs: {} },
    issues: [],
    dirty: true,
    canUndo: false,
    canRedo: false,
  });
  const reads = vi.fn(async (): Promise<void> => {});
  fake.bridge.workflowDrafts = {
    call: async (method: string) => {
      if (method !== "workflowDrafts.get") return { ok: true, result: view() };
      const draft = view();
      await reads();
      return { ok: true, result: { draft, layout: { graphs: {} }, editable: true } };
    },
  } as unknown as WorkflowDraftBridge;
  // `set` and `apply` are what reach a daemon: main has let them through.
  const set = vi.fn(async (params: { edits: { path: string[]; value: unknown }[] }) => {
    for (const { value } of params.edits) added.add([value].flat()[0] as string);
    return { ok: true, result: { document: { revision: "rev-2" }, generation: { activeGeneration: "g1" } } };
  });
  const apply = vi.fn(async () => ({ ok: true, result: { outcome: "applied", validation: { errors: [] } } }));
  fake.script({ "config.get": () => ({ ok: true, result: CONFIG_GET }) });
  Object.assign(fake.bridge.config, {
    set: (params: never, expected?: string) => fake.onExpected(expected, () => set(params) as never),
    apply: (_params: never, expected?: string) => fake.onExpected(expected, () => apply() as never),
  });
  const h = harness();
  teardown.push(h.dispose);
  renderChrome(h);
  fireEvent.click(await screen.findByRole("button", { name: /^(Edit|Continue editing)$/ }));
  await screen.findByRole("listbox", { name: "ai-sdlc draft graph" });
  const offer = (pattern: string) => screen.findByRole("button", { name: `Add ${pattern} to the configuration` });
  return { fake, daemon, front, reads, set, apply, offer };
}

describe.each(OFFERS)("adding a new draft's $key folder from the editor", ({ key, pattern }) => {
  it("writes it on the daemon the draft was read from", async () => {
    const { set, apply, offer } = await openEditor();
    fireEvent.click(await offer(pattern));
    await waitFor(() => expect(apply).toHaveBeenCalledTimes(1));
    expect(set.mock.calls[0]![0].edits[0]!.path).toEqual([key]);
    await waitFor(() =>
      expect(screen.queryByRole("button", { name: `Add ${pattern} to the configuration` })).toBeNull(),
    );
  });

  it("sends nothing when the main process is on another daemon first, and says so in the bar", async () => {
    const { fake, set, apply, offer } = await openEditor();
    fake.mainActionsConnection({ ...COPY, grant: 1 });
    fireEvent.click(await offer(pattern));
    expect(await screen.findByText(/so this was not sent/)).toBeTruthy();
    expect([set.mock.calls.length, apply.mock.calls.length]).toEqual([0, 0]);
  });

  it("applies nothing on a daemon that came to the front after the folder was saved", async () => {
    const { fake, set, apply, offer } = await openEditor();
    const saved = set.getMockImplementation()!;
    set.mockImplementation(async (params) => {
      const answer = await saved(params);
      fake.mainActionsConnection({ ...COPY, grant: 1 });
      return answer;
    });
    fireEvent.click(await offer(pattern));
    expect(await screen.findByText(/saved but not applied/)).toBeTruthy();
    expect([set.mock.calls.length, apply.mock.calls.length]).toEqual([1, 0]);
  });

  it("waits while another daemon's own draft is read, then writes on that one", async () => {
    const { daemon, reads, set, offer } = await openEditor();
    let release = (): void => {};
    reads.mockImplementation(() => new Promise<void>((resolve) => (release = resolve)));
    await act(async () => daemon.move(COPY));
    const button = await offer(pattern);
    expect(button.getAttribute("aria-disabled")).toBe("true");
    fireEvent.click(button);
    await act(async () => {});
    expect(set).not.toHaveBeenCalled();
    reads.mockImplementation(async () => {});
    await act(async () => release());
    await waitFor(() => expect(button.getAttribute("aria-disabled")).not.toBe("true"));
    fireEvent.click(button);
    await waitFor(() => expect(set).toHaveBeenCalledTimes(1));
  });

  it("never adds the first daemon's pattern on another when its draft answers after the switch", async () => {
    const { fake, daemon, front, reads, set, offer } = await openEditor();
    let release = (): void => {};
    reads.mockImplementation(() => new Promise<void>((resolve) => (release = resolve)));
    await act(async () =>
      fake.notify({
        kind: "notification",
        method: "config.changed",
        params: {
          subscriptionId: "sub-1",
          document: "config",
          revision: "next",
          path: "/workspace/orrery.config.yaml",
          at: "2026-12-29T12:00:00.000Z",
        },
      }),
    );
    expect((await offer(pattern)).getAttribute("aria-disabled")).toBe("true");
    // Main, and what a read of it says, are on the other daemon; the window has not been told.
    daemon.moveUntold(COPY);
    front.workflows = "other-flows/*.yaml";
    front.templates = "other-prompts/*.md";
    reads.mockImplementation(async () => {});
    await act(async () => release());
    const old = await offer(pattern);
    expect(old.getAttribute("aria-disabled")).toBe("true");
    fireEvent.click(old);
    await act(async () => {});
    expect(set).not.toHaveBeenCalled();

    await act(async () => daemon.tell());
    fireEvent.click(await offer(`other-${pattern}`));
    await waitFor(() => expect(set).toHaveBeenCalledTimes(1));
    expect([set.mock.calls[0]![0].edits[0]!.value].flat()).toEqual([`other-${pattern}`]);
    expect(screen.queryByRole("button", { name: `Add ${pattern} to the configuration` })).toBeNull();
  });

  it("does not carry one daemon's refusal over to another's draft", async () => {
    const { fake, daemon, offer } = await openEditor();
    fake.mainActionsConnection({ ...COPY, grant: 1 });
    fireEvent.click(await offer(pattern));
    await screen.findByText(/so this was not sent/);
    await act(async () => daemon.move(COPY));
    await waitFor(() => expect(screen.queryByText(/so this was not sent/)).toBeNull());
  });

  it("writes under a new grant on the same daemon", async () => {
    const { fake, set, apply, offer } = await openEditor();
    await act(async () => fake.connect({ ...fake.connection, authority: 2 }));
    fireEvent.click(await offer(pattern));
    await waitFor(() => expect(apply).toHaveBeenCalledTimes(1));
    expect(set).toHaveBeenCalledTimes(1);
  });
});
