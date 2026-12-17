/** What `orrery serve` reports about how it was installed: the managed updater (#879) or a container (#1866). */
import { describe, expect, it } from "vitest";
import { containerDeployment, launchDeployment, managedDeployment } from "../src/managed-deployment.js";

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

const DIGEST = `sha256:${"a1".repeat(32)}`;
const container = (extra: Record<string, string | undefined> = {}) => ({
  ORRERY_INCUBATING: "docker-images",
  ORRERY_DEPLOYMENT_KIND: "container",
  ORRERY_DEPLOYMENT_IMAGE: "ghcr.io/example/orrery-server:0.9.0",
  ...extra,
});

describe("containerDeployment (#1866)", () => {
  it("reports the image the operator pinned, with its digest when pinned by digest", () => {
    expect(containerDeployment(container())).toEqual({
      kind: "container",
      image: "ghcr.io/example/orrery-server:0.9.0",
    });
    const pinned = `ghcr.io/example/orrery-server:0.9.0@${DIGEST}`;
    expect(containerDeployment(container({ ORRERY_DEPLOYMENT_IMAGE: pinned }))).toEqual({
      kind: "container",
      image: pinned,
      digest: DIGEST,
    });
    expect(containerDeployment(container({ ORRERY_DEPLOYMENT_IMAGE: "localhost:5000/orrery" }))).toMatchObject({
      image: "localhost:5000/orrery",
    });
  });

  it("reports nothing with the flag off, another kind, no image, or a malformed one", () => {
    expect(containerDeployment(container({ ORRERY_INCUBATING: undefined }))).toBeUndefined();
    expect(containerDeployment(container({ ORRERY_INCUBATING: "hooks" }))).toBeUndefined();
    expect(containerDeployment(container({ ORRERY_DEPLOYMENT_KIND: "managed" }))).toBeUndefined();
    expect(containerDeployment(container({ ORRERY_DEPLOYMENT_IMAGE: undefined }))).toBeUndefined();
    for (const bad of [
      "ghcr.io/example/orrery server:0.9.0",
      "ghcr.io/example/orrery-server:0.9.0\n",
      "Ghcr.io/Example/Orrery",
      "orrery@sha256:abc",
      `orrery@sha256:${"A1".repeat(32)}`,
      `orrery@md5:${"a1".repeat(32)}`,
      "orrery:$(reboot)",
      "/orrery",
      "orrery:",
      `${"a".repeat(600)}`,
      "",
    ])
      expect(containerDeployment(container({ ORRERY_DEPLOYMENT_IMAGE: bad }))).toBeUndefined();
  });

  it("is what the launch reports for the container kind, and the managed one is unchanged", () => {
    expect(launchDeployment(container())).toMatchObject({ kind: "container" });
    expect(launchDeployment(container({ ORRERY_INCUBATING: undefined }))).toBeUndefined();
    expect(launchDeployment(env())).toEqual(managedDeployment(env()));
    expect(launchDeployment(env({ ORRERY_INCUBATING: "docker-images" }))).toMatchObject({ kind: "managed" });
    expect(launchDeployment({})).toBeUndefined();
  });
});
