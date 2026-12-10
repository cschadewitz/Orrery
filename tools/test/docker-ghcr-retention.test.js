// GHCR retention for the server image (#1867), tools/docker/ghcr-retention.mjs, against a recorded
// package listing (fixtures/ghcr-retention/listing.json: finals, rcs, a floating `preview` on an
// rc, a draft's recorded untagged index, stopped and fresh runs, a rerun sharing a manifest with a
// final, cosign signatures by tag and attestations through the referrers tag, a stray signature).
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { describe, expect, it } from "vitest";
import { collect, plan, recordsIn, remove, RETENTION } from "../docker/ghcr-retention.mjs";

const FIXTURE = new URL("./fixtures/ghcr-retention/listing.json", import.meta.url);
const recorded = () => JSON.parse(readFileSync(FIXTURE, "utf8"));
const IMAGE = "ghcr.io/cschadewitz/orrery-server";
const FINAL = /^\d+\.\d+\.\d+$/;
const FLOATING = /^(latest|preview|\d+\.\d+)$/;

/** The index digest of the image tagged TAG, or with no tags and the given children's names. */
const tagged = (listing, tag) => listing.versions.find((v) => v.tags.includes(tag)).digest;

/** Every version that refers to DIGEST, by OCI subject or by a sha256-HEX[.sig|.att] tag. */
function referrersOf(listing, digest) {
  return listing.versions
    .filter(
      (v) =>
        listing.manifests[v.digest].subject === digest ||
        v.tags.some((t) => t.replace(/\.(sig|att|sbom)$/, "") === `sha256-${digest.slice(7)}`),
    )
    .map((v) => v.digest);
}

describe("the retention plan of a recorded listing", () => {
  const listing = recorded();
  const result = plan(listing);
  const chosen = new Set(result.delete.map((item) => item.digest));
  const roots = new Set(result.delete.map((item) => item.root));

  it("uses the numbers #1867 proposed", () => {
    expect(RETENTION).toEqual({ untaggedDays: 14, rcDays: 30 });
    expect(result.policy).toEqual(RETENTION);
  });

  it("chooses an old untagged run, an rc whose final is 30 days old, and a rerun's own manifests", () => {
    expect([...roots].sort()).toEqual(
      [
        tagged(listing, "0.10.0-rc.1"),
        // The stopped run: untagged, 57 days old, no record.
        result.delete.find((i) => i.reason.startsWith("untagged for 57 days")).root,
        // The rerun: untagged, 56 days old.
        result.delete.find((i) => i.reason.startsWith("untagged for 56 days")).root,
      ].sort(),
    );
    expect(result.delete).toHaveLength(13);
    expect(result.orphans).toEqual([listing.versions.find((v) => v.tags[0]?.startsWith("sha256-dede")).digest]);
  });

  it("never chooses a final, a floating tag's target or anything they hold", () => {
    for (const version of listing.versions.filter((v) => v.tags.some((t) => FINAL.test(t) || FLOATING.test(t)))) {
      expect(chosen.has(version.digest)).toBe(false);
      for (const child of listing.manifests[version.digest].children) expect(chosen.has(child)).toBe(false);
      for (const referrer of referrersOf(listing, version.digest)) expect(chosen.has(referrer)).toBe(false);
    }
    // The rerun's amd64 manifest is the final's: kept, while the rerun's own index and arm64 go.
    const final = tagged(listing, "0.10.0");
    expect(chosen.has(listing.manifests[final].children[0])).toBe(false);
  });

  it("never chooses a recorded digest, except an rc's image once its final is 30 days old", () => {
    for (const release of listing.releases)
      for (const digest of release.records) expect(chosen.has(digest)).toBe(release.name === "v0.10.0-rc.1");
    // v0.10.0-rc.2 is the line's last rc; v0.11.0's draft index is untagged but recorded.
    expect(result.kept.map((k) => k.reason)).toEqual(
      expect.arrayContaining(["0.10.0-rc.2 is line 0.10's last rc", "untagged, recorded by v0.11.0"]),
    );
  });

  it("deletes a signature or attestation only with its subject, and before it", () => {
    const position = new Map(result.delete.map((item, i) => [item.digest, i]));
    for (const version of listing.versions) {
      const byTag = version.tags.map((t) => /^sha256-([0-9a-f]{64})/.exec(t)).find(Boolean);
      const subject = listing.manifests[version.digest].subject ?? (byTag && `sha256:${byTag[1]}`);
      if (!subject || result.orphans.includes(version.digest)) continue;
      expect(chosen.has(version.digest)).toBe(chosen.has(subject));
      if (chosen.has(subject)) expect(position.get(version.digest)).toBeLessThan(position.get(subject));
    }
  });

  it("chooses the same versions every time for the same listing", () => {
    expect(plan(recorded())).toEqual(result);
    expect(plan(JSON.parse(JSON.stringify(listing)))).toEqual(result);
  });

  it("keeps what a tag, a record or a younger final protects", () => {
    const rc1 = tagged(listing, "0.10.0-rc.1");
    const changed = (edit) => {
      const copy = recorded();
      edit(copy);
      return new Set(plan(copy).delete.map((item) => item.root));
    };
    expect(changed((l) => l.versions.find((v) => v.digest === rc1).tags.push("preview")).has(rc1)).toBe(false);
    expect(
      changed((l) => (l.releases.find((r) => r.name === "v0.10.0").publishedAt = "2027-02-01T00:00:00Z")).has(rc1),
    ).toBe(false);
    const stopped = result.delete.find((i) => i.reason.startsWith("untagged for 57 days")).root;
    expect(changed((l) => l.releases[0].records.push(stopped)).has(stopped)).toBe(false);
    expect(changed((l) => (l.collectedAt = "2027-01-12T00:00:00Z")).size).toBe(0);
  });

  it("refuses a listing it cannot judge", () => {
    const copy = recorded();
    copy.versions.push({ ...copy.versions[0], id: 1 });
    expect(() => plan(copy)).toThrow(/two package versions hold/);
    const missing = recorded();
    delete missing.manifests[missing.versions[0].digest];
    expect(() => plan(missing)).toThrow(/no manifest was read/);
  });
});

