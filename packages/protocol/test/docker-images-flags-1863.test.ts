/**
 * #1863: which flags offer what in the app. Saved HTTPS connections (#1646) come with the
 * experimental `tailnet-hosts` flag or the incubating `docker-images` flag. Add a machine's
 * "Running in Docker" path comes with `docker-images` alone: incubating flags are never
 * settable from app configuration, so an owner opt-in to `tailnet-hosts` (or to
 * `docker-images` itself) through Settings never turns it on.
 */
import { describe, expect, it } from "vitest";
import { dockerImagesEnabled, httpsConnectionsEnabled } from "../src/tailnet.js";

describe("the docker-images and saved HTTPS connection gates", () => {
  it("offer nothing with neither flag", () => {
    expect(httpsConnectionsEnabled({ env: {} })).toBe(false);
    expect(dockerImagesEnabled({ env: {} })).toBe(false);
  });

  it("offer saved HTTPS connections, not the Docker path, with tailnet-https or tailnet-hosts alone", () => {
    for (const features of [
      { env: { ORRERY_EXPERIMENTAL: "tailnet-https" } },
      { env: {}, optIns: { "tailnet-https": true } },
      { env: { ORRERY_EXPERIMENTAL: "tailnet-hosts" } },
      { env: {}, optIns: { "tailnet-hosts": true } },
    ]) {
      expect(httpsConnectionsEnabled(features)).toBe(true);
      expect(dockerImagesEnabled(features)).toBe(false);
    }
  });

  it("offer both with the incubating docker-images flag, which only ORRERY_INCUBATING turns on", () => {
    for (const env of [{ ORRERY_INCUBATING: "docker-images" }, { ORRERY_INCUBATING: "all" }]) {
      expect(httpsConnectionsEnabled({ env })).toBe(true);
      expect(dockerImagesEnabled({ env })).toBe(true);
    }
    const settings = { env: { ORRERY_EXPERIMENTAL: "docker-images" }, optIns: { "docker-images": true } };
    expect(dockerImagesEnabled(settings)).toBe(false);
    expect(httpsConnectionsEnabled(settings)).toBe(false);
  });
});
