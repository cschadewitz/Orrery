/**
 * Asks the npm registry what is known today against the packages the memory benchmark's
 * agents are installed from (#1392, step 5; #1390's lock, `agents-lock/`).
 *
 *   node tools/benchmarks/memory/audit-agents.js
 *
 * The agents and everything they depend on are outside what scans this repository's own
 * dependencies: their manifest and lock are not named `package.json` and `package-lock.json`
 * where they are committed (install-agents.js says why). So a job that is to hold a
 * provider's key asks this first. It runs `npm audit` on the committed manifest and lock, in a
 * directory of their own that it makes and takes away again, and installs nothing.
 *
 * It ends with
 *
 * - 0 where the registry answered and knows of nothing against any package of the lock, of
 *   whatever severity;
 * - 1 where it answered and knows of something: the counts by severity and the packages are
 *   printed;
 * - 2 where nothing was found out: it was called with an argument, the committed lock is not
 *   the lock of the agents' definitions, npm could not be run, did not end within `AUDIT_MS`,
 *   wrote more than `AUDIT_BYTES`, or what it wrote is not an audit of this lock. **A 2 is no
 *   finding, and it is no answer of "nothing known" either.**
 *
 * What npm wrote is an audit of this lock only where all of this holds, each asked as it is
 * written here (`auditOf`):
 *
 * - it is JSON, an object whose `auditReportVersion` is 2;
 * - `metadata.vulnerabilities` has exactly the five severities and `total`, each a count, and
 *   `total` is the sum of the five;
 * - `metadata.dependencies.total` is the number of packages the lock holds, so the answer is
 *   of as many packages as were asked about;
 * - `vulnerabilities` is an object, it names a package only where the lock holds a package of
 *   that name, and it names as many as `total` says;
 * - npm ended with 0 where `total` is 0 and with 1 where it is not, which is how it ends an
 *   audit.
 *
 * The form is the one npm 11 writes. Where a later npm writes another, this program ends with
 * 2 until it is taught the new one: it does not guess.
 *
 * **Nothing npm wrote is printed**, on its output or on its error output, and nothing of an
 * error, not its code either. The counts are printed as numbers that were checked to be counts, and a package's
 * name is printed because it is the name of a package of the committed lock. npm is given the
 * registry by name and is started without any variable a provider's key or the stand-in's
 * canary is read from (provider-proxy.js), whatever this program was started with.
 *
 * It reads the definitions and the lock of this checkout. What it finds out is of today: the
 * registry may know tomorrow what it does not know now. It is a job's own step, as the
 * job's account, and its answer is no evidence that `qualify.js` reads.
 */
import { spawnSync } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

import { loadDefinitions } from "./definitions.js";
import { lockProblems, packagesOf, readLock } from "./install-agents.js";
import { PROVIDERS, STAND_IN_CANARY_ENV } from "./provider-proxy.js";

/** How long npm is given to end, and the most of what it writes that is read. */
export const AUDIT_MS = 2 * 60 * 1000;
export const AUDIT_BYTES = 16 * 1024 * 1024;
/** The severities npm counts by, in the order they are printed in. */
export const SEVERITIES = ["critical", "high", "moderate", "low", "info"];
/** What npm is asked. The registry is named, so that no setting of the runner's names another. */
export const NPM_ARGS = ["audit", "--package-lock-only", "--json", "--registry=https://registry.npmjs.org/"];
/** The variables npm is started without. */
export const WITHHELD = [...Object.values(PROVIDERS).map((each) => each.keyEnv), STAND_IN_CANARY_ENV];

export const USAGE = "usage: audit-agents.js\n";

const isRecord = (value) => value !== null && typeof value === "object" && !Array.isArray(value);
const isCount = (value) => Number.isSafeInteger(value) && value >= 0;

/** The names of the packages a lock holds (the lock as data), and how many packages it holds. */
export function packagesIn(lock) {
  const paths = Object.keys(lock.packages).filter((path) => path !== "");
  const names = new Set(paths.map((path) => path.slice(path.lastIndexOf("node_modules/") + "node_modules/".length)));
  return { count: paths.length, names };
}

/**
 * What an audit says, from what npm wrote (`output`, text) and the status it ended with, of a
 * lock that holds `count` packages named `names` (a set). `null` where that is not an audit
 * of this lock: see the top of this file. Otherwise `{ total, bySeverity, packages }`, with
 * `packages` the names it found something against, sorted.
 */
