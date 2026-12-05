/**
 * The audit of the packages the memory benchmark's agents are installed from (#1392;
 * tools/benchmarks/memory/audit-agents.js): it ends with 0 only where the registry answered,
 * of this lock, that it knows of nothing. An answer that cannot be read as that is no answer.
 *
 * No test here asks a registry. What npm wrote is made up, and where the program runs a
 * command, the command is a stand-in these tests write: a shell script that writes what it is
 * told to and ends as it is told to. One test runs npm itself, to ask it what settings it
 * would run an audit with (`npm config list`), which asks nothing of a network.
 */
import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterAll, describe, expect, it } from "vitest";

import {
  AUDIT_BYTES,
  AUDIT_MS,
  auditOf,
  CLASSES,
  invocation,
  main,
  packagesIn,
  SEVERITIES,
  USAGE,
} from "../benchmarks/memory/audit-agents.js";
import { loadDefinitions } from "../benchmarks/memory/definitions.js";
import { lockProblems, packagesOf, readLock } from "../benchmarks/memory/install-agents.js";

const program = fileURLToPath(new URL("../benchmarks/memory/audit-agents.js", import.meta.url));
const scratch = mkdtempSync(join(tmpdir(), "orrery-memory-audit-"));
afterAll(() => rmSync(scratch, { recursive: true, force: true }));
let made = 0;
const fresh = (name = "file") => join(scratch, `${name}-${++made}`);

/** A lock that is made up: four packages, one of them twice, one with a scope. */
const LOCK = {
  text: { manifest: '{"name": "a-manifest"}\n', lock: '{"a": "lock"}\n' },
  lock: {
    packages: {
      "": {},
      "node_modules/first": {},
      "node_modules/@a-scope/second": {},
      "node_modules/first/node_modules/third": {},
      "node_modules/third": {},
    },
  },
};
const COUNT = 4;
const NAMES = new Set(["first", "@a-scope/second", "third"]);
const NONE = { info: 0, low: 0, moderate: 0, high: 0, critical: 0, total: 0 };
/** What npm writes of an audit: `found` are the packages it found something against, by severity. */
const written = (found = {}, { total = COUNT } = {}) => {
  const counts = { ...NONE };
  for (const severity of Object.values(found)) {
    counts[severity] += 1;
    counts.total += 1;
  }
  return {
    auditReportVersion: 2,
    vulnerabilities: Object.fromEntries(Object.entries(found).map(([name, severity]) => [name, { name, severity }])),
    metadata: { vulnerabilities: counts, dependencies: { prod: 2, dev: 0, optional: 1, peer: 2, total } },
  };
};
const of = (report, status = 0) =>
  auditOf({ output: typeof report === "string" ? report : JSON.stringify(report), status, count: COUNT, names: NAMES });
const NOTHING = { total: 0, bySeverity: { critical: 0, high: 0, moderate: 0, low: 0, info: 0 }, packages: [] };

