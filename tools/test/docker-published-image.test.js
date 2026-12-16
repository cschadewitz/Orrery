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

/**
 * A fake GitHub API and ghcr.io. RELEASES is the release list: one array (a single page) or
 * {pages: [...]}, each page an array or a status number / Error for a page that cannot be read.
 * TOKEN is the token endpoint's status, MANIFESTS maps a reference to a status or digest.
 */
function transport({ token = 200, manifests = {}, releases = [] } = {}) {
  const calls = [];
  const pages = Array.isArray(releases) ? [releases] : releases.pages;
  const fetch = async (url, init) => {
    calls.push({ url: String(url), method: init?.method, auth: init?.headers?.authorization });
    const u = new URL(url);
    if (u.hostname === "api.github.com") {
      expect(u.pathname).toBe("/repos/o/orrery/releases");
      expect(u.searchParams.get("per_page")).toBe("100");
      const page = pages[Number(u.searchParams.get("page")) - 1] ?? [];
      if (page instanceof Error) throw page;
      if (typeof page === "number") return new Response('{"message":"error"}', { status: page });
      return new Response(JSON.stringify(page), { status: 200 });
    }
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
/** The lookup against a fake built from OPTIONS: {result} or {error}, and the calls it made. */
const lookup = async (options) => {
  const t = transport(options);
  const result = await newestPublished({
    image: IMAGE,
    repo: "o/orrery",
    githubToken: "gh",
    fetch: t.fetch,
    wait: async () => {},
  }).then(
    (value) => ({ result: value }),
    (error) => ({ error }),
  );
  return { ...result, calls: t.calls };
};
/** The lookup's answer for one page of RELEASES; rejects as the lookup does. */
const run = async (releases, options = {}) => {
  const { result, error } = await lookup({ ...options, releases });
  if (error) throw error;
  return result;
};
/** N published releases without an image: v0.N.0 down to v0.1.0, offset by FROM. */
const plain = (n, from = 0) => Array.from({ length: n }, (_, i) => release(`v0.${from + n - i}.0`));

describe("the newest published image", () => {
  it("finds the newest published release's image and pins its digest", async () => {
    const { result, calls } = await lookup({
      manifests: { "0.10.1": A, "0.10.0": B },
      releases: [release("v0.11.0", { draft: true }), release("v0.10.1"), release("v0.10.0")],
    });
    expect(result).toEqual({ found: { image: IMAGE, tag: "0.10.1", digest: A } });
    expect(calls.some((c) => c.url.endsWith("/manifests/0.11.0"))).toBe(false);
    expect(calls.filter((c) => c.method === "HEAD").every((c) => c.auth === "Bearer anon")).toBe(true);
    // The GitHub token goes to the GitHub API only, never to ghcr.io.
    expect(calls.filter((c) => c.url.startsWith("https://ghcr.io/")).every((c) => c.auth !== "Bearer gh")).toBe(true);
  });

  it("skips only verified absence: every tag answers 404", async () => {
    expect(await run([release("v0.9.1"), release("v0.9.0")])).toEqual({ none: expect.stringContaining("404") });
    expect(await run([])).toEqual({ none: "no published release" });
  });

  it("is indeterminate on an auth or server error for a manifest, never 'none'", async () => {
    for (const status of [401, 403, 500, 502, 429])
      await expect(run([release("v0.10.1"), release("v0.10.0")], { manifests: { "0.10.1": status } })).rejects.toThrow(
        Indeterminate,
      );
  });

  it("is indeterminate when the token endpoint fails or cannot be reached", async () => {
    for (const token of [500, 404, new TypeError("fetch failed")])
      await expect(run([release("v0.10.0")], { token })).rejects.toThrow(Indeterminate);
  });

  it("no public repository: 'none' only while no published release records an image", async () => {
    expect(await run([release("v0.9.0")], { token: 403 })).toEqual({
      none: expect.stringContaining("no published release records an image"),
    });
    await expect(run([release("v0.10.0", { record: A })], { token: 403 })).rejects.toThrow(
      /denies an anonymous pull.*public/,
    );
  });

  it("scans a recorded release whose version tag is not there yet, by its recorded digest", async () => {
    expect(await run([release("v0.10.0", { record: A })], { manifests: { [A]: A } })).toEqual({
      found: { image: IMAGE, tag: "0.10.0", digest: A },
    });
    await expect(run([release("v0.10.0", { record: B })], { manifests: { [A]: A } })).rejects.toThrow(
      /has no such manifest/,
    );
  });

  it("refuses a tag that names other bytes than the release records", async () => {
    await expect(run([release("v0.10.0", { record: B })], { manifests: { "0.10.0": A } })).rejects.toThrow(/records/);
  });

  it("refuses a 200 without a usable digest", async () => {
    await expect(run([release("v0.10.0")], { manifests: { "0.10.0": "sha256:short" } })).rejects.toThrow(Indeterminate);
  });
});

describe("the release list is read to the end, never one window", () => {
  // Page 1 is a full page (100) of published releases without an image; the only image is on
  // page 2. A one-page lookup would report "none" here.
  const page1 = plain(100, 100);
  const page2 = [release("v0.100.0"), release("v0.99.0")];

  it("finds an image that only a release on page 2 has", async () => {
    const { result, calls } = await lookup({ releases: { pages: [page1, page2] }, manifests: { "0.100.0": A } });
    expect(result).toEqual({ found: { image: IMAGE, tag: "0.100.0", digest: A } });
    const listed = calls.filter((c) => c.url.startsWith("https://api.github.com/"));
    expect(listed.map((c) => new URL(c.url).searchParams.get("page"))).toEqual(["1", "2"]);
    expect(listed.every((c) => c.auth === "Bearer gh")).toBe(true);
    // Found on page 2's first release: the rest of page 2 is not checked.
    expect(calls.some((c) => c.url.endsWith("/manifests/0.99.0"))).toBe(false);
  });

  it("stops paging once an image is found", async () => {
    const { result, calls } = await lookup({ releases: { pages: [page1, page2] }, manifests: { "0.150.0": A } });
    expect(result.found.tag).toBe("0.150.0");
    expect(calls.filter((c) => c.url.startsWith("https://api.github.com/"))).toHaveLength(1);
  });

  it("reports 'none' only after every page is read", async () => {
    const { result, calls } = await lookup({ releases: { pages: [page1, page2] } });
    expect(result).toEqual({ none: expect.stringContaining("102 published releases") });
    expect(calls.filter((c) => c.url.startsWith("https://api.github.com/"))).toHaveLength(2);
  });

  it("a full last page is followed by an empty one before 'none'", async () => {
    const { result, calls } = await lookup({ releases: { pages: [page1] } });
    expect(result).toEqual({ none: expect.stringContaining("100 published releases") });
    expect(calls.filter((c) => c.url.startsWith("https://api.github.com/"))).toHaveLength(2);
  });

  it("on a registry denial, a record on page 2 makes it indeterminate, not absence", async () => {
    const recorded = [release("v0.100.0", { record: A })];
    const { error } = await lookup({ token: 403, releases: { pages: [page1, recorded] } });
    expect(error).toBeInstanceOf(Indeterminate);
    expect(error.message).toMatch(/v0\.100\.0 records image.*denies an anonymous pull/);
    const absent = await lookup({ token: 403, releases: { pages: [page1, page2] } });
    expect(absent.result).toEqual({ none: expect.stringContaining("no published release records an image") });
  });

  it("any page that cannot be read is 'could not check', never a shorter list", async () => {
    for (const broken of [403, 404, 500, new TypeError("fetch failed")]) {
      const { error, result } = await lookup({ releases: { pages: [page1, broken] } });
      expect(result).toBeUndefined();
      expect(error).toBeInstanceOf(Indeterminate);
      expect(error.message).toMatch(/page=2|page 2/);
      // The same holds where the list decides absence or indeterminate on a registry denial.
      const denied = await lookup({ token: 403, releases: { pages: [page1, broken] } });
      expect(denied.error).toBeInstanceOf(Indeterminate);
    }
    const { error } = await lookup({ releases: { pages: [{ message: "not a list" }] } });
    expect(error).toBeInstanceOf(Indeterminate);
  });

  it("checks a tag once when a release published mid-listing shifts it onto the next page", async () => {
    const shifted = [page1[page1.length - 1], ...page2];
    const { result, calls } = await lookup({ releases: { pages: [page1, shifted] } });
    expect(result.none).toContain("102 published releases");
    const heads = calls.filter((c) => c.method === "HEAD").map((c) => c.url);
    expect(new Set(heads).size).toBe(heads.length);
  });
});
