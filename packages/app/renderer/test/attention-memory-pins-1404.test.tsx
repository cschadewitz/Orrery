// @vitest-environment happy-dom
/**
 * Pin suggestions in Attention (#1404, incubating flag `project-memory`): notes read and confirmed
 * often enough that the promotion policy would pin them, answered in place with Pin or Not now.
 * Both can be taken back, so neither is armed. Mounted through the chrome, like the #1403 tests.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { MemoryEntryViewSchema, type MemoryDigestResult, type MemoryEntryView } from "@orrery/protocol";
import type { ConnectionSnapshot } from "../../src/bridge.js";
import { memoryReviewSupport, reviewItems } from "../src/attention/memory-review.js";
import { HELLO } from "./fixtures.js";
import { harness, installBridge, renderChrome, stubMatchMedia } from "./harness.js";
import type { FakeBridge } from "./fake-bridge.js";

const AT = "2026-12-03T09:00:00.000Z";
const note: MemoryEntryView = MemoryEntryViewSchema.parse({
  id: "mem_often",
  kind: "convention",
  owner: { kind: "shared" },
  place: { kind: "project", workspace: "ws" },
  text: "Run lint before pushing.",
  sources: [{ kind: "statement", ref: "casey" }],
  trust: "stated",
  status: "active",
  level: "L1",
  visibility: "private",
  validFrom: AT,
  origin: { kind: "person", actor: "casey" },
  createdAt: AT,
  updatedAt: AT,
});
const REASON = "read 6 times and confirmed 2 times; pinning a convention is a person's choice";
const digestWith = (extra: Partial<MemoryDigestResult>): MemoryDigestResult => ({
  since: AT,
  until: AT,
  waiting: [],
  admitted: [],
  asOf: AT,
  ...extra,
});
const SUGGESTED = digestWith({ suggestions: [{ entry: note, reason: REASON, reads: 6, confirmations: 2 }] });

const ANSWERS = ["memory.digest", "memory.accept", "memory.reject", "memory.undo"];
const PINS = [...ANSWERS, "memory.pin", "memory.declinePin"];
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

function mount(methods: readonly string[] = PINS, digest: MemoryDigestResult = SUGGESTED): void {
  stubMatchMedia(1440);
  fake = installBridge({ connection: connection(methods) });
  teardown.push(fake.install());
  fake.script({
    "memory.digest": () => ({ ok: true, result: digest }),
    "inputs.list": () => ({ ok: true, result: { inputs: [], waiting: 0, asOf: AT } }),
  });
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

describe("pin suggestions in Attention", () => {
  it("lists each suggestion with its counts, and pins one with a plain button", async () => {
    mount();
    const memory = await section();
    expect(await within(memory).findByText("1 note suggested for the pinned core")).toBeTruthy();
    const pin = vi.fn(() => ({ ok: true as const, result: { entry: { ...note, level: "L3" as const }, asOf: AT } }));
    fake.script({ "memory.pin": pin });
    const card = await cardOf(note.text);
    expect(within(card).getByText("Read 6 times and confirmed 2 times.")).toBeTruthy();
    const before = digestReads();
    fireEvent.click(within(card).getByRole("button", { name: "Pin" }));
    expect(await within(card).findByText("Pinned. Every brief starts with it now.")).toBeTruthy();
    expect(pin).toHaveBeenCalledWith({ id: note.id, reason: "pinned from a suggestion" });
    await waitFor(() => expect(digestReads()).toBeGreaterThan(before));
  });

  it("declines one with Not now, and says when it comes back", async () => {
    mount();
    const decline = vi.fn(() => ({ ok: true as const, result: { declined: true as const, asOf: AT } }));
    fake.script({ "memory.declinePin": decline });
    const card = await cardOf(note.text);
    fireEvent.click(within(card).getByRole("button", { name: "Not now" }));
    expect(
      await within(card).findByText("Not pinned. It is not suggested again until later work confirms it."),
    ).toBeTruthy();
    expect(decline).toHaveBeenCalledWith({ id: note.id });
  });

  it("shows suggestions but disables their answers on a daemon that does not take them", async () => {
    mount(ANSWERS);
    const card = await cardOf(note.text);
    const pin = within(card).getByRole("button", { name: "Pin" });
    expect(pin.getAttribute("aria-disabled")).toBe("true");
    expect(pin.getAttribute("title")).toBe("This daemon does not take answers to pin suggestions from this app.");
    fireEvent.click(pin);
    expect(fake.calls.some((c) => c.method === "memory.pin")).toBe(false);
  });

  it("says why when the daemon cannot tell what to suggest, and shows nothing when there is none", async () => {
    mount(PINS, digestWith({ suggestions: [], suggestionsUnknown: "the memory read counters could not be read" }));
    expect(
      await within(await section()).findByText(
        "Could not tell which notes to suggest pinning: the memory read counters could not be read",
      ),
    ).toBeTruthy();
    cleanup();
    while (teardown.length) teardown.pop()?.();
    mount(PINS, digestWith({ suggestions: [] }));
    const memory = await section();
    await within(memory).findByText("No notes waiting for you");
    expect(within(memory).queryByText(/suggested for the pinned core/)).toBeNull();
  });
});

describe("the review module", () => {
  it("offers pin answers only when the daemon lists both methods", () => {
    expect(memoryReviewSupport(PINS)).toEqual({ read: true, answer: true, pin: true });
    expect(memoryReviewSupport([...ANSWERS, "memory.pin"]).pin).toBe(false);
    expect(memoryReviewSupport(["memory.pin", "memory.declinePin"]).pin).toBe(false);
  });

  it("reads a digest from an older daemon as suggesting nothing", () => {
    expect(reviewItems(digestWith({}))).toMatchObject({ suggestions: undefined, suggestionsUnknown: undefined });
  });
});
