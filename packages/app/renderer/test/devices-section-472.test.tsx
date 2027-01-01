// @vitest-environment happy-dom
/**
 * Settings › Devices (#472): the model's address, scope and QR arithmetic, and the section over
 * a fake `devices.*` bridge. Offered only by a daemon that lists `devices.list`; a credential
 * without `devices.manage` is told why; pairing shows a QR code without ever printing the
 * token, then the claimed code, and confirms with it; revoking asks on its own row. A pairing that
 * answers after the daemon or the grant moved is dropped, a lost grant clears every held code,
 * and the code drawn for the largest payload the protocol allows decodes back to that payload. The
 * code is drawn only until the payload expires, on the renderer's own clock.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import decodeQR from "qr/decode.js";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import {
  DEVICES_LIST_METHOD,
  DevicesListResultSchema,
  type DevicesListResult,
  PairingPayloadSchema,
  type DevicesPairBeginParams,
  type DevicesPairBeginResult,
  type DeviceView,
  type PairingPayload,
} from "@orrery/protocol";
import type { DaemonTargetSnapshot } from "../../src/daemon-connection.js";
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
import { authoritativeDaemonTarget } from "./fake-bridge.js";
import { harness, installBridge } from "./harness.js";

// `node:path` rather than `new URL(relative, import.meta.url)`, the happy-dom trap `type-notes.ts` documents.
const tokensJson = JSON.parse(
  readFileSync(join(dirname(fileURLToPath(import.meta.url)), "..", "..", "..", "design", "tokens.json"), "utf8"),
) as { size: { tokens: { name: string; value: string }[] } };
/** The QR code's edge on screen, in CSS pixels: `--scan-code`. */
const SCAN_CODE_PX = Number.parseFloat(tokensJson.size.tokens.find((token) => token.name === "scan-code")!.value);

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

/**
 * Read the QR code back from the rendered SVG: rasterize it to RGBA at `pixels` square the way
 * crispEdges draws it, then decode that image.
 */
function decodeRendered(svg: Element, pixels: number): string {
  const edge = Number(svg.getAttribute("viewBox")!.split(" ")[2]);
  const path = svg.querySelector("path")!.getAttribute("d")!;
  const dark = new Set<string>();
  for (const [, x, y] of path.matchAll(/M(\d+) (\d+)h1v1h-1z/g)) dark.add(`${x},${y}`);
  const data = new Uint8ClampedArray(pixels * pixels * 4).fill(255);
  for (let y = 0; y < pixels; y++)
    for (let x = 0; x < pixels; x++) {
      const module = `${Math.floor(((x + 0.5) * edge) / pixels)},${Math.floor(((y + 0.5) * edge) / pixels)}`;
      if (dark.has(module)) data.fill(0, (y * pixels + x) * 4, (y * pixels + x) * 4 + 3);
    }
  return decodeQR({ width: pixels, height: pixels, data }, { timeLimit: 10_000 });
}

