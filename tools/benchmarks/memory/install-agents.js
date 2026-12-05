/**
 * Installs the agents the memory benchmark runs (#1390): every package an agent definition
 * lists under `packages`, at the one version it is pinned to, into a directory of its own.
 *
 *   node tools/benchmarks/memory/install-agents.js <dir> [--definitions DIR]...
 *
 * `<dir>` is then what `run.js --agents <dir>` takes, and what `{agents}` stands for in a
 * definition. The packages are installed with npm and without their install scripts, outside
 * the repository's workspace, so they never become dependencies of Orrery. A package two
 * definitions pin to different versions is an error: one directory holds one version of it.
 *
 * `<dir>` has to be a directory this script made, or one that is empty or not there yet: it
 * writes a manifest of its own there and installs beside it. Anything else is refused and
 * left as it was, so a mistyped path never has packages installed into someone's project.
 *
 * Only the packages a definition names are pinned by it. What they depend on is resolved by
 * npm when this runs, so two installs can differ below the top. That is enough on a
 * developer's machine with the stand-in model and no key.
 *
 *   node tools/benchmarks/memory/install-agents.js <dir> --locked
 *
 * installs the whole graph instead, from the lock committed beside the definitions
 * (`agents-lock/`): every package of it at one version, from the npm registry, with the
 * digest of its archive, which npm checks before it unpacks one (`npm ci`). The lock is for
 * the benchmark's own definitions and no others: when they name other packages or versions
 * than it holds, nothing is installed. A run that holds a provider key, or whose report is to
 * qualify for the gate, installs this way.
 *
 * A locked install is made only into a directory it makes itself. `<dir>` must not be there:
 * it is created, and the manifest and the lock are created in it, each refusing to be the
 * second of its name. A directory that is there already is refused and left as it was,
 * whatever is in it, one of this script's own among them: nothing in it is written over, and
 * what an earlier install left in it is not taken for the lock's.
 *
 * With `--record <file>`, a locked install writes down what it did when it is done: that it
 * installed from the lock, the digest of the lock, the packages, and the job it was made in
 * where `--job <file>` names one (job.js). Nothing reads that file yet: it is for the qualified
 * report of a job ("The job's evidence" in docs/performance/memory-benchmark/CREDENTIALS.md).
 * It is not written over, and it is not written where the install did not succeed. What is
 * said of a job's file that names no job, of a record that is there already or of one that
 * could not be written is this script's own words and a code, without the file's name.
 *
 *   node tools/benchmarks/memory/install-agents.js --update-lock
 *
 * writes that lock again from the definitions, after one of them has moved to another version.
 * It asks the registry what the graph is today and installs nothing.
 *
 * The lock's two files are not named `package.json` and `package-lock.json` where they are
 * committed, because they are not a package of this repository and what they list are not
 * dependencies of Orrery. They are given those names in the directory they are installed in.
 */
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { parseArgs } from "node:util";
import { BENCHMARK_DIR, loadDefinitions } from "./definitions.js";
import { readJob } from "./job.js";
import { code } from "./sandbox/stopped.js";

/** Every package the agents of `definitions` need, as sorted `name@version`. */
export function packagesOf(definitions) {
  const versions = new Map();
  for (const agent of definitions.agents.values())
    for (const spec of agent.packages ?? []) {
      const at = spec.lastIndexOf("@");
      const [name, version] = [spec.slice(0, at), spec.slice(at + 1)];
      const other = versions.get(name);
      if (other !== undefined && other.version !== version)
        throw new Error(
          `${name} is pinned to ${other.version} by agent ${other.agent} and to ${version} by ${agent.id}`,
        );
      versions.set(name, { version, agent: agent.id });
    }
  return [...versions].map(([name, { version }]) => `${name}@${version}`).sort();
}

/** The name in the manifest this script writes, by which it knows a directory as its own. */
export const AGENTS_PACKAGE = "orrery-memory-benchmark-agents";

