import { createServer } from "node:http";
import type { AddressInfo } from "node:net";
import { describe, expect, it, vi } from "vitest";
import {
  compareVersions,
  isDebInstall,
  LinuxReleaseWatch,
  newerRelease,
  parseVersion,
  releasesUrl,
  releasesUrls,
  RELEASES_URL,
  RELEASES_URLS,
  type ReleaseWatchOptions,
} from "../src/main/linux-release-notice.js";

const release = (tag: string, extra: Record<string, unknown> = {}) => {
  const version = tag.replace(/^v/, "");
  return {
    tag_name: tag,
    draft: false,
    prerelease: version.includes("-"),
    assets: [{ name: `Orrery-${version}-linux-amd64.deb` }, { name: `Orrery-${version}-win-x64.exe` }],
    ...extra,
  };
};

it("orders versions by semver precedence", () => {
  const order = ["0.6.9", "0.7.0-rc.1", "0.7.0-rc.2", "0.7.0-rc.10", "0.7.0", "0.7.1", "0.10.0"];
  for (let i = 1; i < order.length; i++) {
    expect(compareVersions(parseVersion(order[i - 1]!)!, parseVersion(order[i]!)!)).toBeLessThan(0);
    expect(compareVersions(parseVersion(order[i]!)!, parseVersion(order[i - 1]!)!)).toBeGreaterThan(0);
  }
  expect(compareVersions(parseVersion("v0.7.0")!, parseVersion("0.7.0")!)).toBe(0);
  expect(parseVersion("latest")).toBeUndefined();
  expect(parseVersion("0.7")).toBeUndefined();
});

it("offers the newest stable release with this machine's package, and nothing when current", () => {
  const list = [release("v0.7.2-rc.1"), release("v0.7.1"), release("v0.7.0"), release("v0.6.0")];
  expect(newerRelease(list, "0.7.0", "x64", {})).toEqual({
    current: "0.7.0",
    version: "0.7.1",
    releaseUrl: "https://github.com/cschadewitz/Orrery/releases/tag/v0.7.1",
    installCommand: "sudo apt install ./Orrery-0.7.1-linux-amd64.deb",
  });
  expect(newerRelease(list, "0.7.1", "x64", {})).toBeUndefined();
  expect(newerRelease(list, "0.8.0", "x64", {})).toBeUndefined();
  // An rc install is older than its final.
  expect(newerRelease(list, "0.7.1-rc.2", "x64", {})?.version).toBe("0.7.1");
});

it("offers a prerelease only to installs that opted in, as the Windows feed does", () => {
  const list = [release("v0.7.2-rc.1"), release("v0.7.1")];
  expect(newerRelease(list, "0.7.1", "x64", {})).toBeUndefined();
  expect(newerRelease(list, "0.7.1", "x64", { ORRERY_UPDATE_PRERELEASE: "1" })?.version).toBe("0.7.2-rc.1");
  // A release GitHub marks as prerelease counts as one even with a plain tag.
  expect(newerRelease([release("v0.7.2", { prerelease: true })], "0.7.1", "x64", {})).toBeUndefined();
});

it("skips drafts, unparseable tags and releases without a .deb for this architecture", () => {
  expect(newerRelease([release("v0.7.1", { draft: true })], "0.7.0", "x64", {})).toBeUndefined();
  expect(newerRelease([release("v0.7.1", { draft: undefined })], "0.7.0", "x64", {})).toBeUndefined();
  expect(newerRelease([release("nightly")], "0.7.0", "x64", {})).toBeUndefined();
  expect(newerRelease([release("v0.7.1", { assets: [] })], "0.7.0", "x64", {})).toBeUndefined();
  expect(newerRelease([release("v0.7.1")], "0.7.0", "arm64", {})).toBeUndefined();
  expect(newerRelease([release("v0.7.1")], "0.7.0", "ia32", {})).toBeUndefined();
  const arm = release("v0.7.1", { assets: [{ name: "Orrery-0.7.1-linux-arm64.deb" }] });
  expect(newerRelease([arm], "0.7.0", "arm64", {})?.installCommand).toBe(
    "sudo apt install ./Orrery-0.7.1-linux-arm64.deb",
  );
  for (const junk of [null, "x", { message: "rate limited" }, [null, 3, "x"]])
    expect(newerRelease(junk, "0.7.0", "x64", {})).toBeUndefined();
  expect(newerRelease([release("v0.7.1")], "not-a-version", "x64", {})).toBeUndefined();
});

it("recognises only the installed package", () => {
  const dpkg = (path: string) => path === "/var/lib/dpkg/info/orrery-desktop.list";
  expect(isDebInstall(true, "linux", "/opt/Orrery/orrery-desktop", dpkg)).toBe(true);
  expect(isDebInstall(false, "linux", "/opt/Orrery/orrery-desktop", dpkg)).toBe(false);
  expect(isDebInstall(true, "win32", "/opt/Orrery/orrery-desktop", dpkg)).toBe(false);
  expect(isDebInstall(true, "linux", "/home/me/Orrery/orrery-desktop", dpkg)).toBe(false);
  expect(isDebInstall(true, "linux", "/opt/Orrery/orrery-desktop", () => false)).toBe(false);
});

