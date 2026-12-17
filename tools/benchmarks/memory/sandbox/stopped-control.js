/**
 * A control of what a job publishes of a wrapper that an error stopped (#1392): the reports of
 * run-outside.js go into a job's artifact and what it prints goes into the job's log, so
 * neither may hold an error's text (stopped.js).
 *
 *   sudo env "PATH=$PATH" node tools/benchmarks/memory/sandbox/stopped-control.js \
 *     --agents-account orrery-bench --trusted-account "$USER" --publish "$RUNNER_TEMP/stopped-control"
 *
 * It stops run-outside.js on purpose, twice, by something that carries a marker made for this
 * one invocation: an agents' account that does not exist, which the system's `id` names in
 * what it writes, and a variable given without a name. Nothing is started, in a sandbox or
 * outside one.
 *
 * **Nothing is published that was not verified.** Each report and what was printed are
 * captured in a directory of this invocation's own, closed to every other account, which is
 * not a place a job publishes from and is removed whatever the outcome. Each time the wrapper
 * has to end with 125, and its report and what it printed have to be the files committed for
 * that case (`tools/test/fixtures/memory-benchmark/stopped-*`), byte for byte, with the marker
 * in neither; and a report printed again (`--render`) has to come out as it was printed. Only
 * when every one of those holds, for both cases, is `--publish` made, with a copy of each
 * verified file in it, and are the lines that were printed printed here. With one that does not
 * hold, `--publish` is not there, nothing of what was captured is printed, and what is said is
 * which case and which check, in this file's own words.
 *
 * **It removes nothing it did not make.** `--publish` names a directory that is not there yet,
 * in a directory that is: this program makes it, and only it. Where anything is at that path
 * already (a directory, a file, a link), it starts nothing, leaves what is there as it is and
 * fails. It runs as root in a job, and a path that was mistyped is not a thing to delete. The
 * one directory it removes is the one it made to capture in.
 *
 * It exits with 0 when everything was verified and published, and with 1 otherwise.
 */
