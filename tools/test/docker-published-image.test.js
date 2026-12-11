// tools/docker/published-image.mjs (#1864): the weekly scan tells "nothing is published" apart
// from "could not check". Only verified absence (a 404 manifest, or no public repository and no
// release recording an image) skips the scan; auth, server and network trouble is indeterminate.
import { describe, expect, it } from "vitest";
import { Indeterminate, newestPublished } from "../docker/published-image.mjs";

const IMAGE = "ghcr.io/o/orrery-server";
const A = `sha256:${"a".repeat(64)}`;
const B = `sha256:${"b".repeat(64)}`;
const release = (tag, { draft = false, record } = {}) => ({
  tag_name: tag,
  draft,
  body: record ? `notes\n<!-- orrery-image-run: 42 ${record} -->\n` : "notes",
});

/** A fake ghcr.io: TOKEN is the token endpoint's status, MANIFESTS maps a reference to a status or digest. */
function transport({ token = 200, manifests = {} } = {}) {
  const calls = [];
  const fetch = async (url, init) => {
    calls.push({ url: String(url), method: init?.method, auth: init?.headers?.authorization });
    const u = new URL(url);
    if (u.pathname === "/token") {
      if (token instanceof Error) throw token;
      return new Response(token === 200 ? JSON.stringify({ token: "anon" }) : '{"errors":[{"code":"DENIED"}]}', {
        status: token,
      });
    }
    const ref = decodeURIComponent(u.pathname.split("/manifests/")[1]);
    const answer = manifests[ref] ?? 404;
    if (typeof answer === "number") return new Response(null, { status: answer });
    return new Response(null, { status: 200, headers: { "docker-content-digest": answer } });
  };
  return { fetch, calls };
}
const run = (releases, t) => newestPublished({ image: IMAGE, releases, fetch: t.fetch, wait: async () => {} });

describe("the newest published image", () => {
  it("finds the newest published release's image and pins its digest", async () => {
    const t = transport({ manifests: { "0.10.1": A, "0.10.0": B } });
    const found = await run([release("v0.11.0", { draft: true }), release("v0.10.1"), release("v0.10.0")], t);
    expect(found).toEqual({ found: { image: IMAGE, tag: "0.10.1", digest: A } });
    expect(t.calls.some((c) => c.url.endsWith("/manifests/0.11.0"))).toBe(false);
    expect(t.calls.filter((c) => c.method === "HEAD").every((c) => c.auth === "Bearer anon")).toBe(true);
  });

  it("skips only verified absence: every tag answers 404", async () => {
    const t = transport({ manifests: {} });
    expect(await run([release("v0.9.1"), release("v0.9.0")], t)).toEqual({ none: expect.stringContaining("404") });
    expect(await run([], t)).toEqual({ none: "no published release" });
  });

  it("is indeterminate on an auth or server error for a manifest, never 'none'", async () => {
    for (const status of [401, 403, 500, 502, 429]) {
      const t = transport({ manifests: { "0.10.1": status } });
      await expect(run([release("v0.10.1"), release("v0.10.0")], t)).rejects.toThrow(Indeterminate);
    }
  });

  it("is indeterminate when the token endpoint fails or cannot be reached", async () => {
    for (const token of [500, 404, new TypeError("fetch failed")])
      await expect(run([release("v0.10.0")], transport({ token }))).rejects.toThrow(Indeterminate);
  });

  it("no public repository: 'none' only while no published release records an image", async () => {
    expect(await run([release("v0.9.0")], transport({ token: 403 }))).toEqual({
      none: expect.stringContaining("no published release records an image"),
    });
    await expect(run([release("v0.10.0", { record: A })], transport({ token: 403 }))).rejects.toThrow(
      /denies an anonymous pull.*public/,
    );
  });

  it("scans a recorded release whose version tag is not there yet, by its recorded digest", async () => {
    const t = transport({ manifests: { [A]: A } });
    expect(await run([release("v0.10.0", { record: A })], t)).toEqual({
      found: { image: IMAGE, tag: "0.10.0", digest: A },
    });
    await expect(run([release("v0.10.0", { record: B })], t)).rejects.toThrow(/has no such manifest/);
  });

  it("refuses a tag that names other bytes than the release records", async () => {
    const t = transport({ manifests: { "0.10.0": A } });
    await expect(run([release("v0.10.0", { record: B })], t)).rejects.toThrow(/records/);
  });

  it("refuses a 200 without a usable digest", async () => {
    const t = transport({ manifests: { "0.10.0": "sha256:short" } });
    await expect(run([release("v0.10.0")], t)).rejects.toThrow(Indeterminate);
  });
});