it("accepts only an HTTPS or loopback release URL override", () => {
  expect(releasesUrl({})).toBe(RELEASES_URL);
  expect(releasesUrl({ ORRERY_RELEASES_URL: "http://127.0.0.1:8123/releases" })).toBe("http://127.0.0.1:8123/releases");
  expect(releasesUrl({ ORRERY_RELEASES_URL: "https://mirror.example/releases" })).toBe(
    "https://mirror.example/releases",
  );
  expect(releasesUrl({ ORRERY_RELEASES_URL: "http://mirror.example/releases" })).toBeUndefined();
  expect(releasesUrl({ ORRERY_RELEASES_URL: "not a url" })).toBeUndefined();
});

type Fetch = ReleaseWatchOptions["fetch"];
const fakeFetch = (impl: Fetch = () => ok([])) => vi.fn<Fetch>(impl);
function watch(fetch: ReturnType<typeof fakeFetch>, env: NodeJS.ProcessEnv = {}) {
  const changed = vi.fn();
  const timers: { callback: () => void; ms: number }[] = [];
  const w = new LinuxReleaseWatch({
    current: "0.7.0",
    arch: "x64",
    fetch,
    changed,
    env,
    setTimer: (callback, ms) => {
      timers.push({ callback, ms });
      return {};
    },
  });
  return { w, changed, timers };
}
function ok(body: unknown) {
  return Promise.resolve({ ok: true, json: () => Promise.resolve(body) });
}

it("checks after startup and periodically, never blocking start, and reports only changes", async () => {
  const fetch = fakeFetch(() => ok([release("v0.7.1")]));
  const { w, changed, timers } = watch(fetch);
  w.start();
  expect(fetch).not.toHaveBeenCalled();
  expect(timers).toHaveLength(1);
  expect(timers[0]!.ms).toBe(15_000);
  timers[0]!.callback();
  await vi.waitFor(() => expect(timers).toHaveLength(2));
  expect(fetch).toHaveBeenCalledTimes(1);
  expect(fetch.mock.calls[0]![0]).toBe(RELEASES_URL);
  expect(timers[1]!.ms).toBe(6 * 60 * 60 * 1000);
  expect(changed).toHaveBeenCalledTimes(1);
  expect(w.notice?.version).toBe("0.7.1");
  // Same answer: no new push.
  await w.check();
  expect(changed).toHaveBeenCalledTimes(1);
  // Once current, the notice goes away.
  fetch.mockImplementation(() => ok([release("v0.7.0")]));
  await w.check();
  expect(changed).toHaveBeenLastCalledWith(undefined);
  expect(w.notice).toBeUndefined();
});

it("stays silent and keeps its last answer when offline or refused", async () => {
  const fetch = fakeFetch(() => ok([release("v0.7.1")]));
  const { w, changed } = watch(fetch);
  await w.check();
  expect(changed).toHaveBeenCalledTimes(1);
  fetch.mockImplementation(() => Promise.reject(new TypeError("fetch failed")));
  await expect(w.check()).resolves.toBeUndefined();
  fetch.mockImplementation(() => Promise.resolve({ ok: false, json: () => Promise.reject(new Error("no")) }));
  await w.check();
  fetch.mockImplementation(() => Promise.resolve({ ok: true, json: () => Promise.reject(new SyntaxError("bad")) }));
  await w.check();
  expect(changed).toHaveBeenCalledTimes(1);
  expect(w.notice?.version).toBe("0.7.1");
});

it("does not check at all when turned off or pointed at an unusable URL", () => {
  for (const env of [{ ORRERY_UPDATE_CHECK: "0" }, { ORRERY_RELEASES_URL: "http://mirror.example/" }]) {
    const fetch = fakeFetch();
    const { w, timers } = watch(fetch, env);
    w.start();
    expect(timers).toHaveLength(0);
  }
});

it("stops scheduling after stop", async () => {
  const fetch = fakeFetch();
  const { w, timers } = watch(fetch);
  w.start();
  w.stop();
  timers[0]!.callback();
  await Promise.resolve();
  expect(fetch).not.toHaveBeenCalled();
  expect(timers).toHaveLength(1);
});

it("keeps the last answer on a release list of the wrong shape, and clears it on a real empty list", async () => {
  const fetch = fakeFetch(() => ok([release("v0.7.1")]));
  const { w, changed } = watch(fetch);
  await w.check();
  expect(w.notice?.version).toBe("0.7.1");
  for (const body of [{ message: "API rate limit exceeded" }, null, "releases", 7]) {
    fetch.mockImplementation(() => ok(body));
    await w.check();
    expect(w.notice?.version).toBe("0.7.1");
  }
  expect(changed).toHaveBeenCalledTimes(1);
  fetch.mockImplementation(() => ok([]));
  await w.check();
  expect(w.notice).toBeUndefined();
  expect(changed).toHaveBeenLastCalledWith(undefined);
});

