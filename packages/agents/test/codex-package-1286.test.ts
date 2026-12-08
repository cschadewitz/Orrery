/**
 * The package around a verified Codex entrypoint, and any bubblewrap on Codex's PATH, checked
 * before Orrery starts it (#1286), on small fixture files: no Codex.
 */
import { createHash } from "node:crypto";
import { existsSync, lstatSync, realpathSync } from "node:fs";
import { chmod, mkdir, mkdtemp, realpath, rm, symlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { beforeEach, describe, expect, it } from "vitest";
import {
  CODEX_VERIFIED_IMAGES,
  CODEX_VERIFIED_PACKAGE_FILES,
  boundedCheck,
  checkCodexInstallSealed,
  checkCodexPackage,
  checkCodexPreflight,
  checkSystemBwrap,
  type LookupFs,
  type SealFs,
} from "../src/index.js";

const sha = (text: string) => createHash("sha256").update(text).digest("hex");

let root: string;
beforeEach(async () => {
  root = await realpath(await mkdtemp(join(tmpdir(), "orrery-1286-")));
  return () => rm(root, { recursive: true, force: true });
});

describe("the pinned package files", () => {
  it("are pinned for every verified entrypoint, and never name the entrypoint itself", () => {
    for (const [version, images] of Object.entries(CODEX_VERIFIED_IMAGES))
      for (const target of Object.keys(images)) {
        const files = CODEX_VERIFIED_PACKAGE_FILES[version]?.[target];
        expect(files, `${version} ${target}`).toBeDefined();
        expect(Object.keys(files!)).toEqual(
          expect.arrayContaining([
            "codex-package.json",
            "codex-resources/bwrap",
            "bin/codex-code-mode-host",
            "codex-path/rg",
          ]),
        );
        expect(files!["bin/codex"]).toBeUndefined();
        for (const digest of Object.values(files!)) expect(digest).toMatch(/^[0-9a-f]{64}$/);
      }
  });
});

describe("checkCodexPackage", () => {
  const FILES = { "codex-package.json": "{}", "codex-resources/bwrap": "bwrap", "codex-path/rg": "rg" };
  const PINS = { "1.0.0": { "linux-x64": Object.fromEntries(Object.entries(FILES).map(([f, t]) => [f, sha(t)])) } };
  const entrypoint = () => join(root, "bin", "codex");
  const build = async (files: Record<string, string> = FILES) => {
    await mkdir(join(root, "bin"), { recursive: true });
    await writeFile(entrypoint(), "codex");
    for (const [file, text] of Object.entries(files)) {
      await mkdir(dirname(join(root, file)), { recursive: true });
      await writeFile(join(root, file), text);
    }
  };
  const check = () => checkCodexPackage(entrypoint(), "1.0.0", "linux-x64", { pins: PINS });

  it("accepts a package whose files all have their pinned digests", async () => {
    await build();
    await expect(check()).resolves.toBeUndefined();
  });

  it("refuses a file that differs from its pin", async () => {
    await build({ ...FILES, "codex-resources/bwrap": "another bwrap" });
    await expect(check()).resolves.toBe(
      "the package's codex-resources/bwrap is not the file Orrery verified for Codex 1.0.0",
    );
  });

  it("refuses a missing file", async () => {
    const { "codex-path/rg": _, ...rest } = FILES;
    await build(rest);
    await expect(check()).resolves.toMatch(/^the package's codex-path\/rg cannot be read/);
  });

  it("refuses a pinned file reached through a link, even to identical bytes", async () => {
    const { "codex-resources/bwrap": _, ...rest } = FILES;
    await build(rest);
    await writeFile(join(root, "elsewhere"), "bwrap");
    await mkdir(join(root, "codex-resources"));
    await symlink(join(root, "elsewhere"), join(root, "codex-resources", "bwrap"));
    await expect(check()).resolves.toBe("the package's codex-resources/bwrap is not a plain file");
  });

  it("refuses a pinned file under a linked directory", async () => {
    const { "codex-path/rg": _, ...rest } = FILES;
    await build(rest);
    await mkdir(join(root, "other"));
    await writeFile(join(root, "other", "rg"), "rg");
    await symlink(join(root, "other"), join(root, "codex-path"));
    await expect(check()).resolves.toBe("the package's codex-path is not a plain directory");
  });

  it("refuses an entrypoint that is not a package's bin/codex", async () => {
    await expect(checkCodexPackage(join(root, "codex"), "1.0.0", "linux-x64", { pins: PINS })).resolves.toBe(
      "its command is not the bin/codex of a Codex package",
    );
  });

  it("refuses a version or target with no pinned files", async () => {
    await build();
    await expect(checkCodexPackage(entrypoint(), "1.0.0", "linux-arm64", { pins: PINS })).resolves.toBe(
      "Orrery has no pinned package files for Codex 1.0.0 on linux-arm64",
    );
  });

  it("runs under one deadline with the PATH check, as checkCodexPreflight", async () => {
    await build();
    await expect(
      checkCodexPreflight(entrypoint(), "1.0.0", "linux-x64", undefined, { pins: PINS }),
    ).resolves.toBeUndefined();
    await expect(
      checkCodexPreflight(entrypoint(), "1.0.0", "linux-x64", undefined, { pins: PINS, timeoutMs: 0 }),
    ).resolves.toBe("Orrery's check of the Codex package did not finish within 0 ms");
  });
});

describe("boundedCheck", () => {
  const LATE = "Orrery's check of the Codex package did not finish within 20 ms";

  it("refuses once the deadline passes, and a result that arrives later never counts", async () => {
    let finish!: (v: string | undefined) => void;
    let seen: AbortSignal | undefined;
    const result = boundedCheck(20, (signal) => new Promise((r) => ((seen = signal), (finish = r))));
    await expect(result).resolves.toBe(LATE);
    expect(seen?.aborted).toBe(true);
    finish(undefined);
    await expect(result).resolves.toBe(LATE);
  });

  it("does not start the check at all when the deadline has already passed", async () => {
    let started = false;
    const work = async () => ((started = true), undefined);
    await expect(boundedCheck(0, work)).resolves.toBe("Orrery's check of the Codex package did not finish within 0 ms");
    expect(started).toBe(false);
  });

  it("refuses with the reason when the work throws", async () => {
    await expect(boundedCheck(1_000, () => Promise.reject(new Error("broke")))).resolves.toBe("broke");
  });

  it("stops the package and PATH checks at their next step once the signal fires", async () => {
    await mkdir(join(root, "bin"));
    await writeFile(join(root, "bin", "codex"), "");
    const stopped = AbortSignal.abort();
    await expect(
      checkCodexPackage(join(root, "bin", "codex"), "0.171.0", "linux-x64", { signal: stopped }),
    ).rejects.toThrow("Orrery's check was stopped");
    await writeFile(join(root, "bin", "bwrap"), "");
    await expect(checkSystemBwrap(join(root, "bin"), { signal: stopped })).rejects.toThrow(
      "Orrery's check was stopped",
    );
  });
});

describe("checkSystemBwrap", () => {
  it("accepts a PATH with no bubblewrap on it, and skips entries that are not directories", async () => {
    await writeFile(join(root, "file"), "");
    await expect(checkSystemBwrap(`${join(root, "none")}:${join(root, "file")}`)).resolves.toBeUndefined();
    await expect(checkSystemBwrap(undefined)).resolves.toBeUndefined();
  });

  it("refuses a bubblewrap the user's own processes could replace", async () => {
    await mkdir(join(root, "bin"));
    await writeFile(join(root, "bin", "bwrap"), "", { mode: 0o755 });
    await expect(checkSystemBwrap(`/nowhere:${join(root, "bin")}`)).resolves.toMatch(
      new RegExp(`^Codex would run the bubblewrap at ${join(root, "bin", "bwrap")} on its PATH instead of its own`),
    );
  });

  it("refuses a link to a root-owned file from a directory that is not root's alone", async () => {
    await mkdir(join(root, "bin"));
    await symlink("/bin/sh", join(root, "bin", "bwrap"));
    await expect(checkSystemBwrap(join(root, "bin"))).resolves.toMatch(/is not root's alone/);
  });

  it("checks the path the child looks up: a .. after a link is refused, not collapsed", async () => {
    // root/link -> root/real/sub, so the kernel reads root/link/../bin as root/real/bin, where a
    // replaceable bwrap is, while the string collapses to root/bin, where there is none.
    await mkdir(join(root, "real", "sub"), { recursive: true });
    await mkdir(join(root, "real", "bin"));
    await writeFile(join(root, "real", "bin", "bwrap"), "", { mode: 0o755 });
    await symlink(join(root, "real", "sub"), join(root, "link"));
    const entry = `${join(root, "link")}/../bin`;
    expect(existsSync(`${entry}/bwrap`)).toBe(true);
    expect(existsSync(join(root, "bin", "bwrap"))).toBe(false);
    await expect(checkSystemBwrap(`/usr/bin:${entry}`)).resolves.toBe(
      `Codex's PATH has the entry ${JSON.stringify(entry)}, which Orrery cannot check as Codex would look it up (an empty, relative, "." or ".." entry). Give Codex a PATH of absolute directories`,
    );
  });

  it.each([
    ["an empty entry", "/usr/bin::/bin", ""],
    ["a relative entry", "/usr/bin:bin", "bin"],
    ["a . component", "/usr/./bin", "/usr/./bin"],
    ["an empty PATH", "", ""],
  ])("refuses %s rather than guess how it resolves", async (_, path, entry) => {
    await expect(checkSystemBwrap(path)).resolves.toMatch(
      `Codex's PATH has the entry ${JSON.stringify(entry)}, which Orrery cannot check`,
    );
  });

  it("checks a link in the looked-up path itself, as well as the file it reaches", async () => {
    await mkdir(join(root, "sys"));
    await symlink("/usr/bin", join(root, "sys", "bin"));
    // A link the user owns, or in a directory that is not root's alone, can be repointed.
    if (existsSync("/usr/bin/bwrap"))
      await expect(checkSystemBwrap(join(root, "sys", "bin"))).resolves.toMatch(/is not root's alone/);
    else await expect(checkSystemBwrap(join(root, "sys", "bin"))).resolves.toBeUndefined();
  });

  it("refuses a bubblewrap it cannot check", async () => {
    await mkdir(join(root, "locked"));
    await writeFile(join(root, "locked", "bwrap"), "");
    await chmod(join(root, "locked"), 0o000);
    try {
      // Root reads through a mode-0 directory: then the file is found, and refused as the user's.
      await expect(checkSystemBwrap(join(root, "locked"))).resolves.toMatch(
        process.getuid?.() === 0 ? /is not root's alone/ : /^Orrery could not check the bubblewrap at/,
      );
    } finally {
      await chmod(join(root, "locked"), 0o755);
    }
  });

  describe("every hop of the lookup, on a fixture filesystem", () => {
    type Node = { uid: number; mode?: number; link?: string };
    /** A filesystem of `path -> node`; directories and files are mode 0o755 unless given. */
    const fixture = (nodes: Record<string, Node>): LookupFs => ({
      lstat: async (path) => {
        const node = nodes[path];
        if (!node) throw Object.assign(new Error(`ENOENT: ${path}`), { code: "ENOENT" });
        return { uid: node.uid, mode: node.mode ?? 0o755, isSymbolicLink: () => node.link !== undefined };
      },
      readlink: async (path) => nodes[path]!.link!,
    });
    const ROOT_TREE: Record<string, Node> = {
      "/": { uid: 0 },
      "/opt": { uid: 0 },
      "/usr": { uid: 0 },
      "/usr/lib": { uid: 0 },
      "/usr/lib/bin": { uid: 0 },
      "/usr/lib/bin/bwrap": { uid: 0 },
      "/home": { uid: 0 },
      "/home/you": { uid: 1000 },
    };

    it("refuses a root-owned path that reaches the file through a link of the user's", async () => {
      // /opt/sys (root's link) -> /home/you/hop (the user's link) -> /usr/lib/bin. The path
      // looked up and the file reached are both root's alone; the hop between them is not.
      const fs = fixture({
        ...ROOT_TREE,
        "/opt/sys": { uid: 0, link: "/home/you/hop" },
        "/home/you/hop": { uid: 1000, link: "/usr/lib/bin" },
      });
      await expect(checkSystemBwrap("/opt/sys", { fs })).resolves.toBe(
        "Codex would run the bubblewrap at /opt/sys/bwrap on its PATH instead of its own, and /home/you is not root's alone (owned by root and writable by no one else)",
      );
    });

    it("refuses a link the user owns, even in a root-only directory", async () => {
      const fs = fixture({
        ...ROOT_TREE,
        "/opt/sys": { uid: 0, link: "hop" },
        "/opt/hop": { uid: 1000, link: "../usr/lib/bin" },
      });
      await expect(checkSystemBwrap("/opt/sys", { fs })).resolves.toMatch(/and \/opt\/hop is not root's alone/);
    });

    it("refuses a group- or world-writable directory on the way, and follows relative links from where they are", async () => {
      const fs = fixture({
        ...ROOT_TREE,
        "/usr/lib": { uid: 0, mode: 0o775 },
        "/opt/sys": { uid: 0, link: "../usr/lib/bin" },
      });
      await expect(checkSystemBwrap("/opt/sys", { fs })).resolves.toMatch(/and \/usr\/lib is not root's alone/);
    });

    it("accepts a chain of root's own links to a root-only file", async () => {
      const fs = fixture({
        ...ROOT_TREE,
        "/opt/sys": { uid: 0, link: "/opt/sys2" },
        "/opt/sys2": { uid: 0, link: "../usr/lib/bin" },
      });
      await expect(checkSystemBwrap("/opt/sys", { fs })).resolves.toBeUndefined();
    });

    it("skips an entry where nothing is found, even under a directory of the user's", async () => {
      const fs = fixture(ROOT_TREE);
      await expect(checkSystemBwrap("/home/you/bin:/nowhere", { fs })).resolves.toBeUndefined();
    });

    it("refuses a lookup that follows more links than Linux would", async () => {
      const fs = fixture({ ...ROOT_TREE, "/opt/loop": { uid: 0, link: "/opt/loop" } });
      await expect(checkSystemBwrap("/opt/loop", { fs })).resolves.toBe(
        "Orrery could not check the bubblewrap at /opt/loop/bwrap on Codex's PATH (more than 40 links on the way)",
      );
    });
  });

  const system = ["/usr/bin/bwrap", "/bin/bwrap"].find((p) => {
    if (!existsSync(p)) return false;
    for (let at = realpathSync(p); ; at = dirname(at)) {
      const s = lstatSync(at);
      if (s.uid !== 0 || (s.mode & 0o022) !== 0) return false;
      if (dirname(at) === at) return true;
    }
  });
  it.skipIf(!system)("accepts an installed system bubblewrap, owned by root and writable by no one else", async () => {
    await expect(checkSystemBwrap(dirname(system!))).resolves.toBeUndefined();
  });
});

describe("checkCodexInstallSealed", () => {
  type Node = { uid: number; mode?: number; link?: string; ino?: number };
  const fixture = (nodes: Record<string, Node>): SealFs => {
    const resolve = (path: string): Node | undefined => {
      const node = nodes[path];
      return node?.link ? resolve(node.link.startsWith("/") ? node.link : join(dirname(path), node.link)) : node;
    };
    return {
      lstat: async (path) => {
        const node = nodes[path];
        if (!node) throw Object.assign(new Error(`ENOENT: ${path}`), { code: "ENOENT" });
        return { uid: node.uid, mode: node.mode ?? 0o755, isSymbolicLink: () => node.link !== undefined };
      },
      readlink: async (path) => nodes[path]!.link!,
      stat: async (path) => ({ dev: 7, ino: resolve(path)!.ino ?? 1 }),
    };
  };
  const PINS = {
    "1.0.0": { "linux-x64": { "codex-resources/bwrap": sha("bwrap"), "codex-path/rg": sha("rg") } },
    "1.1.0": { "linux-x64": { "codex-resources/bwrap": sha("bwrap2") } },
  };
  const PKG = "/usr/lib/node_modules/codex/vendor";
  const ROOT_INSTALL: Record<string, Node> = {
    "/": { uid: 0 },
    "/usr": { uid: 0 },
    "/usr/lib": { uid: 0 },
    "/usr/lib/node_modules": { uid: 0 },
    "/usr/lib/node_modules/codex": { uid: 0 },
    [PKG]: { uid: 0 },
    [`${PKG}/bin`]: { uid: 0 },
    [`${PKG}/bin/codex`]: { uid: 0, ino: 11 },
    [`${PKG}/codex-resources`]: { uid: 0 },
    [`${PKG}/codex-resources/bwrap`]: { uid: 0, ino: 12 },
    [`${PKG}/codex-path`]: { uid: 0 },
    [`${PKG}/codex-path/rg`]: { uid: 0, ino: 13 },
    "/home": { uid: 0 },
    "/home/you": { uid: 1000 },
  };
  const check = (nodes: Record<string, Node>, entrypoint = `${PKG}/bin/codex`) =>
    checkCodexInstallSealed(entrypoint, "linux-x64", { pins: PINS, fs: fixture(nodes) });

  it("accepts an install that is root's alone on every hop, and gives the file each lookup reached", async () => {
    await expect(check(ROOT_INSTALL)).resolves.toEqual({
      files: {
        [`${PKG}/bin/codex`]: "7:11",
        [`${PKG}/codex-path/rg`]: "7:13",
        [`${PKG}/codex-resources/bwrap`]: "7:12",
      },
    });
  });

  it("refuses an install under the user's own directory", async () => {
    const nodes: Record<string, Node> = { ...ROOT_INSTALL, "/home/you/codex": { uid: 1000 } };
    for (const [path, node] of Object.entries(ROOT_INSTALL))
      if (path.startsWith(PKG)) nodes[path.replace(PKG, "/home/you/codex")] = { ...node, uid: 1000 };
    await expect(check(nodes, "/home/you/codex/bin/codex")).resolves.toEqual({
      problem:
        "/home/you, on the way to /home/you/codex/bin/codex, is not root's alone (owned by root and writable by no one else)",
    });
  });

  it("refuses a pinned file the user owns, though the entrypoint is root's", async () => {
    await expect(check({ ...ROOT_INSTALL, [`${PKG}/codex-resources/bwrap`]: { uid: 1000 } })).resolves.toEqual({
      problem: `${PKG}/codex-resources/bwrap, on the way to ${PKG}/codex-resources/bwrap, is not root's alone (owned by root and writable by no one else)`,
    });
  });

  it("refuses a package directory others may write", async () => {
    const r = await check({ ...ROOT_INSTALL, [`${PKG}/bin`]: { uid: 0, mode: 0o777 } });
    expect(r).toEqual({
      problem: expect.stringMatching(new RegExp(`^${PKG}/bin, on the way to ${PKG}/bin/codex, is not root's alone`)),
    });
  });

  it("refuses a root-owned path that reaches the package through a link of the user's", async () => {
    const nodes = {
      ...ROOT_INSTALL,
      "/opt": { uid: 0 },
      "/opt/codex": { uid: 0, link: "/home/you/hop" },
      "/home/you/hop": { uid: 1000, link: PKG },
    };
    const r = await check(nodes, "/opt/codex/bin/codex");
    expect(r).toEqual({ problem: expect.stringMatching(/^\/home\/you, on the way to \/opt\/codex\/bin\/codex/) });
  });

  it("refuses a missing pinned file of any verified version, a relative entrypoint, and a target with no pins", async () => {
    const { [`${PKG}/codex-path/rg`]: _, ...rest } = ROOT_INSTALL;
    await expect(check(rest)).resolves.toEqual({ problem: `Orrery found nothing at ${PKG}/codex-path/rg` });
    await expect(check(ROOT_INSTALL, "bin/codex")).resolves.toEqual({ problem: "its command is not an absolute path" });
    await expect(check(ROOT_INSTALL, `${PKG}/codex`)).resolves.toEqual({
      problem: "its command is not the bin/codex of a Codex package",
    });
    await expect(
      checkCodexInstallSealed(`${PKG}/bin/codex`, "darwin-arm64", { pins: PINS, fs: fixture(ROOT_INSTALL) }),
    ).resolves.toEqual({ problem: "Orrery has no pinned package files for Codex on darwin-arm64" });
  });

  it("stops once the signal fires", async () => {
    const controller = new AbortController();
    controller.abort();
    await expect(
      checkCodexInstallSealed(`${PKG}/bin/codex`, "linux-x64", {
        pins: PINS,
        fs: fixture(ROOT_INSTALL),
        signal: controller.signal,
      }),
    ).rejects.toThrow(/Orrery's check was stopped/);
  });

  it("on the real filesystem, refuses a package in a directory that is not root's alone", async () => {
    // The test's own temporary directory: the user's, or sticky and world-writable (/tmp).
    await mkdir(join(root, "bin"), { recursive: true });
    await writeFile(join(root, "bin", "codex"), "codex");
    const r = await checkCodexInstallSealed(join(root, "bin", "codex"), "linux-x64", { pins: PINS });
    expect(r).toEqual({ problem: expect.stringMatching(/is not root's alone|Orrery found nothing at/) });
  });
});
