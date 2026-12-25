/**
 * Verify inputs bound independently (#1852, #2150; experimental flag `feedback-triggers`). Design:
 * docs/feedback-triggers.md, "Verify inputs".
 *
 * What a feedback trigger's verify step needs before a receipt may say `input-bound`: the bytes a
 * verify command can read from the project are fixed, read-only while it runs, and recorded.
 * This module is the mechanism; `address-feedback-candidate.ts` decides when it is used.
 *
 * - `materializeFeedbackTree` writes exactly a tree, by its object id, into a fresh directory
 *   (`git checkout-index` from a private index; no hook, filter driver, fsmonitor or attribute
 *   conversion; no `.git`). `proveFeedbackTree` then checks the directory against the tree
 *   independently: every entry is walked without following links and hashed as a git blob, and
 *   paths, file types, the executable bit, blob ids and link targets must be exactly the tree's,
 *   nothing missing and (strictly) nothing more. A submodule cannot be materialized: refused.
 * - `digestFeedbackWork` is the content digest of a whole directory: every path, its type, the
 *   executable bit, the sha256 of its content or link target. Anything but a directory, a regular
 *   file or a link is refused, as is a name that is not UTF-8.
 * - `runFeedbackIsolated` runs one command through the system's bubblewrap: user, pid, ipc, uts
 *   and network namespaces of its own (no network but loopback), no nested user namespace, no
 *   capabilities, a cleared environment (`feedbackIsolatedEnv`), the work directory at
 *   `FEEDBACK_VERIFY_WORK` (read-only, or writable for prepare), `HOME` and `/tmp` on tmpfs of
 *   the namespace's own (scratch: gone when it ends, never read back), and a read-only root.
 *   Of the host, only an explicitly scoped toolchain is there, read-only: the system's program
 *   and library roots (`FEEDBACK_VERIFY_SYSTEM_ROOTS`) with `/usr/local` covered by an empty
 *   directory (an administrator's own, which may hold private configuration), the few entries of
 *   `/etc` the dynamic linker and program alternatives need (`FEEDBACK_VERIFY_SYSTEM_FILES`; not
 *   `/etc` itself), and the toolchain directories the daemon names (`toolchain`, each checked by
 *   `feedbackToolchainProblem`: never `/opt`, `/usr` or `/usr/local` whole, never `/etc`, a home,
 *   `/var`, `/tmp` or `/run`, nor anything above or inside those). Not `/opt`, `/etc`, `/var`,
 *   `/srv`, `/run`, a home directory, the repository, `.git`, the run's checkout, Orrery's own
 *   directories or the host's `/tmp`. The namespace's processes end with it; the result is given
 *   once bubblewrap has exited.
 * - `scratch` (#453) names directories inside the work directory that a verify command gets as an
 *   empty tmpfs of its own, for tools that must write beside what they read. The rest of the work
 *   directory stays read-only. `prepareFeedbackScratch` makes each mount point on the host before
 *   the digest, and refuses one the snapshot tracks, one reached through a link, and one that
 *   already holds something: a mount never hides an input the digest covers.
 * - `probeFeedbackVerifyIsolation` shows, inside a namespace made exactly as a verify command's
 *   is, that a write to the work directory is refused; that the mount table holds exactly the
 *   mounts named above and no other of the host's, the work directory, the root, each host entry
 *   and the cover read-only, each `scratch` a writable tmpfs; that scratch is writable; and that loopback is the only network
 *   device. Anything else is a refusal. `systemFeedbackVerifyIsolation` is what a host offers:
 *   Linux, a bubblewrap the system installed (`systemBubblewrap`), an acceptable toolchain, and a
 *   probe that passes; undefined otherwise.
 *
 * Not covered, said plainly: what a command can read is kept to the toolchain above, which is
 * named, not digested, and is not secret-free by construction: a file someone put in a system
 * or toolchain directory is readable (read-only), and a command's output is returned. A process
 * of the same user outside the namespace could still change the work directory on the host
 * while a command runs; a caller digests it again afterwards, which shows a lasting change only.
 * Linux with bubblewrap only. Experimental, not a certified guard.
 */
