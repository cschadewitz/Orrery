// @vitest-environment happy-dom
/**
 * Settings › Devices (#472): the model's address, scope and QR arithmetic, and the section over
 * a fake `devices.*` bridge. Offered only by a daemon that lists `devices.list`; a credential
 * without `devices.manage` is told why; pairing shows a QR code without ever printing the
 * token, then the claimed code, and confirms with it; revoking asks on its own row.
 */
import { afterEach, describe, expect, it } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import {
  DEVICES_LIST_METHOD,
  DevicesListResultSchema,
  type DevicesListResult,
  type DevicesPairBeginParams,
  type DeviceView,
} from "@orrery/protocol";
import type { BridgeResult } from "../../src/bridge.js";
import { DevicesSection } from "../src/devices/devices-section.js";
import {
  QUIET_ZONE,
  endpointProblem,
  groupedCode,
  qrModules,
  scopeSummary,
  suggestedEndpoint,
} from "../src/devices/devices-model.js";
import { AS_OF, HELLO } from "./fixtures.js";
import { harness, installBridge } from "./harness.js";

const FINGERPRINT = `sha256:${"ab".repeat(32)}`;
const TOKEN = "pairing-token-that-must-never-be-printed";

const device = (over: Partial<DeviceView> = {}): DeviceView => ({
  enrollmentId: "enr_phone_0001",
  principal: "casey",
  credentialId: "cred_0001",
  label: "Casey's phone",
  platform: "ios",
  appVersion: "1.0.0",
  deviceKeyFingerprint: FINGERPRINT,
  scope: { workflows: "*", runs: "all" },
  policy: { mode: "read-only" },
  policyRevision: "r1",
  state: "active",
  createdAt: "2026-12-01T10:00:00.000Z",
  lastSeenAt: "2026-12-09T10:00:00.000Z",
  expiresAt: "2026-12-31T10:00:00.000Z",
  ...over,
});

const listOf = (over: Partial<DevicesListResult> = {}): DevicesListResult =>
  DevicesListResultSchema.parse({ devices: [], pairings: [], asOf: AS_OF, ...over });

describe("#472 devices model", () => {
  const target = (url: string, profile?: boolean) => ({
    epoch: 1,
    url,
    source: "saved" as const,
    environmentOverride: false,
    ...(profile ? { profile: { id: "p", name: "p", destination: "host" } } : {}),
  });

  it("offers the connected daemon's https origin, and nothing for loopback or a tunnel", () => {
    expect(suggestedEndpoint(target("https://box.tail1234.ts.net/"))).toBe("https://box.tail1234.ts.net");
    expect(suggestedEndpoint(target("https://box.tail1234.ts.net:8443/rpc"))).toBe("https://box.tail1234.ts.net:8443");
    expect(suggestedEndpoint(target("http://127.0.0.1:6722"))).toBe("");
    expect(suggestedEndpoint(target("https://127.0.0.1:41000", true))).toBe("");
    expect(suggestedEndpoint(undefined)).toBe("");
  });

  it("takes an https origin only", () => {
    expect(endpointProblem("https://box.tail1234.ts.net")).toBeUndefined();
    expect(endpointProblem("https://box.tail1234.ts.net:8443")).toBeUndefined();
    expect(endpointProblem("")).toContain("Enter the address");
    expect(endpointProblem("box.tail1234.ts.net")).toContain("https://");
    expect(endpointProblem("http://box.tail1234.ts.net")).toContain("HTTPS only");
    expect(endpointProblem("http://127.0.0.1:6722")).toContain("HTTPS only");
    expect(endpointProblem("https://box.tail1234.ts.net/")).toContain("no path");
    expect(endpointProblem("https://box.tail1234.ts.net/rpc")).toContain("no path");
  });

  it("says what a device may see in one sentence", () => {
    expect(scopeSummary({ workflows: "*", runs: "all" }, { mode: "read-only" })).toBe(
      "Reads only: every run in every workflow.",
    );
    expect(scopeSummary({ workflows: ["a", "b"], runs: "owned" }, { mode: "read-only" })).toBe(
      "Reads only: only the runs its person started in 2 workflows.",
    );
  });

  it("groups the code in two threes", () => {
    expect(groupedCode("042917")).toBe("042 917");
  });

  it("draws a whole QR code: a valid version's edge plus the quiet zone, finder patterns in place", () => {
    const payload = JSON.stringify({
      v: 1,
      endpoint: "https://box.tail1234.ts.net",
      workspaceId: "00000000-0000-4000-8000-000000000000",
      pairingId: "pair_0123456789abcdef",
      pairingToken: TOKEN,
      expiresAt: "2026-12-10T10:10:00.000Z",
    });
    const code = qrModules(payload);
    const modules = code.size - QUIET_ZONE * 2;
    expect((modules - 17) % 4).toBe(0);
    expect(modules).toBeGreaterThanOrEqual(21);
    // The top-left finder's corner module is dark; the quiet zone is not drawn.
    expect(code.path.startsWith(`M${QUIET_ZONE} ${QUIET_ZONE}h1v1h-1z`)).toBe(true);
    expect(code.path).not.toContain("M0 ");
    // The same payload always draws the same code.
    expect(qrModules(payload)).toEqual(code);
  });
});

