/** #1866 (protocol 2.160): the `container` kind of `hello.deployment`, and who may be sent it. */
import { describe, expect, it } from "vitest";
import {
  CONTAINER_DEPLOYMENT_SINCE,
  ContainerDeploymentSchema,
  DeploymentSchema,
  deploymentForReader,
  HelloResultSchema,
  ManagedDeploymentSchema,
  PROTOCOL_VERSION,
  isCompatible,
} from "../src/index.js";

const DIGEST = `sha256:${"ab".repeat(32)}`;
const container = { kind: "container" as const, image: "ghcr.io/example/orrery-server:0.9.0", digest: DIGEST };
const managed = {
  kind: "managed" as const,
  adapter: "/opt/orrery/orrery-release.py",
  manifest: "/etc/orrery/deployment.json",
};
const hello = (deployment: unknown) => ({
  protocol: PROTOCOL_VERSION,
  orreryVersion: "0.9.0",
  capabilities: [],
  deployment,
});

describe("the container deployment (#1866)", () => {
  it("keeps the deployment boundary at 2.160", () => {
    expect(isCompatible(CONTAINER_DEPLOYMENT_SINCE, PROTOCOL_VERSION)).toBe(true);
    expect(CONTAINER_DEPLOYMENT_SINCE).toEqual({ major: 2, minor: 160 });
  });

  it("takes image references as docker pull does, with or without a tag, port or digest", () => {
    for (const image of [
      "orrery",
      "library/orrery-server",
      "ghcr.io/example/orrery-server:0.9.0",
      "localhost:5000/orrery_server:latest",
      `registry.example.com/a/b/orrery-server@${DIGEST}`,
      `ghcr.io/example/orrery-server:0.9.0-rc.1@${DIGEST}`,
    ])
      expect(ContainerDeploymentSchema.safeParse({ kind: "container", image }).success, image).toBe(true);
  });

  it("refuses whitespace, shell characters, upper-case paths, bad digests and anything unbounded", () => {
    for (const image of [
      "",
      " orrery",
      "orrery server",
      "orrery\n",
      "orrery;reboot",
      "Orrery",
      "/orrery",
      "orrery/",
      "orrery:",
      "orrery@sha256:abc",
      `orrery@sha512:${"ab".repeat(32)}`,
      `ghcr.io/${"a".repeat(600)}`,
    ])
      expect(ContainerDeploymentSchema.safeParse({ kind: "container", image }).success, image).toBe(false);
    for (const digest of ["sha256:abc", `sha256:${"AB".repeat(32)}`, `md5:${"ab".repeat(32)}`, `${"ab".repeat(32)}`])
      expect(ContainerDeploymentSchema.safeParse({ ...container, digest }).success, digest).toBe(false);
  });

  it("is one kind of hello.deployment beside the managed one", () => {
    expect(DeploymentSchema.parse(container)).toEqual(container);
    expect(DeploymentSchema.parse(managed)).toEqual(managed);
    expect(HelloResultSchema.parse(hello(container)).deployment).toEqual(container);
    expect(HelloResultSchema.parse(hello(managed)).deployment).toEqual(managed);
    expect(HelloResultSchema.safeParse(hello({ kind: "systemd" })).success).toBe(false);
    // What a 2.159 client parses with: a container deployment would fail its whole hello.
    expect(ManagedDeploymentSchema.safeParse(container).success).toBe(false);
  });

  it("is withheld from a client older than 2.160; a managed one never is", () => {
    expect(deploymentForReader(container, { major: 2, minor: 160 })).toEqual(container);
    expect(deploymentForReader(container, { major: 3, minor: 0 })).toEqual(container);
    expect(deploymentForReader(container, { major: 2, minor: 159 })).toBeUndefined();
    expect(deploymentForReader(container, { major: 1, minor: 200 })).toBeUndefined();
    expect(deploymentForReader(managed, { major: 2, minor: 2 })).toEqual(managed);
  });
});
