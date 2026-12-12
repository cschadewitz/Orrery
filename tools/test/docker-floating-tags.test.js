// The server image's floating tags (#1866, tools/docker/floating-tags.mjs): `latest` and `X.Y`
// follow the server stable ring, `preview` the preview ring, and none ever moves back.
import { createHash } from "node:crypto";
import { describe, expect, it } from "vitest";
import { compareVersions, decide, move, ringAllows, tagsFor } from "../docker/floating-tags.mjs";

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
    // Like Registry.tag: its own preparatory reads, then the caller's check at the write
    // boundary, then the write.
    async tag(digest, tag, { floating, beforeWrite }) {
      expect(floating).toBe(true);
      expect(typeof beforeWrite).toBe("function");
      await this.manifest(digest);
      await this.manifest(tag);
      await beforeWrite();
      named.set(tag, digest);
      moves.push(tag);
    },
  };
}

/** rings.json with the server RING offering VERSION to everyone (and optional extras). */
const offering = (ring, version, extra = {}) => ({
  format: 1,
  rings: {},
  server: { internal: { version }, [ring]: { version, ...extra } },
});

/**
 * A fake feed: readRings returns STATES in turn (the last one from then on), the way the
 * live rings.json would read at each check. Nothing here touches a real bucket or registry.
 */
function fakeFeed(...states) {
  const feed = { reads: 0 };
  feed.readRings = async () => structuredClone(states[Math.min(feed.reads++, states.length - 1)]);
  return feed;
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
      readRings: fakeFeed(offering("stable", "0.10.1")).readRings,
      say: (l) => lines.push(l),
    });
    expect(results.map((r) => r.action)).toEqual(["move", "move"]);
    expect(registry.named.get("latest")).toBe(registry.digests["0.10.1"]);
    expect(registry.named.get("0.10")).toBe(registry.digests["0.10.1"]);
    expect(lines).toEqual([
      "ring: server stable ring offers 0.10.1 to everyone",
      "latest: moved from 0.10.0",
      "0.10: moved from 0.10.0",
    ]);
  });

  it("sets a line's first X.Y tag and refuses to move latest back", async () => {
    const registry = fakeRegistry(["0.9.5", "0.10.0"], { latest: "0.10.0", 0.9: "0.9.4" });
    registry.named.set("0.9", undefined);
    const results = await move({
      registry,
      ring: "stable",
      version: "0.9.5",
      digest: registry.digests["0.9.5"],
      readRings: fakeFeed(offering("stable", "0.9.5")).readRings,
    });
    expect(results.map((r) => [r.tag, r.action])).toEqual([
      ["latest", "refuse"],
      ["0.9", "set"],
    ]);
    expect(registry.named.get("latest")).toBe(registry.digests["0.10.0"]);
  });

  it("changes nothing on a dry run or a repeat", async () => {
    const registry = fakeRegistry(["0.10.0-rc.1", "0.10.0-rc.2"], { preview: "0.10.0-rc.1" });
    const { readRings } = fakeFeed(offering("preview", "0.10.0-rc.2"));
    const dry = await move({
      registry,
      ring: "preview",
      version: "0.10.0-rc.2",
      digest: registry.digests["0.10.0-rc.2"],
      readRings,
      dryRun: true,
    });
    expect(dry.map((r) => r.action)).toEqual(["move"]);
    expect(registry.moves).toEqual([]);
    await move({
      registry,
      ring: "preview",
      version: "0.10.0-rc.2",
      digest: registry.digests["0.10.0-rc.2"],
      readRings,
    });
    const again = await move({
      registry,
      ring: "preview",
      version: "0.10.0-rc.2",
      digest: registry.digests["0.10.0-rc.2"],
      readRings,
    });
    expect(again.map((r) => r.action)).toEqual(["keep"]);
    expect(registry.moves).toEqual(["preview"]);
  });

  it("refuses a digest that is not the promoted version", async () => {
    const registry = fakeRegistry(["0.10.0", "0.10.1"], {});
    await expect(
      move({
        registry,
        ring: "stable",
        version: "0.10.1",
        digest: registry.digests["0.10.0"],
        readRings: fakeFeed(offering("stable", "0.10.1")).readRings,
      }),
    ).rejects.toThrow(/is version 0.10.0, not 0.10.1/);
  });

  it("cannot run without the feed's live ring state", async () => {
    const registry = fakeRegistry(["0.10.1"], {});
    await expect(
      move({ registry, ring: "stable", version: "0.10.1", digest: registry.digests["0.10.1"] }),
    ).rejects.toThrow(/live ring state/);
    expect(registry.moves).toEqual([]);
  });
});

