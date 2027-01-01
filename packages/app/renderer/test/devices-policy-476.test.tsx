// @vitest-environment happy-dom
/**
 * Settings › Devices, commands from a phone (#476, protocol 2.124): each active device says its
 * mode and whether it registered a confirmation key, and the owner allows commands or makes it
 * read-only again with `devices.setMode` (protocol 2.171). A phone without a confirmation key
 * cannot be allowed commands and the disabled button says why; a refusal is put in plain words, on
 * the row and in the live region. A daemon that lists `devices.setPolicy` but not `devices.setMode`
 * gets a disabled button saying it needs an update, and is sent nothing; one that lists neither
 * gets no button.
 */
import { afterEach, describe, expect, it } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import {
  DEVICES_LIST_METHOD,
  DEVICES_SET_MODE_METHOD,
  DEVICES_SET_POLICY_METHOD,
  DevicesListResultSchema,
  type DevicesSetModeParams,
  type DevicesSetModeResult,
  type DeviceView,
} from "@orrery/protocol";
import type { BridgeResult } from "../../src/bridge.js";
import { DevicesSection } from "../src/devices/devices-section.js";
import {
  COMMANDS_CONSEQUENCE,
  DAEMON_NEEDS_UPDATE,
  NO_CONFIRM_KEY,
  commandsLine,
  policyRefusal,
} from "../src/devices/devices-model.js";
import { AS_OF, HELLO } from "./fixtures.js";
import { harness, installBridge } from "./harness.js";

const FINGERPRINT = `sha256:${"ab".repeat(32)}`;
const CONFIRM = `sha256:${"cd".repeat(32)}`;

const device = (over: Partial<DeviceView> = {}): DeviceView => ({
  enrollmentId: "enr_phone_0001",
  principal: "casey",
  credentialId: "cred_0001",
  label: "Casey's phone",
  platform: "ios",
  appVersion: "1.2.0",
  deviceKeyFingerprint: FINGERPRINT,
  confirmKeyFingerprint: CONFIRM,
  scope: { workflows: "*", runs: "all" },
  policy: { mode: "read-only", artifactBodies: "allowlisted" },
  policyRevision: "r1",
  state: "active",
  createdAt: "2026-12-01T10:00:00.000Z",
  lastSeenAt: "2026-12-09T10:00:00.000Z",
  expiresAt: "2026-12-31T10:00:00.000Z",
  ...over,
});

describe("#476 devices policy model", () => {
  it("says the mode and whether the phone has a confirmation key", () => {
    expect(commandsLine(device())).toBe("Read-only. The phone registered a confirmation key (Face ID or passcode).");
    expect(commandsLine(device({ confirmKeyFingerprint: undefined }))).toBe(
      "Read-only. The phone registered no confirmation key when it paired.",
    );
    expect(commandsLine(device({ policy: { mode: "commands" } }))).toBe(
      "Commands allowed, each confirmed on the iPhone with Face ID or passcode.",
    );
    expect(commandsLine(device({ policy: { mode: "commands" }, confirmKeyFingerprint: undefined }))).toContain(
      "the daemon refuses its commands",
    );
  });

  it("says a command is confirmed with Face ID or passcode, not Face ID alone", () => {
    expect(COMMANDS_CONSEQUENCE).toContain("Face ID or passcode");
    expect(commandsLine(device())).toContain("Face ID or passcode");
  });

  it("puts each refusal in plain words", () => {
    expect(policyRefusal({ code: "NOT_SUPPORTED", message: "x", details: { reason: "no-confirm-key" } })).toContain(
      NO_CONFIRM_KEY,
    );
    expect(policyRefusal({ code: "NOT_SUPPORTED", message: "this daemon serves no mobile commands" })).toBe(
      "This daemon does not take commands from phones, so the phone stays read-only.",
    );
    expect(policyRefusal({ code: "DEVICE_NOT_FOUND", message: "no device" })).toContain("no longer paired");
    expect(policyRefusal({ code: "AUTH_FORBIDDEN", message: "forbidden" })).toContain("devices.manage");
    expect(policyRefusal({ code: "INTERNAL", message: "the registry is locked" })).toBe(
      "The change was not made: the registry is locked",
    );
  });
});