/**
 * Make `dir` a directory to install agents in, or find it to be one already. It is created
 * when it is not there, and given this script's manifest when it is empty. A directory with
 * that manifest is used as it is. Anything else throws, and is not changed: a path that is
 * not a directory (a link to one among them), a directory with another package's manifest or
 * one that cannot be read, and a directory with anything in it and no manifest.
 */
export function prepareAgentsDirectory(dir) {
  const manifest = join(dir, "package.json");
  let found;
  try {
    found = lstatSync(dir);
  } catch (error) {
    if (error.code !== "ENOENT") throw error;
    mkdirSync(dir, { recursive: true });
  }
  if (found && !found.isDirectory()) throw new Error(`${dir} is not a directory`);
  const entries = readdirSync(dir);
  if (entries.includes("package.json")) {
    let name;
    try {
      name = JSON.parse(readFileSync(manifest, "utf8"))?.name;
    } catch {
      name = undefined;
    }
    if (name !== AGENTS_PACKAGE)
      throw new Error(`${dir} holds another package: agents are installed only into a directory of their own`);
    return;
  }
  if (entries.length > 0)
    throw new Error(`${dir} is not empty and is not a directory this script made: agents are not installed into it`);
  // A manifest of its own, so npm installs here and not into a directory above.
  writeFileSync(manifest, `${JSON.stringify({ name: AGENTS_PACKAGE, private: true }, null, 2)}\n`, { flag: "wx" });
}

/** Where the lock of the benchmark's own agents is committed: its manifest, and the lock itself. */
export const LOCK_DIR = join(BENCHMARK_DIR, "agents-lock");
const LOCK_MANIFEST = "manifest.json";
const LOCK_FILE = "lock.json";
const REGISTRY = "https://registry.npmjs.org/";

/** The manifest npm is given for `packages` (`name@version`, as `packagesOf` lists them). */
export function manifestOf(packages) {
  const dependencies = Object.fromEntries(
    packages.map((spec) => [spec.slice(0, spec.lastIndexOf("@")), spec.slice(spec.lastIndexOf("@") + 1)]),
  );
  return { name: AGENTS_PACKAGE, private: true, dependencies };
}

const same = (a, b) => JSON.stringify(a) === JSON.stringify(b);
const sorted = (map) => Object.fromEntries(Object.entries(map ?? {}).sort(([a], [b]) => (a < b ? -1 : 1)));

/**
 * What is wrong with a lock (`{ manifest, lock }`, the two files as data) for `packages`, as a
 * list of sentences; empty when it is the lock of exactly those packages. It has to name each
 * of them at its version and nothing else at the top, and to hold every package of the graph
 * with a version, an archive on the npm registry and a SHA-512 digest of it.
 */
export function lockProblems(packages, { manifest, lock }) {
  const wanted = manifestOf(packages);
  const problems = [];
  if (!same({ ...manifest, dependencies: sorted(manifest?.dependencies) }, wanted))
    problems.push("the lock's manifest does not name the packages the definitions name, each at its version");
  if (lock?.lockfileVersion !== 3) problems.push("the lock is not an npm lock of version 3");
  const entries = Object.entries(lock?.packages ?? {});
  const top = entries.find(([path]) => path === "")?.[1];
  if (!same(sorted(top?.dependencies), wanted.dependencies))
    problems.push("the lock was not made for the packages the definitions name");
  const below = entries.filter(([path]) => path !== "");
  if (below.length === 0) problems.push("the lock holds no package");
  for (const [path, entry] of below) {
    if (!path.startsWith("node_modules/")) problems.push(`${path}: the lock holds something that is not a package`);
    else if (typeof entry?.version !== "string" || !entry.version) problems.push(`${path} has no version`);
    else if (typeof entry.resolved !== "string" || !entry.resolved.startsWith(REGISTRY))
      problems.push(`${path} is not an archive on the npm registry`);
    else if (typeof entry.integrity !== "string" || !/^sha512-[A-Za-z0-9+/]{86}==$/.test(entry.integrity))
      problems.push(`${path} has no SHA-512 digest of its archive`);
  }
  for (const spec of packages) {
    const [name, version] = [spec.slice(0, spec.lastIndexOf("@")), spec.slice(spec.lastIndexOf("@") + 1)];
    if (lock?.packages?.[`node_modules/${name}`]?.version !== version)
      problems.push(`the lock does not hold ${name} at ${version}`);
  }
  return problems;
}

