/**
 * #1645: the tailnet ingress is enabled only on a vetted Tailscale release, read from
 * `tailscale version --json` at the client's fixed path; and the serve command it prints.
 */
import { describe, expect, it } from "vitest";
import {
  checkIngressTailscale,
  ingressTailscaleVetted,
  parseTailscaleVersions,
  tailscaleServeArgs,
  type TailscaleRunner,
} from "../src/tailnet.js";

/** `tailscale version --daemon --json` from a release CLI and a running daemon. */
const versionJson = (cli: string, daemon: string | null = `${cli}-tabc1234def-g0123abcd`, extra = {}) =>
  JSON.stringify({
    majorMinorPatch: cli,
    short: cli,
    long: `${cli}-tabc1234def-g0123abcd`,
    ...(daemon === null ? {} : { daemonLong: daemon }),
    ...extra,
  });
const runner =
  (stdout: string, code = 0): TailscaleRunner =>
  async () => ({ kind: "exited", code, stdout });

describe("parseTailscaleVersions", () => {
  it("reads the CLI and the running daemon separately, release builds only", () => {
    expect(parseTailscaleVersions(versionJson("1.104.7"))).toEqual({ cli: [1, 104, 7], daemon: [1, 104, 7] });
    expect(parseTailscaleVersions(versionJson("1.104.7", "1.102.0-tdeadbeef1"))).toEqual({
      cli: [1, 104, 7],
      daemon: [1, 102, 0],
    });
    expect(parseTailscaleVersions(versionJson("1.104.7", null))).toEqual({ cli: [1, 104, 7] });
    for (const daemon of ["1.105.0-dev20261101-tabc1234def", "1.104.7", "1.104.7-tabc1234def-dirty", "garbage"])
      expect(parseTailscaleVersions(versionJson("1.104.7", daemon)).daemon).toBeUndefined();
    expect(parseTailscaleVersions(versionJson("1.104.7", null, { isDev: true })).cli).toBeUndefined();
    expect(parseTailscaleVersions(versionJson("1.104.7", null, { short: "1.104.7-dev" })).cli).toBeUndefined();
    for (const bad of ["", "nope", "[]"]) expect(parseTailscaleVersions(bad)).toEqual({});
  });
});

describe("ingressTailscaleVetted", () => {
  it("accepts 1.104.4 and later 1.104 releases only", () => {
    expect(ingressTailscaleVetted([1, 104, 4])).toBe(true);
    expect(ingressTailscaleVetted([1, 104, 9])).toBe(true);
    expect(ingressTailscaleVetted([1, 104, 3])).toBe(false);
    expect(ingressTailscaleVetted([1, 98, 9])).toBe(false);
    expect(ingressTailscaleVetted([1, 106, 0])).toBe(false);
    expect(ingressTailscaleVetted([2, 104, 4])).toBe(false);
  });
});

describe("checkIngressTailscale", () => {
  const base = { platform: "linux" as const, exists: () => true };

  it("passes a vetted running daemon and runs only `version --daemon --json` at the fixed path", async () => {
    const calls: [string, readonly string[]][] = [];
    const run: TailscaleRunner = async (file, args) => {
      calls.push([file, args]);
      return { kind: "exited", code: 0, stdout: versionJson("1.104.5") };
    };
    expect(await checkIngressTailscale({ ...base, run })).toEqual({ ok: true, version: "1.104.5" });
    expect(calls).toEqual([["/usr/bin/tailscale", ["version", "--daemon", "--json"]]]);
  });

  it("refuses a vetted CLI in front of an older running daemon", async () => {
    const r = await checkIngressTailscale({ ...base, run: runner(versionJson("1.104.5", "1.102.0-tdeadbeef1")) });
    expect(r).toMatchObject({ ok: false, reason: "unverified" });
    expect(r.ok ? "" : r.detail).toMatch(/CLI \(1\.104\.5\) and the running daemon \(1\.102\.0\) differ/);
  });

  it("refuses when no running daemon can be verified", async () => {
    // tailscaled not running: `version --daemon` exits non-zero.
    expect(await checkIngressTailscale({ ...base, run: runner("", 1) })).toMatchObject({ reason: "unreadable" });
    // No daemonLong, a development daemon, or an unrecognized one.
    for (const daemon of [null, "1.105.0-dev20261101-tabc1234def", "1.104.5"])
      expect(await checkIngressTailscale({ ...base, run: runner(versionJson("1.104.5", daemon)) })).toMatchObject({
        ok: false,
        reason: "unreadable",
      });
    // A development CLI, even with a release daemon.
    expect(
      await checkIngressTailscale({
        ...base,
        run: runner(versionJson("1.104.5", null, { isDev: true, daemonLong: "1.104.5-tabc1234def" })),
      }),
    ).toMatchObject({ ok: false, reason: "unreadable" });
  });

  it("refuses an absent client, unreadable output and unvetted releases", async () => {
    expect(
      await checkIngressTailscale({ ...base, exists: () => false, run: runner(versionJson("1.104.5")) }),
    ).toMatchObject({ ok: false, reason: "absent" });
    expect(await checkIngressTailscale({ platform: "darwin", exists: () => true, run: runner("") })).toMatchObject({
      ok: false,
      reason: "absent",
    });
    expect(await checkIngressTailscale({ ...base, run: runner("garbage") })).toMatchObject({ reason: "unreadable" });
    expect(
      await checkIngressTailscale({ ...base, run: async () => ({ kind: "failed", reason: "timeout" }) }),
    ).toMatchObject({ reason: "unreadable" });
    const old = await checkIngressTailscale({ ...base, run: runner(versionJson("1.104.3")) });
    expect(old).toMatchObject({ ok: false, reason: "unverified" });
    expect(old.ok ? "" : old.detail).toMatch(/1\.104\.3 is not vetted.*1\.104\.4/);
    expect(await checkIngressTailscale({ ...base, run: runner(versionJson("1.106.0")) })).toMatchObject({
      reason: "unverified",
    });
  });
});

describe("tailscaleServeArgs", () => {
  it("serves one HTTPS mount in the background to the socket", () => {
    expect(tailscaleServeArgs("/srv/orrery/run/ingress.sock")).toEqual([
      "serve",
      "--bg",
      "--https=443",
      "unix:/srv/orrery/run/ingress.sock",
    ]);
    expect(tailscaleServeArgs("/s.sock", "example.com/cap/orrery")).toEqual([
      "serve",
      "--bg",
      "--https=443",
      "--accept-app-caps=example.com/cap/orrery",
      "unix:/s.sock",
    ]);
  });
});
