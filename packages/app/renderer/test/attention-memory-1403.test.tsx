// @vitest-environment happy-dom
/**
 * Project memory in Attention (#1403, incubating flag `project-memory`): the notes waiting for a
 * person, answered in place, and what `auto` made active on its own, with undo. Mounted through
 * the chrome, like `attention-surface.test.tsx`, because Esc and the count belong to the app.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { MemoryEntryViewSchema, type MemoryDigestResult, type MemoryEntryView } from "@orrery/protocol";
import type { ConnectionSnapshot } from "../../src/bridge.js";
import { DIGEST_NOTE } from "../src/attention/memory-review.js";
import { HELLO } from "./fixtures.js";
import { harness, installBridge, renderChrome, stubMatchMedia } from "./harness.js";
import type { FakeBridge } from "./fake-bridge.js";
import { editableConfig } from "./fixtures-config-form.js";

const AT = "2026-12-03T09:00:00.000Z";
const forgot = { forgotten: true, purged: 2, remains: [], asOf: AT };

const proposal: MemoryEntryView = MemoryEntryViewSchema.parse({
  id: "mem_wait",
  kind: "convention",
  owner: { kind: "user", principal: "casey" },
  place: { kind: "repo", repo: "github.com/acme/widgets" },
  text: "Use pnpm, not npm.",
  why: "Said twice while installing.",
  sources: [{ kind: "event", ref: "ev_1", quote: "Use pnpm, not npm." }],
  trust: "inferred",
  status: "proposed",
  level: "L1",
  visibility: "private",
  supersedes: [],
  validFrom: AT,
  origin: { kind: "agent", actor: "keeper", runId: "run_c" },
  createdAt: AT,
  updatedAt: AT,
});
const admittedEntry: MemoryEntryView = {
  ...proposal,
  id: "mem_auto",
  text: "Run the linter before pushing.",
  status: "active",
  origin: { kind: "policy", policy: "admission-v1" },
};
const changedEntry: MemoryEntryView = { ...admittedEntry, id: "mem_changed", text: "Keep commits small." };

const DIGEST: MemoryDigestResult = {
  since: "2026-11-26T09:00:00.000Z",
  until: AT,
  waiting: [proposal],
  admitted: [
    { entryId: admittedEntry.id, at: AT, entry: admittedEntry, undoable: true },
    { entryId: changedEntry.id, at: AT, entry: changedEntry, undoable: false },
    { entryId: "mem_gone", at: AT, undoable: false },
  ],
  asOf: AT,
};

const MEMORY = ["memory.digest", "memory.accept", "memory.reject", "memory.undo"];
const connection = (methods: readonly string[]): ConnectionSnapshot => ({
  state: "live",
  authority: 1,
  since: AT,
  orreryVersion: HELLO.orreryVersion,
  capabilities: HELLO.capabilities,
  methods: [...(HELLO.methods ?? []), ...methods],
});

const teardown: (() => void)[] = [];
let fake: FakeBridge;

function mount(
  methods: readonly string[] = MEMORY,
  digest: MemoryDigestResult = DIGEST,
  memory?: Record<string, unknown>,
): void {
  stubMatchMedia(1440);
  fake = installBridge({ connection: connection(methods) });
  teardown.push(fake.install());
  fake.script({
    "memory.digest": () => ({ ok: true, result: digest }),
    // Nothing else waits, so any count on screen would be the notes'.
    "inputs.list": () => ({ ok: true, result: { inputs: [], waiting: 0, asOf: AT } }),
  });
  if (memory) editableConfig(fake, memory);
  const h = harness();
  teardown.push(h.dispose);
  renderChrome(h);
}

const section = (): Promise<HTMLElement> => screen.findByRole("region", { name: "Memory" });
const digestReads = (): number => fake.calls.filter((c) => c.method === "memory.digest").length;
const cardOf = async (text: string): Promise<HTMLElement> => {
  const found = await within(await section()).findByText(text);
  return found.closest("article, section, [class*='card']") as HTMLElement;
};

afterEach(() => {
  cleanup();
  while (teardown.length) teardown.pop()?.();
  vi.restoreAllMocks();
});

describe("memory in Attention", () => {
  it("is absent when the daemon does not serve the digest, and never asks for it", async () => {
    mount([]);
    await screen.findByTestId("attention");
    expect(screen.queryByRole("region", { name: "Memory" })).toBeNull();
    expect(digestReads()).toBe(0);
  });

  it("says the digest is made on open, lists what waits and what was made active, and is out of the count", async () => {
    mount();
    const memory = await section();
    expect(within(memory).getByText(DIGEST_NOTE)).toBeTruthy();
    expect(await within(memory).findByText("1 note waiting for you")).toBeTruthy();
    expect(within(memory).getByText("3 notes made active on its own this week")).toBeTruthy();
    expect(within(memory).getByText("Learned from a finished request.")).toBeTruthy();
    expect(within(memory).getByText("Undone or forgotten. Its text is gone.")).toBeTruthy();
    expect(within(memory).getByText("A person has changed it since, so undo no longer applies.")).toBeTruthy();
    // A note blocks no run: nothing waits, so no count is shown anywhere.
    await waitFor(() => expect(screen.queryByRole("button", { name: /waiting/ })).toBeNull());
  });

  describe("a private note (#2678)", () => {
    const settings = { name: "Tell agents private notes, in Settings" };

    it("says no agent is told it while private notes are off, and puts the change in the Settings draft", async () => {
      mount(MEMORY, DIGEST, {});
      const card = await cardOf(proposal.text);
      expect(await within(card).findByText(/no agent is told it while memory.privateEntries is off/)).toBeTruthy();
      fireEvent.click(within(card).getByRole("button", settings));
      await waitFor(() =>
        expect(screen.getByRole("button", { name: "Settings" }).getAttribute("aria-current")).toBe("page"),
      );
      expect(fake.calls.filter((c) => c.method === "config.set")).toEqual([]);
      fireEvent.click(screen.getByRole("button", { name: /^Attention/ }));
      const again = await cardOf(proposal.text);
      expect(within(again).getByText(/waiting in Settings to be saved/)).toBeTruthy();
      expect(within(again).queryByRole("button", settings)).toBeNull();
      expect(within(again).getByRole("button", { name: "Review in Settings" })).toBeTruthy();
    });

    it("says nothing where agents are told private notes, or for a shareable note", async () => {
      const shared = { ...proposal, id: "mem_shared", text: "Squash on merge.", visibility: "shareable" as const };
      mount(MEMORY, { ...DIGEST, waiting: [shared] }, {});
      await cardOf(shared.text);
      expect(screen.queryByText(/This note is private/)).toBeNull();
      cleanup();
      while (teardown.length) teardown.pop()?.();
      mount(MEMORY, DIGEST, { privateEntries: true });
      await cardOf(proposal.text);
      await waitFor(() => expect(screen.queryByText(/This note is private/)).toBeNull());
    });

    it("says which setting decides when it has not read the configuration", async () => {
      mount();
      const card = await cardOf(proposal.text);
      expect(within(card).getByText(/only if memory.privateEntries is on/)).toBeTruthy();
      expect(within(card).queryByRole("button", settings)).toBeNull();
    });
  });

  it("accepts as written, then reads the digest again", async () => {
    mount();
    const accept = vi.fn(() => ({ ok: true as const, result: { entry: { ...proposal, status: "active" }, asOf: AT } }));
    fake.script({ "memory.accept": accept as never });
    const card = await cardOf(proposal.text);
    const before = digestReads();
    fireEvent.click(within(card).getByRole("button", { name: "Accept" }));
    expect(await within(card).findByText("Accepted. It is in memory now.")).toBeTruthy();
    expect(accept).toHaveBeenCalledWith({ id: proposal.id });
    await waitFor(() => expect(digestReads()).toBeGreaterThan(before));
  });

  it("accepts in the person's own words, and sends the note as written when they match it", async () => {
    mount();
    const accept = vi.fn(() => ({ ok: true as const, result: { entry: proposal, asOf: AT } }));
    fake.script({ "memory.accept": accept });
    const card = await cardOf(proposal.text);
    fireEvent.click(within(card).getByRole("button", { name: "Edit" }));
    const box = within(card).getByRole("textbox", { name: "Your words" });
    fireEvent.change(box, { target: { value: "Always use pnpm." } });
    fireEvent.click(within(card).getByRole("button", { name: "Accept in my words" }));
    await waitFor(() => expect(accept).toHaveBeenCalledWith({ id: proposal.id, text: "Always use pnpm." }));
    expect(await within(card).findByText("Accepted in your words. It is in memory now.")).toBeTruthy();
  });

  it("arms reject with Keep focused; Esc keeps it, Confirm forgets it", async () => {
    mount();
    const reject = vi.fn(() => ({ ok: true as const, result: forgot }));
    fake.script({ "memory.reject": reject });
    const card = await cardOf(proposal.text);
    fireEvent.click(within(card).getByRole("button", { name: "Reject" }));
    const keep = within(card).getByRole("button", { name: "Keep" });
    await waitFor(() => expect(document.activeElement).toBe(keep));
    expect(within(card).getByText(/There is no way back/)).toBeTruthy();
    fireEvent.keyDown(document.activeElement ?? window, { key: "Escape", code: "Escape" });
    await waitFor(() => expect(within(card).queryByRole("button", { name: "Keep" })).toBeNull());
    expect(reject).not.toHaveBeenCalled();

    fireEvent.click(within(card).getByRole("button", { name: "Reject" }));
    fireEvent.click(within(card).getByRole("button", { name: "✕ Confirm reject" }));
    expect(await within(card).findByText("Rejected. It is forgotten.")).toBeTruthy();
    expect(reject).toHaveBeenCalledWith({ id: proposal.id });
  });

  it("undoes what auto made active, after the same confirmation", async () => {
    mount();
    const undo = vi.fn(() => ({ ok: true as const, result: forgot }));
    fake.script({ "memory.undo": undo });
    const card = await cardOf(admittedEntry.text);
    fireEvent.click(within(card).getByRole("button", { name: "Undo" }));
    fireEvent.click(within(card).getByRole("button", { name: "✕ Confirm undo" }));
    expect(await within(card).findByText("Undone. It is forgotten.")).toBeTruthy();
    expect(undo).toHaveBeenCalledWith({ id: admittedEntry.id });
    const changed = await cardOf(changedEntry.text);
    expect(within(changed).queryByRole("button", { name: "Undo" })).toBeNull();
  });

  it("says what the daemon refused, and changes nothing", async () => {
    mount();
    fake.fail("memory.accept", { code: "MEMORY_INVALID", message: "it is active, not a proposal" });
    const card = await cardOf(proposal.text);
    fireEvent.click(within(card).getByRole("button", { name: "Accept" }));
    expect(await within(card).findByText("Nothing changed: it is active, not a proposal.")).toBeTruthy();
  });

  it("shows the digest but disables answers when the daemon serves only the read", async () => {
    mount(["memory.digest"]);
    const accept = vi.fn();
    fake.script({ "memory.accept": accept as never });
    const card = await cardOf(proposal.text);
    const button = within(card).getByRole("button", { name: "Accept" });
    expect(button.getAttribute("aria-disabled")).toBe("true");
    expect(button.getAttribute("title")).toBe("This daemon does not take answers to memory from this app.");
    fireEvent.click(button);
    expect(accept).not.toHaveBeenCalled();
  });

  it("reads the digest again when the daemon says memory changed", async () => {
    mount();
    await within(await section()).findByText("1 note waiting for you");
    fake.script({ "memory.digest": () => ({ ok: true, result: { ...DIGEST, waiting: [] } }) });
    act(() =>
      fake.notify({ jsonrpc: "2.0", method: "memory.changed", params: { subscriptionId: "sub_1", at: AT } } as never),
    );
    expect(await within(await section()).findByText("No notes waiting for you")).toBeTruthy();
  });
  describe("bound to the grant it was read under", () => {
    const regrant = (): void =>
      act(() =>
        fake.connect({
          ...fake.connection,
          authority: (fake.connection.authority ?? 0) + 1,
          generation: (fake.connection.generation ?? 0) + 1,
        }),
      );
    const otherNote = { ...proposal, id: "mem_other", text: "Another grant's note." };

    it("hides the previous grant's notes and controls at once, while the new grant's digest is read", async () => {
      mount();
      await within(await section()).findByText(proposal.text);
      const release = fake.hold("memory.digest");
      fake.script({ "memory.digest": () => ({ ok: true, result: { ...DIGEST, waiting: [otherNote], admitted: [] } }) });
      regrant();
      // Gone in the same render as the move, wherever it was drawn.
      expect(screen.queryByText(proposal.text)).toBeNull();
      expect(screen.queryByRole("button", { name: "Accept" })).toBeNull();
      // And still gone once the surface is back, while the new grant's read is held.
      const memory = await section();
      expect(within(memory).queryByText(proposal.text)).toBeNull();
      expect(within(memory).queryByRole("button", { name: "Accept" })).toBeNull();
      expect(within(memory).getByText("Reading the memory digest.")).toBeTruthy();
      release();
      expect(await within(memory).findByText(otherNote.text)).toBeTruthy();
      expect(within(memory).queryByText(proposal.text)).toBeNull();
    });

    it("drops an answer that completes after the grant moved, rather than saying it under the new one", async () => {
      mount();
      const card = await cardOf(proposal.text);
      const finish = fake.hold("memory.accept");
      fake.script({
        "memory.accept": () => ({ ok: true, result: { entry: { ...proposal, status: "active" }, asOf: AT } }),
      });
      fireEvent.click(within(card).getByRole("button", { name: "Accept" }));
      const reads = digestReads();
      // The same note under the new grant, so a stale outcome would have a card to land on.
      regrant();
      const memory = await section();
      await within(memory).findByText(proposal.text);
      await waitFor(() => expect(digestReads()).toBeGreaterThan(reads));
      const after = digestReads();
      await act(async () => {
        finish();
        await Promise.resolve();
      });
      expect(within(memory).queryByText("Accepted. It is in memory now.")).toBeNull();
      // Its controls are the new grant's, not held by the old answer.
      const accept = within(memory).getByRole("button", { name: "Accept" });
      expect(accept.getAttribute("aria-disabled")).toBeNull();
      // Nor does the old completion start a read of its own.
      expect(digestReads()).toBe(after);
    });

    it("sends an answer to no daemon once the main process is on another grant", async () => {
      mount();
      const card = await cardOf(proposal.text);
      const accept = vi.fn();
      fake.script({ "memory.accept": accept as never });
      // The main process has moved, on the same target, and this window has not been told.
      fake.rebind({ authority: 2 });
      fireEvent.click(within(card).getByRole("button", { name: "Accept" }));
      expect(
        await within(card).findByText(/^The connection changed since this was shown. Nothing was changed/),
      ).toBeTruthy();
      expect(accept).not.toHaveBeenCalled();
      expect(fake.calls.filter((c) => c.method === "memory.accept").map((c) => c.params)).toEqual([
        { id: proposal.id, binding: expect.any(String) as string },
      ]);
    });
  });
});