describe("#472 devices section", () => {
  const restores: (() => void)[] = [];
  afterEach(() => {
    cleanup();
    for (const restore of restores.splice(0)) restore();
  });

  interface Calls {
    begin: DevicesPairBeginParams[];
    confirm: { pairingId: string; code: string }[];
    revoke: string[];
    rename: { enrollmentId: string; label: string }[];
  }

  function show(
    options: { methods?: string[]; list?: () => BridgeResult<DevicesListResult>; initial?: DevicesListResult } = {},
  ) {
    const fake = installBridge({
      connection: {
        state: "live",
        since: AS_OF,
        orreryVersion: HELLO.orreryVersion,
        capabilities: HELLO.capabilities,
        methods: options.methods ?? [...(HELLO.methods ?? []), DEVICES_LIST_METHOD],
      },
      daemonTarget: true,
    });
    restores.push(fake.install());
    const calls: Calls = { begin: [], confirm: [], revoke: [], rename: [] };
    const state = { list: options.initial ?? listOf() };
    (fake.bridge as { devices?: unknown }).devices = {
      list: async () => options.list?.() ?? { ok: true, result: state.list },
      pairBegin: async (params: DevicesPairBeginParams) => {
        calls.begin.push(params);
        return {
          ok: true,
          result: {
            pairingId: "pair_0123456789abcdef",
            enrollmentId: "enr_0123456789abcdef",
            expiresAt: "2026-12-10T10:10:00.000Z",
            payload: {
              v: 1,
              endpoint: params.endpoint,
              workspaceId: "workspace",
              pairingId: "pair_0123456789abcdef",
              pairingToken: TOKEN,
              expiresAt: "2026-12-10T10:10:00.000Z",
            },
          },
        };
      },
      pairConfirm: async (params: { pairingId: string; code: string }) => {
        calls.confirm.push(params);
        return { ok: true, result: { ...params, enrollmentId: "enr_0123456789abcdef", state: "confirmed" } };
      },
      rename: async (params: { enrollmentId: string; label: string }) => {
        calls.rename.push(params);
        return { ok: true, result: { device: device({ label: params.label }) } };
      },
      revoke: async ({ enrollmentId }: { enrollmentId: string }) => {
        calls.revoke.push(enrollmentId);
        return { ok: true, result: { enrollmentId, kind: "device", revoked: true } };
      },
    };
    const { Providers } = harness();
    render(
      <Providers>
        <DevicesSection />
      </Providers>,
    );
    return { calls, state };
  }

  it("is not offered by a daemon that does not list devices.list", () => {
    show({ methods: [...(HELLO.methods ?? [])] });
    expect(screen.queryByRole("region", { name: "Devices" })).toBeNull();
    expect(screen.queryByText("Pair a phone")).toBeNull();
  });

  it("explains a credential without devices.manage instead of offering pairing", async () => {
    show({ list: () => ({ ok: false, error: { code: "AUTH_FORBIDDEN", message: "forbidden" } }) });
    await waitFor(() => expect(screen.getByText(/only the owner credential holds/)).toBeTruthy());
    expect(screen.queryByText("Pair a phone")).toBeNull();
  });

  it("pairs: QR code without the token in text, then the claimed code, confirmed with that code", async () => {
    const { calls, state } = show();
    await waitFor(() => expect(screen.getByText(/No phone is paired yet/)).toBeTruthy());
    fireEvent.click(screen.getByText("Pair a phone"));
    fireEvent.change(screen.getByLabelText("Name"), { target: { value: "Casey's phone" } });
    const address = screen.getByLabelText("Address the phone uses");
    // The fake daemon is on loopback http, so there is nothing to offer and plain http is refused.
    expect((address as HTMLInputElement).value).toBe("");
    fireEvent.change(address, { target: { value: "http://box.tail1234.ts.net" } });
    expect(screen.getByText(/HTTPS only/)).toBeTruthy();
    fireEvent.change(address, { target: { value: "https://box.tail1234.ts.net" } });
    fireEvent.click(screen.getByText("Only the runs you started"));
    state.list = listOf({
      pairings: [
        {
          pairingId: "pair_0123456789abcdef",
          enrollmentId: "enr_0123456789abcdef",
          label: "Casey's phone",
          state: "open",
          createdAt: AS_OF,
          expiresAt: "2026-12-10T10:10:00.000Z",
        },
      ],
    });
    await act(async () => fireEvent.click(screen.getByText("Show pairing code")));
    expect(calls.begin).toEqual([
      { label: "Casey's phone", endpoint: "https://box.tail1234.ts.net", scope: { workflows: "*", runs: "owned" } },
    ]);
    await waitFor(() => expect(document.querySelector("[data-devices-qr]")).toBeTruthy());
    expect(screen.getByRole("img", { name: /Pairing code for Casey's phone/ })).toBeTruthy();
    expect(document.body.textContent).not.toContain(TOKEN);
    expect(document.body.innerHTML).not.toContain(TOKEN);

    // The phone claims: the next read carries the code it shows too.
    state.list = listOf({
      pairings: [
        {
          pairingId: "pair_0123456789abcdef",
          enrollmentId: "enr_0123456789abcdef",
          label: "Casey's phone",
          state: "claimed",
          createdAt: AS_OF,
          expiresAt: "2026-12-10T10:10:00.000Z",
          device: {
            name: "iPhone",
            platform: "ios",
            appVersion: "1.0.0",
            deviceKeyFingerprint: FINGERPRINT,
            code: "042917",
          },
        },
      ],
    });
    await act(async () => fireEvent.click(screen.getByText("Refresh")));
    await waitFor(() => expect(screen.getByText("042 917")).toBeTruthy());
    expect(document.querySelector("[data-devices-qr]")).toBeNull();
    await act(async () => fireEvent.click(screen.getByText("Codes match, pair it")));
    expect(calls.confirm).toEqual([{ pairingId: "pair_0123456789abcdef", code: "042917" }]);
  });

  it("cancels a pairing without asking, by its enrollment id", async () => {
    const { calls } = show({
      list: () => ({
        ok: true,
        result: listOf({
          pairings: [
            {
              pairingId: "pair_0123456789abcdef",
              enrollmentId: "enr_0123456789abcdef",
              label: "Old",
              state: "open",
              createdAt: AS_OF,
              expiresAt: "2026-12-10T10:10:00.000Z",
            },
          ],
        }),
      }),
    });
    await waitFor(() => expect(screen.getByText(/Started in another window/)).toBeTruthy());
    await act(async () => fireEvent.click(screen.getByText("Cancel pairing")));
    expect(calls.revoke).toEqual(["enr_0123456789abcdef"]);
  });

  it("lists a device with its state as glyph and word, and revokes it only after Confirm on its row", async () => {
    const { calls } = show({ initial: listOf({ devices: [device()] }) });
    await waitFor(() => expect(screen.getByText("Casey's phone")).toBeTruthy());
    expect(screen.getByText("active")).toBeTruthy();
    expect(screen.getByText("Reads only: every run in every workflow.")).toBeTruthy();
    expect(screen.getByText(/Last seen/)).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "Revoke Casey's phone" }));
    // Keep comes first and takes focus; nothing has been sent.
    const keep = screen.getByText("Keep").closest("button")!;
    expect(document.activeElement).toBe(keep);
    expect(screen.getByText(/loses access now/)).toBeTruthy();
    expect(calls.revoke).toEqual([]);
    fireEvent.click(keep);
    expect(screen.queryByText(/loses access now/)).toBeNull();
    expect(document.activeElement).toBe(screen.getByRole("button", { name: "Revoke Casey's phone" }));

    fireEvent.click(screen.getByRole("button", { name: "Revoke Casey's phone" }));
    await act(async () => fireEvent.click(screen.getByRole("button", { name: "Confirm revoke of Casey's phone" })));
    expect(calls.revoke).toEqual(["enr_phone_0001"]);
  });

  it("renames in place", async () => {
    const { calls } = show({ initial: listOf({ devices: [device()] }) });
    await waitFor(() => expect(screen.getByText("Casey's phone")).toBeTruthy());
    fireEvent.click(screen.getByRole("button", { name: "Rename Casey's phone" }));
    fireEvent.change(screen.getByLabelText("New name"), { target: { value: "Work phone" } });
    await act(async () => fireEvent.click(screen.getByText("Save")));
    expect(calls.rename).toEqual([{ enrollmentId: "enr_phone_0001", label: "Work phone" }]);
    await waitFor(() => expect(screen.getByText("Work phone")).toBeTruthy());
  });

  it("offers no revoke on a device already revoked", async () => {
    show({ initial: listOf({ devices: [device({ state: "revoked", revokedAt: "2026-12-05T10:00:00.000Z" })] }) });
    await waitFor(() => expect(screen.getByText("revoked")).toBeTruthy());
    expect(screen.queryByRole("button", { name: "Revoke Casey's phone" })).toBeNull();
  });
});
