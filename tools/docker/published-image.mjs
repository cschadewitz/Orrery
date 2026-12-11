#!/usr/bin/env node
/**
 * Which published server image the weekly scan (#1864, docker-image.yml's `published` job)
 * scans, read anonymously from ghcr.io as any user would. It tells three outcomes apart:
 *
 *   found   the newest published release's image: prints image=, tag= and digest= (the index
 *           digest the scan of both architectures is pinned to);
 *   none    verified that nothing is published: every published release's tag answers 404 (and
 *           none records an image), or the registry knows no such public repository and no published
 *           release records an image (#1865's `<!-- orrery-image-run: RUN sha256:INDEX -->`);
 *           prints none= with the reason;
 *   could not check   anything else: an unexpected status (401/403 on a manifest, 429, 5xx), a
 *           network error, a malformed answer, a release list page that cannot be read, or a
 *           release that records an image the registry does not serve anonymously. Exit status 1,
 *           so the scheduled run fails instead of passing without a scan.
 *
 * The release list is read here, page by page (per_page=100), until a release with an image is
 * found or the list is exhausted, so both "none" and the absence-or-indeterminate decision on a
 * registry denial cover every release, not the first page only. A page that cannot be read (an
 * error status after the retries, a network error, an answer that is not a JSON array) is "could
 * not check": a partial list never reads as absence.
 *
 *   GH_TOKEN=... node tools/docker/published-image.mjs --image ghcr.io/OWNER/NAME --repo OWNER/REPO
 *
 * Exit status: 0 found or none, 1 could not check, 2 usage.
 */
import { pathToFileURL } from "node:url";
import { parseArgs } from "node:util";

const ACCEPT = [
  "application/vnd.oci.image.index.v1+json",
  "application/vnd.docker.distribution.manifest.list.v2+json",
  "application/vnd.oci.image.manifest.v1+json",
  "application/vnd.docker.distribution.manifest.v2+json",
].join(", ");
const DIGEST = /^sha256:[0-9a-f]{64}$/;
const RECORD = /<!-- orrery-image-run: [0-9]+ (sha256:[0-9a-f]{64}) -->/g;
const ATTEMPTS = 3;
const PER_PAGE = 100;

/** An answer that is neither "found" nor verified absence. */
export class Indeterminate extends Error {}

/** The release's recorded index digest (#1865), null without one; throws on two records. */
export function recordedDigest(release) {
  const records = [...String(release.body ?? "").matchAll(RECORD)].map((m) => m[1]);
  if (new Set(records).size > 1) throw new Indeterminate(`${release.tag_name} records more than one image`);
  return records[0] ?? null;
}

/**
 * The newest published image of IMAGE (ghcr.io/OWNER/NAME) among REPO's releases (OWNER/REPO,
 * read from the REST API's release list, newest first, every page until an image is found or the
 * list is exhausted): {found: {image, tag, digest}} or {none: reason}; throws Indeterminate.
 */
