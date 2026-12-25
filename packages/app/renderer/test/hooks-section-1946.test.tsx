// @vitest-environment happy-dom
/**
 * Settings › Hooks (#1946, experimental flag `hooks`): what the daemon lists, grouped by event, with
 * trust in two steps, revoke confirmed on the row, and nothing the daemon did not offer. Mounted
 * alone over the fake bridge, with the push channel and the layer stack the chrome would give it.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import type { HookTrustReviewView, HookView, HooksTrustParams } from "@orrery/protocol";
import type { ConnectionSnapshot } from "../../src/bridge.js";
import { HooksSection } from "../src/hooks/hooks-section.js";
import { LayerStackProvider } from "../src/layers-context.js";
import { LayerStack } from "../src/layers.js";
import { NotificationProvider } from "../src/notifications-context.js";
import { createNotificationStream } from "../src/notifications.js";
import { HELLO } from "./fixtures.js";
import { installBridge } from "./harness.js";
import { FAKE_HOOKS_BINDING, type FakeBridge } from "./fake-bridge.js";

const AT = "2026-12-10T09:00:00.000Z";
const CANARY = "CANARY-7f3e";
const DIGEST = (c: string) => `sha256:${c.repeat(64)}`;

const trusted: HookView = {
  hookRef: "daemon/audit-log",
  hookId: "audit-log",
  scope: "daemon",
  source: "daemon",
  events: ["run.finished", "step.finished"],
  handler: "command",
  enabled: true,
  counted: true,
  trust: { state: "trusted" },
  lastOutcome: {
    deliveryId: "hd_01JZ0000000000000000000000",
    event: "run.finished",
    state: "failed",
    reasonCode: "exit-nonzero",
    attempts: 2,
    runId: "run_01JZ00000000000000000RUN01",
    at: AT,
  },
};
const untrusted: HookView = {
  hookRef: "workflow/ci/guard",
  hookId: "guard",
  scope: "workflow",
  source: "workflow/ci",
  workflowId: "ci",
  events: ["tool.pre"],
  match: { tool: ["Bash", "Write"] },
  handler: "command",
  enabled: true,
  counted: true,
  trust: { state: "untrusted", reason: "program-changed" },
};
/** What a daemon must never send, and what this page must never draw if one did. */
const leaky = (hook: HookView): HookView =>
  ({
    ...hook,
    command: `/bin/${CANARY}`,
    args: [CANARY],
    env: { TOKEN: CANARY },
    url: `https://${CANARY}.example`,
    stdout: CANARY,
  }) as unknown as HookView;

const REVIEW: HookTrustReviewView = {
  hookRef: "workflow/ci/guard",
  definitionDigest: DIGEST("a"),
  programPath: "/opt/hooks/guard.sh",
  programDigest: DIGEST("b"),
  interpreterPath: "/bin/sh",
};

const READS = ["hooks.list", "hooks.get", "hooks.deliveries.list"];
const ACTS = ["hooks.trust", "hooks.revoke", "hooks.deliveries.retry"];
const connection = (methods: readonly string[], protocol = "2.134"): ConnectionSnapshot => ({
  state: "live",
  since: AT,
  orreryVersion: HELLO.orreryVersion,
  capabilities: HELLO.capabilities,
  methods: [...(HELLO.methods ?? []), ...methods],
  versions: { app: "2.134", daemon: protocol },
});

const teardown: (() => void)[] = [];
let fake: FakeBridge;
let layers: LayerStack;

function mount(
  methods: readonly string[] = [...READS, ...ACTS],
  hooks: HookView[] = [trusted, untrusted],
  protocol?: string,
): void {
  fake = installBridge({ connection: connection(methods, protocol) });
  teardown.push(fake.install());
  fake.script({ "hooks.list": () => ({ ok: true, result: { hooks, asOf: AT } }) });
  layers = new LayerStack();
  render(
    <NotificationProvider value={createNotificationStream(window.orrery.notifications)}>
      <LayerStackProvider value={layers}>
        <HooksSection />
      </LayerStackProvider>
    </NotificationProvider>,
  );
}

const section = (): Promise<HTMLElement> => screen.findByRole("region", { name: "Hooks" });
const listReads = (): number => fake.calls.filter((c) => c.method === "hooks.list").length;
const rowOf = async (hookRef: string, event?: string): Promise<HTMLElement> => {
  const region = await section();
  await waitFor(() => expect(region.querySelector(`[data-hook-ref="${hookRef}"]`)).not.toBeNull());
  const scope = event ? within(region).getByRole("list", { name: `Hooks on ${event}` }) : region;
  return scope.querySelector<HTMLElement>(`[data-hook-ref="${hookRef}"]`)!;
};