/** A fake GitHub API over a package's VERSIONS: GET versions (paged), GET/DELETE one. */
function fakeApi(versions, { releases = [], missing = false } = {}) {
  const calls = [];
  const api = async (method, path, { ok = [200] } = {}) => {
    calls.push(`${method} ${path}`);
    if (missing) {
      if (ok.includes(404)) return null;
      throw Object.assign(new Error("404"), { status: 404 });
    }
    const one = /\/versions\/(\d+)$/.exec(path);
    if (one) {
      const version = versions.find((v) => v.id === Number(one[1]));
      if (method === "DELETE") {
        versions.splice(versions.indexOf(version), 1);
        return null;
      }
      return version ?? null;
    }
    const page = Number(/[?&]page=(\d+)/.exec(path)[1]);
    if (path.startsWith("/repos/")) return page === 1 ? releases : [];
    return versions.slice((page - 1) * 100, page * 100);
  };
  return { api, calls };
}

const apiVersion = (v) => ({
  id: v.id,
  name: v.digest,
  created_at: v.created,
  updated_at: v.updated,
  metadata: { container: { tags: v.tags } },
});

describe("deleting a plan", () => {
  it("deletes exactly the planned versions, in order, and nothing else", async () => {
    const listing = recorded();
    const result = plan(listing);
    const versions = listing.versions.map(apiVersion);
    const { api, calls } = fakeApi(versions);
    const done = await remove(result, { image: IMAGE, api });
    expect([...done]).toEqual(result.delete.map((item) => item.id));
    expect(calls.filter((c) => c.startsWith("DELETE"))).toEqual(
      result.delete.map((item) => `DELETE /users/cschadewitz/packages/container/orrery-server/versions/${item.id}`),
    );
    expect(versions).toHaveLength(listing.versions.length - result.delete.length);
  });

  it("deletes nothing when a planned version changed since the plan", async () => {
    const listing = recorded();
    const result = plan(listing);
    const versions = listing.versions.map(apiVersion);
    versions.find((v) => v.id === result.delete.at(-1).id).metadata.container.tags.push("latest");
    const { api, calls } = fakeApi(versions);
    await expect(remove(result, { image: IMAGE, api })).rejects.toThrow(/changed since the plan.*nothing deleted/);
    expect(calls.some((c) => c.startsWith("DELETE"))).toBe(false);
  });

  it("skips a version already gone", async () => {
    const listing = recorded();
    const result = plan(listing);
    const versions = listing.versions.map(apiVersion).filter((v) => v.id !== result.delete[0].id);
    const done = await remove(result, { image: IMAGE, api: fakeApi(versions).api });
    expect(done.size).toBe(result.delete.length - 1);
  });
});

