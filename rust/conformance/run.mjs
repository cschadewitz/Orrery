#!/usr/bin/env node
/**
 * Runs the suites that start a daemon, with either daemon, and keeps the ledger of them.
 *
 *   node rust/conformance/run.mjs check                      the ledger names every such suite
 *   node rust/conformance/run.mjs list [filters]             suites, their owners and their state
 *   node rust/conformance/run.mjs summary                    the state of the port, by piece
 *   node rust/conformance/run.mjs inside                     the suites no program can serve, and what stands
 *                                                            for each, as a Markdown table
 *   node rust/conformance/run.mjs run [filters] [file...]    run suites with the Rust daemon
 *
 * Filters: `--piece SERVER`, `--how process`, `--state failing`. For `run`: `--impl node` runs the
 * TypeScript daemon, `--bin <path>` another build of the Rust one, `--workers <n>`, `--share 2/4` the
 * second quarter of the suites, and `--record` writes the results into the ledger.
 *
 * `--beside` is for a system the ledger's numbers are not of (they are Linux's): each suite runs with the
 * TypeScript daemon first, and the Rust one must pass every test that this passed.
 */
import { spawn, spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, join, relative, resolve, sep } from "node:path";
import { parseArgs } from "node:util";
import { HOW, load, problems, save } from "./ledger.mjs";
import { ownerOf } from "./owners.mjs";
import { portState, standIn } from "./port-map.mjs";
import { BUILT, panics, requireBuild, unported, watchTypeScriptDaemons, witness } from "./program.mjs";
import { shareOf } from "./share.mjs";
import { watchedEnv } from "./starts.mjs";
import { daemonSuites, NOT_A_DAEMON, ROOT } from "./suites.mjs";

const { values: flags, positionals } = parseArgs({
  allowPositionals: true,
  options: {
    piece: { type: "string" },
    how: { type: "string" },
    state: { type: "string" },
    impl: { type: "string", default: "rust" },
    bin: { type: "string" },
    lead: { type: "string" },
    workers: { type: "string" },
    share: { type: "string" },
    record: { type: "boolean", default: false },
    beside: { type: "boolean", default: false },
  },
});
const [command, ...named] = positionals;

/** Where a suite stands: its own result, or for one that no program can serve, its Rust tests. */
const stateOf = (suite) => (suite.how === "inside" ? (suite.stands ? "ported" : portState(suite.file)) : suite.rust);

function chosen() {
  const files = named.map((file) => relative(ROOT, join(process.cwd(), file)).split(sep).join("/"));
  const suites = load();
  for (const file of files)
    if (!suites.some((suite) => suite.file === file)) throw new Error(`${file} is not in the ledger`);
  return suites.filter(
    (suite) =>
      (files.length === 0 || files.includes(suite.file)) &&
      (!flags.piece || ownerOf(suite.file) === flags.piece) &&
      (!flags.how || suite.how === flags.how) &&
      (!flags.state || stateOf(suite) === flags.state),
  );
}

function check() {
  const suites = load();
  const found = suites.flatMap((suite) => problems(suite).map((problem) => `${suite.file}: ${problem}`));
  const files = suites.map((suite) => suite.file);
  for (const file of new Set(files)) {
    if (files.filter((other) => other === file).length > 1) found.push(`${file}: listed twice`);
    if (!existsSync(join(ROOT, file))) found.push(`${file}: no such file`);
    if (NOT_A_DAEMON.includes(file)) found.push(`${file}: suites.mjs says that it starts no daemon`);
  }
  for (const file of daemonSuites().keys())
    if (!files.includes(file)) found.push(`${file}: starts a daemon and is not in the ledger`);
  for (const line of found) console.error(line);
  if (found.length > 0) process.exitCode = 1;
  else console.log(`${suites.length} suites, all accounted for.`);
}

function list() {
  for (const suite of chosen())
    console.log([ownerOf(suite.file).padEnd(11), suite.how.padEnd(7), stateOf(suite).padEnd(10), suite.file].join(" "));
}

