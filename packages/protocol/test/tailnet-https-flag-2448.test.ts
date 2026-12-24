/**
 * `tailnet-https` (#2448) was part of `tailnet-hosts`: an owner's own opt-in to that flag keeps it,
 * and `tailnet-hosts` being on for any other reason, such as becoming stable, never turns it on.
 */
import { afterEach, describe, expect, it, vi } from "vitest";

const stable = vi.hoisted(() => ({ hosts: false }));
vi.mock("@orrery/core", async (original) => {
  const core = await original<typeof import("@orrery/core")>();
  return {
    ...core,
    featureEnabled: (name: string, context?: Parameters<typeof core.featureEnabled>[1]) =>
      (stable.hosts && name === "tailnet-hosts") || core.featureEnabled(name, context),
  };
});
const { httpsConnectionsEnabled, tailnetEnabled, tailnetHttpsEnabled } = await import("../src/tailnet.js");

describe("the tailnet-https flag", () => {
  afterEach(() => void (stable.hosts = false));

  it("stays off when tailnet-hosts is on for everyone, and on for who opted in", () => {
    stable.hosts = true;
    expect(tailnetEnabled({ env: {}, optIns: {} })).toBe(true);
    expect(tailnetHttpsEnabled({ env: {}, optIns: {} })).toBe(false);
    expect(httpsConnectionsEnabled({ env: {}, optIns: {} })).toBe(false);
    expect(tailnetHttpsEnabled({ env: {}, optIns: { "tailnet-hosts": false } })).toBe(false);
    expect(tailnetHttpsEnabled({ env: {}, optIns: { "tailnet-hosts": true } })).toBe(true);
    expect(tailnetHttpsEnabled({ env: { ORRERY_EXPERIMENTAL: "tailnet-hosts" }, optIns: {} })).toBe(true);
    expect(tailnetHttpsEnabled({ env: {}, optIns: { "tailnet-https": true } })).toBe(true);
  });

  it("is turned off by name while tailnet-hosts stays on", () => {
    const optIns = { "tailnet-hosts": true, "tailnet-https": false };
    expect(tailnetEnabled({ env: {}, optIns })).toBe(true);
    expect(tailnetHttpsEnabled({ env: {}, optIns })).toBe(false);
    // Named for one command, it wins over the settings, as for every flag.
    expect(tailnetHttpsEnabled({ env: { ORRERY_EXPERIMENTAL: "tailnet-https" }, optIns })).toBe(true);
  });
});
