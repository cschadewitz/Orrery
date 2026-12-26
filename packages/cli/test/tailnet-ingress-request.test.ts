/**
 * #1645: `orrery serve --tailnet-ingress` refuses to start unless the ingress may be enabled
 * (flag on, token authentication, a vetted Tailscale release), and prints the serve command.
 */
import { describe, expect, it } from "vitest";
import { tailnetIngressRequest } from "../src/commands/tailnet-ingress.js";

const ON = { env: { ORRERY_EXPERIMENTAL: "tailnet-https" } };
const vetted = {
  features: ON,
  platform: "linux" as const,
  exists: () => true,
  run: async (_file: string, args: readonly string[]) => ({
    kind: "exited" as const,
    code: 0,
    stdout: JSON.stringify(
      args[0] === "version"
        ? { majorMinorPatch: "1.104.6", short: "1.104.6", daemonLong: "1.104.6-tabc1234def" }
        : { CertDomains: ["box.tail1234.ts.net"] },
    ),
  }),
};

describe("tailnetIngressRequest", () => {
  it("is off without the flag", async () => {
    expect(await tailnetIngressRequest({}, vetted)).toBeUndefined();
    await expect(tailnetIngressRequest({ "tailnet-app-capability": "example.com/cap/x" }, vetted)).rejects.toThrow(
      /needs --tailnet-ingress/,
    );
  });

  it("returns the socket and the root serve command on a vetted host", async () => {
    expect(
      await tailnetIngressRequest(
        { "tailnet-ingress": "/srv/orrery/run/ingress.sock", "tailnet-app-capability": "example.com/cap/orrery" },
        vetted,
      ),
    ).toEqual({
      socketPath: "/srv/orrery/run/ingress.sock",
      appCapability: "example.com/cap/orrery",
      serveCommand:
        "sudo /usr/bin/tailscale serve --bg --https=443 --accept-app-caps=example.com/cap/orrery unix:/srv/orrery/run/ingress.sock",
      certDomain: "box.tail1234.ts.net",
    });
  });

  it("warns when the tailnet has no HTTPS certificate domain", async () => {
    const r = await tailnetIngressRequest(
      { "tailnet-ingress": "/srv/orrery/run/ingress.sock" },
      {
        ...vetted,
        run: async (_file, args) => ({
          kind: "exited",
          code: 0,
          stdout: JSON.stringify(
            args[0] === "version"
              ? { majorMinorPatch: "1.104.6", short: "1.104.6", daemonLong: "1.104.6-tabc1234def" }
              : { CertDomains: null },
          ),
        }),
      },
    );
    expect(r?.httpsWarning).toMatch(/HTTPS certificates/);
    expect(r?.certDomain).toBeUndefined();
  });

  it("quotes a socket path with spaces in the printed command", async () => {
    const r = await tailnetIngressRequest({ "tailnet-ingress": "/srv/my orrery/ingress.sock" }, vetted);
    expect(r?.serveCommand).toBe("sudo /usr/bin/tailscale serve --bg --https=443 'unix:/srv/my orrery/ingress.sock'");
  });

  it("refuses without the feature flag, with the unauthenticated mode, or on an unvetted release", async () => {
    const flags = { "tailnet-ingress": "/srv/orrery/run/ingress.sock" };
    await expect(tailnetIngressRequest(flags, { ...vetted, features: { env: {} } })).rejects.toThrow(/tailnet-https/);
    // The flag it was part of still turns it on.
    const before = { ...vetted, features: { env: { ORRERY_EXPERIMENTAL: "tailnet-hosts" } } };
    expect(await tailnetIngressRequest(flags, before)).toMatchObject({ socketPath: flags["tailnet-ingress"] });
    await expect(tailnetIngressRequest({ ...flags, "unauthenticated-loopback": true }, vetted)).rejects.toThrow(
      /token authentication/,
    );
    await expect(
      tailnetIngressRequest(flags, {
        ...vetted,
        run: async () => ({
          kind: "exited",
          code: 0,
          stdout: JSON.stringify({ majorMinorPatch: "1.102.0", short: "1.102.0", daemonLong: "1.102.0-tabc1234def" }),
        }),
      }),
    ).rejects.toThrow(/stays disabled: Tailscale 1\.102\.0 is not vetted/);
    // 1.106's build stamp is one this Orrery does not read: still said as the release it is.
    await expect(
      tailnetIngressRequest(flags, {
        ...vetted,
        run: async () => ({
          kind: "exited",
          code: 0,
          stdout: JSON.stringify({ majorMinorPatch: "1.106.6", short: "1.106.6", daemonLong: "1.106.6-1-tbd219a182" }),
        }),
      }),
    ).rejects.toThrow(/stays disabled: Tailscale 1\.106\.6 is not vetted/);
    await expect(tailnetIngressRequest(flags, { ...vetted, exists: () => false })).rejects.toThrow(/not installed/);
  });
});