function summary() {
  const suites = load();
  const states = ["passing", "failing", "stopped", "untried", "ported", "to port"];
  const row = (name, own) =>
    console.log(
      [
        name.padEnd(12),
        ...states.map((state) => String(own.filter((s) => stateOf(s) === state).length).padStart(8)),
      ].join(""),
    );
  console.log(["piece".padEnd(12), ...states.map((state) => state.padStart(8))].join(""));
  for (const piece of [...new Set(suites.map((suite) => ownerOf(suite.file)))].sort())
    row(
      piece,
      suites.filter((suite) => ownerOf(suite.file) === piece),
    );
  row("all", suites);
  const waits = new Map();
  for (const suite of suites)
    for (const wait of suite.waits_for ?? []) waits.set(wait, [...(waits.get(wait) ?? []), suite.file]);
  if (waits.size === 0) return;
  console.log("\nWhat the stopped suites reached, most suites first:");
  for (const [wait, files] of [...waits].sort((a, b) => b[1].length - a[1].length))
    console.log(`${String(files.length).padStart(5)}  ${wait}`);
}

/** The list of what was not run with the Rust daemon, for a person to read. */
function inside() {
  const suites = load().filter((suite) => suite.how === "inside");
  const rows = suites.map((suite) => [suite, suite.stands ?? standIn(suite.file)]);
  const tests = (own) => own.reduce((sum, [{ node }]) => sum + (node ?? 0), 0);
  const open = rows.filter(([, stand]) => !stand);
  console.log(`# Suites that are not run with the Rust daemon

These ${rows.length} suites (${tests(rows)} tests) call \`startDaemon\` or \`serve\` as a function and hand it objects of their own: fakes,
clocks, stores. Another program cannot be given those. What stands for each is named here, and the scenarios
of \`compare.mjs\` ask the same methods of both daemons over the wire. ${open.length} suites (${tests(open)} tests) have nothing yet.

| Suite | Tests | Piece | What stands for it |
| --- | --: | --- | --- |`);
  for (const [{ file, node = 0 }, stand] of rows)
    console.log(
      `| \`${file}\` | ${node} | ${ownerOf(file)} | ${(stand ?? "**nothing yet**").replaceAll("|", "\\|")} |`,
    );
}

/** Run a command, its output shown as it comes. Resolves with its exit code. */
const exits = (program, args, env) =>
  new Promise((resolve, reject) => {
    const child = spawn(program, args, { cwd: ROOT, env, stdio: "inherit", shell: process.platform === "win32" });
    child.once("error", reject);
    child.once("close", (code) => resolve(code ?? 1));
  });

/** Where one suite's witness, and the panics of its daemons, are. The Vitest setup file agrees. */
const dirOf = (work, file) => join(work, file.replaceAll("/", "+"));

const count = (tests, ...states) => tests.filter((test) => states.includes(test.status)).length;

/** Run `suites` under Vitest. Answers `Map<file, { passed, failed, skipped, failures }>`. */
async function vitest(suites, env, work) {
  const report = join(work, "vitest.json");
  const args = ["exec", "vitest", "run", "--config", "rust/conformance/vitest.config.mjs"];
  args.push("--reporter=dot", "--reporter=json", `--outputFile.json=${report}`);
  if (flags.workers) args.push(`--maxWorkers=${flags.workers}`);
  await exits("pnpm", [...args, ...suites.map((suite) => suite.file)], env);
  const results = new Map();
  if (!existsSync(report)) return results;
  for (const { name, status, message, assertionResults: tests } of JSON.parse(readFileSync(report, "utf8"))
    .testResults) {
    const failures = tests.filter((test) => test.status === "failed");
    // A file can fail outside its tests: it did not load, or a hook threw.
    const broken = status === "failed" && failures.length === 0;
    results.set(relative(ROOT, name).split(sep).join("/"), {
      names: tests.filter((test) => test.status === "passed").map((test) => test.fullName),
      lost: failures.map((test) => test.fullName),
      passed: count(tests, "passed"),
      failed: failures.length + (broken ? 1 : 0),
      skipped: count(tests, "pending", "skipped", "todo", "disabled"),
      failures: broken
        ? [message]
        : failures.map(
            (test) => `${test.fullName}\n${(test.failureMessages[0] ?? "").split("\n").slice(0, 6).join("\n")}`,
          ),
    });
  }
  return results;
}