import { spawnSync } from "node:child_process";
import { randomBytes } from "node:crypto";
import { lstatSync, mkdirSync, mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { parseArgs } from "node:util";

import { NOT_RUN } from "./run-inside.js";

const here = dirname(fileURLToPath(import.meta.url));
const WRAPPER = join(here, "run-outside.js");
const COMMITTED = resolve(here, "../../../test/fixtures/memory-benchmark");
/** The most a wrapper that is stopped may print. More than this is not what is committed. */
const PRINTED_BYTES = 64 * 1024;

/** The two ways the wrapper is stopped, and the options that stop it. */
export const CASES = Object.freeze([
  { name: "setup", options: ({ marker, trusted }) => ["--agents-account", marker, "--trusted-account", trusted] },
  {
    name: "options",
    options: ({ marker, agents, trusted }) => [
      ...["--agents-account", agents, "--trusted-account", trusted],
      ...["--env", marker],
    ],
  },
]);
/** The files of a case, as they are committed and as they are published. */
export const filesOf = (name) => ({ report: `stopped-${name}-report.json`, printed: `stopped-${name}-printed.txt` });

/** A marker for one invocation: of the shape of an account's name, and random. */
export const newMarker = () => `orrery-none-${randomBytes(8).toString("hex")}`;

const none = Buffer.alloc(0);
const printedBy = (ran) => Buffer.concat([ran.stdout ?? none, ran.stderr ?? none]);

/**
 * Make the control: `{ ok: true, published, printed }`, with the names of the files now in
 * `publish` and the lines that were printed, or `{ ok: false, problem }`, with `publish` not
 * there. `problem` is this file's own words and holds nothing that was captured. `wrapper`,
 * `committed` and `stagingIn` are for this file's tests: the program has no option for them.
 */
export function stoppedControl({
  agentsAccount,
  trustedAccount,
  publish,
  marker = newMarker(),
  wrapper = WRAPPER,
  committed = COMMITTED,
  stagingIn = tmpdir(),
}) {
  const problem = (said) => ({ ok: false, problem: said });
  // The place that is published is made here, new, or not at all. Whatever is there already is
  // not this invocation's: it is left as it is, and nothing is started.
  if (lstatSync(publish, { throwIfNoEntry: false }) !== undefined)
    return problem("the place to publish to is there already, and is left as it is");
  if (statSync(dirname(publish), { throwIfNoEntry: false })?.isDirectory() !== true)
    return problem("the directory to publish in is not there");
  if (!/^orrery-none-[0-9a-f]{16}$/.test(marker)) return problem("the marker is not of the shape of one");
  if (spawnSync("id", [marker], { stdio: "ignore" }).status === 0) return problem("the marker names an account");

  // This invocation's own, closed to every other account, and no place a job publishes from.
  const staging = mkdtempSync(join(stagingIn, "orrery-stopped-control-"));
  try {
    const verified = [];
    const run = (args) =>
      spawnSync(process.execPath, [wrapper, ...args], { stdio: ["ignore", "pipe", "pipe"], maxBuffer: PRINTED_BYTES });
    for (const { name, options } of CASES) {
      const files = filesOf(name);
      const report = join(staging, files.report);
      const ran = run([
        ...options({ marker, agents: agentsAccount, trusted: trustedAccount }),
        ...["--report", report, "--", "true"],
      ]);
      // Checked first: past the cap the wrapper is killed, but it can have ended on its own by
      // then, with what it printed cut short. Which comes first is a race, not the verdict.
      if (ran.error?.code === "ENOBUFS")
        return problem(`${name}: the wrapper printed more than ${PRINTED_BYTES} bytes`);
      if (ran.status !== NOT_RUN) return problem(`${name}: the wrapper did not end with ${NOT_RUN}`);
      let reported;
      try {
        reported = readFileSync(report);
      } catch {
        return problem(`${name}: the wrapper wrote no report`);
      }
      const printed = printedBy(ran);
      if (reported.includes(marker)) return problem(`${name}: the report holds the marker`);
      if (printed.includes(marker)) return problem(`${name}: what was printed holds the marker`);
      if (!reported.equals(readFileSync(join(committed, files.report))))
        return problem(`${name}: the report is not the file committed for it`);
      if (!printed.equals(readFileSync(join(committed, files.printed))))
        return problem(`${name}: what was printed is not the file committed for it`);
      verified.push([files.report, reported], [files.printed, printed]);
    }
    // A report that is printed again, as a job's summary prints it, comes out as it was printed.
    const first = filesOf(CASES[0].name);
    const again = run(["--render", join(staging, first.report)]);
    if (again.status !== 0 || !printedBy(again).equals(readFileSync(join(committed, first.printed))))
      return problem(`${CASES[0].name}: the report is not printed again as it was printed`);

    // Only now is anything put where it is published: copies of what was verified, and no more.
    // The directory is made here and has to be new: one that appeared since is not written into.
    try {
      mkdirSync(publish, { mode: 0o755 });
    } catch {
      return problem("the place to publish to could not be made new");
    }
    for (const [name, bytes] of verified) writeFileSync(join(publish, name), bytes, { mode: 0o644 });
    return {
      ok: true,
      published: verified.map(([name]) => name),
      printed: verified.filter(([name]) => name.endsWith(".txt")).map(([, bytes]) => bytes.toString("utf8")),
    };
  } finally {
    // The one thing this removes: the directory it made above, by the name `mkdtemp` gave it.
    rmSync(staging, { recursive: true, force: true });
  }
}

/** The program: see the top of this file. Returns the status it ends with. */
function main() {
  const { values } = parseArgs({
    options: {
      "agents-account": { type: "string" },
      "trusted-account": { type: "string" },
      publish: { type: "string" },
    },
  });
  for (const name of ["agents-account", "trusted-account", "publish"]) {
    if (!values[name]) {
      process.stderr.write(`--${name} is required\n`);
      return 1;
    }
  }
  const made = stoppedControl({
    agentsAccount: values["agents-account"],
    trustedAccount: values["trusted-account"],
    publish: resolve(values.publish),
  });
  if (!made.ok) {
    process.stdout.write(`The control did not hold, and nothing of it is published: ${made.problem}.\n`);
    return 1;
  }
  // What the wrapper printed, now that it is known to be the lines committed for it.
  process.stdout.write(made.printed.join(""));
  process.stdout.write("A wrapper that is stopped publishes a stage and a code, and nothing of what stopped it.\n");
  return 0;
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) {
  let status = 1;
  try {
    status = main();
  } catch {
    // Anything else that stops it. Its text can hold what was captured, and is not printed.
    process.stderr.write("stopped-control.js ended on an error, which it does not print.\n");
  }
  process.exit(status);
}
