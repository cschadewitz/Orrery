/**
 * The Codex builds Orrery has verified, and Orrery's own evidence for the image a process runs
 * (#1162). Both routes read the same pins: the ACP route's verified pairs name an adapter on
 * top of one of these, and the app-server route, which starts Codex itself, attests its own
 * child against them directly.
 *
 * Evidence is read from `/proc` (Linux), so a platform without a digest here is refused rather
 * than trusted: attestation elsewhere is not in scope today.
 */

import { createReadStream } from "node:fs";
import { lstat, open, readFile, readlink, stat } from "node:fs/promises";
import { basename, delimiter, dirname, isAbsolute, join } from "node:path";
import { createHash } from "node:crypto";

/** A file's content digest and the inode it was read from. */
export interface ImageIdentity {
  sha256: string;
  dev: number;
  ino: number;
}

/** The SHA-256 of each verified Codex native binary, by Codex version, then by `<platform>-<arch>`. */
export const CODEX_VERIFIED_IMAGES: Readonly<Record<string, Readonly<Record<string, string>>>> = Object.freeze({
  "0.171.0": Object.freeze({
    // @openai/codex-linux-x64@0.171.0, vendor/x86_64-unknown-linux-musl/bin/codex.
    "linux-x64": "b76a027d6b210f9a8da7aaf321dd235c700f0ef7a794d4a5314b9af6c134f0f0",
  }),
});

/**
 * The other files of each verified Codex package that Codex reads or runs, by Codex version,
 * then by `<platform>-<arch>`: path in the package -> SHA-256 (#1286). `bin/codex` is the
 * entrypoint and is pinned in `CODEX_VERIFIED_IMAGES`; the package root is the directory above
 * its `bin`. Codex finds these next to its own executable: the code-mode host, the `rg` it puts
 * on its commands' `PATH`, and its bundled bubblewrap (the sandbox, which Codex also checks
 * itself against a digest built into the pinned binary). The voice host and its libraries are
 * not pinned: the app-server route does not use voice.
 */
export const CODEX_VERIFIED_PACKAGE_FILES: Readonly<
  Record<string, Readonly<Record<string, Readonly<Record<string, string>>>>>
> = Object.freeze({
  "0.171.0": Object.freeze({
    "linux-x64": Object.freeze({
      "codex-package.json": "2e6a51972124359dbff670b008845d778dbf43d3cc9882c220a7e7f09f1a545d",
      "bin/codex-code-mode-host": "f49bd4f0c0cc73cf1ec3a719009e07ce5b6e100520d023c760cc203fb37e5c6f",
      "codex-path/rg": "e62198eb19b136b88c330af83647b5a962cb99b6b1f066758568f12de1974849",
      "codex-resources/bwrap": "91a245ea678a7ae642f383a22576c3c476d0d6d3e2321a553f3ed8d4d487ed74",
    }),
  }),
});

/** This machine's key in `CODEX_VERIFIED_IMAGES`, such as `linux-x64`. */
export const codexImageTarget = (platform: string = process.platform, arch: string = process.arch): string =>
  `${platform}-${arch}`;

/** The verified Codex version whose image on `target` has digest `sha256`, or undefined. */
export function codexVersionForImage(sha256: string, target: string): string | undefined {
  for (const [version, images] of Object.entries(CODEX_VERIFIED_IMAGES)) if (images[target] === sha256) return version;
  return undefined;
}

/** A process's parent and start time, from `/proc/<pid>/stat` (Linux). */
export async function procStat(pid: number): Promise<{ ppid: number; start: string } | undefined> {
  try {
    const stat = await readFile(`/proc/${pid}/stat`, "utf8");
    const fields = stat.slice(stat.lastIndexOf(")") + 2).split(" ");
    // After the name: state, ppid, ...; starttime is field 22 overall, 20 here.
    return { ppid: Number(fields[1]), start: fields[19]! };
  } catch {
    return undefined;
  }
}

/** The SHA-256 of the file the kernel runs for `pid`, read through `/proc/<pid>/exe`. */
export async function procImageSha256(pid: number): Promise<{ sha256: string } | { error: string }> {
  try {
    const hash = createHash("sha256");
    for await (const chunk of createReadStream(`/proc/${pid}/exe`)) hash.update(chunk as Buffer);
    return { sha256: hash.digest("hex") };
  } catch (error) {
    return { error: `its image cannot be read (${error instanceof Error ? error.message : String(error)})` };
  }
}

