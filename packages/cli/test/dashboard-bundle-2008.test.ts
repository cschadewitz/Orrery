/**
 * #2008: the embedded web bundle `orrery serve --dashboard` gives `startDaemon`, or an empty source
 * in a build without one, which the daemon answers with 503. What `--dashboard` mounts, and where,
 * is in dashboard-serve-2010.test.ts.
 */
import { existsSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import { embeddedWebBundle, NO_WEB_BUNDLE } from "../src/dashboard.js";

const built = existsSync(fileURLToPath(new URL("../../dashboard/dist/embedded.js", import.meta.url)));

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
