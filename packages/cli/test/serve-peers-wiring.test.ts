// `orrery serve`'s peer wiring helpers (#1855): the stdio shim reaches the daemon on loopback only.
import { describe, expect, it } from "vitest";
import { experimentalOptIns, FEATURES, featureWarning, parseOrreryConfig } from "@orrery/core";
import { PEER_STDIO_SHIM_FLAG, peerStdioShimOptedIn } from "../src/bootstrap.js";
import { loopbackEndpoint } from "../src/commands/index.js";

describe("loopbackEndpoint", () => {
  it("names loopback for a loopback or wildcard listener, and nothing for one bound elsewhere", () => {
    expect(loopbackEndpoint("127.0.0.1", 6722)).toBe("http://127.0.0.1:6722");
    expect(loopbackEndpoint("0.0.0.0", 1)).toBe("http://127.0.0.1:1");
    expect(loopbackEndpoint("localhost", 2)).toBe("http://127.0.0.1:2");
    expect(loopbackEndpoint("::1", 3)).toBe("http://[::1]:3");
    expect(loopbackEndpoint("[::]", 4)).toBe("http://[::1]:4");
    expect(loopbackEndpoint("100.64.0.7", 5)).toBeUndefined();
    expect(loopbackEndpoint("192.0.2.10", 6)).toBeUndefined();
  });
});

describe("peerStdioShimOptedIn (#1855)", () => {
  const on = { ORRERY_EXPERIMENTAL: "peer-collaboration" };

  it("is off by default, and on only with the owner's opt-in and peer collaboration both", () => {
    expect(peerStdioShimOptedIn(undefined, on)).toBe(false);
    expect(peerStdioShimOptedIn({}, on)).toBe(false);
    expect(peerStdioShimOptedIn({ "peer-stdio-shim": true }, on)).toBe(true);
    // The opt-in alone does nothing while peer collaboration is off.
    expect(peerStdioShimOptedIn({ "peer-stdio-shim": true }, {})).toBe(false);
    // Both opted in by the configuration, as an owner turns them on.
    expect(peerStdioShimOptedIn({ "peer-collaboration": true, "peer-stdio-shim": true }, {})).toBe(true);
    // Both named in ORRERY_EXPERIMENTAL instead of the config.
    expect(peerStdioShimOptedIn({}, { ORRERY_EXPERIMENTAL: "peer-collaboration,peer-stdio-shim" })).toBe(true);
    // Never by the incubating switch (peer collaboration is experimental now), nor its catch-all,
    // and never by another experimental flag.
    expect(peerStdioShimOptedIn({ "peer-stdio-shim": true }, { ORRERY_INCUBATING: "peer-collaboration" })).toBe(false);
    expect(peerStdioShimOptedIn({}, { ORRERY_INCUBATING: "all" })).toBe(false);
    expect(peerStdioShimOptedIn({ "tailnet-hosts": true }, on)).toBe(false);
  });

  it("is an experimental flag the configuration takes by name", () => {
    expect(FEATURES.find((flag) => flag.name === PEER_STDIO_SHIM_FLAG)).toMatchObject({
      stage: "experimental",
      issue: 1855,
    });
    expect(featureWarning(PEER_STDIO_SHIM_FLAG)).toMatch(/session token it can read/);
    // Not only what the agent runs: every process of the same OS account is inside the boundary.
    expect(featureWarning(PEER_STDIO_SHIM_FLAG)).toMatch(/any other process running as the same OS account/);
    expect(featureWarning(PEER_STDIO_SHIM_FLAG)).toMatch(/MCP over ACP needs no token/);
    expect(experimentalOptIns(parseOrreryConfig({ experimental: { "peer-stdio-shim": true } }))).toEqual({
      "peer-stdio-shim": true,
    });
  });
});