afterEach(() => {
  cleanup();
  while (teardown.length) teardown.pop()?.();
  vi.restoreAllMocks();
});

describe("Settings › Hooks", () => {
  it("is absent with the flag off (no hooks.list), and asks nothing", async () => {
    mount([]);
    await act(async () => undefined);
    expect(screen.queryByRole("region", { name: "Hooks" })).toBeNull();
    expect(listReads()).toBe(0);
  });

  it("is absent from a daemon whose protocol predates 2.130, even if it names the method", async () => {
    mount(READS, [trusted], "2.129");
    await act(async () => undefined);
    expect(screen.queryByRole("region", { name: "Hooks" })).toBeNull();
    expect(listReads()).toBe(0);
  });

  it("groups hooks by event, with scope, trust, the last outcome and its ids", async () => {
    mount();
    const region = await section();
    await within(region).findByRole("list", { name: "Hooks on tool.pre" });
    expect(within(region).getByRole("list", { name: "Hooks on run.finished" })).toBeTruthy();
    // A hook naming two events is in both groups.
    expect(within(region).getByRole("list", { name: "Hooks on step.finished" })).toBeTruthy();
    const guard = await rowOf("workflow/ci/guard");
    expect(guard.textContent).toContain("not trusted");
    expect(guard.textContent).toContain("its program changed since it was trusted");
    expect(guard.textContent).toContain("match tool=Bash|Write");
    expect(guard.textContent).toContain("No delivery yet.");
    const audit = await rowOf("daemon/audit-log", "run.finished");
    expect(audit.textContent).toContain("trusted");
    expect(audit.textContent).toMatch(/Last on run\.finished, failed, 2.attempts, exit-nonzero/);
    // The run is an ObjectId token with the whole id in its title, never the raw id.
    expect(audit.querySelector('[title="run_01JZ00000000000000000RUN01"]')).not.toBeNull();
    expect(within(audit).getAllByText(/failed/).length).toBeGreaterThan(0);
    expect(region.textContent).toMatch(/1.hook not trusted yet\./);
  });

  it("never draws a program, arguments, environment, address or output the daemon sent", async () => {
    mount(undefined, [leaky(trusted), leaky(untrusted)]);
    await rowOf("workflow/ci/guard");
    expect(document.body.innerHTML).not.toContain(CANARY);
  });

  it("re-reads on hooks.changed", async () => {
    mount();
    await rowOf("workflow/ci/guard");
    const before = listReads();
    act(() =>
      fake.notify({ kind: "notification", method: "hooks.changed", params: { subscriptionId: "sub", at: AT } }),
    );
    await waitFor(() => expect(listReads()).toBeGreaterThan(before));
  });

  it("trusts in two steps: the review first, then exactly the reviewed digests", async () => {
    mount();
    const trust = vi.fn((params: HooksTrustParams) =>
      params.reviewed
        ? {
            ok: true as const,
            result: {
              trusted: true as const,
              hookRef: params.hookRef,
              trustHash: DIGEST("c"),
              programDigest: DIGEST("b"),
              trustedAt: AT,
              asOf: AT,
            },
          }
        : { ok: true as const, result: { trusted: false as const, review: REVIEW, asOf: AT } },
    );
    fake.script({ "hooks.trust": trust });
    const row = await rowOf("workflow/ci/guard");
    fireEvent.click(within(row).getByRole("button", { name: "Review trust for guard" }));
    const review = await within(row).findByRole("group", { name: "Review trust for guard" });
    expect(trust).toHaveBeenLastCalledWith({ hookRef: "workflow/ci/guard", binding: FAKE_HOOKS_BINDING });
    // The review shows what will be pinned: digests, program path and interpreter.
    for (const text of [DIGEST("a"), "/opt/hooks/guard.sh", DIGEST("b"), "/bin/sh"])
      expect(review.textContent).toContain(text);
    // Cancel is first and takes focus: Enter twice never trusts.
    await waitFor(() => expect(document.activeElement).toBe(within(review).getByRole("button", { name: "Cancel" })));
    fireEvent.click(within(review).getByRole("button", { name: "Trust exactly this for guard" }));
    await within(row).findByText("Trusted exactly what you reviewed. It runs from its pinned copy.");
    expect(trust).toHaveBeenLastCalledWith({
      hookRef: "workflow/ci/guard",
      reviewed: { definitionDigest: DIGEST("a"), programDigest: DIGEST("b"), interpreterPath: "/bin/sh" },
      binding: FAKE_HOOKS_BINDING,
    });
  });

  it("cancels a review without trusting anything, and Esc does the same", async () => {
    mount();
    const trust = vi.fn(() => ({ ok: true as const, result: { trusted: false as const, review: REVIEW, asOf: AT } }));
    fake.script({ "hooks.trust": trust });
    const row = await rowOf("workflow/ci/guard");
    fireEvent.click(within(row).getByRole("button", { name: "Review trust for guard" }));
    const review = await within(row).findByRole("group", { name: "Review trust for guard" });
    fireEvent.click(within(review).getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(within(row).queryByRole("group", { name: "Review trust for guard" })).toBeNull());
    fireEvent.click(within(row).getByRole("button", { name: "Review trust for guard" }));
    await within(row).findByRole("group", { name: "Review trust for guard" });
    // The review shows a moment before its effect puts it on the stack; Esc before that closes nothing.
    await waitFor(() => expect(layers.top()?.name).toBe("hook-trust-review"));
    act(() => layers.top()?.close());
    await waitFor(() => expect(within(row).queryByRole("group", { name: "Review trust for guard" })).toBeNull());
    expect(trust).toHaveBeenCalledTimes(2);
    expect(trust.mock.calls.every((call) => (call as unknown[])[0] !== undefined)).toBe(true);
    expect(trust.mock.calls.some((call) => "reviewed" in ((call as unknown[])[0] as object))).toBe(false);
  });

  it("says to review again when the hook changed since the review (REVISION_STALE), and drops the review", async () => {
    mount();
    fake.script({
      "hooks.trust": (params: HooksTrustParams) =>
        params.reviewed
          ? {
              ok: false as const,
              error: {
                code: "REVISION_STALE",
                message: `${CANARY} is not what was reviewed`,
                details: { ref: params.hookRef, stale: ["programDigest"] },
              },
            }
          : { ok: true as const, result: { trusted: false as const, review: REVIEW, asOf: AT } },
    });
    const row = await rowOf("workflow/ci/guard");
    fireEvent.click(within(row).getByRole("button", { name: "Review trust for guard" }));
    const review = await within(row).findByRole("group", { name: "Review trust for guard" });
    fireEvent.click(within(review).getByRole("button", { name: "Trust exactly this for guard" }));
    await within(row).findByText("Not trusted: its program changed since you reviewed it. Review it again.");
    expect(within(row).queryByRole("group", { name: "Review trust for guard" })).toBeNull();
    expect(within(row).getByRole("button", { name: "Review trust for guard" })).toBeTruthy();
    // The daemon's own message is not shown.
    expect(document.body.innerHTML).not.toContain(CANARY);
  });

  it("confirms revoke on the row: Keep first and focused, then Confirm revoke", async () => {
    mount();
    const revoke = vi.fn(() => ({
      ok: true as const,
      result: { hookRef: "daemon/audit-log", revoked: true, asOf: AT },
    }));
    fake.script({ "hooks.revoke": revoke });
    const row = await rowOf("daemon/audit-log", "run.finished");
    const trigger = within(row).getByRole("button", { name: "Revoke audit-log" });
    trigger.focus();
    fireEvent.click(trigger);
    const ask = await within(row).findByRole("group", { name: "Revoke audit-log?" });
    const keep = within(ask).getByRole("button", { name: "Keep" });
    await waitFor(() => expect(document.activeElement).toBe(keep));
    expect(row.textContent).toContain("Every run stops using it at its next hook call.");
    // Keep sends nothing and gives focus back to Revoke.
    fireEvent.click(keep);
    await waitFor(() =>
      expect(document.activeElement).toBe(within(row).getByRole("button", { name: "Revoke audit-log" })),
    );
    expect(revoke).not.toHaveBeenCalled();
    // Esc is the same way out.
    fireEvent.click(within(row).getByRole("button", { name: "Revoke audit-log" }));
    await within(row).findByRole("group", { name: "Revoke audit-log?" });
    act(() => layers.top()?.close());
    await waitFor(() => expect(within(row).queryByRole("group", { name: "Revoke audit-log?" })).toBeNull());
    expect(revoke).not.toHaveBeenCalled();
    // Confirm sends it.
    fireEvent.click(within(row).getByRole("button", { name: "Revoke audit-log" }));
    const again = await within(row).findByRole("group", { name: "Revoke audit-log?" });
    fireEvent.click(within(again).getByRole("button", { name: "Confirm revoke of audit-log" }));
    await waitFor(() =>
      expect(revoke).toHaveBeenCalledWith({ hookRef: "daemon/audit-log", binding: FAKE_HOOKS_BINDING }),
    );
    await within(row).findByText("Revoked. It does not run from its next call on.");
  });

  it("sends the binding the row was read under, and says so when the main process refuses it as stale", async () => {
    mount();
    const revoke = vi.fn(() => ({
      ok: false as const,
      error: { code: "CONNECTION_STALE", message: CANARY },
    }));
    fake.script({
      "hooks.list": () => ({ ok: true, result: { hooks: [trusted, untrusted], asOf: AT, binding: "under-a" } }),
      "hooks.revoke": revoke,
    });
    const before = listReads();
    fireEvent.click(within(await section()).getByRole("button", { name: "Refresh" }));
    await waitFor(() => expect(listReads()).toBeGreaterThan(before));
    const row = await rowOf("daemon/audit-log", "run.finished");
    fireEvent.click(within(row).getByRole("button", { name: "Revoke audit-log" }));
    const ask = await within(row).findByRole("group", { name: "Revoke audit-log?" });
    fireEvent.click(within(ask).getByRole("button", { name: "Confirm revoke of audit-log" }));
    await waitFor(() => expect(revoke).toHaveBeenCalledWith({ hookRef: "daemon/audit-log", binding: "under-a" }));
    await within(row).findByText("Not done: the connection changed since this was shown. Reload and try again.");
    expect(document.body.innerHTML).not.toContain(CANARY);
  });

  it("moves focus to the neighbour row when a revoked hook leaves the list", async () => {
    const other: HookView = {
      ...trusted,
      hookRef: "daemon/notify",
      hookId: "notify",
      lastOutcome: undefined,
    };
    delete (other as { lastOutcome?: unknown }).lastOutcome;
    const only = (hook: HookView): HookView => ({ ...hook, events: ["run.finished"] });
    mount(undefined, [only(trusted), only(other)]);
    let hooks = [only(trusted), only(other)];
    fake.script({
      "hooks.list": () => ({ ok: true, result: { hooks, asOf: AT } }),
      "hooks.revoke": () => {
        hooks = [only(other)];
        return { ok: true as const, result: { hookRef: "daemon/audit-log", revoked: true, asOf: AT } };
      },
    });
    const row = await rowOf("daemon/audit-log");
    fireEvent.click(within(row).getByRole("button", { name: "Revoke audit-log" }));
    const ask = await within(row).findByRole("group", { name: "Revoke audit-log?" });
    const confirm = within(ask).getByRole("button", { name: "Confirm revoke of audit-log" });
    confirm.focus();
    fireEvent.click(confirm);
    await waitFor(() => expect(screen.queryByRole("button", { name: "Revoke audit-log" })).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(screen.getByRole("button", { name: "Revoke notify" })));
  });

  it("hides trust and revoke from a caller without hooks.trust, and says who can", async () => {
    mount(READS);
    const region = await section();
    await rowOf("workflow/ci/guard");
    expect(within(region).queryByRole("button", { name: /Review trust|Revoke|Retry/ })).toBeNull();
    expect(region.textContent).toContain("needs the hooks.trust permission, which only the owner holds");
  });

  it("offers only the acts this daemon's protocol has: no retry before 2.134", async () => {
    mount([...READS, ...ACTS], [trusted, untrusted], "2.132");
    const row = await rowOf("daemon/audit-log", "run.finished");
    expect(within(row).getByRole("button", { name: "Revoke audit-log" })).toBeTruthy();
    expect(within(row).queryByRole("button", { name: /Retry/ })).toBeNull();
  });

  it("says when the daemon offers no hook tests, and when it does", async () => {
    mount();
    expect((await section()).textContent).toContain("This daemon does not offer hook tests (hooks.test)");
    cleanup();
    while (teardown.length) teardown.pop()?.();
    mount([...READS, ...ACTS, "hooks.test"]);
    expect((await section()).textContent).toContain("orrery hooks test");
  });

  it("retries a failed last delivery with an attempt left", async () => {
    mount();
    const retry = vi.fn(() => ({ ok: false as const, error: { code: "REVISION_STALE", message: CANARY } }));
    fake.script({ "hooks.deliveries.retry": retry });
    const row = await rowOf("daemon/audit-log", "run.finished");
    fireEvent.click(within(row).getByRole("button", { name: "Retry the last delivery of audit-log" }));
    await waitFor(() =>
      expect(retry).toHaveBeenCalledWith({ deliveryId: "hd_01JZ0000000000000000000000", binding: FAKE_HOOKS_BINDING }),
    );
    await within(row).findByText("Not done: it changed since you looked. Review it again.");
    expect(document.body.innerHTML).not.toContain(CANARY);
  });

  it("explains a refusal for a caller whose permission was withdrawn (AUTH_FORBIDDEN)", async () => {
    mount();
    fake.script({
      "hooks.trust": () => ({ ok: false as const, error: { code: "AUTH_FORBIDDEN", message: "missing-permission" } }),
    });
    const row = await rowOf("workflow/ci/guard");
    fireEvent.click(within(row).getByRole("button", { name: "Review trust for guard" }));
    await within(row).findByText("Refused: this needs the hooks.trust permission, which only the owner holds.");
  });
});