/** Run one suite of a Playwright project. */
async function playwright(suite, env, work) {
  const report = join(work, `playwright-${basename(suite.file)}.json`);
  const args = ["exec", "playwright", "test", "--config", "rust/conformance/playwright.config.mjs"];
  // With a folder for it, also a page with the pictures that a suite attaches: nobody can look at GitHub's Mac.
  const reporters = process.env.PLAYWRIGHT_HTML_OUTPUT_DIR ? "list,json,html" : "list,json";
  args.push(suite.file, `--project=${suite.project}`, "--trace", "off", `--reporter=${reporters}`);
  const own = { ...env, ORRERY_CONFORMANCE_SUITE: suite.file, PLAYWRIGHT_JSON_OUTPUT_NAME: report };
  if (process.platform === "linux" && !process.env.DISPLAY)
    await exits("xvfb-run", ["-a", "--server-args=-screen 0 1600x1200x24", "pnpm", ...args], own);
  else await exits("pnpm", args, own);
  if (!existsSync(report)) return undefined;
  const { stats, errors, suites: tree } = JSON.parse(readFileSync(report, "utf8"));
  const specs = (node) => [...(node.specs ?? []), ...(node.suites ?? []).flatMap(specs)];
  const ran = tree.flatMap(specs);
  return {
    // A skipped test is `ok` too.
    names: ran.filter((spec) => spec.ok && spec.tests.some((test) => test.status === "expected")).map((s) => s.title),
    lost: ran.filter((spec) => !spec.ok).map((spec) => spec.title),
    passed: stats.expected,
    failed: stats.unexpected + stats.flaky + errors.length,
    skipped: stats.skipped,
    failures: [...ran.filter((spec) => !spec.ok).map((spec) => spec.title), ...errors.map((e) => e.message)],
  };
}

async function script(suite, env) {
  const code = await exits("bash", ["-c", suite.command], env);
  return {
    names: code === 0 ? [suite.command] : [],
    lost: [],
    passed: code === 0 ? 1 : 0,
    failed: code === 0 ? 0 : 1,
    skipped: 0,
    failures: code === 0 ? [] : [`exit ${code}`],
  };
}

/** What the notes say each suite started: Orrery programs, Rust daemons and TypeScript daemons. */
function startsBySuite(log) {
  const notes = existsSync(log)
    ? readFileSync(log, "utf8")
        .split("\n")
        .filter(Boolean)
        .map((line) => JSON.parse(line))
    : [];
  const workers = new Map(notes.filter((n) => n.worker).map((n) => [n.worker, n.suite]));
  const starts = new Map();
  for (const entry of notes.filter((n) => n.start)) {
    const suite = entry.suite ?? entry.ancestors?.map((pid) => workers.get(pid)).find(Boolean) ?? "(unknown)";
    const own = starts.get(suite) ?? { process: 0, rust: 0, node: 0, typescript: [] };
    if (entry.start === "typescript") own.typescript.push(entry.args.join(" "));
    else own[entry.start]++;
    starts.set(suite, own);
  }
  return starts;
}

/** The app's Linux package, and an account that Chromium's sandbox accepts. */
const installedApp = () =>
  process.platform === "linux" &&
  process.getuid() !== 0 &&
  existsSync(process.env.ORRERY_NATIVE_EXECUTABLE ?? "/opt/Orrery/orrery-desktop");
/** The app for macOS, installed. */
const installedMacApp = () =>
  process.platform === "darwin" && existsSync(process.env.ORRERY_NATIVE_APP ?? "/Applications/Orrery.app");
/** What a suite can need that some machines have, each with whether this one does. Asked once. */
const HAVE = {
  docker: () => spawnSync("docker", ["info"], { stdio: "ignore" }).status === 0,
  "the installed app": installedApp,
  "the installed Mac app": installedMacApp,
  "the installed app and a newer package": () =>
    installedApp() && Boolean(process.env.ORRERY_NATIVE_CURRENT_DEB && process.env.ORRERY_NATIVE_NEXT_DEB),
  "the installed app, SWEEP_OUT and the demo seed": () =>
    installedApp() &&
    Boolean(process.env.SWEEP_OUT) &&
    existsSync(process.env.SWEEP_SEED ?? join(ROOT, "tools/demo-seed/dist/orrery-demo-seed/seed.mjs")),
};
const has = (need) => {
  if (typeof HAVE[need] === "function") HAVE[need] = HAVE[need]();
  // A program that a variable names (a real agent) is here once the variable is set.
  return HAVE[need] ?? (need.match(/\bORRERY_\w+/g) ?? []).every((name) => process.env[name]);
};