describe("#472 devices section", () => {
  const restores: (() => void)[] = [];
  // The fixtures' pairings expire at 10:10 that day: every test runs ten minutes before, on a
  // mocked Date only, so the renderer's timers and waitFor keep running.
  beforeEach(() => vi.setSystemTime(new Date("2026-12-10T10:00:00.000Z")));
  afterEach(() => {
    cleanup();
    for (const restore of restores.splice(0)) restore();
    vi.useRealTimers();
  });

  interface Calls {
    begin: DevicesPairBeginParams[];
    confirm: { pairingId: string; code: string }[];
    revoke: string[];
    rename: { enrollmentId: string; label: string }[];
  }

  function show(
    options: {
      methods?: string[];
      list?: () => BridgeResult<DevicesListResult>;
      initial?: DevicesListResult;
      /** What `devices.pairBegin` answers; the default answers at once with a small payload. */
      begin?: (params: DevicesPairBeginParams) => Promise<BridgeResult<DevicesPairBeginResult>>;
    } = {},
  ) {
    const fake = installBridge({
      connection: {
        state: "live",
        since: AS_OF,
        orreryVersion: HELLO.orreryVersion,
        capabilities: HELLO.capabilities,
        methods: options.methods ?? [...(HELLO.methods ?? []), DEVICES_LIST_METHOD],
        authority: 1,
      },
      daemonTarget: true,
    });
    restores.push(fake.install());
    // A daemon target the test can move, the way the preload reports a switch or a reconnect.
    const base = authoritativeDaemonTarget();
    let target: DaemonTargetSnapshot = base.read();
    const watchers = new Set<(target: DaemonTargetSnapshot) => void>();
    fake.bridge.daemonConnection = {
      ...base,
      read: () => target,
      subscribe: (listener: (target: DaemonTargetSnapshot) => void) => {
        watchers.add(listener);
        return () => void watchers.delete(listener);
      },
    };
    const moveTarget = (next: DaemonTargetSnapshot) => {
      target = next;
      for (const watcher of [...watchers]) watcher(target);
    };
    const calls: Calls = { begin: [], confirm: [], revoke: [], rename: [] };
    const state = { list: options.initial ?? listOf() };
    (fake.bridge as { devices?: unknown }).devices = {
      list: async () => options.list?.() ?? { ok: true, result: state.list },
      pairBegin: async (params: DevicesPairBeginParams) => {
        calls.begin.push(params);
        if (options.begin) return options.begin(params);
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
    return { calls, state, fake, moveTarget };
  }

  const OPEN = {
    pairingId: "pair_0123456789abcdef",
    enrollmentId: "enr_0123456789abcdef",
    label: "Casey's phone",
    state: "open" as const,
    createdAt: AS_OF,
    expiresAt: "2026-12-10T10:10:00.000Z",
  };

  const begun = (payload: Partial<PairingPayload> = {}): DevicesPairBeginResult => ({
    pairingId: OPEN.pairingId,
    enrollmentId: OPEN.enrollmentId,
    expiresAt: OPEN.expiresAt,
    payload: {
      v: 1,
      endpoint: "https://box.tail1234.ts.net",
      workspaceId: "workspace",
      pairingId: OPEN.pairingId,
      pairingToken: TOKEN,
      expiresAt: OPEN.expiresAt,
      ...payload,
    },
  });

  /** Fill in the pairing form and press Show pairing code. */
  async function beginPairing() {
    await waitFor(() => expect(screen.getByText(/No phone is paired yet/)).toBeTruthy());
    fireEvent.click(screen.getByText("Pair a phone"));
    fireEvent.change(screen.getByLabelText("Name"), { target: { value: "Casey's phone" } });
    fireEvent.change(screen.getByLabelText("Address the phone uses"), {
      target: { value: "https://box.tail1234.ts.net" },
    });
    await act(async () => fireEvent.click(screen.getByText("Show pairing code")));
  }

  function deferred<T>() {
    let resolve!: (value: T) => void;
    const promise = new Promise<T>((done) => (resolve = done));
    return { promise, resolve };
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

  it("tells the phone apart from the desktop when nothing is paired: it reads until the owner allows commands", async () => {
    show();
    await waitFor(() => expect(screen.getByText(/No phone is paired yet/)).toBeTruthy());
    const empty = screen.getByText(/No phone is paired yet/).textContent ?? "";
    expect(empty).toContain("what needs attention");
    // #476: a phone answers only once the owner allows it commands on its row.
    expect(empty).toContain("only reads until you allow it commands");
    expect(empty).not.toMatch(/answer what is waiting/);
  });

  it.each([
    ["the daemon target moves to another daemon", "target"],
    ["the grant on the same daemon moves", "authority"],
  ] as const)("drops a pairing that answers after %s, and never draws its code", async (_, move) => {
    const pending = deferred<BridgeResult<DevicesPairBeginResult>>();
    const { state, fake, moveTarget } = show({ begin: () => pending.promise });
    await beginPairing();
    expect(screen.getByText("Starting pairing")).toBeTruthy();

    // While the request is out, the window moves. The next daemon lists a pairing with the same
    // id, so a payload put back by the late answer would be drawn as its code.
    state.list = listOf({ pairings: [OPEN] });
    await act(async () => {
      if (move === "target")
        moveTarget({
          epoch: 2,
          url: "http://localhost:7332",
          source: "saved",
          environmentOverride: false,
          identity: { workspaceId: "workspace-b", instanceId: "daemon-b" },
        });
      else fake.connect({ ...fake.connection, authority: 2 });
    });
    await waitFor(() => expect(screen.getByText(/Started in another window/)).toBeTruthy());
    expect(screen.queryByRole("form", { name: "Pair a phone" })).toBeNull();

    await act(async () => pending.resolve({ ok: true, result: begun() }));
    await act(async () => fireEvent.click(screen.getByText("Refresh")));
    await waitFor(() => expect(screen.getByText(/Started in another window/)).toBeTruthy());
    expect(document.querySelector("[data-devices-qr]")).toBeNull();
    expect(document.body.innerHTML).not.toContain(TOKEN);
  });

  it("clears a held code when the grant is lost, and does not draw it again under the next one", async () => {
    const { state, fake } = show();
    state.list = listOf({ pairings: [OPEN] });
    await beginPairing();
    await waitFor(() => expect(document.querySelector("[data-devices-qr]")).toBeTruthy());

    // Refused: no grant at all, then a fresh hello grants a new one.
    const { authority: _granted, ...refused } = fake.connection;
    await act(async () => fake.connect(refused));
    expect(document.querySelector("[data-devices-qr]")).toBeNull();
    await act(async () => fake.connect({ ...fake.connection, authority: 2 }));
    await waitFor(() => expect(screen.getByText(/Started in another window/)).toBeTruthy());
    expect(document.querySelector("[data-devices-qr]")).toBeNull();
  });

  it("clears a held code when a list read is refused for authorization", async () => {
    let refuse = false;
    let listed = listOf();
    show({
      list: () =>
        refuse
          ? { ok: false, error: { code: "AUTH_INVALID", message: "credential revoked" } }
          : { ok: true, result: listed },
    });
    await waitFor(() => expect(screen.getByText(/No phone is paired yet/)).toBeTruthy());
    listed = listOf({ pairings: [OPEN] });
    await beginPairing();
    await waitFor(() => expect(document.querySelector("[data-devices-qr]")).toBeTruthy());

    refuse = true;
    await act(async () => fireEvent.click(screen.getByText("Refresh")));
    await waitFor(() => expect(screen.getByText(/could not be read: credential revoked/)).toBeTruthy());
    refuse = false;
    await act(async () => fireEvent.click(screen.getByText("Refresh")));
    await waitFor(() => expect(screen.getByText(/Started in another window/)).toBeTruthy());
    expect(document.querySelector("[data-devices-qr]")).toBeNull();
  });

  it("draws the largest payload the protocol allows as a code that decodes back to it at its on-screen size", async () => {
    // Every field at its schema maximum, with a synthetic token: a 300-character https origin,
    // a 200-character workspace and token, a 64-character pairing id.
    const host = Array.from({ length: 5 }, (_, i) => String.fromCharCode(97 + i).repeat(i < 4 ? 57 : 54)).join(".");
    const endpoint = `https://${host}:65535`;
    const payload = PairingPayloadSchema.parse({
      v: 1,
      endpoint,
      workspaceId: "w".repeat(200),
      pairingId: `p${"q".repeat(63)}`,
      pairingToken: `synthetic-token.${"t".repeat(184)}`,
      expiresAt: "2026-12-10T10:10:00.000Z",
    });
    expect(endpoint).toHaveLength(300);
    expect(payload.pairingToken).toHaveLength(200);
    const text = JSON.stringify(payload);

    const { state } = show({
      begin: async () => ({ ok: true, result: { ...begun(), pairingId: payload.pairingId, payload } }),
    });
    state.list = listOf({ pairings: [{ ...OPEN, pairingId: payload.pairingId }] });
    await beginPairing();
    await waitFor(() => expect(document.querySelector("[data-devices-qr]")).toBeTruthy());

    // Read the code back from what was rendered, not from the model.
    const svg = document.querySelector("[data-devices-qr]")!;
    const edge = Number(svg.getAttribute("viewBox")!.split(" ")[2]);
    const path = svg.querySelector("path")!.getAttribute("d")!;
    expect(path.replace(/M\d+ \d+h1v1h-1z/g, "")).toBe("");
    // A valid QR version (1 to 40) inside the quiet zone.
    const version = (edge - QUIET_ZONE * 2 - 17) / 4;
    expect(Number.isInteger(version)).toBe(true);
    expect(version).toBeGreaterThanOrEqual(1);
    expect(version).toBeLessThanOrEqual(40);

    // Rasterized the way crispEdges draws it: at the box it is given on screen, and at 2x.
    expect(SCAN_CODE_PX).toBeGreaterThan(0);
    for (const pixels of [SCAN_CODE_PX, SCAN_CODE_PX * 2]) expect(decodeRendered(svg, pixels)).toBe(text);
    expect(document.body.innerHTML).not.toContain(payload.pairingToken);
  });

  it("draws exactly the payload text while it is live, and takes the code away when it expires", async () => {
    const { state } = show();
    state.list = listOf({ pairings: [OPEN] });
    await beginPairing();
    await waitFor(() => expect(document.querySelector("[data-devices-qr]")).toBeTruthy());
    expect(decodeRendered(document.querySelector("[data-devices-qr]")!, SCAN_CODE_PX * 2)).toBe(
      JSON.stringify(begun({ endpoint: "https://box.tail1234.ts.net" }).payload),
    );
    expect(screen.getByText(/scan this code/)).toBeTruthy();
    expect(document.querySelector("[data-devices-expired]")).toBeNull();

    // The daemon still lists it (a read not yet made, or one that fails): the clock alone hides it.
    vi.setSystemTime(new Date(OPEN.expiresAt));
    await waitFor(() => expect(document.querySelector("[data-devices-qr]")).toBeNull(), { timeout: 3000 });
    expect(document.querySelector("[data-devices-expired]")?.textContent).toMatch(
      /expired at .*Cancel it and pair again/,
    );
    expect(screen.queryByText(/scan this code/)).toBeNull();
    expect(document.body.innerHTML).not.toContain(TOKEN);
    expect(screen.getByText("Cancel pairing")).toBeTruthy();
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

  /** Replace one fake `devices.*` call; the section reads `window.orrery.devices` at each press. */
  function answer(fake: ReturnType<typeof show>["fake"], method: "pairConfirm" | "rename" | "revoke", result: unknown) {
    const devices = (fake.bridge as unknown as { devices: Record<string, (params: unknown) => Promise<unknown>> })
      .devices;
    const original = devices[method]!;
    devices[method] = async (params) => {
      await original(params);
      return result;
    };
  }
  const REFUSED = { ok: false, error: { code: "INTERNAL", message: "the registry is locked" } } as const;

  it("says why the devices could not be read when the daemon fails for a reason other than the grant", async () => {
    show({ list: () => ({ ok: false, error: { code: "INTERNAL", message: "registry unreadable" } }) });
    await waitFor(() => expect(screen.getByText(/could not be read: registry unreadable/)).toBeTruthy());
    expect(screen.queryByText("Pair a phone")).toBeNull();
    expect(screen.queryByText(/only the owner credential holds/)).toBeNull();
  });

  it("closes the pairing form on Cancel without starting anything, focus back on Pair a phone", async () => {
    const { calls } = show();
    await waitFor(() => expect(screen.getByText(/No phone is paired yet/)).toBeTruthy());
    fireEvent.click(screen.getByText("Pair a phone"));
    // Nothing named and no address: pressing Show pairing code sends nothing.
    await act(async () => fireEvent.click(screen.getByText("Show pairing code")));
    expect(calls.begin).toEqual([]);
    await act(async () => {
      fireEvent.click(screen.getByText("Cancel"));
      await new Promise((done) => setTimeout(done));
    });
    expect(screen.queryByText("Show pairing code")).toBeNull();
    expect(document.activeElement).toBe(screen.getByText("Pair a phone").closest("button"));
    expect(calls.begin).toEqual([]);
  });

  it("keeps the form and says why when the daemon refuses to start a pairing; scope can go back to every run", async () => {
    const { calls } = show({ begin: async () => REFUSED });
    await waitFor(() => expect(screen.getByText(/No phone is paired yet/)).toBeTruthy());
    fireEvent.click(screen.getByText("Pair a phone"));
    fireEvent.change(screen.getByLabelText("Name"), { target: { value: "Casey's phone" } });
    fireEvent.change(screen.getByLabelText("Address the phone uses"), {
      target: { value: "https://box.tail1234.ts.net" },
    });
    fireEvent.click(screen.getByText("Only the runs you started"));
    fireEvent.click(screen.getByText("Every run in every workflow"));
    await act(async () => fireEvent.click(screen.getByText("Show pairing code")));
    expect(calls.begin).toEqual([
      { label: "Casey's phone", endpoint: "https://box.tail1234.ts.net", scope: { workflows: "*", runs: "all" } },
    ]);
    await waitFor(() =>
      expect(document.querySelector("[data-devices-error]")?.textContent).toBe("the registry is locked"),
    );
    expect(screen.getByText("Show pairing code")).toBeTruthy();
    expect(document.querySelector("[data-devices-qr]")).toBeNull();
  });

  it("shows the daemon's reason on the pairing's row when confirming or cancelling is refused", async () => {
    const claimed = {
      ...OPEN,
      state: "claimed" as const,
      device: {
        name: "iPhone",
        platform: "ios",
        appVersion: "1.0.0",
        deviceKeyFingerprint: FINGERPRINT,
        code: "042917",
      },
    };
    const { calls, fake } = show({ initial: listOf({ pairings: [claimed] }) });
    answer(fake, "pairConfirm", { ok: false, error: { code: "PAIRING_EXPIRED", message: "the pairing lapsed" } });
    answer(fake, "revoke", REFUSED);
    await waitFor(() => expect(screen.getByText("042 917")).toBeTruthy());
    await act(async () => fireEvent.click(screen.getByText("Codes match, pair it")));
    expect(calls.confirm).toEqual([{ pairingId: OPEN.pairingId, code: "042917" }]);
    await waitFor(() => expect(screen.getByText("the pairing lapsed")).toBeTruthy());

    await act(async () => fireEvent.click(screen.getByText("Cancel pairing")));
    expect(calls.revoke).toEqual([OPEN.enrollmentId]);
    await waitFor(() => expect(screen.getByText("the registry is locked")).toBeTruthy());
    expect(screen.queryByText("the pairing lapsed")).toBeNull();
  });

  it("keeps the rename open with the daemon's reason when it is refused, and Cancel leaves the name as it was", async () => {
    const { calls, fake } = show({ initial: listOf({ devices: [device()] }) });
    answer(fake, "rename", REFUSED);
    await waitFor(() => expect(screen.getByText("Casey's phone")).toBeTruthy());

    // Saving the name it already has sends nothing.
    fireEvent.click(screen.getByRole("button", { name: "Rename Casey's phone" }));
    await act(async () => fireEvent.click(screen.getByText("Save")));
    expect(calls.rename).toEqual([]);
    expect(screen.queryByLabelText("New name")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "Rename Casey's phone" }));
    fireEvent.change(screen.getByLabelText("New name"), { target: { value: "Work phone" } });
    await act(async () => fireEvent.click(screen.getByText("Save")));
    expect(calls.rename).toEqual([{ enrollmentId: "enr_phone_0001", label: "Work phone" }]);
    await waitFor(() => expect(screen.getByText("the registry is locked")).toBeTruthy());
    expect(screen.getByLabelText<HTMLInputElement>("New name").value).toBe("Work phone");

    fireEvent.click(screen.getByText("Cancel"));
    expect(screen.queryByLabelText("New name")).toBeNull();
    expect(screen.getByText("Casey's phone")).toBeTruthy();
    expect(document.activeElement).toBe(screen.getByRole("button", { name: "Rename Casey's phone" }));
  });

  it("keeps a device listed with the daemon's reason when revoking it is refused", async () => {
    const { calls, fake } = show({ initial: listOf({ devices: [device()] }) });
    answer(fake, "revoke", REFUSED);
    await waitFor(() => expect(screen.getByText("Casey's phone")).toBeTruthy());
    fireEvent.click(screen.getByRole("button", { name: "Revoke Casey's phone" }));
    await act(async () => fireEvent.click(screen.getByRole("button", { name: "Confirm revoke of Casey's phone" })));
    expect(calls.revoke).toEqual(["enr_phone_0001"]);
    await waitFor(() => expect(screen.getByText("the registry is locked")).toBeTruthy());
    expect(screen.getByText("active")).toBeTruthy();
  });
});