/** How long one image check may take before Orrery refuses rather than wait (#1162). */
export const CODEX_IMAGE_CHECK_TIMEOUT_MS = 30_000;

/**
 * The digest and inode of the file at `path`, read through one open descriptor whose file is
 * unchanged (same inode, size, modification and change times) before and after it is hashed:
 * the inode is the descriptor's own, so both describe the same file. For checking an
 * executable before it is started; nothing is executed. Gives up, with an error, once
 * `timeoutMs` passes or `signal` fires.
 */
export async function fileImageIdentity(
  path: string,
  timeoutMs: number = CODEX_IMAGE_CHECK_TIMEOUT_MS,
  signal?: AbortSignal,
): Promise<ImageIdentity | { error: string }> {
  const timeout = AbortSignal.timeout(timeoutMs);
  const deadline = signal ? AbortSignal.any([timeout, signal]) : timeout;
  let onAbort = () => undefined as void;
  const expired = new Promise<{ error: string }>((resolve) => {
    onAbort = () => resolve({ error: `Orrery's check did not finish within ${timeoutMs} ms` });
    if (deadline.aborted) onAbort();
    else deadline.addEventListener("abort", onAbort, { once: true });
  });
  try {
    return await Promise.race([readIdentity(path, deadline), expired]);
  } finally {
    deadline.removeEventListener("abort", onAbort);
  }
}

async function readIdentity(path: string, deadline: AbortSignal): Promise<ImageIdentity | { error: string }> {
  let handle;
  try {
    handle = await open(path, "r");
  } catch (error) {
    return { error: `it cannot be read (${error instanceof Error ? error.message : String(error)})` };
  }
  try {
    const before = await handle.stat();
    if (!before.isFile()) return { error: "it is not a regular file" };
    const hash = createHash("sha256");
    for await (const chunk of handle.createReadStream({ autoClose: false, start: 0 })) {
      if (deadline.aborted) return { error: "Orrery's check did not finish in time" };
      hash.update(chunk as Buffer);
    }
    const after = await handle.stat();
    if (
      after.dev !== before.dev ||
      after.ino !== before.ino ||
      after.size !== before.size ||
      after.mtimeMs !== before.mtimeMs ||
      after.ctimeMs !== before.ctimeMs
    )
      return { error: "it changed while Orrery read it" };
    return { sha256: hash.digest("hex"), dev: before.dev, ino: before.ino };
  } catch (error) {
    return { error: `it cannot be read (${error instanceof Error ? error.message : String(error)})` };
  } finally {
    await handle.close().catch(() => undefined);
  }
}

/**
 * Orrery's own evidence for the image of a process Orrery itself started (Linux): `pid` must be a
 * live child of this process, and the same process (same parent and start time) before and
 * after its image is read. The image is opened once through `/proc/<pid>/exe`, the file the
 * kernel is running for it, wherever that is now and whatever is at its old path, and its
 * digest and inode both come from that one descriptor. Nothing is executed, and no path the
 * process reports is read. Bounded as `fileImageIdentity` is.
 */
export async function ownChildImageDigest(
  pid: number | undefined,
  timeoutMs: number = CODEX_IMAGE_CHECK_TIMEOUT_MS,
): Promise<ImageIdentity | { error: string }> {
  if (pid === undefined || !Number.isInteger(pid) || pid <= 1) return { error: "its process id is unknown" };
  const before = await procStat(pid);
  if (before === undefined || before.ppid !== process.pid)
    return { error: `process ${pid} is not running as a child Orrery started` };
  const image = await fileImageIdentity(`/proc/${pid}/exe`, timeoutMs);
  if ("error" in image) return { error: image.error.replace(/^it /, "its image ") };
  const after = await procStat(pid);
  if (after === undefined || after.ppid !== before.ppid || after.start !== before.start)
    return { error: `process ${pid} changed while its image was read` };
  return image;
}

const reason = (error: unknown) => (error instanceof Error ? error.message : String(error));

