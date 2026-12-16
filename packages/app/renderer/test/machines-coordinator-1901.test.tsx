// @vitest-environment happy-dom
/**
 * A watched machine's waiting coordinator on Machines (#1901; incubating flag `coordinator`): the
 * line says what waits, in words beside a chip; its one control focuses the machine through the
 * same `daemonConnection.connect` path as the head's Focus; the focused machine, a machine whose
 * coordinator is not known (absent: no methods, or the read failed) and one known to have nothing
 * waiting show no line; one whose read stopped with threads unread and nothing found so far says
 * the check was incomplete, with Focus to check, never silence. Nothing on it can decide or write.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import type {
  DaemonConnectionBridge,
  FleetBridge,
  FleetCoordinator,
  FleetMachine,
  FleetSnapshot,
} from "../../src/daemon-connection.js";
import { MachinesSurface } from "../src/machines/machines-surface.js";
import {
  COORDINATOR_INCOMPLETE,
  coordinatorIncomplete,
  coordinatorWaitingText,
} from "../src/machines/machine-model.js";
import { harness, installBridge, type Harness } from "./harness.js";

const NOW = "2026-12-12T12:00:00.000Z";
/** Keep the no-break spaces `counted` puts between a number and its noun. */
const exact = (text: string): string => text;

const work = (coordinator?: FleetCoordinator): NonNullable<FleetMachine["work"]> => ({
  runs: [],
  activeTotal: 0,
  inputs: [],
  waiting: 0,
  asOf: NOW,
  ...(coordinator ? { coordinator } : {}),
});

const machine = (over: Partial<FleetMachine> & Pick<FleetMachine, "key" | "name">): FleetMachine => ({
  detail: "ssh host",
  focused: false,
  watched: true,
  state: "live",
  ...over,
});

const WAITING: FleetCoordinator = { threads: 1, actions: 2, partial: false };

const SNAPSHOT: FleetSnapshot = {
  machines: [
    machine({
      key: "bundled",
      name: "This computer",
      focused: true,
      watched: false,
      work: work({ threads: 1, actions: 1, partial: false }),
    }),
    machine({ key: "profile:alpha", name: "Alpha", request: { profile: "alpha" }, work: work(WAITING) }),
    machine({ key: "profile:beta", name: "Beta", request: { profile: "beta" }, work: work() }),
    machine({
      key: "profile:gamma",
      name: "Gamma",
      request: { profile: "gamma" },
      work: work({ threads: 0, actions: 0, partial: false }),
    }),
    // Watched but not focusable from here: the line shows, without a control.
    machine({ key: "profile:delta", name: "Delta", work: work({ threads: 2, actions: 3, partial: true }) }),
    // Read up to the page bound with threads left and nothing waiting so far: not a known zero.
    machine({
      key: "profile:epsilon",
      name: "Epsilon",
      request: { profile: "epsilon" },
      work: work({ threads: 0, actions: 0, partial: true }),
    }),
    machine({ key: "profile:zeta", name: "Zeta", work: work({ threads: 0, actions: 0, partial: true }) }),
  ],
};

let h: Harness;
let connection: DaemonConnectionBridge;
const teardown: (() => void)[] = [];

beforeEach(() => {
  const fake = installBridge();
  teardown.push(fake.install());
  const fleet: FleetBridge = {
    read: () => SNAPSHOT,
    subscribe: () => () => {},
    watch: vi.fn(async () => ({ ok: true as const, value: null })),
  };
  connection = {
    read: () => ({ epoch: 1, url: "http://127.0.0.1:1", source: "bundled", environmentOverride: false }),
    subscribe: () => () => {},
    show: vi.fn(),
    onShow: () => () => {},
    cancel: vi.fn(),
    activate: vi.fn(),
    connect: vi.fn(async () => ({ ok: true as const })),
    fleet,
  };
  (window.orrery as { daemonConnection?: DaemonConnectionBridge }).daemonConnection = connection;
  h = harness();
});
afterEach(() => {
  cleanup();
  h.dispose();
  while (teardown.length) teardown.pop()?.();
});

const section = (name: string) => screen.getByRole("region", { name: new RegExp(`^${name}`) });

function renderSurface(): void {
  render(
    <h.Providers>
      <MachinesSurface onOpenRun={vi.fn()} onOpenInput={vi.fn()} />
    </h.Providers>,
  );
}

