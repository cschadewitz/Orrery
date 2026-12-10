/**
 * #1863: `orrery serve --proxy-socket <socket>` is behind the incubating `docker-images` flag,
 * needs token authentication, never combines with `--tailnet-ingress`, and reads no local
 * Tailscale (a container has none).
 */
import { describe, expect, it, vi } from "vitest";
import { proxySocketRequest, startNamespacePreflight } from "../src/commands/proxy-socket.js";

const on = { ORRERY_INCUBATING: "docker-images" };

describe("proxySocketRequest", () => {
  it("is nothing without the flag", () => {
    expect(proxySocketRequest({}, on)).toBeUndefined();
  });

  it("needs the docker-images feature", () => {
    expect(() => proxySocketRequest({ "proxy-socket": "/run/orrery/proxy/orrery.sock" }, {})).toThrow(/docker-images/);
    expect(() =>
      proxySocketRequest({ "proxy-socket": "/run/orrery/proxy/orrery.sock" }, { ORRERY_EXPERIMENTAL: "docker-images" }),
    ).toThrow(/docker-images/);
    expect(
      proxySocketRequest({ "proxy-socket": "/run/orrery/proxy/orrery.sock" }, { ORRERY_INCUBATING: "all" }),
    ).toEqual({
      socketPath: "/run/orrery/proxy/orrery.sock",
    });
  });

  it("refuses an empty path, the unauthenticated mode and the tailnet ingress beside it", () => {
    expect(() => proxySocketRequest({ "proxy-socket": "" }, on)).toThrow(/path/);
    expect(() => proxySocketRequest({ "proxy-socket": "/s.sock", "unauthenticated-loopback": true }, on)).toThrow(
      /token authentication/,
    );
    expect(() => proxySocketRequest({ "proxy-socket": "/s.sock", "tailnet-ingress": "/t.sock" }, on)).toThrow(
      /same listener/,
    );
  });

  it("returns the socket path to listen on", () => {
    expect(proxySocketRequest({ "proxy-socket": "/run/orrery/proxy/orrery.sock" }, on)).toEqual({
      socketPath: "/run/orrery/proxy/orrery.sock",
    });
  });
});

/** #1862: `orrery serve`'s agent namespace preflight runs only with `docker-images`, on Linux. */
describe("startNamespacePreflight", () => {
  const passed = () => vi.fn(async () => ({ available: true as const, via: "bubblewrap" as const }));

  it("probes nothing and prints nothing with the flag off, or off Linux", () => {
    for (const env of [{}, { ORRERY_EXPERIMENTAL: "docker-images" }, { ORRERY_EXPERIMENTAL: "tailnet-hosts" }]) {
      const probe = passed();
      expect(startNamespacePreflight({ env, platform: "linux", probe })).toBeUndefined();
      expect(probe).not.toHaveBeenCalled();
    }
    const probe = passed();
    expect(startNamespacePreflight({ env: on, platform: "darwin", probe })).toBeUndefined();
    expect(probe).not.toHaveBeenCalled();
  });

  it("prints the advisory preflight line with the flag on, and a failure as a warning", async () => {
    const probe = passed();
    await expect(startNamespacePreflight({ env: on, platform: "linux", probe })).resolves.toEqual({
      line: expect.stringMatching(/^agent namespace preflight: passed via bubblewrap \(advisory: /),
      warning: false,
    });
    expect(probe).toHaveBeenCalledTimes(1);
    await expect(
      startNamespacePreflight({
        env: on,
        platform: "linux",
        probe: async () => ({ available: false, reason: "no root-owned bwrap or unshare in /usr/bin or /bin" }),
      }),
    ).resolves.toEqual({
      line: expect.stringMatching(/^agent namespace preflight: failed \(no root-owned bwrap.*\) \(advisory: /),
      warning: true,
    });
  });
});
