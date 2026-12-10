/**
 * #1863: `orrery serve --proxy-socket <socket>` is behind the incubating `docker-images` flag,
 * needs token authentication, never combines with `--tailnet-ingress`, and reads no local
 * Tailscale (a container has none).
 */
import { describe, expect, it } from "vitest";
import { proxySocketRequest } from "../src/commands/proxy-socket.js";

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
