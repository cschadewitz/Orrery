/**
 * #1645: the tailnet ingress is enabled only on a vetted Tailscale release, read from
 * `tailscale version --json` at the client's fixed path; and the serve command it prints.
 */
import { describe, expect, it } from "vitest";
import {
  checkIngressTailscale,
  ingressTailscaleVetted,
  parseTailscaleVersion,
  tailscaleServeArgs,
  type TailscaleRunner,
} from "../src/tailnet.js";

const versionJson = (v: string) => JSON.stringify({ majorMinorPatch: v, short: v, long: `${v}-tabc` });
const runner =
  (stdout: string, code = 0): TailscaleRunner =>
  async () => ({ kind: "exited", code, stdout });

describe("parseTailscaleVersion", () => {
  it("reads majorMinorPatch strictly", () => {
    expect(parseTailscaleVersion(versionJson("1.104.7"))).toEqual([1, 104, 7]);
    for (const bad of [
      "",
      "nope",
      "[]",
      JSON.stringify({ short: "1.104.7" }),
      versionJson("1.104"),
      versionJson("1.104.7-dev"),
    ])
      expect(parseTailscaleVersion(bad)).toBeUndefined();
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

  it("passes a vetted release and runs only `version --json` at the fixed path", async () => {
    const calls: [string, readonly string[]][] = [];
    const run: TailscaleRunner = async (file, args) => {
      calls.push([file, args]);
      return { kind: "exited", code: 0, stdout: versionJson("1.104.5") };
    };
    expect(await checkIngressTailscale({ ...base, run })).toEqual({ ok: true, version: "1.104.5" });
    expect(calls).toEqual([["/usr/bin/tailscale", ["version", "--json"]]]);
  });

  it("refuses an absent client, unreadable output and unvetted releases", async () => {
    expect(
      await checkIngressTailscale({ ...base, exists: () => false, run: runner(versionJson("1.104.5")) }),
    ).toMatchObject({
      ok: false,
      reason: "absent",
    });
    expect(await checkIngressTailscale({ platform: "darwin", exists: () => true, run: runner("") })).toMatchObject({
      ok: false,
      reason: "absent",
    });
    expect(await checkIngressTailscale({ ...base, run: runner("garbage") })).toMatchObject({ reason: "unreadable" });
    expect(await checkIngressTailscale({ ...base, run: runner(versionJson("1.104.5"), 1) })).toMatchObject({
      reason: "unreadable",
    });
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
    expect(tailscaleServeArgs("/srv/orca/run/ingress.sock")).toEqual([
      "serve",
      "--bg",
      "--https=443",
      "unix:/srv/orca/run/ingress.sock",
    ]);
    expect(tailscaleServeArgs("/s.sock", "example.com/cap/orca")).toEqual([
      "serve",
      "--bg",
      "--https=443",
      "--accept-app-caps=example.com/cap/orca",
      "unix:/s.sock",
    ]);
  });
});
