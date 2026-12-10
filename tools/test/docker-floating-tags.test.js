// The server image's floating tags (#1866, tools/docker/floating-tags.mjs): `latest` and `X.Y`
// follow the server stable ring, `preview` the preview ring, and none ever moves back.
import { createHash } from "node:crypto";
import { describe, expect, it } from "vitest";
import { compareVersions, decide, move, tagsFor } from "../docker/floating-tags.mjs";

const sha = (text) => `sha256:${createHash("sha256").update(text).digest("hex")}`;

/** An in-memory registry with one index per version and the given tags. */
function fakeRegistry(versions, tags) {
  const manifests = new Map();
  const digests = {};
  for (const version of versions) {
    const raw = Buffer.from(
      JSON.stringify({ schemaVersion: 2, annotations: { "org.opencontainers.image.version": version } }),
    );
    digests[version] = sha(raw);
    manifests.set(sha(raw), { raw, digest: sha(raw) });
  }
  const named = new Map(Object.entries(tags).map(([tag, version]) => [tag, digests[version]]));
  const moves = [];
  return {
    image: "ghcr.io/o/orrery-server",
    digests,
    named,
    moves,
    async manifest(ref) {
      return manifests.get(ref.startsWith("sha256:") ? ref : named.get(ref)) ?? null;
    },
    async blob() {
      throw new Error("no config needed");
    },
    async tag(digest, tag, { floating }) {
      expect(floating).toBe(true);
      named.set(tag, digest);
      moves.push(tag);
    },
  };
}

describe("versions and tags", () => {
  it("orders versions, a final after its candidates", () => {
    expect(compareVersions("0.10.1", "0.10.0")).toBeGreaterThan(0);
    expect(compareVersions("0.10.0", "0.10.0-rc.3")).toBeGreaterThan(0);
    expect(compareVersions("0.10.0-rc.2", "0.10.0-rc.10")).toBeLessThan(0);
    expect(compareVersions("0.9.12", "0.10.0")).toBeLessThan(0);
    expect(compareVersions("1.0.0", "1.0.0")).toBe(0);
    expect(() => compareVersions("latest", "1.0.0")).toThrow(/not a release version/);
  });

  it("moves latest and X.Y with stable, preview with preview, nothing for internal", () => {
    expect(tagsFor("stable", "0.10.2")).toEqual(["latest", "0.10"]);
    expect(tagsFor("preview", "0.11.0-rc.1")).toEqual(["preview"]);
    expect(() => tagsFor("stable", "0.11.0-rc.1")).toThrow(/never takes a prerelease/);
    expect(() => tagsFor("internal", "0.10.2")).toThrow(/no floating tag/);
  });

  it("never moves a tag back, or to other bytes of the same version", () => {
    const at = (current, currentDigest = "sha256:old") => ({
      version: "0.10.1",
      digest: "sha256:new",
      current,
      currentDigest,
    });
    expect(decide("latest", at(null))).toMatchObject({ action: "set" });
    expect(decide("latest", at("0.10.0"))).toMatchObject({ action: "move" });
    expect(decide("latest", at("0.10.2"))).toMatchObject({ action: "refuse" });
    expect(decide("latest", at("0.10.1"))).toMatchObject({ action: "refuse" });
    expect(decide("latest", at("0.10.1", "sha256:new"))).toMatchObject({ action: "keep" });
  });
});

describe("move", () => {
  it("moves latest and X.Y to the promoted version's digest", async () => {
    const registry = fakeRegistry(["0.10.0", "0.10.1"], { latest: "0.10.0", "0.10": "0.10.0" });
    const lines = [];
    const results = await move({
      registry,
      ring: "stable",
      version: "0.10.1",
      digest: registry.digests["0.10.1"],
      say: (l) => lines.push(l),
    });
    expect(results.map((r) => r.action)).toEqual(["move", "move"]);
    expect(registry.named.get("latest")).toBe(registry.digests["0.10.1"]);
    expect(registry.named.get("0.10")).toBe(registry.digests["0.10.1"]);
    expect(lines).toEqual(["latest: moved from 0.10.0", "0.10: moved from 0.10.0"]);
  });

  it("sets a line's first X.Y tag and refuses to move latest back", async () => {
    const registry = fakeRegistry(["0.9.5", "0.10.0"], { latest: "0.10.0", 0.9: "0.9.4" });
    registry.named.set("0.9", undefined);
    const results = await move({ registry, ring: "stable", version: "0.9.5", digest: registry.digests["0.9.5"] });
    expect(results.map((r) => [r.tag, r.action])).toEqual([
      ["latest", "refuse"],
      ["0.9", "set"],
    ]);
    expect(registry.named.get("latest")).toBe(registry.digests["0.10.0"]);
  });

  it("changes nothing on a dry run or a repeat", async () => {
    const registry = fakeRegistry(["0.10.0-rc.1", "0.10.0-rc.2"], { preview: "0.10.0-rc.1" });
    const dry = await move({
      registry,
      ring: "preview",
      version: "0.10.0-rc.2",
      digest: registry.digests["0.10.0-rc.2"],
      dryRun: true,
    });
    expect(dry.map((r) => r.action)).toEqual(["move"]);
    expect(registry.moves).toEqual([]);
    await move({ registry, ring: "preview", version: "0.10.0-rc.2", digest: registry.digests["0.10.0-rc.2"] });
    const again = await move({
      registry,
      ring: "preview",
      version: "0.10.0-rc.2",
      digest: registry.digests["0.10.0-rc.2"],
    });
    expect(again.map((r) => r.action)).toEqual(["keep"]);
    expect(registry.moves).toEqual(["preview"]);
  });

  it("refuses a digest that is not the promoted version", async () => {
    const registry = fakeRegistry(["0.10.0", "0.10.1"], {});
    await expect(
      move({ registry, ring: "stable", version: "0.10.1", digest: registry.digests["0.10.0"] }),
    ).rejects.toThrow(/is version 0.10.0, not 0.10.1/);
  });
});
