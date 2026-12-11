/**
 * #2008: what `orrery serve` gives `startDaemon` for the dashboard. Nothing with the flag off;
 * with it on, the embedded web bundle (or an empty source in a build without one, which the
 * daemon answers with 503) and only the listeners the caller named.
 */
import { existsSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import { OrreryError } from "@orrery/core";
import { dashboardListeners, embeddedWebBundle, NO_WEB_BUNDLE, serveDashboardOption } from "../src/dashboard.js";

const on = (extra: Record<string, string> = {}) => ({ env: { ORRERY_INCUBATING: "daemon-dashboard", ...extra } });
const built = existsSync(fileURLToPath(new URL("../../dashboard/dist/embedded.js", import.meta.url)));

describe("serveDashboardOption", () => {
  it("passes nothing with the flag off, and does not load the bundle", async () => {
    let loaded = false;
    const load = async () => {
      loaded = true;
      return { assets: NO_WEB_BUNDLE };
    };
    expect(await serveDashboardOption({ env: { ORRERY_DASHBOARD_LISTENERS: "main" } }, load)).toBeUndefined();
    expect(loaded).toBe(false);
  });

  it("names no listener unless the caller does", async () => {
    const load = async () => ({ assets: NO_WEB_BUNDLE });
    expect((await serveDashboardOption(on(), load))?.listeners).toEqual([]);
    expect((await serveDashboardOption(on({ ORRERY_DASHBOARD_LISTENERS: " " }), load))?.listeners).toEqual([]);
    expect(
      (await serveDashboardOption(on({ ORRERY_DASHBOARD_LISTENERS: "main, tailnet-ingress,main" }), load))?.listeners,
    ).toEqual(["main", "tailnet-ingress"]);
  });

  it("refuses a listener the daemon does not have", () => {
    expect(() => dashboardListeners("main,lan")).toThrow(OrreryError);
    expect(() => dashboardListeners("everything")).toThrow(/ORRERY_DASHBOARD_LISTENERS names "everything"/);
  });
});

describe("embeddedWebBundle", () => {
  it("is the empty source when the build has no web bundle", async () => {
    const assets = await embeddedWebBundle(() => Promise.reject(new Error("Cannot find module")));
    expect(assets).toBe(NO_WEB_BUNDLE);
    expect(assets.get("index.html")).toBeUndefined();
  });

  it.runIf(built)("is the built bundle's files once packages/dashboard is built", async () => {
    const assets = await embeddedWebBundle();
    const shell = assets.get("index.html");
    expect(shell?.contentType).toBe("text/html; charset=utf-8");
    expect(Buffer.from(shell!.bytes).toString("utf8")).toMatch(/\/dashboard\/assets\//);
  });
});