describe("memory benchmark: what an audit of the agents' lock says", () => {
  it("counts the packages a lock holds, and names each once", () => {
    expect(packagesIn(LOCK.lock)).toEqual({ count: COUNT, names: NAMES });
    // The committed lock, which the committed definitions are the definitions of.
    const lock = readLock();
    expect(lockProblems(packagesOf(loadDefinitions()), lock)).toEqual([]);
    const { count, names } = packagesIn(lock.lock);
    expect(count).toBe(Object.keys(lock.lock.packages).length - 1);
    expect(count).toBeGreaterThan(names.size - 1);
    for (const spec of packagesOf(loadDefinitions()))
      expect(names.has(spec.slice(0, spec.lastIndexOf("@")))).toBe(true);
    for (const name of names) expect(name).not.toContain("node_modules");
  });

  it("says nothing is known only of an answer that says so of this lock, whole", () => {
    expect(of(written())).toEqual(NOTHING);
    expect(SEVERITIES).toEqual(["critical", "high", "moderate", "low", "info"]);
    // Every other answer is none: not "nothing known", and not a finding.
    const answer = written();
    const withCounts = (counts) => ({ ...answer, metadata: { ...answer.metadata, vulnerabilities: counts } });
    const withDependencies = (dependencies) => ({ ...answer, metadata: { ...answer.metadata, dependencies } });
    for (const report of [
      // Not JSON, or not an object.
      "",
      "no vulnerabilities found",
      JSON.stringify(answer).slice(0, -1),
      "null",
      "[]",
      `[${JSON.stringify(answer)}]`,
      "0",
      // What npm writes where it could not ask.
      { error: { code: "ENOTFOUND", summary: "request failed" } },
      { ...answer, auditReportVersion: 1 },
      { ...answer, auditReportVersion: "2" },
      { vulnerabilities: {}, metadata: answer.metadata },
      { auditReportVersion: 2, vulnerabilities: {} },
      { ...answer, metadata: null },
      { ...answer, metadata: [answer.metadata] },
      // The counts: exactly the five severities and the total, each a count.
      withCounts(undefined),
      withCounts(null),
      withCounts([0, 0, 0, 0, 0, 0]),
      withCounts({}),
      withCounts({ total: 0 }),
      withCounts({ ...NONE, more: 0 }),
      ...Object.keys(NONE).map((name) =>
        withCounts(Object.fromEntries(Object.entries(NONE).filter(([n]) => n !== name))),
      ),
      ...Object.keys(NONE).map((name) => withCounts({ ...NONE, [name]: "0" })),
      ...Object.keys(NONE).map((name) => withCounts({ ...NONE, [name]: null })),
      ...Object.keys(NONE).map((name) => withCounts({ ...NONE, [name]: -1 })),
      ...Object.keys(NONE).map((name) => withCounts({ ...NONE, [name]: 0.5 })),
      // A severity fewer and another field in its place is still six fields.
      withCounts({ low: 0, moderate: 0, high: 0, critical: 0, total: 0, "info,low": 0 }),
      withCounts({ info: 0, low: 0, moderate: 0, high: 0, total: 0, toString: 0 }),
      // Each severity is a count itself: two that are none do not make up for each other.
      withCounts({ ...NONE, high: -1, low: 1 }),
      withCounts({ ...NONE, critical: 1, info: -1 }),
      withCounts({ ...NONE, high: 0.5, low: -0.5 }),
      withCounts({ ...NONE, high: 2 ** 53, low: -(2 ** 53) }),
      // The total is the sum of the five.
      ...SEVERITIES.map((name) => withCounts({ ...NONE, [name]: 1 })),
      withCounts({ ...NONE, total: 1 }),
      // As many packages as the lock holds.
      withDependencies(undefined),
      withDependencies(null),
      withDependencies({}),
      withDependencies({ prod: COUNT }),
      withDependencies({ total: COUNT - 1 }),
      withDependencies({ total: COUNT + 1 }),
      withDependencies({ total: 0 }),
      withDependencies({ total: String(COUNT) }),
      withDependencies([COUNT]),
      // What it found something against.
      { auditReportVersion: 2, metadata: answer.metadata },
      { ...answer, vulnerabilities: null },
      { ...answer, vulnerabilities: [] },
      { ...answer, vulnerabilities: "none" },
      // A package named while the counts say none.
      { ...answer, vulnerabilities: { first: { severity: "high" } } },
    ])
      expect([report, of(report)]).toEqual([report, null]);
    // npm ends an audit that found nothing with 0.
    for (const status of [1, 2, 127, null, "0"]) expect(of(answer, status)).toBeNull();
    expect(auditOf({ output: JSON.stringify(answer), count: COUNT, names: NAMES })).toBeNull();
    // An answer of as many packages as another lock holds is not of this one.
    expect(auditOf({ output: JSON.stringify(answer), status: 0, count: COUNT + 1, names: NAMES })).toBeNull();
    expect(of(written({}, { total: COUNT + 1 }))).toBeNull();
  });

  it("says what is known where the answer names packages of this lock, as many as it counts", () => {
    expect(of(written({ third: "high", first: "low", "@a-scope/second": "high" }), 1)).toEqual({
      total: 3,
      bySeverity: { critical: 0, high: 2, moderate: 0, low: 1, info: 0 },
      packages: ["@a-scope/second", "first", "third"],
    });
    for (const severity of SEVERITIES)
      expect(of(written({ first: severity }), 1)).toEqual({
        total: 1,
        bySeverity: { ...NOTHING.bySeverity, [severity]: 1 },
        packages: ["first"],
      });
    // npm ends an audit that found something with 1.
    for (const status of [0, 2, null]) expect(of(written({ first: "high" }), status)).toBeNull();
    // A name the lock holds no package of, or a name that is an object's own, is no finding of this lock.
    for (const name of ["fourth", "First", "node_modules/first", "first/node_modules/third", "toString", "size", ""])
      expect([name, of(written({ [name]: "high" }), 1)]).toEqual([name, null]);
    expect(of(written({ first: "high", fourth: "high" }), 1)).toBeNull();
    // As many named as counted.
    const one = written({ first: "high" });
    const counted = (counts) => ({ ...one, metadata: { ...one.metadata, vulnerabilities: { ...NONE, ...counts } } });
    expect(of(counted({ high: 1, total: 1 }), 1)).not.toBeNull();
    expect(of(counted({ high: 2, total: 2 }), 1)).toBeNull();
    expect(of(counted({ high: 1, low: 1, total: 2 }), 1)).toBeNull();
    expect(of({ ...written({ first: "high", third: "low" }), vulnerabilities: one.vulnerabilities }, 1)).toBeNull();
    expect(of({ ...one, vulnerabilities: {} }, 1)).toBeNull();
    // One named and one counted, by two severities that are no counts.
    expect(of(counted({ high: 0.5, low: 0.5, total: 1 }), 1)).toBeNull();
    expect(of(counted({ high: 2, low: -1, total: 1 }), 1)).toBeNull();
  });
});