describe("a watched machine's waiting coordinator (#1901)", () => {
  it("says what waits, in words, on a watched machine only", () => {
    renderSurface();
    const alpha = section("Alpha");
    expect(within(alpha).getByText("Coordinator waiting")).toBeTruthy();
    expect(within(alpha).getByText("2\u00a0actions waiting in 1\u00a0thread", { normalizer: exact })).toBeTruthy();
    expect(within(alpha).getByText("coordinator")).toBeTruthy();
    // The focused machine's coordinator is the panel's: no line here.
    expect(within(section("This computer")).queryByText("Coordinator waiting")).toBeNull();
    // Not known, and nothing waiting: no line either.
    expect(within(section("Beta")).queryByText("Coordinator waiting")).toBeNull();
    expect(within(section("Gamma")).queryByText("Coordinator waiting")).toBeNull();
  });

  it("focuses the machine through the connection path, and offers nothing that decides", async () => {
    renderSurface();
    const alpha = section("Alpha");
    expect(within(alpha).queryByRole("button", { name: /approve|deny/i })).toBeNull();
    await act(async () => {
      fireEvent.click(within(alpha).getByRole("button", { name: "Focus Alpha to decide" }));
    });
    expect(connection.connect).toHaveBeenCalledWith({ profile: "alpha" });
  });

  it("keeps Focus to decide waiting while another machine focuses", async () => {
    let finish: (() => void) | undefined;
    connection.connect = vi.fn(
      () =>
        new Promise<{ ok: true }>((resolve) => {
          finish = () => resolve({ ok: true });
        }),
    );
    renderSurface();
    act(() => {
      fireEvent.click(within(section("Alpha")).getByRole("button", { name: "Focus Alpha to decide" }));
    });
    const button = within(section("Alpha")).getByRole("button", { name: "Focus Alpha to decide" });
    expect(button.textContent).toBe("Focusing…");
    expect(button.getAttribute("aria-disabled") ?? button.getAttribute("disabled")).not.toBeNull();
    await act(async () => finish?.());
  });

  it("draws a machine that cannot be focused from here without a control", () => {
    renderSurface();
    const delta = section("Delta");
    expect(
      within(delta).getByText("At least 3\u00a0actions waiting in 2\u00a0threads", { normalizer: exact }),
    ).toBeTruthy();
    expect(within(delta).queryByRole("button", { name: /to decide/ })).toBeNull();
  });

  it("says a partial read with nothing found so far was incomplete, with Focus to check", async () => {
    renderSurface();
    const epsilon = section("Epsilon");
    expect(within(epsilon).getByText("Coordinator not fully checked")).toBeTruthy();
    expect(within(epsilon).getByText(COORDINATOR_INCOMPLETE)).toBeTruthy();
    expect(within(epsilon).queryByText("Coordinator waiting")).toBeNull();
    expect(within(epsilon).queryByRole("button", { name: /to decide/ })).toBeNull();
    await act(async () => {
      fireEvent.click(within(epsilon).getByRole("button", { name: "Focus Epsilon to check" }));
    });
    expect(connection.connect).toHaveBeenCalledWith({ profile: "epsilon" });
    // Not focusable from here: the words without a control.
    const zeta = section("Zeta");
    expect(within(zeta).getByText(COORDINATOR_INCOMPLETE)).toBeTruthy();
    expect(within(zeta).queryByRole("button", { name: /Focus/ })).toBeNull();
  });

  it("words the counts honestly, keeping unknown, known empty and partial zero apart", () => {
    // Unknown (no method, or a denied or failed read) and known empty: no line.
    expect(coordinatorWaitingText(undefined)).toBeUndefined();
    expect(coordinatorWaitingText({ threads: 0, actions: 0, partial: false })).toBeUndefined();
    // Partial zero: the check was incomplete. Partial non-zero: at least.
    expect(coordinatorWaitingText({ threads: 0, actions: 0, partial: true })).toBe(COORDINATOR_INCOMPLETE);
    expect(coordinatorWaitingText({ threads: 1, actions: 2, partial: true })).toBe(
      "At least 2\u00a0actions waiting in 1\u00a0thread",
    );
    expect(coordinatorIncomplete(undefined)).toBe(false);
    expect(coordinatorIncomplete({ threads: 0, actions: 0, partial: false })).toBe(false);
    expect(coordinatorIncomplete({ threads: 1, actions: 2, partial: true })).toBe(false);
    expect(coordinatorIncomplete({ threads: 0, actions: 0, partial: true })).toBe(true);
    expect(coordinatorWaitingText({ threads: 1, actions: 1, partial: false })).toBe(
      "1\u00a0action waiting in 1\u00a0thread",
    );
  });
});
