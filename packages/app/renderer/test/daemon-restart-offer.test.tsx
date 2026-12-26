// @vitest-environment happy-dom
/** "Restart daemon now" (#1368): the renderer only shows main's state, and asks with the work it was shown. */
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import type { ConfigGenerationStatus } from "@orrery/protocol";
import { DaemonRestartOffer } from "../src/config/daemon-restart-offer.js";
import { harness, installBridge } from "./harness.js";
import type { DaemonRestartState } from "../../src/daemon-restart-contract.js";
afterEach(cleanup);

const waiting: ConfigGenerationStatus = {
  savedRevision: "r2",
  activeGeneration: "g1",
  activeRevision: "r1",
  state: "restart-required",
  restartRequired: ["agents"],
};
const active: ConfigGenerationStatus = {
  ...waiting,
  activeGeneration: "g2",
  activeRevision: "r2",
  state: "active",
  restartRequired: [],
};

function mount(
  initial: DaemonRestartState,
  generation: ConfigGenerationStatus | null = waiting,
  result: DaemonRestartState = { phase: "restarting", message: "Checking for running work" },
) {
  const fake = installBridge({ platform: "linux" });
  const h = harness("linux");
  let push!: (state: DaemonRestartState) => void;
  const restart = vi.fn((_confirmation?: string) => Promise.resolve({ ok: true as const, result }));
  const ready: DaemonRestartState = { phase: "ready" };
  const dismiss = vi.fn(() => Promise.resolve({ ok: true as const, result: ready }));
  fake.bridge.daemonRestart = {
    read: () => initial,
    restart,
    dismiss,
    subscribe: (listener) => {
      push = listener;
      return () => undefined;
    },
  };
  const view = render(
    <h.Providers>
      <DaemonRestartOffer generation={generation ?? undefined} />
    </h.Providers>,
  );
  return { restart, dismiss, push: (s: DaemonRestartState) => act(() => push(s)), view, h };
}

it("shows nothing while no applied change waits for a restart", () => {
  expect(mount({ phase: "ready" }, active).view.container.textContent).toBe("");
  cleanup();
  expect(mount({ phase: "ready" }, null).view.container.textContent).toBe("");
  cleanup();
  expect(mount({ phase: "unavailable" }).view.container.textContent).toBe("");
});

it("offers Restart daemon now for an applied agent change and asks main with nothing confirmed", async () => {
  const { restart } = mount({ phase: "ready" });
  expect(screen.getByText(/settings that load when the daemon starts \(agents\)/)).toBeTruthy();
  await act(async () => {
    fireEvent.click(screen.getByRole("button", { name: "Restart daemon now" }));
  });
  expect(restart).toHaveBeenCalledExactlyOnceWith(undefined);
  expect(screen.getByRole("button", { name: "Restarting daemon" }).getAttribute("aria-disabled")).toBe("true");
});

it("names the running work and restarts only by sending back main's confirmation token", async () => {
  const work = Array.from({ length: 12 }, (_, i) => ({ id: `run-${i}`, kind: "run" as const, label: `Run ${i}` }));
  const { restart, dismiss, push } = mount({ phase: "ready" });
  push({
    phase: "confirm",
    work: [{ id: "ask-1", kind: "ask", label: "Release: Allow npm test?", live: true }, ...work],
    confirmation: "token-1",
  });
  const group = screen.getByRole("group", { name: "Confirm daemon restart" });
  expect(group.textContent).toMatch(/13\sitems are in progress/);
  expect(group.textContent).toMatch(/Ask \(cancelled by the restart\): Release: Allow npm test\?/);
  expect(group.textContent).toMatch(/Run: Run 0/);
  expect(group.textContent).toMatch(/and 3\smore items/);
  expect(screen.queryByRole("button", { name: "Restart daemon now" })).toBeNull();
  await act(async () => {
    fireEvent.click(screen.getByRole("button", { name: "Restart anyway" }));
  });
  expect(restart).toHaveBeenCalledExactlyOnceWith("token-1");
  push({ phase: "confirm", work: [work[0]!] });
  await act(async () => {
    fireEvent.click(screen.getByRole("button", { name: "Keep running" }));
  });
  expect(dismiss).toHaveBeenCalledOnce();
  expect(restart).toHaveBeenCalledOnce();
});

it("says that a server keeps taking work until its daemon stops, before and in the confirmation", () => {
  const { push } = mount({ phase: "ready", admitting: true });
  expect(screen.getByText(/keeps taking new work until its daemon stops/)).toBeTruthy();
  push({ phase: "confirm", work: [{ id: "r", kind: "run", label: "R" }], confirmation: "t", admitting: true });
  const group = screen.getByRole("group", { name: "Confirm daemon restart" });
  expect(group.textContent).toMatch(/work that starts in the meantime is interrupted too/);
});

it("says the daemon reconnected and whether the change is active", () => {
  mount({ phase: "restarted", message: "Daemon restarted and reconnected." }, active);
  expect(screen.getByText("Daemon restarted and reconnected.")).toBeTruthy();
  expect(screen.getByText("The applied configuration is active.")).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Restart daemon now" })).toBeNull();
  expect(screen.getByRole("button", { name: "Dismiss" })).toBeTruthy();
});

it("says what to run for a daemon the app did not start, with no button", () => {
  mount({ phase: "external", command: "Orrery did not start this daemon. Where it runs, stop `orrery serve`." });
  expect(screen.getByText(/Orrery did not start this daemon/)).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Restart daemon now" })).toBeNull();
});

it("shows a daemon that did not come back without offering another restart", () => {
  mount({ phase: "error", held: true, message: "The daemon stopped but did not come back. Quit and reopen Orrery." });
  expect(screen.getByRole("alert").textContent).toMatch(/did not come back/);
  expect(screen.queryByRole("button", { name: "Restart daemon now" })).toBeNull();
  expect(screen.queryByRole("button", { name: "Dismiss" })).toBeNull();
  cleanup();
  mount({ phase: "error", message: "The daemon was busy and was not restarted." });
  expect(screen.getByRole("button", { name: "Restart daemon now" })).toBeTruthy();
});