describe("memory benchmark: the audit's program", () => {
  const checkout = () => ({ lock: LOCK, problems: [] });
  /**
   * A stand-in for npm: it writes down what it was started with in `seen`, then does `does`
   * (shell), which has `$answer` (a file) to write out.
   */
  const standIn = (does) => {
    const dir = fresh("npm");
    mkdirSync(join(dir, "seen"), { recursive: true });
    const file = join(dir, "npm");
    writeFileSync(
      file,
      [
        "#!/bin/sh",
        `seen='${join(dir, "seen")}'`,
        `answer='${join(dir, "answer.json")}'`,
        'pwd > "$seen/cwd"',
        'for each in "$@"; do echo "$each"; done > "$seen/args"',
        'ls -A > "$seen/files"',
        // Everything in the directory it was made in, and how many bytes each file holds.
        '(cd .. && find . | sort) > "$seen/tree"',
        'cat ../config/user ../config/global | wc -c > "$seen/settings"',
        'cat package.json > "$seen/package.json"',
        'cat package-lock.json > "$seen/package-lock.json"',
        // The environment it was started with, as it was handed over.
        "tr '\\0' '\\n' < /proc/$$/environ | sort > \"$seen/env\"",
        does,
        "",
      ].join("\n"),
      { mode: 0o755 },
    );
    const seen = (name) => readFileSync(join(dir, "seen", name), "utf8");
    return { file, seen, answer: (report) => writeFileSync(join(dir, "answer.json"), JSON.stringify(report)) };
  };
  /** The program with a stand-in for npm that writes `report` and ends with `status`. */
  const audited = (report, status, more = {}) => {
    const npm = standIn(`cat "$answer"; exit ${status}`);
    npm.answer(report);
    return { npm, ended: main([], { checkout, npm: npm.file, env: { PATH: process.env.PATH }, ...more }) };
  };
  const NOT = "The lock's packages were not audited: ";
  const NO_AUDIT = { status: 2, out: "", err: `${NOT}what npm wrote is not an audit of the lock's 4 packages.\n` };

  it("ends with 0 where the registry knows of nothing, having asked of the lock's two files and nothing else", () => {
    const { npm, ended } = audited(written(), 0);
    expect(ended).toEqual({
      status: 0,
      out: "The registry knows of nothing against the lock's 4 packages today.\n",
      err: "",
    });
    // Of what npm was asked: the two files under npm's names for them, in a directory that
    // held nothing else, so no file of settings either. Beside it are two files of settings
    // that are empty, a cache and a home that hold nothing. All of it is gone afterwards.
    expect(npm.seen("files").trim().split("\n").sort()).toEqual(["package-lock.json", "package.json"]);
    expect(npm.seen("package.json")).toBe(LOCK.text.manifest);
    expect(npm.seen("package-lock.json")).toBe(LOCK.text.lock);
    expect(npm.seen("tree").trim().split("\n")).toEqual([
      ".",
      "./cache",
      "./config",
      "./config/global",
      "./config/user",
      "./home",
      "./package",
      "./package/package-lock.json",
      "./package/package.json",
    ]);
    expect(Number(npm.seen("settings"))).toBe(0);
    const cwd = npm.seen("cwd").trim();
    const work = join(cwd, "..");
    expect(work).toContain("orrery-memory-benchmark-audit-");
    expect(cwd).toBe(join(work, "package"));
    expect(existsSync(work)).toBe(false);
    // What npm was asked: every setting that says what is audited, on the command line.
    expect(CLASSES).toEqual(["prod", "dev", "optional", "peer"]);
    expect(npm.seen("args").trim().split("\n")).toEqual([
      "audit",
      "--package-lock-only",
      "--json",
      "--registry=https://registry.npmjs.org/",
      "--include=prod",
      "--include=dev",
      "--include=optional",
      "--include=peer",
      "--audit-level=info",
      "--workspaces=false",
      "--global=false",
      "--offline=false",
      "--strict-ssl=true",
      "--update-notifier=false",
      `--userconfig=${join(work, "config/user")}`,
      `--globalconfig=${join(work, "config/global")}`,
      `--cache=${join(work, "cache")}`,
    ]);
    expect(npm.seen("args").trim().split("\n")).toEqual(invocation(work, {}).args);
  });

  it("ends with 1 where the registry knows of something, and says how much and against which packages", () => {
    expect(audited(written({ third: "high", first: "low", "@a-scope/second": "high" }), 1).ended).toEqual({
      status: 1,
      out: "",
      err: "The registry knows of something against 3 of the lock's 4 packages (2 high, 1 low): @a-scope/second, first, third\n",
    });
    expect(audited(written({ first: "critical", third: "info" }), 1).ended.err).toBe(
      "The registry knows of something against 2 of the lock's 4 packages (1 critical, 1 info): first, third\n",
    );
    expect(audited(written({ first: "moderate" }), 1).ended.err).toBe(
      "The registry knows of something against 1 of the lock's 4 packages (1 moderate): first\n",
    );
  });

  it("ends with 2 where what npm wrote is no audit of the lock, and prints nothing of it", () => {
    const MARKER = "what-npm-wrote";
    for (const [report, status] of [
      [written(), 1],
      [written({ first: "high" }), 0],
      [written({ [MARKER]: "high" }), 1],
      [written({}, { total: COUNT - 1 }), 0],
      [{ error: { code: MARKER, summary: MARKER } }, 1],
      [MARKER, 0],
      [{ ...written(), auditReportVersion: MARKER }, 0],
    ])
      expect([report, audited(report, status).ended]).toEqual([report, NO_AUDIT]);
    // What it writes for a person is not read, and not printed.
    const loud = standIn(`echo ${MARKER}-on-its-error-output >&2; cat "$answer"; exit 0`);
    loud.answer(written());
    const quiet = spawnSync(
      process.execPath,
      [
        "--input-type=module",
        "--eval",
        `import { main } from ${JSON.stringify(program)};
        const ended = main([], { checkout: () => (${JSON.stringify({ lock: LOCK, problems: [] })}), npm: ${JSON.stringify(loud.file)}, env: { PATH: process.env.PATH } });
        process.stdout.write(JSON.stringify(ended));`,
      ],
      { encoding: "utf8" },
    );
    expect([quiet.status, quiet.stderr, JSON.parse(quiet.stdout).status]).toEqual([0, "", 0]);
  });

  it("ends with 2 where npm gave no answer: not run, not in time, too much, ended by a signal", () => {
    const run = (does, more = {}) => {
      const npm = standIn(does);
      npm.answer(written());
      const ended = main([], { checkout, npm: npm.file, env: { PATH: process.env.PATH }, ...more });
      return { npm, ended };
    };
    const no = (why) => ({ status: 2, out: "", err: `${NOT}${why}.\n` });
    expect(main([], { checkout, npm: join(scratch, "no-such-command"), env: { PATH: process.env.PATH } })).toEqual(
      no("npm could not be run"),
    );
    const notOne = fresh("not-a-command");
    writeFileSync(notOne, "#!/bin/sh\nexit 0\n", { mode: 0o644 });
    expect(main([], { checkout, npm: notOne, env: { PATH: process.env.PATH } })).toEqual(no("npm could not be run"));
    // One that writes a whole answer of "nothing known" and does not end is not answered, and
    // is not waited for longer than it is given.
    const began = Date.now();
    // It is ended whether or not it would end when asked to.
    const slow = run("trap '' TERM; cat \"$answer\"; exec sleep 60", { deadlineMs: 500 });
    expect(slow.ended).toEqual(no("npm did not end in the time it is given"));
    expect(Date.now() - began).toBeLessThan(30 * 1000);
    expect(existsSync(slow.npm.seen("cwd").trim())).toBe(false);
    expect(AUDIT_MS).toBe(2 * 60 * 1000);
    // One that writes more than is read.
    const large = run(`cat "$answer"; head -c ${AUDIT_BYTES} /dev/zero | tr '\\0' ' '; exit 0`);
    expect(large.ended).toEqual(no("npm wrote more than is read"));
    expect(existsSync(large.npm.seen("cwd").trim())).toBe(false);
    expect(AUDIT_BYTES).toBe(16 * 1024 * 1024);
    // As much as is read is read.
    const answer = JSON.stringify(written());
    const most = run(`cat "$answer"; head -c ${AUDIT_BYTES - answer.length} /dev/zero | tr '\\0' ' '; exit 0`);
    expect(most.ended.status).toBe(0);
    // One that a signal ended.
    expect(run('cat "$answer"; kill -TERM $$').ended).toEqual(no("npm was ended by a signal"));
  });

  it("hands npm two variables, PATH and a home of its own, and nothing else it was started with", () => {
    const MARKER = "a-value-that-is-not-handed-on";
    const HOSTILE = {
      ORRERY_MEMORY_BENCH_ANTHROPIC_API_KEY: MARKER,
      ORRERY_MEMORY_BENCH_OPENAI_API_KEY: MARKER,
      ORRERY_MEMORY_BENCH_STAND_IN_CANARY: MARKER,
      // A name written another way is another name here, and is handed on no more than the first.
      orrery_memory_bench_anthropic_api_key: MARKER,
      Orrery_Memory_Bench_Openai_Api_Key: MARKER,
      GITHUB_TOKEN: MARKER,
      NPM_TOKEN: MARKER,
      NODE_AUTH_TOKEN: MARKER,
      NODE_ENV: "production",
      NODE_OPTIONS: `--title=${MARKER}`,
      npm_config_omit: "dev",
      NPM_CONFIG_REGISTRY: `https://${MARKER}.example/`,
      npm_config_userconfig: `/${MARKER}`,
      HTTPS_PROXY: `http://${MARKER}.example:8080`,
      HOME: `/${MARKER}`,
    };
    const env = { PATH: process.env.PATH, ...HOSTILE };
    const { npm, ended } = audited(written(), 0, { env });
    expect(ended.status).toBe(0);
    const work = join(npm.seen("cwd").trim(), "..");
    expect(npm.seen("env").trim().split("\n")).toEqual([`HOME=${join(work, "home")}`, `PATH=${process.env.PATH}`]);
    expect(npm.seen("env")).not.toContain(MARKER);
    expect(npm.seen("args")).not.toContain(MARKER);
    // What it was given is as it was.
    expect(env).toEqual({ PATH: process.env.PATH, ...HOSTILE });

    // The same, as a function: whatever it is started with, and however PATH is written.
    expect(invocation("/a/place", env)).toMatchObject({
      cwd: "/a/place/package",
      env: { PATH: process.env.PATH, HOME: "/a/place/home" },
    });
    expect(Object.keys(invocation("/a/place", env).env)).toEqual(["PATH", "HOME"]);
    expect(invocation("/a/place", { ...HOSTILE, Path: "/a/path" }).env).toEqual({
      PATH: "/a/path",
      HOME: "/a/place/home",
    });
    expect(invocation("/a/place", HOSTILE).env).toEqual({ PATH: "", HOME: "/a/place/home" });
    expect(invocation("/a/place", env).args).toEqual(invocation("/a/place", {}).args);
  });

  it("asks npm for an audit of every class of dependency, whatever the machine's settings say", () => {
    // npm itself is asked what settings it would run with (`config list`, which asks nothing
    // of a network), where the machine is set up to leave classes out, to ask another
    // registry, to end with 0 for most findings, not to check certificates and to send a token.
    const KEYS = ["omit", "include", "registry", "audit-level", "strict-ssl", "global", "offline", "workspaces"];
    const settings = (args, options) => {
      const ran = spawnSync("npm", ["config", "list", "--json", ...args], { encoding: "utf8", ...options });
      expect(ran.status).toBe(0);
      return JSON.parse(ran.stdout);
    };
    const home = fresh("home");
    const place = fresh("place");
    for (const dir of [home, join(place, "package"), join(place, "config")]) mkdirSync(dir, { recursive: true });
    const TOKEN = "//registry.npmjs.org/:_authToken";
    writeFileSync(
      join(home, ".npmrc"),
      `omit[]=optional\nregistry=https://elsewhere.example/\naudit-level=critical\nstrict-ssl=false\noffline=true\n${TOKEN}=a-token-in-a-test\n`,
    );
    writeFileSync(join(place, "package", "package.json"), LOCK.text.manifest);
    for (const file of ["user", "global"]) writeFileSync(join(place, "config", file), "");
    const ambient = { PATH: process.env.PATH, HOME: home, NODE_ENV: "production", npm_config_omit: "peer" };

    // The control: asked as the machine is set up, npm would leave classes out and more.
    const asSetUp = settings([], { cwd: join(place, "package"), env: ambient });
    expect(Object.fromEntries(KEYS.map((key) => [key, asSetUp[key]]))).toEqual({
      omit: ["peer"],
      include: [],
      registry: "https://elsewhere.example/",
      "audit-level": "critical",
      "strict-ssl": false,
      global: false,
      offline: true,
      workspaces: null,
    });
    // The user's file of settings is then the one that holds the token.
    expect(asSetUp.userconfig).toBe(join(home, ".npmrc"));
    expect(readFileSync(asSetUp.userconfig, "utf8")).toContain(`${TOKEN}=a-token-in-a-test`);

    // As this program asks, from the same machine: every class, and nothing of its settings.
    const { args, cwd, env } = invocation(place, ambient);
    expect(args[0]).toBe("audit");
    const asked = settings(args.slice(1), { cwd, env });
    expect(Object.fromEntries(KEYS.map((key) => [key, asked[key]]))).toEqual({
      omit: [],
      include: ["prod", "dev", "optional", "peer"],
      registry: "https://registry.npmjs.org/",
      "audit-level": "info",
      "strict-ssl": true,
      global: false,
      offline: false,
      workspaces: false,
    });
    expect(asked).toMatchObject({
      "package-lock-only": true,
      json: true,
      "update-notifier": false,
      userconfig: join(place, "config/user"),
      globalconfig: join(place, "config/global"),
      cache: join(place, "cache"),
      proxy: null,
      "https-proxy": null,
      cafile: null,
      ca: null,
    });
    // The two files of settings it names are the empty ones, so no token is read from a
    // file, and none is handed on by a variable (above). Nothing else to sign in with is set.
    for (const file of [asked.userconfig, asked.globalconfig]) expect(readFileSync(file, "utf8")).toBe("");
    expect(asked).toMatchObject({ cert: null, key: null, otp: null });
  });

  it("asks nothing where the lock is not the definitions' lock, or where it is called with anything", () => {
    const untouched = () => {
      const npm = standIn("exit 0");
      return { npm, asked: () => readdirSync(join(npm.file, "..", "seen")).length > 0 };
    };
    const env = { PATH: process.env.PATH };
    let stood = untouched();
    expect(
      main([], {
        checkout: () => ({ lock: LOCK, problems: ["a/path/in/a/problem has no version"] }),
        npm: stood.npm.file,
        env,
      }),
    ).toEqual({
      status: 2,
      out: "",
      err: `${NOT}the committed lock is not the lock of the agents' definitions (install-agents.js --update-lock writes it again).\n`,
    });
    expect(stood.asked()).toBe(false);
    // A checkout that cannot be read: its sentence, and nothing of the error.
    stood = untouched();
    const failing = () => {
      throw Object.assign(new Error("/a/path/in/an/error: what a file held"), { code: "ENOENT" });
    };
    expect(main([], { checkout: failing, npm: stood.npm.file, env })).toEqual({
      status: 2,
      out: "",
      err: `${NOT}the definitions or the committed lock of this checkout could not be read.\n`,
    });
    expect(stood.asked()).toBe(false);
    // One that is read and is none: the fixed last line, and 2.
    for (const none of [() => ({}), () => ({ lock: LOCK }), () => ({ lock: {}, problems: [] })])
      expect(main([], { checkout: none, npm: stood.npm.file, env })).toEqual({
        status: 2,
        out: "",
        err: "audit-agents.js ended on an error, which it does not print.\n",
      });
    expect(stood.asked()).toBe(false);
    // It takes no argument.
    for (const argv of [["--json"], ["--audit"], ["a-directory"], [""], ["--registry=https://elsewhere.example/"]])
      expect([argv, main(argv, { checkout, npm: stood.npm.file, env })]).toEqual([
        argv,
        { status: 2, out: "", err: USAGE },
      ]);
    expect(stood.asked()).toBe(false);
    // From the command line: the usage, and 2, before anything is read or asked.
    const ran = spawnSync(process.execPath, [program, "--help"], { encoding: "utf8", env: { PATH: "" } });
    expect([ran.status, ran.stdout, ran.stderr]).toEqual([2, "", USAGE]);
  });

  it("from the command line, asks of the committed lock with the npm it finds, and ends as the answer says", () => {
    const { count } = packagesIn(readLock().lock);
    const [name] = packagesOf(loadDefinitions()).map((spec) => spec.slice(0, spec.lastIndexOf("@")));
    const run = (report, status) => {
      const npm = standIn(`cat "$answer"; exit ${status}`);
      npm.answer(report);
      const env = {
        PATH: `${join(npm.file, "..")}:${process.env.PATH}`,
        ORRERY_MEMORY_BENCH_ANTHROPIC_API_KEY: "a-value-that-is-not-handed-on",
        NODE_ENV: "production",
      };
      const ran = spawnSync(process.execPath, [program], { encoding: "utf8", env });
      return { npm, ended: [ran.status, ran.stdout, ran.stderr] };
    };
    const nothing = run(written({}, { total: count }), 0);
    expect(nothing.ended).toEqual([
      0,
      `The registry knows of nothing against the lock's ${count} packages today.\n`,
      "",
    ]);
    const lock = readLock();
    expect(nothing.npm.seen("package.json")).toBe(lock.text.manifest);
    expect(nothing.npm.seen("package-lock.json")).toBe(lock.text.lock);
    expect(nothing.npm.seen("env").trim().split("\n")).toHaveLength(2);
    expect(nothing.npm.seen("env")).not.toContain("a-value-that-is-not-handed-on");
    expect(run(written({ [name]: "high" }, { total: count }), 1).ended).toEqual([
      1,
      "",
      `The registry knows of something against 1 of the lock's ${count} packages (1 high): ${name}\n`,
    ]);
    // An answer of another number of packages is no answer of this lock.
    expect(run(written(), 0).ended).toEqual([
      2,
      "",
      `The lock's packages were not audited: what npm wrote is not an audit of the lock's ${count} packages.\n`,
    ]);
  });
});
