// @vitest-environment happy-dom
/**
 * Hooks in the app (#1946, experimental flag `hooks`), without the section: what is offered from a
 * daemon's protocol and methods, the words for trust and outcomes, refusals worded from codes, the
 * hook note on a permission card, and the Attention line for hooks waiting for trust.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen, within } from "@testing-library/react";
import type { HookView } from "@orrery/protocol";
import { PermissionCard } from "../src/attention/permission-card.js";
import { hookAskNote } from "../src/attention/hook-note.js";
import { HooksAttention } from "../src/hooks/hooks-attention.js";
import {
  groupByEvent,
  hookChanges,
  hookSupport,
  protocolHas,
  refusalText,
  retryable,
  reviewedParams,
  waitsForTrust,
} from "../src/hooks/hooks-model.js";
import { NotificationProvider } from "../src/notifications-context.js";
import { createNotificationStream } from "../src/notifications.js";
import { PERMISSION_ASK } from "./fixtures-inputs.js";
import { HELLO } from "./fixtures.js";
import { harness, installBridge, type Harness } from "./harness.js";

const CANARY = "CANARY-c0ffee";
const AT = "2026-12-10T09:00:00.000Z";
const hook = (over: Partial<HookView>): HookView => ({
  hookRef: "daemon/a",
  hookId: "a",
  scope: "daemon",
  source: "daemon",
  events: ["run.finished"],
  handler: "command",
  enabled: true,
  counted: true,
  trust: { state: "trusted" },
  ...over,
});

let h: Harness | undefined;
const teardown: (() => void)[] = [];
afterEach(() => {
  cleanup();
  h?.dispose();
  h = undefined;
  while (teardown.length) teardown.pop()?.();
});

describe("the hooks a configuration change adds or changes", () => {
  const config = (list: unknown[], rest: object = {}) => ({ version: 3, hooks: { list }, ...rest });
  const notify = { id: "notify", event: "run.finished", command: { program: `/opt/${CANARY}` } };

  it("names new and changed hooks by id, and never carries a definition", () => {
    const changes = hookChanges(
      config([notify, { id: "same", event: "run.finished", timeout: 5 }]),
      config([
        { ...notify, timeout: 9 },
        { timeout: 5, event: "run.finished", id: "same" },
        { id: "guard", event: "tool.pre" },
      ]),
    );
    expect(changes).toEqual({
      hooks: [
        { hookRef: "daemon/notify", hookId: "notify", change: "changed" },
        { hookRef: "daemon/guard", hookId: "guard", change: "new" },
      ],
      scopes: false,
    });
    expect(JSON.stringify(changes)).not.toContain(CANARY);
  });

  it("leaves out a hook that stays disabled, and names one that is enabled", () => {
    expect(hookChanges(config([]), config([{ ...notify, enabled: false }]))).toBeUndefined();
    expect(hookChanges(config([{ ...notify, enabled: false }]), config([notify]))?.hooks).toHaveLength(1);
  });

  it("is nothing for a change that touches no hook, a reorder or a removal", () => {
    const other = { id: "other", event: "run.finished" };
    expect(hookChanges({ agents: [] }, { agents: [{ id: "a" }] })).toBeUndefined();
    expect(hookChanges(config([notify, other]), config([other, notify]))).toBeUndefined();
    expect(hookChanges(config([notify]), { version: 1 })).toBeUndefined();
    expect(hookChanges(undefined, null)).toBeUndefined();
  });

  it("says when workflow hooks may start to count", () => {
    expect(hookChanges({ workflows: ["a/*.yaml"] }, { workflows: ["b/*.yaml"] })).toEqual({ hooks: [], scopes: true });
    expect(hookChanges({ hooks: { sources: ["daemon"] } }, { hooks: {} })).toEqual({ hooks: [], scopes: true });
  });
});

describe("what a daemon offers", () => {
  const all = ["hooks.list", "hooks.trust", "hooks.revoke", "hooks.test", "hooks.deliveries.retry"];
  it("needs both the method and the minor that added it", () => {
    expect(hookSupport({ methods: all, versions: { daemon: "2.134" } })).toEqual({
      read: true,
      trust: true,
      revoke: true,
      test: true,
      retry: true,
    });
    expect(hookSupport({ methods: all, versions: { daemon: "2.131" } })).toEqual({
      read: true,
      trust: false,
      revoke: false,
      test: false,
      retry: false,
    });
    expect(hookSupport({ methods: all }).read).toBe(false);
    expect(hookSupport({ methods: ["hooks.list"], versions: { daemon: "2.134" } }).test).toBe(false);
    expect(hookSupport({ methods: all.slice(1), versions: { daemon: "2.134" } }).trust).toBe(false);
    expect(protocolHas("3.0", "hooks.test")).toBe(true);
    expect(protocolHas("garbage", "hooks.list")).toBe(false);
  });
});

describe("the model", () => {
  it("groups by event in the daemon's order, a hook in each event it names", () => {
    const a = hook({ hookRef: "daemon/a", events: ["tool.pre", "run.finished"] });
    const b = hook({ hookRef: "daemon/b", hookId: "b", events: ["run.finished"] });
    expect(groupByEvent([a, b]).map((g) => [g.event, g.hooks.map((x) => x.hookRef)])).toEqual([
      ["tool.pre", ["daemon/a"]],
      ["run.finished", ["daemon/a", "daemon/b"]],
    ]);
  });

  it("waits for trust only when enabled, counted and not trusted", () => {
    expect(waitsForTrust(hook({ trust: { state: "untrusted", reason: "untrusted" } }))).toBe(true);
    expect(waitsForTrust(hook({ trust: { state: "unknown" } }))).toBe(true);
    expect(waitsForTrust(hook({ trust: { state: "untrusted", reason: "untrusted" }, enabled: false }))).toBe(false);
    expect(waitsForTrust(hook({ trust: { state: "untrusted", reason: "untrusted" }, counted: false }))).toBe(false);
    expect(waitsForTrust(hook({}))).toBe(false);
  });

  it("retries only a failed delivery with an attempt left", () => {
    const outcome = { deliveryId: "hd_x", event: "run.finished", attempts: 2, at: AT } as const;
    expect(retryable({ ...outcome, state: "failed" })).toBe(true);
    expect(retryable({ ...outcome, state: "failed", attempts: 5 })).toBe(false);
    expect(retryable({ ...outcome, state: "succeeded" })).toBe(false);
    expect(retryable(undefined)).toBe(false);
  });

  it("sends back exactly the reviewed digests, never the program's path", () => {
    expect(
      reviewedParams({
        hookRef: "daemon/a",
        definitionDigest: `sha256:${"a".repeat(64)}`,
        programPath: "/opt/a.sh",
        programDigest: `sha256:${"b".repeat(64)}`,
        interpreterPath: "/bin/sh",
      }),
    ).toEqual({
      hookRef: "daemon/a",
      reviewed: {
        definitionDigest: `sha256:${"a".repeat(64)}`,
        programDigest: `sha256:${"b".repeat(64)}`,
        interpreterPath: "/bin/sh",
      },
    });
  });

  it("words a refusal from its code and fixed details, never the daemon's message", () => {
    expect(
      refusalText({ code: "REVISION_STALE", details: { stale: ["definitionDigest", "interpreterPath", CANARY] } }),
    ).toBe("Not trusted: its definition, its interpreter changed since you reviewed it. Review it again.");
    expect(refusalText({ code: "HOOK_REFUSED", details: { reason: "not-declared" } })).toBe(
      "Refused by the daemon (not-declared).",
    );
    expect(refusalText({ code: "HOOK_REFUSED", details: { reason: CANARY } })).toBe("Refused by the daemon.");
    expect(refusalText({ code: "PROTOCOL_METHOD" })).toContain("does not offer that");
    expect(refusalText({ code: `weird ${CANARY}` })).toBe("Not done (an error).");
  });
});

describe("the hook note on a permission card", () => {
  const withHook = (hook: unknown) => ({ ...PERMISSION_ASK, context: { ...PERMISSION_ASK.context, hook } });
  function card(input: typeof PERMISSION_ASK) {
    h ??= harness();
    const H = h;
    return (
      <H.Providers>
        <PermissionCard input={input} placement="inbox" onAnswer={vi.fn()} />
      </H.Providers>
    );
  }

  it("names the hooks that turned an allow into this ask, by id and reference", () => {
    render(card(withHook({ hooks: [{ hookRef: "workflow/ci/guard", hookId: "guard", decision: "ask" }] })));
    const note = screen.getByRole("note", { name: "Hooks" });
    expect(note.textContent).toContain("a hook asked for a person to decide");
    expect(note.textContent).toContain("guard");
    expect(within(note).getByTitle("workflow/ci/guard")).toBeTruthy();
  });

  it("shows nothing for a note it cannot read, and never a reason a hook wrote", () => {
    expect(
      hookAskNote({ hook: { hooks: [{ hookRef: "daemon/a", hookId: "a", decision: "ask", reason: CANARY }] } }),
    ).toBe(undefined);
    render(card(withHook({ hooks: [{ hookRef: "daemon/a", hookId: "a", decision: "ask", reason: CANARY }] })));
    expect(screen.queryByRole("note", { name: "Hooks" })).toBeNull();
    expect(document.body.innerHTML).not.toContain(CANARY);
  });

  it("draws no note on an ask without one", () => {
    render(card(PERMISSION_ASK));
    expect(screen.queryByRole("note", { name: "Hooks" })).toBeNull();
    expect(screen.queryByRole("note", { name: "Notes from hooks" })).toBeNull();
  });

  const withNotes = (hookNotes: unknown) => ({ ...PERMISSION_ASK, context: { ...PERMISSION_ASK.context, hookNotes } });

  it("shows a permission.request hook's note as the hook's own words (#2251)", () => {
    render(card(withNotes({ notes: [{ hookRef: "daemon/explain", hookId: "explain", note: "Prod needs a ticket" }] })));
    const note = screen.getByRole("note", { name: "Notes from hooks" });
    expect(note.textContent).toContain("A note from a hook (its own words)");
    expect(note.textContent).toContain("Prod needs a ticket");
    expect(within(note).getByTitle("daemon/explain")).toBeTruthy();
  });

  it("shows no notes it cannot read: an unknown field, an empty or too long note", () => {
    for (const notes of [
      [{ hookRef: "daemon/a", hookId: "a", note: "x", reason: CANARY }],
      [{ hookRef: "daemon/a", hookId: "a", note: "" }],
      [{ hookRef: "daemon/a", hookId: "a", note: CANARY + "y".repeat(500) }],
    ]) {
      cleanup();
      render(card(withNotes({ notes })));
      expect(screen.queryByRole("note", { name: "Notes from hooks" })).toBeNull();
      expect(document.body.innerHTML).not.toContain(CANARY);
    }
  });
});

describe("hooks waiting for trust on Attention", () => {
  function mount(methods: readonly string[], hooks: HookView[], onOpenConfig = vi.fn()) {
    const fake = installBridge({
      connection: {
        state: "live",
        since: AT,
        orreryVersion: HELLO.orreryVersion,
        capabilities: HELLO.capabilities,
        methods: [...(HELLO.methods ?? []), ...methods],
        versions: { app: "2.134", daemon: "2.134" },
      },
    });
    teardown.push(fake.install());
    fake.script({ "hooks.list": () => ({ ok: true, result: { hooks, asOf: AT } }) });
    render(
      <NotificationProvider value={createNotificationStream(window.orrery.notifications)}>
        <HooksAttention onOpenConfig={onOpenConfig} />
      </NotificationProvider>,
    );
    return { fake, onOpenConfig };
  }

  it("raises one item for the hooks that wait, and opens Settings", async () => {
    const { onOpenConfig } = mount(
      ["hooks.list"],
      [hook({ trust: { state: "untrusted", reason: "untrusted" } }), hook({ hookRef: "daemon/b", hookId: "b" })],
    );
    const item = await screen.findByRole("region", { name: "Hooks waiting for trust" });
    expect(item.textContent).toMatch(/1.hook not trusted/);
    within(item).getByRole("button", { name: "Review hooks in Settings" }).click();
    expect(onOpenConfig).toHaveBeenCalled();
  });

  it("is absent when every hook is trusted, and with the flag off", async () => {
    const first = mount(["hooks.list"], [hook({})]);
    await vi.waitFor(() => expect(first.fake.calls.some((c) => c.method === "hooks.list")).toBe(true));
    expect(screen.queryByRole("region", { name: "Hooks waiting for trust" })).toBeNull();
    cleanup();
    while (teardown.length) teardown.pop()?.();
    const off = mount([], [hook({ trust: { state: "unknown" } })]);
    await Promise.resolve();
    expect(screen.queryByRole("region", { name: "Hooks waiting for trust" })).toBeNull();
    expect(off.fake.calls.some((c) => c.method === "hooks.list")).toBe(false);
  });
});
