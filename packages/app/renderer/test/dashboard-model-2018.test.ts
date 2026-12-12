/**
 * Settings › Dashboard's arithmetic (#2018): which methods are offered, what an approval sends,
 * and a refusal in words.
 */
import { describe, expect, it } from "vitest";
import { approveParams, dashboardSupport, ended, listenerWords, refusal } from "../src/config/dashboard-model.js";

describe("#2018 dashboard model", () => {
  it("offers each part only where the daemon lists its method", () => {
    expect(dashboardSupport(undefined)).toEqual({
      status: false,
      sessions: false,
      revoke: false,
      pending: false,
      approve: false,
      deny: false,
    });
    expect(dashboardSupport(["dashboard.status", "dashboard.signin.pending"])).toMatchObject({
      status: true,
      pending: true,
      approve: false,
    });
  });

  it("names each listener", () => {
    expect(listenerWords("main")).toBe("this computer");
    expect(listenerWords("tailnet-ingress")).toBe("your tailnet");
    expect(listenerWords("lan")).toBe("the local network");
  });

  it("sends the daemon's default end and preset as nothing, and keeps 30 days inside the limit", () => {
    const now = Date.parse("2026-12-11T10:00:00.000Z");
    expect(approveParams("K7QM-4XRT", "dashboard", "default", now)).toEqual({ code: "K7QM-4XRT" });
    expect(approveParams("K7QM-4XRT", "viewer", "1d", now)).toEqual({
      code: "K7QM-4XRT",
      preset: "viewer",
      expiresAt: "2026-12-12T10:00:00.000Z",
    });
    expect(approveParams("K7QM-4XRT", "dashboard", "30d", now).expiresAt).toBe("2027-01-10T09:59:00.000Z");
  });

  it("says a refusal in words, naming the grant the app's credential lacks", () => {
    const forbidden = { code: "AUTH_FORBIDDEN", message: "forbidden" };
    expect(refusal(forbidden, "approve")).toMatch(/permissions\.grant and config\.write/);
    expect(refusal(forbidden, "deny")).toMatch(/config\.write/);
    expect(refusal(forbidden, "revoke")).toMatch(/config\.write/);
    expect(refusal(forbidden, "read")).toMatch(/config\.read/);
    expect(refusal({ code: "RATE_LIMITED", message: "x" }, "read")).toMatch(/too many/);
    expect(refusal({ code: "RUN_STATE", message: "The daemon is closing" }, "deny")).toBe(
      "RUN_STATE: The daemon is closing",
    );
  });

  it("ends a request at its end, by this computer's clock", () => {
    expect(ended("2026-12-11T10:05:00.000Z", Date.parse("2026-12-11T10:04:59.999Z"))).toBe(false);
    expect(ended("2026-12-11T10:05:00.000Z", Date.parse("2026-12-11T10:05:00.000Z"))).toBe(true);
  });
});