/** The committed lock: its two files as text and as data, and the digest of the lock itself. */
export function readLock(dir = LOCK_DIR) {
  const text = {
    manifest: readFileSync(join(dir, LOCK_MANIFEST), "utf8"),
    lock: readFileSync(join(dir, LOCK_FILE), "utf8"),
  };
  return {
    text,
    manifest: JSON.parse(text.manifest),
    lock: JSON.parse(text.lock),
    sha256: createHash("sha256").update(text.lock).digest("hex"),
  };
}

/**
 * Make `dir` for a locked install and put `lock`'s two files into it (`readLock`). The
 * directory is made here, and is refused where anything has its name already: a directory, a
 * file or a link, to anything or to nothing. So the two files are new files of a new
 * directory, and no file that was there before is opened.
 */
export function prepareLockedDirectory(dir, lock) {
  mkdirSync(dirname(dir), { recursive: true });
  try {
    mkdirSync(dir);
  } catch (error) {
    if (error.code !== "EEXIST") throw error;
    throw new Error(`${dir} is there already: a locked install is made only into a directory it makes itself`, {
      cause: error,
    });
  }
  writeFileSync(join(dir, "package.json"), lock.text.manifest, { flag: "wx" });
  writeFileSync(join(dir, "package-lock.json"), lock.text.lock, { flag: "wx" });
}

const npm = (args, cwd) => execFileSync("npm", args, { cwd, stdio: "inherit", shell: process.platform === "win32" });