/**
 * Runs `work` under one deadline (#1286): the result is `work`'s only if it finished before
 * `timeoutMs` passed, and otherwise says the check did not finish, whatever `work` later
 * returns. `work` is handed the deadline's signal, so it stops reading once it fires.
 */
export async function boundedCheck(
  timeoutMs: number,
  work: (signal: AbortSignal) => Promise<string | undefined>,
): Promise<string | undefined> {
  const late = `Orrery's check of the Codex package did not finish within ${timeoutMs} ms`;
  // A deadline already passed is passed now: the check is not started at all.
  if (timeoutMs <= 0) return late;
  const deadline = AbortSignal.timeout(timeoutMs);
  let onAbort = () => undefined as void;
  const expired = new Promise<string>((resolve) => {
    onAbort = () => resolve(late);
    if (deadline.aborted) onAbort();
    else deadline.addEventListener("abort", onAbort, { once: true });
  });
  try {
    const result = await Promise.race([work(deadline).catch((error: unknown) => reason(error)), expired]);
    // A result that only arrived as the deadline passed does not count.
    return deadline.aborted ? late : result;
  } finally {
    deadline.removeEventListener("abort", onAbort);
  }
}

class CheckAborted extends Error {}
/** Throws once `signal` fired: every await of a check is followed by this. */
const live = <T>(signal: AbortSignal | undefined, value: T): T => {
  if (signal?.aborted) throw new CheckAborted("Orrery's check was stopped");
  return value;
};

/**
 * Checks the package around a verified Codex entrypoint before it is started (#1286): every
 * file `CODEX_VERIFIED_PACKAGE_FILES` pins for `version` on `target` is a regular file in the
 * package, reached through no link, with its pinned digest. Returns why not, or undefined.
 * Like the entrypoint's own check, this is by pathname before the start: it catches a package
 * that drifted or had a file swapped, not a same-user process racing the start. Stops once
 * `signal` fires; run it under `boundedCheck` (as `checkCodexPreflight` does) for a deadline.
 */
export async function checkCodexPackage(
  entrypoint: string,
  version: string,
  target: string,
  {
    signal,
    pins = CODEX_VERIFIED_PACKAGE_FILES,
  }: { signal?: AbortSignal; pins?: typeof CODEX_VERIFIED_PACKAGE_FILES } = {},
): Promise<string | undefined> {
  live(signal, undefined);
  const files = pins[version]?.[target];
  if (!files) return `Orrery has no pinned package files for Codex ${version} on ${target}`;
  if (basename(dirname(entrypoint)) !== "bin") return "its command is not the bin/codex of a Codex package";
  const root = dirname(dirname(entrypoint));
  for (const [file, sha256] of Object.entries(files)) {
    const parts = file.split("/");
    for (let i = 1; i <= parts.length; i++) {
      const at = join(root, ...parts.slice(0, i));
      let entry;
      try {
        entry = live(signal, await lstat(at));
      } catch (error) {
        if (error instanceof CheckAborted) throw error;
        return `the package's ${file} cannot be read (${reason(error)})`;
      }
      const last = i === parts.length;
      if (entry.isSymbolicLink() || (last ? !entry.isFile() : !entry.isDirectory()))
        return `the package's ${parts.slice(0, i).join("/")} is not a plain ${last ? "file" : "directory"}`;
    }
    const identity = live(signal, await fileImageIdentity(join(root, file), CODEX_IMAGE_CHECK_TIMEOUT_MS, signal));
    if ("error" in identity) return `the package's ${file}: ${identity.error.replace(/^it /, "")}`;
    if (identity.sha256 !== sha256) return `the package's ${file} is not the file Orrery verified for Codex ${version}`;
  }
  return undefined;
}

/**
 * Checks each `bwrap` on `path`, the `PATH` Codex is started with (#1286). Codex runs a
 * bubblewrap found on its `PATH` in preference to its bundled one, and checks only the bundled
 * one, so a `bwrap` there is accepted only when it, and every directory above it, is owned by
 * root and writable by no one else (an installed system package): one the user's own
 * processes could replace is refused, as is one reached through any link, or link to a link,
 * that is not root's alone: every hop of the lookup is checked. Returns why not, or undefined. Stops once `signal`
 * fires.
 *
 * Orrery checks the very path the child looks up, never a normalized one: `..` after a link
 * resolves in the filesystem, not in the string. An entry whose meaning depends on how it is
 * resolved (empty, relative, or with a `.` or `..` component) is refused rather than guessed.
 * No `PATH` at all searches nothing.
 */