/** Run `suites` with the daemon that `env` asks for. Answers what `vitest` does. */
async function play(suites, env, work, log) {
  const results = new Map();
  const under = (...hows) => suites.filter((suite) => hows.includes(suite.how));
  const inVitest = under("process", "inside");
  if (inVitest.length > 0) for (const [file, result] of await vitest(inVitest, env, work)) results.set(file, result);
  for (const suite of under("browser", "script")) {
    const dir = dirOf(work, suite.file);
    const own =
      env.ORRERY_DAEMON_IMPL === "rust"
        ? watchedEnv({ ...env, ...witness(env.ORRERY_DAEMON_BIN, { suite: suite.file, log, dir, lead: flags.lead }) })
        : env;
    const result = suite.how === "browser" ? await playwright(suite, own, work) : await script(suite, own);
    if (result) results.set(suite.file, result);
  }
  return results;
}

/**
 * What of `result` counts where `measure`, the names of the tests that pass here on the TypeScript daemon,
 * stands for the ledger's number. A test that fails on both daemons says nothing about the Rust one.
 */
function beside(result, measure) {
  const both = result.lost.filter((name) => !measure.includes(name));
  const failures = result.failures.filter((text) => !both.includes(text.split("\n")[0]));
  const missing = measure.filter((name) => !result.names.includes(name) && !result.lost.includes(name));
  if (missing.length > 0) failures.push(`these pass on the TypeScript daemon and did not run:\n${missing.join("\n")}`);
  return { ...result, failures };
}