/** Write the lock again, for `packages`: npm resolves the graph and installs nothing. */
function updateLock(packages) {
  const work = mkdtempSync(join(tmpdir(), "orrery-memory-benchmark-lock-"));
  try {
    writeFileSync(join(work, "package.json"), `${JSON.stringify(manifestOf(packages), null, 2)}\n`);
    npm(
      ["install", "--package-lock-only", "--ignore-scripts", "--no-audit", "--no-fund", `--registry=${REGISTRY}`],
      work,
    );
    // The two files as npm left them, byte for byte.
    const text = {
      manifest: readFileSync(join(work, "package.json"), "utf8"),
      lock: readFileSync(join(work, "package-lock.json"), "utf8"),
    };
    const made = { manifest: JSON.parse(text.manifest), lock: JSON.parse(text.lock) };
    const problems = lockProblems(packages, made);
    if (problems.length > 0) throw new Error(`npm made a lock that is not usable:\n  ${problems.join("\n  ")}`);
    mkdirSync(LOCK_DIR, { recursive: true });
    writeFileSync(join(LOCK_DIR, LOCK_MANIFEST), text.manifest);
    writeFileSync(join(LOCK_DIR, LOCK_FILE), text.lock);
    return Object.keys(made.lock.packages).length - 1;
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
}

/** What a locked install says of itself (`--record`): the lock it installed from, and the job. */
export const installRecord = ({ lock, packages, job = null }) => ({
  schemaVersion: 1,
  locked: true,
  lock: { sha256: lock.sha256, packages: Object.keys(lock.lock.packages).length - 1 },
  packages,
  job,
});

/**
 * Write `record` to `file`, which is not written over. Returns nothing where it was written,
 * and where it could not be, the code of what stopped it, from a fixed list
 * (sandbox/stopped.js): the error's text names the path, and is not kept.
 */
export function writeRecord(file, record) {
  try {
    writeFileSync(file, `${JSON.stringify(record, null, 2)}\n`, { flag: "wx" });
  } catch (error) {
    return code(error?.code);
  }
  return undefined;
}

const USAGE =
  "usage: install-agents.js <dir> [--definitions DIR]... | install-agents.js <dir> --locked [--record FILE [--job FILE]] | install-agents.js --update-lock\n";

function main() {
  let args;
  try {
    args = parseArgs({
      allowPositionals: true,
      options: {
        definitions: { type: "string", multiple: true, default: [] },
        locked: { type: "boolean", default: false },
        "update-lock": { type: "boolean", default: false },
        record: { type: "string" },
        job: { type: "string" },
      },
    });
  } catch (error) {
    process.stderr.write(`${error.message}\n${USAGE}`);
    process.exit(2);
  }
  const { locked, "update-lock": update, definitions, record } = args.values;
  // The lock is of the benchmark's own definitions: no other directory of them goes with it.
  const ours = (locked || update) && definitions.length === 0 && !(locked && update);
  // Only a locked install has something to write down, and a job is named in what is written.
  const recorded = (record === undefined || locked) && (args.values.job === undefined || record !== undefined);
  if (args.positionals.length !== (update ? 0 : 1) || ((locked || update) && !ours) || !recorded) {
    process.stderr.write(USAGE);
    process.exit(2);
  }
  let job = null;
  if (args.values.job !== undefined)
    try {
      job = readJob(args.values.job);
    } catch {
      // Why it names none is said without the file or its text (job.js), and is not printed.
      process.stderr.write("--job does not name a job\n");
      process.exit(2);
    }
  const packages = packagesOf(loadDefinitions([BENCHMARK_DIR, ...definitions.map((d) => resolve(d))]));
  if (update) {
    const count = updateLock(packages);
    process.stdout.write(`Wrote the lock of ${count} packages in ${LOCK_DIR}.\n`);
    return;
  }
  const dir = resolve(args.positionals[0]);
  let lock;
  if (locked) {
    lock = readLock();
    const problems = lockProblems(packages, lock);
    if (problems.length > 0) {
      process.stderr.write(
        `The committed lock is not the lock of the agents' definitions, and nothing was installed:\n  ${problems.join("\n  ")}\nWrite it again with --update-lock.\n`,
      );
      process.exit(1);
    }
  }
  if (record !== undefined && lstatSync(record, { throwIfNoEntry: false })) {
    process.stderr.write("the record is there already: a record is not written over, and nothing was installed\n");
    process.exit(2);
  }
  try {
    // A locked install's directory is new, and holds the committed manifest and lock.
    if (lock) prepareLockedDirectory(dir, lock);
    else prepareAgentsDirectory(dir);
  } catch (error) {
    process.stderr.write(`${error.message}\n`);
    process.exit(2);
  }
  if (packages.length === 0) {
    process.stdout.write("No agent definition lists a package to install.\n");
    return;
  }
  if (lock) {
    // `npm ci` installs what the lock holds or nothing, after checking each archive's digest.
    npm(["ci", "--ignore-scripts", "--no-audit", "--no-fund"], dir);
    if (record !== undefined) {
      const stopped = writeRecord(record, installRecord({ lock, packages, job }));
      if (stopped !== undefined) {
        process.stderr.write(`the agents were installed, and the record could not be written (${stopped})\n`);
        process.exit(1);
      }
    }
    process.stdout.write(
      `Installed in ${dir}, from the lock (sha256 ${lock.sha256}, ${Object.keys(lock.lock.packages).length - 1} packages):\n${packages.map((spec) => `  ${spec}`).join("\n")}\n`,
    );
    return;
  }
  npm(["install", "--no-audit", "--no-fund", "--ignore-scripts", "--save-exact", ...packages], dir);
  process.stdout.write(`Installed in ${dir}:\n${packages.map((spec) => `  ${spec}`).join("\n")}\n`);
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) main();