export async function newestPublished({
  image,
  repo,
  githubToken,
  apiUrl = "https://api.github.com",
  fetch = globalThis.fetch,
  wait = sleep,
}) {
  const match = /^ghcr\.io\/([a-z0-9._/-]+)$/.exec(image ?? "");
  if (!match) throw new Error(`not a ghcr.io image name: ${image}`);
  if (!/^[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+$/.test(repo ?? "")) throw new Error(`not an OWNER/REPO name: ${repo}`);
  const name = match[1];

  // The retry covers transient trouble only; whatever is still not a clear answer is indeterminate.
  const call = async (url, init) => {
    let last;
    for (let attempt = 1; attempt <= ATTEMPTS; attempt += 1) {
      try {
        const response = await fetch(url, { redirect: "manual", ...init });
        if (response.status !== 429 && response.status < 500) return response;
        last = `HTTP ${response.status}`;
      } catch (error) {
        last = error instanceof Error ? error.message : String(error);
      }
      if (attempt < ATTEMPTS) await wait(attempt * 2000);
    }
    throw new Indeterminate(`${init?.method ?? "GET"} ${url}: ${last}`);
  };

  /**
   * The published releases, page by page (drafts dropped). A page shorter than PER_PAGE ends the
   * list; any page that cannot be read throws Indeterminate, so a partial list is never absence.
   * A release published while paging shifts older ones onto the next page, so a tag can be seen
   * twice; it is checked once.
   */
  async function* publishedReleases() {
    const seen = new Set();
    for (let page = 1; ; page += 1) {
      const url = `${apiUrl}/repos/${repo}/releases?per_page=${PER_PAGE}&page=${page}`;
      const headers = { accept: "application/vnd.github+json", "x-github-api-version": "2022-11-28" };
      if (githubToken) headers.authorization = `Bearer ${githubToken}`;
      const response = await call(url, { method: "GET", headers });
      if (response.status !== 200) throw new Indeterminate(`release list page ${page}: HTTP ${response.status}`);
      const list = await response.json().catch(() => undefined);
      if (!Array.isArray(list)) throw new Indeterminate(`release list page ${page}: not a JSON array`);
      for (const release of list) {
        if (!release || release.draft !== false || typeof release.tag_name !== "string") continue;
        if (seen.has(release.tag_name)) continue;
        seen.add(release.tag_name);
        yield release;
      }
      if (list.length < PER_PAGE) return;
    }
  }

  const tokenUrl = `https://ghcr.io/token?scope=${encodeURIComponent(`repository:${name}:pull`)}&service=ghcr.io`;
  const tokenResponse = await call(tokenUrl, { method: "GET" });
  if (tokenResponse.status === 401 || tokenResponse.status === 403) {
    // ghcr.io answers DENIED both for a repository that does not exist and for one that is not
    // public. The release records tell the two apart: an image is published only with a record.
    // Every page is read before deciding absence.
    for await (const release of publishedReleases()) {
      const recorded = recordedDigest(release);
      if (recorded)
        throw new Indeterminate(
          `${release.tag_name} records image ${recorded}, but ghcr.io denies an anonymous pull of ${image} (HTTP ${tokenResponse.status}); is the package public?`,
        );
    }
    return {
      none: `ghcr.io has no public ${image} (HTTP ${tokenResponse.status}) and no published release records an image`,
    };
  }
  if (tokenResponse.status !== 200)
    throw new Indeterminate(`anonymous token for ${image}: HTTP ${tokenResponse.status}`);
  const token = await tokenResponse
    .json()
    .then((json) => json?.token)
    .catch(() => undefined);
  if (typeof token !== "string" || !token)
    throw new Indeterminate(`anonymous token for ${image}: no token in the answer`);

  /** HEAD a manifest: its digest, null on 404 MANIFEST_UNKNOWN; throws Indeterminate otherwise. */
  const head = async (reference) => {
    const url = `https://ghcr.io/v2/${name}/manifests/${reference}`;
    const response = await call(url, { method: "HEAD", headers: { authorization: `Bearer ${token}`, accept: ACCEPT } });
    if (response.status === 404) return null;
    if (response.status !== 200) throw new Indeterminate(`HEAD ${url}: HTTP ${response.status}`);
    const digest = response.headers.get("docker-content-digest");
    if (!DIGEST.test(digest ?? "")) throw new Indeterminate(`HEAD ${url}: no usable Docker-Content-Digest (${digest})`);
    return digest;
  };

  let checked = 0;
  for await (const release of publishedReleases()) {
    checked += 1;
    const tag = release.tag_name.replace(/^v/, "");
    const recorded = recordedDigest(release);
    const digest = await head(tag);
    if (digest) {
      if (recorded && digest !== recorded)
        throw new Indeterminate(`${image}:${tag} names ${digest}, but ${release.tag_name} records ${recorded}`);
      return { found: { image, tag, digest } };
    }
    if (recorded) {
      // A published release whose version tag is not there yet (#1865 tags it after publishing).
      if (await head(recorded)) return { found: { image, tag, digest: recorded } };
      throw new Indeterminate(`${release.tag_name} records ${recorded}, but ${image} has no such manifest`);
    }
  }
  return {
    none: checked
      ? `no image for any of the ${checked} published releases (every page read; each tag: 404)`
      : "no published release",
  };
}

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

async function main() {
  const { values } = parseArgs({ options: { image: { type: "string" }, repo: { type: "string" } } });
  if (!values.image || !values.repo) {
    process.stderr.write("usage: GH_TOKEN=... published-image.mjs --image ghcr.io/OWNER/NAME --repo OWNER/REPO\n");
    process.exit(2);
  }
  try {
    const result = await newestPublished({
      image: values.image,
      repo: values.repo,
      githubToken: process.env.GH_TOKEN || process.env.GITHUB_TOKEN,
      apiUrl: process.env.GITHUB_API_URL || undefined,
    });
    if (result.found) {
      const { image, tag, digest } = result.found;
      process.stdout.write(`image=${image}\ntag=${tag}\ndigest=${digest}\n`);
    } else process.stdout.write(`none=${result.none}\n`);
  } catch (error) {
    process.stderr.write(`published-image: could not check: ${error.message}\n`);
    process.exit(error instanceof Indeterminate ? 1 : 2);
  }
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) await main();