async function run() {
  const impl = flags.impl;
  if (flags.beside && (impl !== "rust" || flags.record))
    throw new Error("--beside measures the Rust daemon by this machine; the ledger holds Linux's results");
  if (impl !== "node" && impl !== "rust") throw new Error("--impl is node or rust");
  // One daemon of each kind: a result of its own, which the ledger has no place for.
  const { lead } = flags;
  if (lead && (!["node", "rust"].includes(lead) || impl !== "rust" || flags.record))
    throw new Error("--lead is node or rust, without --impl and --record");
  const able = chosen().filter((suite) => suite.how !== "inside" || (impl === "node" && named.length > 0));
  // A suite whose tests never ran for want of something (a paid key), or that needs what this machine
  // does not have (Docker), runs when it is named.
  const lacks = (suite) => suite.needs && (!suite.node || !has(suite.needs));
  const lacking = named.length > 0 ? [] : able.filter(lacks);
  let suites = shareOf(
    able.filter((suite) => !lacking.includes(suite)),
    flags.share,
    // Rough: a browser suite starts the app for each test, which takes longer than most tests do.
    (suite) => (suite.node ?? 1) + (suite.how === "browser" ? 20 : 1),
  );
  if (suites.length === 0) return console.log("No suite to run.");
  requireBuild();
  const work = mkdtempSync(join(tmpdir(), "orrery-conformance-"));
  const log = join(work, "starts.jsonl");
  const env = { ...process.env, ORRERY_CONFORMANCE_LOG: log, ORRERY_CONFORMANCE_DIR: work };
  // What turns on a suite that is off by default. No two suites of the ledger want one name to differ.
  for (const setting of suites.flatMap((suite) => suite.env ?? [])) {
    const [name, ...value] = setting.split("=");
    env[name] ??= value.join("=");
  }
  // Skipping is a choice of the machine, so say what this one lacks instead of passing without it.
  env.ORRERY_REQUIRE_SSHD ??= process.platform === "linux" ? "1" : "";
  // Chromium refuses its sandbox to root, which a container's only account often is.
  if (process.getuid?.() === 0) env.ORRERY_SMOKE_NO_SANDBOX ??= "1";
  let stop = () => {};
  const measures = new Map();
  // The suites that start a daemon on this system: some skip those of their tests outside Linux.
  let starting;
  if (flags.beside) {
    const own = { ...env, ORRERY_DAEMON_IMPL: "node", ORRERY_CONFORMANCE_LOG: join(work, "typescript.jsonl") };
    const dir = join(work, "typescript");
    mkdirSync(dir);
    for (const [file, { names }] of await play(suites, own, dir)) measures.set(file, names);
    starting = startsBySuite(own.ORRERY_CONFORMANCE_LOG);
    for (const { file } of suites)
      if (!measures.get(file)?.length) console.log(`left ${file}: the TypeScript daemon passes none of it here`);
    suites = suites.filter(({ file }) => measures.get(file)?.length);
    if (suites.length === 0) throw new Error("the TypeScript daemon passes none of these suites here");
  }
  if (impl === "rust") {
    const binary = flags.bin ?? process.env.ORRERY_DAEMON_BIN ?? BUILT;
    if (!existsSync(binary)) throw new Error(`${binary} is missing: cargo build -p orrery-daemon --features faults`);
    env.ORRERY_DAEMON_IMPL = "rust";
    env.ORRERY_CONFORMANCE_BIN = resolve(binary);
    env.ORRERY_DAEMON_BIN = env.ORRERY_CONFORMANCE_BIN;
    env.ORRERY_INCUBATING = [env.ORRERY_INCUBATING, "rust-daemon"].filter(Boolean).join(",");
    if (lead) env.ORRERY_CONFORMANCE_LEAD = lead;
    else stop = watchTypeScriptDaemons(log);
  }
  let results;
  try {
    results = await play(suites, env, work, log);
  } finally {
    stop();
  }
  const starts = startsBySuite(log);
  let bad = 0;
  for (const suite of suites) {
    const none = { names: [], lost: [], passed: 0, failed: 1, skipped: 0, failures: ["it did not run"] };
    const measure = measures.get(suite.file);
    const result = measure ? beside(results.get(suite.file) ?? none, measure) : (results.get(suite.file) ?? none);
    const started = starts.get(suite.file) ?? { process: 0, rust: 0, node: 0, typescript: [] };
    let waits = [];
    if (impl === "rust") {
      const noted = panics(dirOf(work, suite.file));
      waits = [...new Set(noted.map(({ message }) => unported(message)).filter(Boolean))].sort();
      for (const { message, place } of noted)
        if (!unported(message)) result.failures.push(`the daemon panicked at ${place}: ${message}`);
      // What the app starts is noted only as the Rust daemon, so a suite of the app always has to have one.
      if (started.rust === 0 && (!starting || starting.has(suite.file) || suite.how === "browser"))
        result.failures.push("it never started the Rust daemon");
      if (lead && started.node === 0) result.failures.push("it never started the TypeScript daemon beside it");
      for (const args of started.typescript) result.failures.push(`it ran the TypeScript daemon: ${args}`);
      const missing = measure ? 0 : (suite.node ?? 0) - result.passed - result.failed;
      if (missing > 0) result.failures.push(`${missing} tests that pass on the TypeScript daemon did not run`);
    }
    // A `todo!` ends one task and the daemon goes on, so a suite can pass and still have reached one.
    const good = result.failures.length === 0 && waits.length === 0;
    if (!good) bad++;
    console.log(
      `${good ? "ok  " : waits.length > 0 ? "STOP" : "FAIL"} ${suite.file}: ${result.passed} passed, ${result.failed} failed, ${result.skipped} skipped`,
    );
    for (const wait of waits) console.log(`       reached what is not ported yet: ${wait}`);
    for (const failure of result.failures) console.log(failure.replace(/^/gm, "       "));
    if (!flags.record) continue;
    if (impl === "node") Object.assign(suite, { node: result.passed, node_skipped: result.skipped || undefined });
    else
      Object.assign(suite, {
        rust: good ? "passing" : waits.length > 0 ? "stopped" : "failing",
        rust_passed: result.passed,
        waits_for: waits.length > 0 ? waits : undefined,
      });
  }
  const unknown = starts.get("(unknown)")?.typescript ?? [];
  for (const args of unknown) console.log(`FAIL a TypeScript daemon of no known suite: ${args}`);
  writeFileSync(join(work, "results.json"), JSON.stringify(Object.fromEntries(results), undefined, 2));
  for (const { file, needs } of lacking) console.log(`left ${file}: it needs ${needs}`);
  console.log(`${suites.length - bad} of ${suites.length} suites good. Notes and reports: ${work}`);
  if (flags.record) {
    const updated = new Map(suites.map((suite) => [suite.file, suite]));
    save(load().map((suite) => updated.get(suite.file) ?? suite));
  }
  if (bad > 0 || unknown.length > 0) process.exitCode = 1;
}

const commands = { check, list, summary, inside, run };
if (!(command in commands)) {
  console.error(
    `Usage: run.mjs ${Object.keys(commands).join("|")} [--piece P] [--how ${Object.keys(HOW).join("|")}] [--state S] [file...]`,
  );
  process.exitCode = 2;
} else await commands[command]();