describe("#476 devices section: commands", () => {
  const restores: (() => void)[] = [];
  afterEach(() => {
    cleanup();
    for (const restore of restores.splice(0)) restore();
  });

  function show(
    devices: DeviceView[],
    options: {
      methods?: string[];
      /** The artifact-body grant the daemon holds now, when it differs from the listed one. */
      held?: "none" | "allowlisted";
      setMode?: (params: DevicesSetModeParams) => Promise<BridgeResult<DevicesSetModeResult>>;
    } = {},
  ) {
    const fake = installBridge({
      connection: {
        state: "live",
        since: AS_OF,
        orreryVersion: HELLO.orreryVersion,
        capabilities: HELLO.capabilities,
        methods: options.methods ?? [
          ...(HELLO.methods ?? []),
          DEVICES_LIST_METHOD,
          DEVICES_SET_POLICY_METHOD,
          DEVICES_SET_MODE_METHOD,
        ],
        authority: 1,
      },
      daemonTarget: true,
    });
    restores.push(fake.install());
    const calls: DevicesSetModeParams[] = [];
    /** Every `devices.setPolicy` the section sent: it never should. */
    const policyCalls: unknown[] = [];
    const list = DevicesListResultSchema.parse({ devices, pairings: [], asOf: AS_OF });
    (fake.bridge as { devices?: unknown }).devices = {
      list: async () => ({ ok: true, result: list }),
      pairBegin: async () => ({ ok: false, error: { code: "INTERNAL", message: "unused" } }),
      pairConfirm: async () => ({ ok: false, error: { code: "INTERNAL", message: "unused" } }),
      rename: async () => ({ ok: false, error: { code: "INTERNAL", message: "unused" } }),
      revoke: async () => ({ ok: false, error: { code: "INTERNAL", message: "unused" } }),
      setPolicy: async (params: unknown) => {
        policyCalls.push(params);
        return { ok: false, error: { code: "INTERNAL", message: "unused" } };
      },
      setMode: async (params: DevicesSetModeParams) => {
        calls.push(params);
        if (options.setMode) return options.setMode(params);
        // As the daemon does: setMode keeps the grant the daemon holds, which the owner may have
        // changed since this list was drawn.
        const current = devices.find((d) => d.enrollmentId === params.enrollmentId)!;
        const held = options.held ?? current.policy.artifactBodies;
        const policy = { mode: params.mode, artifactBodies: held ?? "none" };
        return { ok: true, result: { device: { ...current, policy, policyRevision: "r2" } } };
      },
    };
    const said: string[] = [];
    const h = harness();
    restores.push(h.announcements.subscribe((sentence) => said.push(sentence)));
    restores.push(h.dispose);
    render(
      <h.Providers>
        <DevicesSection />
      </h.Providers>,
    );
    return { calls, policyCalls, said };
  }

  const allow = () => screen.getByRole("button", { name: "Allow commands from Casey's phone" });
  const makeReadOnly = () => screen.getByRole("button", { name: "Make Casey's phone read-only" });

  it("sends the mode alone, then makes the phone read-only again with focus kept", async () => {
    const { calls, said } = show([device()]);
    await waitFor(() => expect(screen.getByText("Casey's phone")).toBeTruthy());
    expect(screen.getByText("Read-only. The phone registered a confirmation key (Face ID or passcode).")).toBeTruthy();
    expect(screen.getByText(COMMANDS_CONSEQUENCE)).toBeTruthy();
    const button = allow();
    // The consequence is what the control is described by.
    expect(document.getElementById(button.getAttribute("aria-describedby")!)?.textContent).toBe(COMMANDS_CONSEQUENCE);
    expect(button.getAttribute("aria-disabled")).toBeNull();

    button.focus();
    await act(async () => fireEvent.click(button));
    // The mode alone: never the row's artifact-body grant, which may be stale.
    expect(calls).toEqual([{ enrollmentId: "enr_phone_0001", mode: "commands" }]);
    await waitFor(() =>
      expect(screen.getByText("Commands allowed, each confirmed on the iPhone with Face ID or passcode.")).toBeTruthy(),
    );
    expect(screen.getByText("Reads and sends commands: every run in every workflow.")).toBeTruthy();
    expect(said).toContain(
      "Casey's phone can now cancel runs and answer continue-or-stop gates. Other gates stay on the desktop.",
    );
    // The same control, now the way back, still holds focus.
    expect(document.activeElement).toBe(makeReadOnly());

    await act(async () => fireEvent.click(makeReadOnly()));
    expect(calls[1]).toEqual({ enrollmentId: "enr_phone_0001", mode: "read-only" });
    await waitFor(() => expect(allow()).toBeTruthy());
    expect(said).toContain("Casey's phone is read-only now.");
  });

  it("cannot restore artifact bodies withdrawn after the list was drawn", async () => {
    // The row still says `allowlisted`; another client has since withdrawn it on the daemon.
    const { calls, policyCalls } = show([device({ policy: { mode: "commands", artifactBodies: "allowlisted" } })], {
      held: "none",
    });
    await waitFor(() => expect(makeReadOnly()).toBeTruthy());
    await act(async () => fireEvent.click(makeReadOnly()));
    expect(calls).toEqual([{ enrollmentId: "enr_phone_0001", mode: "read-only" }]);
    expect(JSON.stringify(calls)).not.toContain("artifactBodies");
    expect(policyCalls).toEqual([]);
    await waitFor(() => expect(allow()).toBeTruthy());
  });

  it("shows the change in flight and sends nothing twice", async () => {
    let finish: (result: BridgeResult<DevicesSetModeResult>) => void = () => {};
    const { calls } = show([device()], {
      setMode: () =>
        new Promise((resolve) => {
          finish = resolve;
        }),
    });
    await waitFor(() => expect(allow()).toBeTruthy());
    await act(async () => fireEvent.click(allow()));
    expect(allow().textContent).toBe("Allowing commands");
    expect(allow().getAttribute("aria-disabled")).toBe("true");
    await act(async () => fireEvent.click(allow()));
    expect(calls).toHaveLength(1);
    await act(async () =>
      finish({ ok: true, result: { device: device({ policy: { mode: "commands" }, policyRevision: "r2" }) } }),
    );
    expect(makeReadOnly().textContent).toBe("Make read-only");
  });

  it("says making read-only is in flight too", async () => {
    let finish: (result: BridgeResult<DevicesSetModeResult>) => void = () => {};
    show([device({ policy: { mode: "commands" } })], {
      setMode: () =>
        new Promise((resolve) => {
          finish = resolve;
        }),
    });
    await waitFor(() => expect(makeReadOnly()).toBeTruthy());
    await act(async () => fireEvent.click(makeReadOnly()));
    expect(makeReadOnly().textContent).toBe("Making read-only");
    await act(async () => finish({ ok: true, result: { device: device() } }));
    expect(allow().textContent).toBe("Allow commands");
  });

  it("disables Allow commands with its reason on a phone that registered no confirmation key", async () => {
    const { calls } = show([device({ confirmKeyFingerprint: undefined })]);
    await waitFor(() => expect(allow()).toBeTruthy());
    expect(screen.getByText("Read-only. The phone registered no confirmation key when it paired.")).toBeTruthy();
    const button = allow();
    expect(button.getAttribute("aria-disabled")).toBe("true");
    expect(button.getAttribute("title")).toBe(NO_CONFIRM_KEY);
    expect(document.getElementById(button.getAttribute("aria-describedby")!)?.textContent).toBe(NO_CONFIRM_KEY);
    expect(screen.queryByText(COMMANDS_CONSEQUENCE)).toBeNull();
    await act(async () => fireEvent.click(button));
    expect(calls).toEqual([]);
  });

  it("still lets a phone without a key be made read-only", async () => {
    const { calls } = show([device({ confirmKeyFingerprint: undefined, policy: { mode: "commands" } })]);
    await waitFor(() => expect(makeReadOnly()).toBeTruthy());
    expect(makeReadOnly().getAttribute("aria-disabled")).toBeNull();
    await act(async () => fireEvent.click(makeReadOnly()));
    expect(calls.map((c) => c.mode)).toEqual(["read-only"]);
  });

  it("explains a refusal on the row and in the live region, and keeps the mode", async () => {
    const { said } = show([device()], {
      setMode: async () => ({
        ok: false,
        error: { code: "NOT_SUPPORTED", message: "this daemon serves no mobile commands; the policy stays read-only" },
      }),
    });
    await waitFor(() => expect(allow()).toBeTruthy());
    await act(async () => fireEvent.click(allow()));
    const words = "This daemon does not take commands from phones, so the phone stays read-only.";
    expect(screen.getByText(words)).toBeTruthy();
    expect(said).toContain(`Casey's phone was not changed. ${words}`);
    expect(screen.getByText("Read-only. The phone registered a confirmation key (Face ID or passcode).")).toBeTruthy();
    expect(allow().textContent).toBe("Allow commands");
  });

  it("on a daemon from before 2.171: disables the switch saying it needs an update, and sends nothing", async () => {
    // A legacy daemon lists devices.setPolicy, whose omission withdraws the grant, and no devices.setMode.
    const { calls, policyCalls } = show(
      [device(), device({ enrollmentId: "enr_phone_0002", label: "Work phone", policy: { mode: "commands" } })],
      {
        methods: [...(HELLO.methods ?? []), DEVICES_LIST_METHOD, DEVICES_SET_POLICY_METHOD],
      },
    );
    await waitFor(() => expect(allow()).toBeTruthy());
    for (const button of [allow(), screen.getByRole("button", { name: "Make Work phone read-only" })]) {
      expect(button.getAttribute("aria-disabled")).toBe("true");
      expect(button.getAttribute("title")).toBe(DAEMON_NEEDS_UPDATE);
      expect(document.getElementById(button.getAttribute("aria-describedby")!)?.textContent).toBe(DAEMON_NEEDS_UPDATE);
      await act(async () => fireEvent.click(button));
    }
    expect(screen.queryByText(COMMANDS_CONSEQUENCE)).toBeNull();
    expect(calls).toEqual([]);
    expect(policyCalls).toEqual([]);
  });

  it("offers no switch when the daemon lists neither method, nor on a device that is not active", async () => {
    show(
      [
        device(),
        device({ enrollmentId: "enr_phone_0002", label: "Old phone", state: "expired" }),
        device({ enrollmentId: "enr_phone_0003", label: "Lost phone", state: "revoked", revokedAt: AS_OF }),
      ],
      { methods: [...(HELLO.methods ?? []), DEVICES_LIST_METHOD] },
    );
    await waitFor(() => expect(screen.getByText("Casey's phone")).toBeTruthy());
    expect(screen.queryByRole("button", { name: /Allow commands|read-only/ })).toBeNull();
    expect(screen.queryByText(COMMANDS_CONSEQUENCE)).toBeNull();
    // The mode is still said for a device that is not revoked.
    expect(
      screen.getAllByText("Read-only. The phone registered a confirmation key (Face ID or passcode)."),
    ).toHaveLength(2);
  });

  it("offers no switch on an expired device even where the daemon lists it", async () => {
    show([device({ state: "expired" })]);
    await waitFor(() => expect(screen.getByText("expired")).toBeTruthy());
    expect(screen.queryByRole("button", { name: /Allow commands/ })).toBeNull();
  });
});