import { execFile, spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { createReadStream } from "node:fs";
import { lstat, mkdir, mkdtemp, readdir, readlink, realpath, rm } from "node:fs/promises";
import { homedir, constants as osConstants, tmpdir } from "node:os";
import { join } from "node:path";
import { promisify } from "node:util";
import { systemBubblewrap } from "@orrery/agents";
import {
  FEEDBACK_TOOLCHAIN_PRIVATE_ROOTS,
  FEEDBACK_TOOLCHAIN_WHOLE_ROOTS,
  feedbackScratchPathIssue,
  OrreryError,
} from "@orrery/core";

const exec = promisify(execFile);

/** Where the work directory is in a verify command's namespace, and its working directory. */
export const FEEDBACK_VERIFY_WORK = "/orrery/work";
/** The command's `HOME`: a tmpfs of the namespace's own. */
const SCRATCH_HOME = "/orrery/home";
/** The system's program and library roots a command may read, read-only, when present. */
export const FEEDBACK_VERIFY_SYSTEM_ROOTS: readonly string[] = [
  "/usr",
  "/bin",
  "/sbin",
  "/lib",
  "/lib32",
  "/lib64",
  "/libx32",
];
/** Covered by an empty read-only directory inside a system root: the administrator's own tree. */
export const FEEDBACK_VERIFY_COVERED: readonly string[] = ["/usr/local"];
/** The only entries of `/etc` a command may read, when present: the dynamic linker's and alternatives. */
export const FEEDBACK_VERIFY_SYSTEM_FILES: readonly string[] = [
  "/etc/ld.so.cache",
  "/etc/ld.so.conf",
  "/etc/ld.so.conf.d",
  "/etc/alternatives",
  "/etc/localtime",
];
/** Never a toolchain directory, nor above or inside one of these (the configuration checks the same). */
const PRIVATE_ROOTS = FEEDBACK_TOOLCHAIN_PRIVATE_ROOTS;
/** Never a toolchain directory, nor above one of these (inside is fine: `/opt/node`). */
const WHOLE_ROOTS = FEEDBACK_TOOLCHAIN_WHOLE_ROOTS;
/** Bytes of each output stream kept; the rest is dropped. */
export const FEEDBACK_ISOLATED_OUTPUT_CAP = 1024 * 1024;
/** The exit code a command stopped at its deadline is given, as `timeout(1)` does. */
export const FEEDBACK_ISOLATED_TIMEOUT_EXIT = 124;
/** At most this many entries in a work directory; a larger one is refused. */
const MAX_ENTRIES = 500_000;
const PROBE_MS = 30_000;

/** A host entry as it is given to the namespace: bound read-only at its own path, or the same link. */
export interface FeedbackVerifyHostRoot {
  path: string;
  /** Set when the entry is a link (`/bin` -> `usr/bin`): the same link is made inside. */
  link?: string;
}

/** What this host offers to run verify commands on bound inputs (`systemFeedbackVerifyIsolation`). */
export interface FeedbackVerifyIsolation {
  /** The system's bubblewrap. */
  readonly bubblewrap: string;
  /** Its `--version`, recorded with each receipt. */
  readonly version: string;
  /** Every host entry a command can read, in mount order: system roots, `/etc` entries, toolchain. */
  readonly hostRoots: readonly FeedbackVerifyHostRoot[];
  /** Directories inside a system root covered by an empty read-only one (`FEEDBACK_VERIFY_COVERED`). */
  readonly covered: readonly string[];
  /** Directories in the work directory, relative to it, that a verify command gets empty and writable. */
  readonly scratch?: readonly string[];
}

/** What one isolated command did. */
export interface FeedbackIsolatedResult {
  exitCode: number;
  stdout: string;
  stderr: string;
  durationMs: number;
}

const refuse = (message: string) => new OrreryError("RUN_STATE", message);

/** A git runner over the repository that holds the tree. */
export type FeedbackTreeGit = (args: readonly string[], options?: { index?: string }) => Promise<string>;

/** One entry of a tree, as `git ls-tree -r` lists it. */
interface TreeEntry {
  type: "file" | "exec" | "link";
  oid: string;
}

async function treeEntries(git: FeedbackTreeGit, tree: string): Promise<Map<string, TreeEntry>> {
  const out = await git(["ls-tree", "-r", "-z", "--full-tree", "--end-of-options", tree]);
  const entries = new Map<string, TreeEntry>();
  for (const record of out.split("\0")) {
    if (!record) continue;
    const m = /^(\d{6}) (\w+) ([0-9a-f]{40,64})\t(.+)$/s.exec(record);
    if (!m) throw refuse("the snapshot's tree could not be read");
    const type = m[1] === "100644" ? "file" : m[1] === "100755" ? "exec" : m[1] === "120000" ? "link" : undefined;
    // A submodule (160000) or anything else cannot be materialized from this repository alone.
    if (!type || m[2] !== "blob") throw refuse(`the snapshot holds ${m[4]} as a ${m[2]}, which cannot be bound`);
    entries.set(m[4]!, { type, oid: m[3]! });
  }
  return entries;
}

/** Whether `tree` can be materialized here: every entry a file or a link (no submodule). */
export async function feedbackTreeBindable(git: FeedbackTreeGit, tree: string): Promise<boolean> {
  return treeEntries(git, tree).then(
    () => true,
    () => false,
  );
}

/**
 * Write exactly `tree` into `dir` (which must not exist yet, under an existing parent), then
 * prove it (`proveFeedbackTree`, strictly). `git` runs in the repository that holds the tree,
 * with no hook, fsmonitor or filter driver (the caller's `CONTAINED` and `noFilters`).
 */
export async function materializeFeedbackTree(git: FeedbackTreeGit, tree: string, dir: string): Promise<void> {
  const scratch = await mkdtemp(join(tmpdir(), "orrery-feedback-materialize-"));
  const index = join(scratch, "index");
  try {
    // Attributes from an empty tree: no end-of-line or other conversion of what is written.
    const empty = await git(["hash-object", "-t", "tree", "-w", "--", "/dev/null"]);
    await git(["read-tree", "--end-of-options", tree], { index });
    await git(["-c", `attr.tree=${empty}`, "checkout-index", "--all", `--prefix=${dir}/`], { index });
  } finally {
    await rm(scratch, { recursive: true, force: true });
  }
  await proveFeedbackTree(git, tree, dir, "exact");
}

interface Walked {
  type: "dir" | "file" | "exec" | "link";
  /** File content, or a link's target. */
  bytes?: () => AsyncIterable<Buffer>;
  size: number;
}

/** Every entry under `dir`, by its path relative to `dir` with `/`, without following links. */
async function walk(dir: string): Promise<Map<string, Walked>> {
  const found = new Map<string, Walked>();
  const pending: string[] = [""];
  while (pending.length) {
    const rel = pending.pop()!;
    const names = await readdir(rel ? join(dir, rel) : dir, { encoding: "buffer" });
    for (const raw of names) {
      const name = raw.toString("utf8");
      if (!Buffer.from(name, "utf8").equals(raw)) throw refuse("the work directory holds a name that is not UTF-8");
      const path = rel ? `${rel}/${name}` : name;
      const full = join(dir, path);
      const info = await lstat(full);
      if (found.size >= MAX_ENTRIES) throw refuse("the work directory holds too many entries to bind");
      if (info.isDirectory()) {
        found.set(path, { type: "dir", size: 0 });
        pending.push(path);
      } else if (info.isFile()) {
        found.set(path, {
          type: info.mode & 0o100 ? "exec" : "file",
          size: info.size,
          bytes: () => createReadStream(full),
        });
      } else if (info.isSymbolicLink()) {
        const target = await readlink(full, { encoding: "buffer" });
        found.set(path, {
          type: "link",
          size: target.length,
          bytes: async function* () {
            yield target;
          },
        });
      } else throw refuse(`the work directory holds ${path}, which is neither a file, a directory nor a link`);
    }
  }
  return found;
}

async function hashOf(algorithm: string, entry: Walked, header?: string): Promise<string> {
  const hash = createHash(algorithm);
  if (header) hash.update(header);
  let size = 0;
  for await (const chunk of entry.bytes!()) {
    size += chunk.length;
    hash.update(chunk);
  }
  // A file that changed size while it was read is not the file that was listed.
  if (size !== entry.size) throw refuse("a file in the work directory changed while it was read");
  return hash.digest("hex");
}

/**
 * Check `dir` against `tree`: each entry of the tree is there, of the same type and executable
 * bit, with the same blob id (content or link target hashed as git would); with `exact`, nothing
 * else is there either. With `tracked`, other entries may be there (prepare's outputs), but every
 * tracked path still is exactly the tree's. A mismatch is a refusal.
 */
export async function proveFeedbackTree(
  git: FeedbackTreeGit,
  tree: string,
  dir: string,
  mode: "exact" | "tracked",
): Promise<void> {
  const expected = await treeEntries(git, tree);
  const algorithm = (await git(["rev-parse", "--show-object-format"])) === "sha256" ? "sha256" : "sha1";
  const found = await walk(dir);
  const parents = new Set<string>();
  for (const [path, want] of expected) {
    for (let i = path.indexOf("/"); i !== -1; i = path.indexOf("/", i + 1)) parents.add(path.slice(0, i));
    const have = found.get(path);
    if (!have || have.type !== want.type) throw refuse(`the work directory does not hold ${path} as the snapshot does`);
    const oid = await hashOf(algorithm, have, `blob ${have.size}\0`);
    if (oid !== want.oid) throw refuse(`the work directory does not hold ${path} as the snapshot does`);
  }
  for (const parent of parents)
    if (found.get(parent)?.type !== "dir") throw refuse(`the work directory does not hold ${parent} as a directory`);
  if (mode === "exact")
    for (const path of found.keys())
      if (!expected.has(path) && !parents.has(path))
        throw refuse(`the work directory holds ${path}, which the snapshot does not`);
}

/** The content digest of everything under `dir` (see the module comment): `sha256:<hex>`. */
export async function digestFeedbackWork(dir: string): Promise<string> {
  const found = await walk(dir);
  const paths = [...found.keys()].sort((a, b) => Buffer.compare(Buffer.from(a), Buffer.from(b)));
  const digest = createHash("sha256");
  for (const path of paths) {
    const entry = found.get(path)!;
    const content = entry.type === "dir" ? "-" : await hashOf("sha256", entry);
    digest.update(`${entry.type} ${content} ${path}\0`);
  }
  return `sha256:${digest.digest("hex")}`;
}

/**
 * Make the mount point of each of `scratch` in `work`: a directory, empty, reached through real
 * directories only. `git` and `tree` name what the work directory was written from, when it was.
 * Called once prepare has ended and before the directory is proved and digested, so what is made
 * here (empty directories) is in the digest. A path the tree tracks, or anything already in one
 * of them, is refused: the mount would hide it from the command while the digest still said it
 * was read.
 */
export async function prepareFeedbackScratch(
  work: string,
  scratch: readonly string[],
  snapshot?: { git: FeedbackTreeGit; tree: string },
): Promise<void> {
  if (scratch.length === 0) return;
  const tracked = snapshot ? [...(await treeEntries(snapshot.git, snapshot.tree)).keys()] : [];
  for (const path of scratch) {
    const issue = feedbackScratchPathIssue(path);
    if (issue) throw refuse(`the verify scratch directory is not acceptable: ${issue}`);
    if (tracked.some((entry) => entry === path || entry.startsWith(`${path}/`)))
      throw refuse(`the verify scratch directory ${path} holds files the snapshot tracks`);
    let at = work;
    for (const segment of path.split("/")) {
      at = join(at, segment);
      const info = await lstat(at).catch((error: NodeJS.ErrnoException) => {
        if (error.code === "ENOENT") return undefined;
        throw error;
      });
      if (!info) await mkdir(at, { mode: 0o755 });
      else if (!info.isDirectory())
        throw refuse(`the verify scratch directory ${path} is, or is reached through, something else than a directory`);
    }
    if ((await readdir(at)).length > 0)
      throw refuse(
        `the verify scratch directory ${path} is not empty after prepare; a verify command would not see it`,
      );
  }
}

/** The environment a verify command runs with, and nothing else of the daemon's. */
export function feedbackIsolatedEnv(): Record<string, string> {
  return {
    PATH: process.env["PATH"] || "/usr/local/bin:/usr/bin:/bin",
    HOME: SCRATCH_HOME,
    TMPDIR: "/tmp",
    LANG: "C.UTF-8",
  };
}

/** Where each scratch directory is in a verify command's namespace. */
const scratchMounts = (isolation: FeedbackVerifyIsolation) =>
  (isolation.scratch ?? []).map((path) => `${FEEDBACK_VERIFY_WORK}/${path}`);

/** bubblewrap's arguments for a command on `work` (writable only for prepare). */
export function feedbackIsolatedArgs(
  isolation: FeedbackVerifyIsolation,
  spec: { work: string; writable: boolean; env: Record<string, string>; argv: readonly string[] },
): string[] {
  const args = [
    "--unshare-user",
    "--unshare-ipc",
    "--unshare-pid",
    "--unshare-net",
    "--unshare-uts",
    "--unshare-cgroup-try",
    "--disable-userns",
    "--die-with-parent",
    "--new-session",
    "--cap-drop",
    "ALL",
    "--clearenv",
  ];
  for (const [name, value] of Object.entries(spec.env)) args.push("--setenv", name, value);
  // System roots first, then the covers inside them, then what is bound in `/etc` or a toolchain.
  const bind = (root: FeedbackVerifyHostRoot) =>
    args.push(...(root.link !== undefined ? ["--symlink", root.link, root.path] : ["--ro-bind", root.path, root.path]));
  const systemRoot = (root: FeedbackVerifyHostRoot) => FEEDBACK_VERIFY_SYSTEM_ROOTS.includes(root.path);
  isolation.hostRoots.filter(systemRoot).forEach(bind);
  for (const cover of isolation.covered) args.push("--tmpfs", cover);
  isolation.hostRoots.filter((root) => !systemRoot(root)).forEach(bind);
  args.push("--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp", "--dir", "/orrery", "--tmpfs", SCRATCH_HOME);
  args.push(spec.writable ? "--bind" : "--ro-bind", spec.work, FEEDBACK_VERIFY_WORK);
  if (!spec.writable) for (const path of scratchMounts(isolation)) args.push("--tmpfs", path);
  for (const cover of isolation.covered) args.push("--remount-ro", cover);
  args.push("--remount-ro", "/", "--chdir", FEEDBACK_VERIFY_WORK, "--", ...spec.argv);
  return args;
}

/**
 * Run `argv` in a namespace on `work` (see the module comment). Resolves once bubblewrap has
 * exited: past `timeoutMs` the command is killed and given `FEEDBACK_ISOLATED_TIMEOUT_EXIT`; on
 * `signal` it is killed and the call rejects `CANCELLED`, the stop confirmed by that exit. A
 * bubblewrap that could not be started rejects: nothing ran.
 */
export function runFeedbackIsolated(
  isolation: FeedbackVerifyIsolation,
  spec: {
    work: string;
    writable: boolean;
    argv: readonly string[];
    env?: Record<string, string>;
    signal?: AbortSignal;
    timeoutMs?: number;
  },
): Promise<FeedbackIsolatedResult> {
  const started = Date.now();
  if (spec.argv.length === 0 || !spec.argv[0]) return Promise.reject(refuse("an isolated command needs a command"));
  if (spec.signal?.aborted) return Promise.reject(new OrreryError("CANCELLED", "cancelled"));
  const args = feedbackIsolatedArgs(isolation, {
    work: spec.work,
    writable: spec.writable,
    env: spec.env ?? feedbackIsolatedEnv(),
    argv: spec.argv,
  });
  return new Promise((resolve, reject) => {
    const child = spawn(isolation.bubblewrap, args, { stdio: ["ignore", "pipe", "pipe"], env: {} });
    const out = { stdout: [] as Buffer[], stderr: [] as Buffer[], kept: { stdout: 0, stderr: 0 } };
    const keep = (stream: "stdout" | "stderr") => (chunk: Buffer) => {
      const room = FEEDBACK_ISOLATED_OUTPUT_CAP - out.kept[stream];
      if (room <= 0) return;
      const part = chunk.length > room ? chunk.subarray(0, room) : chunk;
      out[stream].push(part);
      out.kept[stream] += part.length;
    };
    child.stdout.on("data", keep("stdout"));
    child.stderr.on("data", keep("stderr"));
    let stopped: "timeout" | "cancelled" | undefined;
    const stop = (why: "timeout" | "cancelled") => {
      stopped ??= why;
      child.kill("SIGKILL");
    };
    const timer = spec.timeoutMs ? setTimeout(() => stop("timeout"), spec.timeoutMs) : undefined;
    const onAbort = () => stop("cancelled");
    spec.signal?.addEventListener("abort", onAbort, { once: true });
    let settled = false;
    const done = () => {
      settled = true;
      if (timer) clearTimeout(timer);
      spec.signal?.removeEventListener("abort", onAbort);
    };
    child.on("error", (error) => {
      // Not started: nothing ran. Any other error waits for `close`.
      if (settled || child.pid !== undefined) return;
      done();
      reject(refuse(`bubblewrap could not be started: ${error.message}`));
    });
    child.on("close", (code, signal) => {
      if (settled) return;
      done();
      if (stopped === "cancelled")
        return reject(
          new OrreryError("CANCELLED", String(spec.signal?.reason ?? "cancelled"), { cancel: "confirmed" }),
        );
      const text = (parts: Buffer[]) => Buffer.concat(parts).toString("utf8");
      const killed = signal ? 128 + (osConstants.signals[signal] ?? 0) : 1;
      resolve({
        exitCode: stopped === "timeout" ? FEEDBACK_ISOLATED_TIMEOUT_EXIT : (code ?? killed),
        stdout: text(out.stdout),
        stderr: stopped === "timeout" ? `${text(out.stderr)}\n[orrery] stopped at its deadline` : text(out.stderr),
        durationMs: Date.now() - started,
      });
    });
  });
}

/** The probe a namespace runs: refused write to the work directory, writable scratch, then the tables. */
const PROBE = [
  `if ( : > ${FEEDBACK_VERIFY_WORK}/.orrery-probe ) 2>/dev/null; then echo work-writable; exit 3; fi`,
  `: > "$HOME/.orrery-probe" || exit 4`,
  `: > "$TMPDIR/.orrery-probe" || exit 5`,
  "cat /proc/self/mountinfo || exit 6",
  "echo ---",
  "cat /proc/net/dev || exit 7",
].join("\n");

/** Why a probe's output does not show the isolation a verify command needs, or undefined when it does. */
export function feedbackProbeProblem(
  isolation: FeedbackVerifyIsolation,
  result: FeedbackIsolatedResult,
): string | undefined {
  if (result.exitCode !== 0) return `the probe exited ${result.exitCode}`;
  const [mounts = "", net] = result.stdout.split("\n---\n");
  if (net === undefined) return "the probe gave no network table";
  // mountinfo: id parent major:minor root mount-point options ...
  const options = new Map<string, string[]>();
  const types = new Map<string, string | undefined>();
  for (const line of mounts.split("\n").filter(Boolean)) {
    const fields = line.split(" ");
    if (fields.length <= 5) continue;
    options.set(fields[4]!, fields[5]!.split(","));
    // ... optional fields, `-`, then the filesystem type.
    const dash = fields.indexOf("-", 6);
    types.set(fields[4]!, dash === -1 ? undefined : fields[dash + 1]);
  }
  const bound = isolation.hostRoots.filter((r) => r.link === undefined).map((r) => r.path);
  const readOnly = [FEEDBACK_VERIFY_WORK, "/", ...bound, ...isolation.covered];
  for (const point of readOnly)
    if (!options.get(point)?.includes("ro")) return `the probe's mount table does not show ${point} read-only`;
  const scratch = scratchMounts(isolation);
  for (const point of scratch)
    if (!options.get(point)?.includes("rw") || types.get(point) !== "tmpfs")
      return `the probe's mount table does not show ${point} as writable scratch`;
  // Exactly those, scratch and the namespace's own /proc and /dev: nothing else of the host's.
  const expected = new Set([...readOnly, ...scratch, "/tmp", SCRATCH_HOME, "/proc", "/dev"]);
  for (const point of options.keys())
    if (!expected.has(point) && !point.startsWith("/proc/") && !point.startsWith("/dev/"))
      return `the probe's mount table shows ${point}, which a verify command is not given`;
  const devices = net
    .split("\n")
    .slice(2)
    .map((line) => line.trim().split(":")[0])
    .filter(Boolean);
  if (devices.length !== 1 || devices[0] !== "lo") return "the probe's namespace has a network device besides loopback";
  return undefined;
}

/** Show that a verify command on `work` would run as the module comment says; a refusal otherwise. */
export async function probeFeedbackVerifyIsolation(isolation: FeedbackVerifyIsolation, work: string): Promise<void> {
  const result = await runFeedbackIsolated(isolation, {
    work,
    writable: false,
    argv: ["/bin/sh", "-c", PROBE],
    timeoutMs: PROBE_MS,
  });
  const problem = feedbackProbeProblem(isolation, result);
  if (problem) throw refuse(`verify inputs cannot be bound on this host: ${problem}`);
}

const above = (path: string, root: string) => path === "/" || root === path || root.startsWith(`${path}/`);
const inside = (path: string, root: string) => path.startsWith(`${root}/`);

/**
 * Why `path` may not be a toolchain directory, or undefined when it may: it must be an absolute,
 * real directory (no link on the way), and neither a private root (`/etc`, a home, `/var`, `/tmp`,
 * `/run`, ...) nor above or inside one, nor `/opt`, `/usr` or `/usr/local` whole or above them.
 */
export async function feedbackToolchainProblem(path: string): Promise<string | undefined> {
  if (!path.startsWith("/") || path !== join(path) || (path.length > 1 && path.endsWith("/")))
    return `${path} is not an absolute, normal path`;
  const privateRoots = [...PRIVATE_ROOTS, homedir(), tmpdir()];
  if (privateRoots.some((root) => above(path, root) || inside(path, root)))
    return `${path} is, holds or is inside a directory a verify command may not read`;
  if (WHOLE_ROOTS.some((root) => above(path, root))) return `${path} is, or holds, ${WHOLE_ROOTS.join(", ")} whole`;
  const real = await realpath(path).catch(() => undefined);
  if (real !== path) return `${path} is not a directory's own path`;
  if (!(await lstat(path)).isDirectory()) return `${path} is not a directory`;
  return undefined;
}

/** The host entries present here, as they are given to the namespace, with `toolchain` last. */
async function hostRoots(toolchain: readonly string[]): Promise<FeedbackVerifyHostRoot[]> {
  const roots: FeedbackVerifyHostRoot[] = [];
  for (const path of [...FEEDBACK_VERIFY_SYSTEM_ROOTS, ...FEEDBACK_VERIFY_SYSTEM_FILES]) {
    const info = await lstat(path).catch(() => undefined);
    if (info?.isSymbolicLink()) roots.push({ path, link: await readlink(path) });
    else if (info?.isDirectory() || info?.isFile()) roots.push({ path });
  }
  for (const path of toolchain) {
    const problem = await feedbackToolchainProblem(path);
    if (problem) throw refuse(`the verify toolchain is not acceptable: ${problem}`);
    roots.push({ path });
  }
  return roots;
}

/**
 * What this host offers to bind verify inputs, or undefined when it offers nothing: not Linux, no
 * bubblewrap the system installed, a toolchain directory `feedbackToolchainProblem` refuses, or a
 * probe on an empty work directory that does not pass. `toolchain` names the directories, beyond
 * the system's, that verify commands need (a language runtime's install, say); nothing else of
 * the host is offered. `scratch` names the directories of the work directory a verify command
 * gets empty and writable; the probe shows them on an empty one.
 */
export async function systemFeedbackVerifyIsolation(
  options: { toolchain?: readonly string[]; scratch?: readonly string[] } = {},
): Promise<FeedbackVerifyIsolation | undefined> {
  if (process.platform !== "linux") return undefined;
  const bubblewrap = systemBubblewrap();
  if (!bubblewrap) return undefined;
  const dir = await mkdtemp(join(tmpdir(), "orrery-verify-probe-"));
  try {
    const version = (await exec(bubblewrap, ["--version"], { env: {}, timeout: PROBE_MS })).stdout.trim();
    const covered: string[] = [];
    for (const path of FEEDBACK_VERIFY_COVERED)
      if ((await lstat(path).catch(() => undefined))?.isDirectory()) covered.push(path);
    const isolation: FeedbackVerifyIsolation = {
      bubblewrap,
      version,
      hostRoots: await hostRoots(options.toolchain ?? []),
      covered,
      ...(options.scratch?.length ? { scratch: [...options.scratch] } : {}),
    };
    await prepareFeedbackScratch(dir, isolation.scratch ?? []);
    await probeFeedbackVerifyIsolation(isolation, dir);
    return isolation;
  } catch {
    return undefined;
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
}
