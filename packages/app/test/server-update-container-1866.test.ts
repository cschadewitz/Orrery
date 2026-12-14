/** The container view of `hello.deployment` (#1866): the image apart from its digest, and the short digest. */
import { describe, expect, it } from "vitest";
import { CONTAINER_SERVER_UPDATE, containerServerView, shortDigest } from "../src/server-update.js";

const DIGEST = `sha256:${"0123456789ab".repeat(5)}cdef`;

describe("containerServerView", () => {
  it("keeps the name and tag, and the digest apart", () => {
    expect(
      containerServerView({ kind: "container", image: `ghcr.io/x/orrery:0.9.0@${DIGEST}`, digest: DIGEST }),
    ).toEqual({ image: "ghcr.io/x/orrery:0.9.0", digest: DIGEST });
    expect(containerServerView({ kind: "container", image: "ghcr.io/x/orrery:0.9.0" })).toEqual({
      image: "ghcr.io/x/orrery:0.9.0",
    });
    // A pinned reference with no separate digest still gives one; a separate one alone is kept.
    expect(containerServerView({ kind: "container", image: `orrery@${DIGEST}` })).toEqual({
      image: "orrery",
      digest: DIGEST,
    });
    expect(containerServerView({ kind: "container", image: "orrery", digest: DIGEST })).toEqual({
      image: "orrery",
      digest: DIGEST,
    });
  });

  it("shortens a digest to its algorithm and twelve digits", () => {
    expect(shortDigest(DIGEST)).toBe("sha256:0123456789ab");
    expect(shortDigest("0123456789abcdef")).toBe("0123456789ab");
  });

  it("says how a container is updated, with no SSH", () => {
    expect(CONTAINER_SERVER_UPDATE).toBe(
      "This server runs in Docker. Update it by pulling a newer image and recreating the container.",
    );
  });
});