describe("the live ring state authorizes every write, not the dispatch", () => {
  it("allows only the server ring's full version, with the servers running", () => {
    expect(ringAllows(offering("stable", "0.10.1"), "stable", "0.10.1")).toMatchObject({ ok: true });
    // A newer version rolling out on top does not take the full version away.
    expect(
      ringAllows(offering("stable", "0.10.1", { rollout: { version: "0.10.2", percent: 10 } }), "stable", "0.10.1"),
    ).toMatchObject({ ok: true });
    // Only rolled out, never at 100%: a manual dispatch for it is refused.
    expect(
      ringAllows(offering("stable", "0.10.0", { rollout: { version: "0.10.1", percent: 50 } }), "stable", "0.10.1"),
    ).toMatchObject({
      ok: false,
      note: expect.stringMatching(/offers 0.10.0 to everyone, not 0.10.1 \(0.10.1 is only at 50%\)/),
    });
    // The desktop channel at 100% says nothing about servers.
    expect(ringAllows({ format: 1, rings: { stable: { version: "0.10.1" } } }, "stable", "0.10.1")).toMatchObject({
      ok: false,
      note: expect.stringMatching(/offers nothing to everyone/),
    });
    expect(ringAllows({ ...offering("stable", "0.10.1"), serverStop: true }, "stable", "0.10.1")).toMatchObject({
      ok: false,
      note: expect.stringMatching(/servers are stopped/),
    });
    expect(ringAllows({ format: 2 }, "stable", "0.10.1")).toMatchObject({
      ok: false,
      note: expect.stringMatching(/unreadable/),
    });
  });

  it("moves nothing when the ring changes after the dispatch", async () => {
    // Dispatched for 0.10.1 at 100%; by the time the run starts the ring offers 0.10.2.
    for (const later of [
      offering("stable", "0.10.2"),
      { ...offering("stable", "0.10.1"), serverStop: true },
      offering("stable", "0.10.0", { rollout: { version: "0.10.1", percent: 5 } }),
    ]) {
      const registry = fakeRegistry(["0.10.0", "0.10.1"], { latest: "0.10.0", "0.10": "0.10.0" });
      const feed = fakeFeed(later);
      await expect(
        move({
          registry,
          ring: "stable",
          version: "0.10.1",
          digest: registry.digests["0.10.1"],
          readRings: feed.readRings,
        }),
      ).rejects.toThrow(/no tag moves/);
      expect(registry.moves).toEqual([]);
      expect(registry.named.get("latest")).toBe(registry.digests["0.10.0"]);
    }
  });

  it("rechecks immediately before each registry write and stops at the first refusal", async () => {
    // The ring still offers 0.10.1 at the start and before `latest`; the servers are stopped
    // before `0.10` is written.
    const registry = fakeRegistry(["0.10.0", "0.10.1"], { latest: "0.10.0", "0.10": "0.10.0" });
    const feed = fakeFeed(offering("stable", "0.10.1"), offering("stable", "0.10.1"), {
      ...offering("stable", "0.10.1"),
      serverStop: true,
    });
    await expect(
      move({
        registry,
        ring: "stable",
        version: "0.10.1",
        digest: registry.digests["0.10.1"],
        readRings: feed.readRings,
      }),
    ).rejects.toThrow(/servers are stopped/);
    expect(registry.moves).toEqual(["latest"]);
    expect(registry.named.get("0.10")).toBe(registry.digests["0.10.0"]);
    expect(feed.reads).toBe(3);
  });

  it("checks the ring on a dry run too, and reads it once per write otherwise", async () => {
    const registry = fakeRegistry(["0.10.0", "0.10.1"], { latest: "0.10.0" });
    const halted = fakeFeed(offering("stable", "0.10.0"));
    await expect(
      move({
        registry,
        ring: "stable",
        version: "0.10.1",
        digest: registry.digests["0.10.1"],
        readRings: halted.readRings,
        dryRun: true,
      }),
    ).rejects.toThrow(/offers 0.10.0 to everyone/);
    const live = fakeFeed(offering("stable", "0.10.1"));
    await move({
      registry,
      ring: "stable",
      version: "0.10.1",
      digest: registry.digests["0.10.1"],
      readRings: live.readRings,
    });
    expect(live.reads).toBe(3); // the start, then right before `latest` and before `0.10`
    expect(registry.moves).toEqual(["latest", "0.10"]);
  });
});