export async function checkSystemBwrap(
  path: string | undefined,
  { signal, fs = { lstat, readlink } }: { signal?: AbortSignal; fs?: LookupFs } = {},
): Promise<string | undefined> {
  live(signal, undefined);
  for (const entry of new Set(path === undefined ? [] : path.split(delimiter))) {
    if (!isAbsolute(entry) || entry.split("/").some((part) => part === "." || part === ".."))
      return `Codex's PATH has the entry ${JSON.stringify(entry)}, which Orrery cannot check as Codex would look it up (an empty, relative, "." or ".." entry). Give Codex a PATH of absolute directories`;
    // Exactly the path the child looks up: no component is collapsed.
    let end = entry.length;
    while (end > 0 && entry[end - 1] === "/") end--;
    const candidate = `${entry.slice(0, end)}/bwrap`;
    const unsafe = await everyHopRootOnly(candidate, signal, fs);
    if (unsafe === "missing") continue;
    if (unsafe !== undefined)
      return unsafe.at === undefined
        ? `Orrery could not check the bubblewrap at ${candidate} on Codex's PATH (${unsafe.why})`
        : `Codex would run the bubblewrap at ${candidate} on its PATH instead of its own, and ${unsafe.at} ${unsafe.why}`;
  }
  return undefined;
}

/** The files of a protected install, each `dev:ino` as its protected lookup reached it (#1286). */
export interface SealedInstall {
  /** Path (the entrypoint, then each pinned package file) -> `dev:ino`. */
  files: Readonly<Record<string, string>>;
}

/**
 * Whether no process of the user's own can change what Orrery starts for a Codex entrypoint
 * (#1286): the entrypoint and every package file `CODEX_VERIFIED_PACKAGE_FILES` pins for any
 * verified version on `target` are reached by a lookup whose every hop (`/`, each directory,
 * each link and the file) is root's alone, as `checkSystemBwrap` requires of a bubblewrap on
 * `PATH`. Returns the file each lookup reached (`dev:ino`), or why not.
 *
 * Run it before any digest is taken, and again after: protected before, the same files after,
 * and the entrypoint's digest read from that same inode, is what binds the bytes Orrery checked
 * to the protected install. It does not version the package (the digests do that), and it does
 * not cover the running process (a same-user process can still read its environment through
 * `/proc`), nor the link under `$CODEX_HOME/tmp` through which Codex starts its sandbox helper.
 *
 * A start from sealed bytes (a memfd) cannot do this for Codex: Codex runs its own executable
 * again by its path for every sandboxed command, which a memfd does not have, and a private
 * namespace gives a same-user process full rights inside it. A root-owned install is the
 * boundary the kernel keeps. Stops once `signal` fires.
 */
export async function checkCodexInstallSealed(
  entrypoint: string,
  target: string,
  {
    signal,
    pins = CODEX_VERIFIED_PACKAGE_FILES,
    fs = { lstat, readlink, stat },
  }: { signal?: AbortSignal; pins?: typeof CODEX_VERIFIED_PACKAGE_FILES; fs?: SealFs } = {},
): Promise<SealedInstall | { problem: string }> {
  live(signal, undefined);
  const pinned = new Set(Object.values(pins).flatMap((byTarget) => Object.keys(byTarget[target] ?? {})));
  if (pinned.size === 0) return { problem: `Orrery has no pinned package files for Codex on ${target}` };
  if (!isAbsolute(entrypoint)) return { problem: "its command is not an absolute path" };
  if (basename(dirname(entrypoint)) !== "bin")
    return { problem: "its command is not the bin/codex of a Codex package" };
  const root = dirname(dirname(entrypoint));
  const files: Record<string, string> = {};
  for (const file of [entrypoint, ...[...pinned].sort().map((f) => join(root, f))]) {
    const unsafe = await everyHopRootOnly(file, signal, fs);
    if (unsafe === "missing") return { problem: `Orrery found nothing at ${file}` };
    if (unsafe !== undefined)
      return {
        problem:
          unsafe.at === undefined
            ? `Orrery could not check ${file} (${unsafe.why})`
            : `${unsafe.at}, on the way to ${file}, ${unsafe.why}`,
      };
    // Every hop is root's alone, so what this reaches is what the lookup above reached.
    try {
      const reached = live(signal, await fs.stat(file));
      files[file] = `${reached.dev}:${reached.ino}`;
    } catch (error) {
      if (error instanceof CheckAborted) throw error;
      return { problem: `Orrery could not check ${file} (${reason(error)})` };
    }
  }
  return { files };
}