it("refuses to follow a redirect, so a hop cannot move the check off the allowed URL", async () => {
  const fetch = fakeFetch(() => ok([]));
  const { w } = watch(fetch);
  await w.check();
  expect(fetch.mock.calls[0]![1].redirect).toBe("error");

  // And with a real fetch: a loopback list that redirects to a newer release is a failed check.
  const server = createServer((request, response) => {
    if (request.url === "/releases") {
      response.writeHead(302, { location: "/moved" });
      response.end();
    } else {
      response.writeHead(200, { "content-type": "application/json" });
      response.end(JSON.stringify([release("v0.7.1")]));
    }
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  try {
    const base = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
    const changed = vi.fn();
    const real = new LinuxReleaseWatch({
      current: "0.7.0",
      arch: "x64",
      fetch: (url, init) => globalThis.fetch(url, init),
      changed,
      env: { ORRERY_RELEASES_URL: `${base}/releases` },
    });
    await real.check();
    expect(real.notice).toBeUndefined();
    expect(changed).not.toHaveBeenCalled();
    // The same server without the hop does produce the notice, so the refusal is the redirect.
    const direct = new LinuxReleaseWatch({
      current: "0.7.0",
      arch: "x64",
      fetch: (url, init) => globalThis.fetch(url, init),
      changed,
      env: { ORRERY_RELEASES_URL: `${base}/moved` },
    });
    await direct.check();
    expect(direct.notice?.version).toBe("0.7.1");
  } finally {
    server.close();
  }
});

// The Orrery rename bridge (v0.8.1). Only the names from before the rename are kept
// (`rename-keep` on each line), as in the source's REPOSITORIES and PACKAGE_PREFIXES; the rest
// follows the rename.
describe("across the Orrery rename", () => {
  const withPackage = (tag: string, prefix: string) => {
    const version = tag.replace(/^v/, "");
    return {
      tag_name: tag,
      draft: false,
      prerelease: false,
      assets: [{ name: `${prefix}-${version}-linux-amd64.deb` }],
    };
  };
  const renamed = (tag: string) => withPackage(tag, "Orrery");
  const beforeTheRename = (tag: string) => withPackage(tag, "ORCA"); // rename-keep: the package prefix up to v0.8

  it("offers a release whose package carries either name", () => {
    expect(newerRelease([renamed("v0.9.0")], "0.8.1", "x64", {})?.installCommand).toBe(
      "sudo apt install ./Orrery-0.9.0-linux-amd64.deb",
    );
    expect(newerRelease([beforeTheRename("v0.8.2")], "0.8.1", "x64", {})?.installCommand).toBe(
      "sudo apt install ./ORCA-0.8.2-linux-amd64.deb", // rename-keep: the package prefix up to v0.8
    );
    expect(newerRelease([renamed("v0.9.0")], "0.8.1", "arm64", {})).toBeUndefined();
    const other = { ...renamed("v0.9.0"), assets: [{ name: "Kepler-0.9.0-linux-amd64.deb" }] };
    expect(newerRelease([other], "0.8.1", "x64", {})).toBeUndefined();
  });

  it("asks both repositories, and nothing else", () => {
    expect(new Set(RELEASES_URLS)).toEqual(
      new Set([
        "https://api.github.com/repos/cschadewitz/Project_Orca/releases?per_page=30", // rename-keep: the repository up to v0.8
        "https://api.github.com/repos/cschadewitz/Orrery/releases?per_page=30",
      ]),
    );
    expect(RELEASES_URLS[0]).toBe(RELEASES_URL);
    expect(releasesUrls({})).toEqual(RELEASES_URLS);
    expect(releasesUrls({ ORRERY_RELEASES_URL: "http://127.0.0.1:1/r" })).toEqual(["http://127.0.0.1:1/r"]);
    expect(releasesUrls({ ORRERY_RELEASES_URL: "http://mirror.example/r" })).toEqual([]);
  });

  it("falls through to the other repository when the first refuses or redirects, and links the one that answered", async () => {
    for (const refusal of [
      () => Promise.reject(new TypeError("fetch failed: redirect mode is set to error")),
      () => Promise.resolve({ ok: false, json: () => Promise.reject(new Error("404")) }),
    ]) {
      const fetch = fakeFetch((url) => (url === RELEASES_URLS[0] ? refusal() : ok([renamed("v0.9.0")])));
      const { w } = watch(fetch);
      await w.check();
      expect(fetch.mock.calls.map((call) => call[0])).toEqual(RELEASES_URLS);
      const second = RELEASES_URLS[1]!
        .replace("https://api.github.com/repos/", "")
        .replace("/releases?per_page=30", "");
      expect(w.notice?.releaseUrl).toBe(`https://github.com/${second}/releases/tag/v0.9.0`);
    }
  });

  it("stays silent when neither repository answers", async () => {
    const fetch = fakeFetch(() => Promise.reject(new TypeError("fetch failed")));
    const { w, changed } = watch(fetch);
    await w.check();
    expect(fetch).toHaveBeenCalledTimes(RELEASES_URLS.length);
    expect(changed).not.toHaveBeenCalled();
  });
});