describe("collecting a listing", () => {
  it("reads versions, manifests and every release's image records", async () => {
    const index = `sha256:${"a".repeat(64)}`;
    const child = `sha256:${"b".repeat(64)}`;
    const raw = {
      [index]: { mediaType: "application/vnd.oci.image.index.v1+json", manifests: [{ digest: child }] },
      [child]: { mediaType: "application/vnd.oci.image.manifest.v1+json", subject: { digest: index } },
    };
    const registry = {
      manifest: async (digest) => ({ raw: Buffer.from(JSON.stringify(raw[digest])), digest }),
    };
    const versions = [
      { id: 1, digest: index, tags: ["1.0.0"], created: "2027-01-01T00:00:00Z", updated: "2027-01-01T00:00:00Z" },
      { id: 2, digest: child, tags: [], created: "2027-01-01T00:00:00Z", updated: "2027-01-01T00:00:00Z" },
    ].map(apiVersion);
    const releases = [
      {
        name: "v1.0.0",
        draft: true,
        prerelease: false,
        published_at: null,
        body: `x <!-- orrery-image-run: 7 ${index} -->`,
      },
    ];
    const listing = await collect({
      image: IMAGE,
      repo: "cschadewitz/Orrery",
      api: fakeApi(versions, { releases }).api,
      registry,
      now: new Date("2027-02-01T00:00:00Z"),
    });
    expect(listing.collectedAt).toBe("2027-02-01T00:00:00.000Z");
    expect(Object.keys(listing.manifests)).toEqual([index, child]);
    expect(listing.manifests[index].children).toEqual([child]);
    expect(listing.manifests[child].subject).toBe(index);
    expect(listing.releases).toEqual([
      { name: "v1.0.0", draft: true, prerelease: false, publishedAt: null, records: [index] },
    ]);
    // Bytes the registry answers for another digest are refused.
    const lying = { manifest: async () => ({ raw: Buffer.from("{}"), digest: child }) };
    await expect(
      collect({ image: IMAGE, repo: "cschadewitz/Orrery", api: fakeApi(versions).api, registry: lying }),
    ).rejects.toThrow(/answered/);
  });

  it("says so when the package does not exist yet, and plans nothing", async () => {
    const listing = await collect({ image: IMAGE, repo: "r/r", api: fakeApi([], { missing: true }).api, registry: {} });
    expect(listing.note).toMatch(/does not exist yet/);
    expect(plan(listing).delete).toEqual([]);
  });

  it("reads image records from release notes", () => {
    const a = `sha256:${"1".repeat(64)}`;
    expect(recordsIn(`n\n<!-- orrery-image-run: 12 ${a} -->\n<!-- orrery-server-run: 1 x -->`)).toEqual([a]);
    expect(recordsIn(null)).toEqual([]);
  });
});

describe("ghcr-retention.yml", () => {
  const { parse } = createRequire(new URL("../../packages/cli/package.json", import.meta.url))("yaml");
  const wf = parse(readFileSync(new URL("../../.github/workflows/ghcr-retention.yml", import.meta.url), "utf8"));

  it("runs weekly and on dispatch with a dry run, from main only", () => {
    expect(wf.on.schedule).toHaveLength(1);
    expect(wf.on.workflow_dispatch.inputs.dry_run).toMatchObject({ type: "boolean", default: false });
    expect(wf.jobs.plan.if).toBe("github.ref == 'refs/heads/main'");
    expect(wf.jobs.delete.if).toContain("github.ref == 'refs/heads/main'");
    expect(wf.jobs.delete.if).toContain("!inputs.dry_run");
  });

  it("gives packages: write to the delete job only, which deletes only the plan's versions", () => {
    expect(wf.permissions).toEqual({ contents: "read" });
    expect(wf.jobs.plan.permissions).toEqual({ contents: "write", packages: "read" });
    expect(wf.jobs.delete.permissions).toEqual({ contents: "read", packages: "write" });
    expect(wf.jobs.delete.needs).toBe("plan");
    const run = wf.jobs.delete.steps.at(-1).run;
    expect(run).toContain("ghcr-retention.mjs delete");
    expect(run).toContain('--plan "$RUNNER_TEMP/retention/plan.json"');
    expect(wf.jobs.plan.steps.find((s) => s.id === "plan").run).toContain('--summary "$GITHUB_STEP_SUMMARY"');
  });
});
