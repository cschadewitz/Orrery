/** What `orrery serve` reports about the managed server updater that launched it (#879). */
import { describe, expect, it } from "vitest";
import { managedDeployment } from "../src/managed-deployment.js";

const env = (extra: Record<string, string> = {}) => ({
  ORRERY_DEPLOYMENT_ADAPTER: "/opt/orrery/orrery-release.py",
  ORRERY_DEPLOYMENT_MANIFEST: "/etc/orrery/deployment.json",
  ...extra,
});

describe("managedDeployment", () => {
  it("reports the launching updater, with its ring when it names one", () => {
    expect(managedDeployment(env())).toEqual({
      kind: "managed",
      adapter: "/opt/orrery/orrery-release.py",
      manifest: "/etc/orrery/deployment.json",
    });
    expect(managedDeployment(env({ ORRERY_DEPLOYMENT_RING: "stable" }))).toMatchObject({ ring: "stable" });
  });

  it("reports nothing for a daemon launched any other way, or with paths it would not run", () => {
    expect(managedDeployment({})).toBeUndefined();
    expect(managedDeployment({ ORRERY_DEPLOYMENT_ADAPTER: "/opt/orrery/orrery-release.py" })).toBeUndefined();
    for (const bad of [
      { ORRERY_DEPLOYMENT_ADAPTER: "orrery-release.py" },
      { ORRERY_DEPLOYMENT_ADAPTER: "/opt/orrery/../tmp/x.py" },
      { ORRERY_DEPLOYMENT_MANIFEST: "/etc/orrery/deploy ment.json" },
      { ORRERY_DEPLOYMENT_MANIFEST: "/etc/orrery/$(reboot)" },
      { ORRERY_DEPLOYMENT_RING: "nightly" },
    ])
      expect(managedDeployment(env(bad))).toBeUndefined();
  });
});
