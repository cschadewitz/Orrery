/**
 * #1866 (protocol 2.160): a daemon in Orrery's server image reports `hello.deployment` as
 * `{ kind: "container", image, digest? }`, still only to a caller holding `config.read`, and
 * leaves it out for a client answered in an older minor, which parses `kind` as `managed` only.
 */
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { HelloResultSchema, PROTOCOL_VERSION } from "@orrery/protocol";
import { harness, type Harness } from "./security-harness.js";

const DIGEST = `sha256:${"0f".repeat(32)}`;
const CONTAINER = {
  kind: "container" as const,
  image: `ghcr.io/example/orrery-server:0.9.0@${DIGEST}`,
  digest: DIGEST,
};

let h: Harness;
beforeAll(async () => {
  h = await harness({}, undefined, { deployment: CONTAINER });
});
afterAll(async () => {
  await h.close();
});

const hello = async (token: string, minor: number) =>
  (await h.rpc(token, "hello", { client: "t/1", protocol: { major: 2, minor } })).body.result as Record<
    string,
    unknown
  >;

describe("hello.deployment for a container (#1866)", () => {
  it("reports the image and its digest to a current client holding config.read", async () => {
    const owner = await hello(h.tokens.owner, PROTOCOL_VERSION.minor);
    expect(owner.deployment).toEqual(CONTAINER);
    expect(HelloResultSchema.parse(owner).deployment).toEqual(CONTAINER);
  });

  it("is the operator's, like the store's path", async () => {
    expect((await hello(h.tokens.alice, PROTOCOL_VERSION.minor)).deployment).toBeUndefined();
    expect((await hello(h.tokens.viewer, PROTOCOL_VERSION.minor)).deployment).toBeUndefined();
  });

  it("is left out for a client older than 2.160, whose hello then still parses", async () => {
    // The daemon answers in its own 2.160; the client still parses with its 2.159 schema.
    const older = await hello(h.tokens.owner, 159);
    expect(older.protocol).toEqual(PROTOCOL_VERSION);
    expect(older.deployment).toBeUndefined();
    expect(older.storeDir).toBe("/srv/store");
  });
});
