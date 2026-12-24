/**
 * #1229: a `remotes[]` entry bound to a tailnet node (`tailnet: { node }`). Delegation and
 * enrollment dial the node's current address, looked up at connect time; the binding is part of
 * the enrolled route, so binding a remote (or binding it to another node) is enrolled again; and
 * a build without the experimental `tailnet-hosts` flag refuses the remote instead of dialling the
 * typed host.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { RemoteDaemonSpecSchema } from "@orrery/core";
import { delegationBinding, remoteProfile } from "../src/delegation/index.js";
import { routeOf, sameRoute, tailnetDial, type Enrollment } from "../src/delegation/enrollment.js";

const remote = (fields: Record<string, unknown> = {}) =>
  RemoteDaemonSpecSchema.parse({ id: "build-1", destination: "ci@build-1.example.ts.net", ...fields });

let saved: string | undefined;
beforeEach(() => {
  saved = process.env.ORRERY_EXPERIMENTAL;
  process.env.ORRERY_EXPERIMENTAL = "tailnet-hosts";
});
afterEach(() => {
  if (saved === undefined) delete process.env.ORRERY_EXPERIMENTAL;
  else process.env.ORRERY_EXPERIMENTAL = saved;
});

describe("a remote bound to a tailnet node", () => {
  it("is a connection profile bound to the node, named by destination's host when no name is given", () => {
    expect(remoteProfile(remote({ tailnet: { node: "nBuild1" } })).tailnet).toEqual({
      node: "nBuild1",
      name: "build-1.example.ts.net",
    });
    expect(remoteProfile(remote({ tailnet: { node: "nBuild1", name: "Build-1.Example.ts.net" } })).tailnet).toEqual({
      node: "nBuild1",
      name: "build-1.example.ts.net",
    });
    expect(remoteProfile(remote()).tailnet).toBeUndefined();
  });

  it("is refused without the tailnet-hosts flag, never dialled at the typed host", () => {
    delete process.env.ORRERY_EXPERIMENTAL;
    expect(() => remoteProfile(remote({ tailnet: { node: "nBuild1" } }))).toThrow(/needs? the tailnet-hosts feature/);
    // An unbound remote is unaffected.
    expect(remoteProfile(remote()).destination).toBe("ci@build-1.example.ts.net");
  });

  it("dials through the node's resolver; an unbound remote dials its destination", () => {
    expect(tailnetDial(remoteProfile(remote({ tailnet: { node: "nBuild1" } }))).resolveHost).toBeTypeOf("function");
    expect(tailnetDial(remoteProfile(remote())).resolveHost).toBeUndefined();
  });

  it("knows whose login approval pages count, bound or not: a daemon refuses such a login at once", () => {
    vi.stubEnv("ORRERY_TAILNET_LOGIN_ORIGIN", "https://headscale.example.org");
    try {
      for (const bound of [remote({ tailnet: { node: "nBuild1" } }), remote()])
        expect(tailnetDial(remoteProfile(bound)).approvalOrigins).toEqual(["https://headscale.example.org"]);
    } finally {
      vi.unstubAllEnvs();
    }
  });

  it("is part of the enrolled route: binding, or rebinding to another node, needs enrolling again", () => {
    const unbound = routeOf(remoteProfile(remote()));
    const bound = routeOf(remoteProfile(remote({ tailnet: { node: "nBuild1" } })));
    const other = routeOf(remoteProfile(remote({ tailnet: { node: "nBuild2" } })));
    expect(unbound).not.toHaveProperty("tailnet");
    expect(bound.tailnet).toBe("nBuild1");
    expect(sameRoute(bound, routeOf(remoteProfile(remote({ tailnet: { node: "nBuild1", name: "renamed" } }))))).toBe(
      true,
    );
    expect(sameRoute(unbound, bound)).toBe(false);
    expect(sameRoute(bound, other)).toBe(false);
  });

  it("keeps an unbound remote's delegation binding digest, and binds a bound one to its node", () => {
    const enrollment = {
      version: 1,
      profile: "build-1",
      route: routeOf(remoteProfile(remote())),
      keys: "k",
      workspaceId: "w",
      principalId: "p",
      credentialId: "c",
      enrolledAt: "2026-12-03T00:00:00Z",
    } as unknown as Enrollment;
    const agent = { workflow: "build" };
    const target = (fields: Record<string, unknown>) =>
      delegationBinding(enrollment, remoteProfile(remote(fields)), agent, "g").target;
    expect(target({})).toBe(target({}));
    expect(target({ tailnet: { node: "nBuild1" } })).not.toBe(target({}));
    expect(target({ tailnet: { node: "nBuild1" } })).not.toBe(target({ tailnet: { node: "nBuild2" } }));
  });
});