/** What the seal check reads of the filesystem; tests give a fixture. */
export interface SealFs extends LookupFs {
  stat(path: string): Promise<{ dev: number; ino: number }>;
}

/** What a lookup reads of the filesystem; tests give a fixture. */
export interface LookupFs {
  lstat(path: string): Promise<{ uid: number; mode: number; isSymbolicLink(): boolean }>;
  readlink(path: string): Promise<string>;
}

/** How many links one lookup may follow, as Linux allows (`MAXSYMLINKS`). */
const MAX_LINKS = 40;

/**
 * Walks `path` the way the kernel does, one component at a time from `/`, following each
 * link where it is met (its target spliced in, from `/` when absolute), and checks every
 * entry it passes through (`/`, each directory, each link and the file reached): each must be
 * owned by root, and each that is not a link writable by no one else (#1286). So no hop,
 * however many links lead to the file, is one the user's own processes could replace.
 * Returns the first that is not (`at`), why the walk could not finish (no `at`), or
 * `missing` when nothing is there (a component that does not exist, or is not a directory).
 */
async function everyHopRootOnly(
  path: string,
  signal: AbortSignal | undefined,
  fs: LookupFs,
): Promise<{ at?: string; why: string } | "missing" | undefined> {
  const notRootOnly = "is not root's alone (owned by root and writable by no one else)";
  // The walk goes on past a hop that is not root's alone, so a lookup that finds nothing is
  // told apart from one that does; the first such hop is what is reported.
  let unsafe: string | undefined;
  const check = async (at: string) => {
    const entry = live(signal, await fs.lstat(at));
    if (unsafe === undefined && (entry.uid !== 0 || (!entry.isSymbolicLink() && (entry.mode & 0o022) !== 0)))
      unsafe = at;
    return entry;
  };
  try {
    await check("/");
    // `current` never holds a link, so `..` from it is its real parent.
    let current = "/";
    const rest = path.split("/").filter((part) => part !== "");
    for (let links = 0; rest.length > 0;) {
      const part = rest.shift()!;
      if (part === ".") continue;
      if (part === "..") {
        current = dirname(current);
        continue;
      }
      const next = join(current, part);
      const entry = await check(next);
      if (!entry.isSymbolicLink()) {
        current = next;
        continue;
      }
      if (++links > MAX_LINKS) return { why: `more than ${MAX_LINKS} links on the way` };
      const target = live(signal, await fs.readlink(next));
      if (target.startsWith("/")) current = "/";
      rest.unshift(...target.split("/").filter((p) => p !== ""));
    }
    return unsafe === undefined ? undefined : { at: unsafe, why: notRootOnly };
  } catch (error) {
    if (error instanceof CheckAborted) throw error;
    const code = (error as NodeJS.ErrnoException).code;
    if (code === "ENOENT" || code === "ENOTDIR") return "missing";
    return { why: reason(error) };
  }
}

/**
 * The whole check before a verified Codex entrypoint is started (#1286): its package, then
 * the bubblewrap on `path`, under one deadline. Returns why not, or undefined.
 */
export function checkCodexPreflight(
  entrypoint: string,
  version: string,
  target: string,
  path: string | undefined,
  {
    timeoutMs = CODEX_IMAGE_CHECK_TIMEOUT_MS,
    pins,
  }: { timeoutMs?: number; pins?: typeof CODEX_VERIFIED_PACKAGE_FILES } = {},
): Promise<string | undefined> {
  return boundedCheck(
    timeoutMs,
    async (signal) =>
      (await checkCodexPackage(entrypoint, version, target, { signal, ...(pins ? { pins } : {}) })) ??
      (await checkSystemBwrap(path, { signal })),
  );
}
