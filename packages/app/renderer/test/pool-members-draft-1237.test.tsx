// @vitest-environment happy-dom
/**
 * Pools in the configuration draft (#1237): with the `tailnet-hosts` flag, Config › Remote
 * daemons lists each pool's members, drains one, and removes it from the pool only once it is
 * draining. Every change goes into the draft; nothing is written. Without the flag nothing is shown.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { RemotesListResultSchema } from "@orrery/protocol";

type Edit = { kind: string; path: (string | number)[]; index?: number; value?: unknown };
const initial = () => ({
  remotes: [
    { id: "box-a", destination: "ci@a" },
    { id: "box-b", destination: "ci@b" },
  ],
  pools: [{ id: "builders", remotes: ["box-a", "box-b"] }],
});
const listeners = new Set<() => void>();
const studio = {
  value: initial() as unknown,
  target: { epoch: 1 },
  mode: "form" as "form" | "raw",
  edits: [] as Edit[],
  subscribe: (fn: () => void) => {
    listeners.add(fn);
    return () => listeners.delete(fn);
  },
  editAccess: () => ({ allowed: true as const }),
  // Applied to the draft the way the studio does, so the section re-plans on what it now says.
  edit(edits: Edit[]) {
    this.edits.push(...edits);
    const next: any = structuredClone(this.value);
    for (const e of edits) {
      let parent = next;
      for (const key of e.path.slice(0, -1)) parent = parent[key];
      const last = e.path[e.path.length - 1]!;
      if (e.kind === "set") parent[last] = structuredClone(e.value);
      else if (e.kind === "insert") parent[last].splice(e.index, 0, e.value);
      else if (typeof last === "number") parent.splice(last, 1);
      else delete parent[last];
    }
    this.value = next;
    listeners.forEach((fn) => fn());
  },
};
vi.mock("../src/config/configuration-studio-context.js", () => ({ useConfigurationStudio: () => studio }));

const { RemotesSection } = await import("../src/config/remotes-section.js");
const { AS_OF, HELLO } = await import("./fixtures.js");
const { harness, installBridge } = await import("./harness.js");

afterEach(() => {
  cleanup();
  studio.value = initial();
  studio.edits = [];
  studio.mode = "form";
});

function show(flag: boolean) {
  const fake = installBridge({
    connection: {
      state: "live",
      since: AS_OF,
      orreryVersion: HELLO.orreryVersion,
      capabilities: HELLO.capabilities,
      methods: [...(HELLO.methods ?? []), "remotes.list", "remotes.enroll"],
    },
  });
  (fake.bridge as { remotes?: unknown }).remotes = {
    list: async () => ({ ok: true, result: RemotesListResultSchema.parse({ remotes: [], canIssue: true }) }),
    enroll: async () => ({ ok: false, error: { code: "DELEGATION_REFUSED", message: "no" } }),
    ...(flag
      ? { enrollFromTailnet: async () => ({ ok: false, error: { code: "DELEGATION_REFUSED", message: "no" } }) }
      : {}),
  };
  const { Providers } = harness();
  render(
    <Providers>
      <RemotesSection />
    </Providers>,
  );
}

describe("#1237 pools in the configuration draft", () => {
  it("shows nothing about pools without the flag", async () => {
    show(false);
    await waitFor(() => screen.getByText(/No remotes are configured/));
    expect(screen.queryByRole("group", { name: "Pools in the draft" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Drain box-a" })).toBeNull();
  });

  it("drains a member, then removes it from the pool, all in the draft", async () => {
    show(true);
    // Not draining yet: no removal is offered.
    fireEvent.click(await waitFor(() => screen.getByRole("button", { name: "Drain box-a" })));
    expect(studio.edits).toEqual([{ kind: "set", path: ["pools", 0, "draining"], value: ["box-a"] }]);
    const remove = await waitFor(() => screen.getByRole("button", { name: "Remove box-a from pool" }));
    expect(screen.getByRole("button", { name: "Stop draining box-a" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Remove box-b from pool" })).toBeNull();
    fireEvent.click(remove);
    expect(studio.edits.slice(1)).toEqual([
      { kind: "remove", path: ["pools", 0, "remotes", 0] },
      { kind: "remove", path: ["pools", 0, "draining"] },
    ]);
    expect(studio.value).toEqual({ ...initial(), pools: [{ id: "builders", remotes: ["box-b"] }] });
    await waitFor(() => expect(screen.queryByRole("button", { name: "Drain box-a" })).toBeNull());
  });

  it("will not remove the last member, and stops draining it instead", async () => {
    studio.value = { ...initial(), pools: [{ id: "builders", remotes: ["box-a"], draining: ["box-a"] }] };
    show(true);
    const remove = await waitFor(() => screen.getByRole("button", { name: "Remove box-a from pool" }));
    expect((remove as HTMLButtonElement).disabled || remove.getAttribute("aria-disabled") === "true").toBe(true);
    fireEvent.click(screen.getByRole("button", { name: "Stop draining box-a" }));
    expect(studio.edits).toEqual([{ kind: "remove", path: ["pools", 0, "draining"] }]);
  });

  it("asks for Form before changing a pool from Raw", async () => {
    studio.mode = "raw";
    show(true);
    const drain = await waitFor(() => screen.getByRole("button", { name: "Drain box-a" }));
    fireEvent.click(drain);
    expect(studio.edits).toEqual([]);
  });
});