export function auditOf({ output, status, count, names }) {
  let report;
  try {
    report = JSON.parse(output);
  } catch {
    return null;
  }
  if (!isRecord(report) || report.auditReportVersion !== 2 || !isRecord(report.metadata)) return null;
  const counts = report.metadata.vulnerabilities;
  // Exactly the five severities and the total. Each severity is asked by its own name and
  // is a count itself: two that are none could make up for each other in a sum. The total is
  // their sum, and so a count as well.
  if (!isRecord(counts) || Object.keys(counts).length !== SEVERITIES.length + 1) return null;
  if (!SEVERITIES.every((name) => isCount(counts[name]))) return null;
  if (SEVERITIES.reduce((sum, name) => sum + counts[name], 0) !== counts.total) return null;
  if (report.metadata.dependencies?.total !== count) return null;
  if (!isRecord(report.vulnerabilities)) return null;
  const packages = Object.keys(report.vulnerabilities);
  if (!packages.every((name) => names.has(name))) return null;
  if (packages.length !== counts.total) return null;
  if (status !== (counts.total === 0 ? 0 : 1)) return null;
  return {
    total: counts.total,
    bySeverity: Object.fromEntries(SEVERITIES.map((name) => [name, counts[name]])),
    packages: packages.sort(),
  };
}

/** The committed lock, and what is wrong with it as the lock of this checkout's definitions. */
const ofCheckout = () => {
  const lock = readLock();
  return { lock, problems: lockProblems(packagesOf(loadDefinitions()), lock) };
};

/**
 * What npm wrote and how it ended, asked about `lock` (`readLock`'s) in a directory of its
 * own: `{ output, status }`, or `{ why }` where it gave no answer that is read.
 */
function ask(lock, { npm, deadlineMs, env }) {
  const work = mkdtempSync(join(tmpdir(), "orca-memory-benchmark-audit-"));
  try {
    writeFileSync(join(work, "package.json"), lock.text.manifest);
    writeFileSync(join(work, "package-lock.json"), lock.text.lock);
    const ran = spawnSync(npm, NPM_ARGS, {
      cwd: work,
      env: Object.fromEntries(Object.entries(env).filter(([name]) => !WITHHELD.includes(name))),
      // What it writes for a person, and what it is asked on its input, are not read.
      stdio: ["ignore", "pipe", "ignore"],
      encoding: "utf8",
      maxBuffer: AUDIT_BYTES,
      timeout: deadlineMs,
      killSignal: "SIGKILL",
      shell: process.platform === "win32",
    });
    if (ran.error?.code === "ETIMEDOUT") return { why: "npm did not end in the time it is given" };
    if (ran.error?.code === "ENOBUFS") return { why: "npm wrote more than is read" };
    if (ran.error) return { why: "npm could not be run" };
    if (ran.status === null) return { why: "npm was ended by a signal" };
    return { output: ran.stdout, status: ran.status };
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
}

/** What the program does with `argv`: see `main`. */
function asked(argv, { checkout, npm, deadlineMs, env }) {
  if (argv.length > 0) return { status: 2, out: "", err: USAGE };
  const no = (why) => ({ status: 2, out: "", err: `The lock's packages were not audited: ${why}.\n` });
  let lock;
  let problems;
  try {
    ({ lock, problems } = checkout());
  } catch {
    return no("the definitions or the committed lock of this checkout could not be read");
  }
  if (problems.length > 0)
    return no(
      "the committed lock is not the lock of the agents' definitions (install-agents.js --update-lock writes it again)",
    );
  const { count, names } = packagesIn(lock.lock);
  const answer = ask(lock, { npm, deadlineMs, env });
  if (answer.why !== undefined) return no(answer.why);
  const audit = auditOf({ ...answer, count, names });
  if (audit === null) return no(`what npm wrote is not an audit of the lock's ${count} packages`);
  if (audit.total === 0)
    return { status: 0, out: `The registry knows of nothing against the lock's ${count} packages today.\n`, err: "" };
  const by = SEVERITIES.filter((name) => audit.bySeverity[name] > 0).map((name) => `${audit.bySeverity[name]} ${name}`);
  return {
    status: 1,
    out: "",
    err: `The registry knows of something against ${audit.total} of the lock's ${count} packages (${by.join(", ")}): ${audit.packages.join(", ")}\n`,
  };
}

/**
 * The program: see the top of this file. `argv` are its arguments. `checkout` reads the lock
 * and says what is wrong with it, `npm` is the command that is run, `deadlineMs` the time it
 * is given and `env` what it is started with, but for `WITHHELD`. Returns `{ status, out,
 * err }`: the status it ends with and what it prints. An error it did not expect is not
 * printed, in whole or in part, and is no answer.
 */
export function main(argv, { checkout = ofCheckout, npm = "npm", deadlineMs = AUDIT_MS, env = process.env } = {}) {
  try {
    return asked(argv, { checkout, npm, deadlineMs, env });
  } catch {
    return { status: 2, out: "", err: "audit-agents.js ended on an error, which it does not print.\n" };
  }
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) {
  const ended = main(process.argv.slice(2));
  process.stdout.write(ended.out);
  process.stderr.write(ended.err);
  process.exitCode = ended.status;
}
