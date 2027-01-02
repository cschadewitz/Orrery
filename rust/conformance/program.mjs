/**
 * What the runner uses to know which daemon a suite really ran. Asking for the Rust daemon is not
 * proof: a fixture that gives its daemon a clean environment, or starts it over SSH, would run the
 * TypeScript one, pass, and say nothing about the port.
 */
import { spawnSync } from "node:child_process";
import {
  appendFileSync,
  chmodSync,
  existsSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  readlinkSync,
  realpathSync,
  writeFileSync,
} from "node:fs";
import { basename, join, sep } from "node:path";
import { fileURLToPath } from "node:url";
import { isDaemonStart, WITNESS_ENV } from "./starts.mjs";

const ROOT = fileURLToPath(new URL("../../", import.meta.url));

/** The Rust daemon that `cargo build` makes. */
export const BUILT = join(ROOT, `rust/target/debug/orrery-daemon${process.platform === "win32" ? ".exe" : ""}`);

/**
 * Throws when the TypeScript was not built since its sources changed. An old build may not know the
 * switch to the Rust daemon, and is no measure of what the sources do now.
 */
export function requireBuild() {
  const tsc = join(ROOT, "node_modules/typescript/bin/tsc");
  const asked = spawnSync(process.execPath, [tsc, "-b", "tsconfig.build.json", "--dry"], {
    cwd: ROOT,
    encoding: "utf8",
  });
  const old = [...asked.stdout.matchAll(/would build project '(?:.*\/packages\/)?([^']+)'/g)].map(([, name]) => name);
  if (asked.status !== 0) throw new Error(`cannot tell whether dist is up to date:\n${asked.stdout}${asked.stderr}`);
  if (old.length > 0) throw new Error(`dist is older than the sources: run pnpm run build (${old.join(", ")})`);
}

const quoted = (text) => `'${text.replaceAll("'", `'\\''`)}'`;

/** Where the daemons of one suite note their panics, in the suite's directory. */
export const panicLog = (dir) => join(dir, "panics.jsonl");

/** The panics noted in `dir`: `{ message, place }`. */
export function panics(dir) {
  const path = panicLog(dir);
  if (!existsSync(path)) return [];
  return readFileSync(path, "utf8")
    .split("\n")
    .filter(Boolean)
    .map((line) => JSON.parse(line));
}

/** What a `todo!` waits for, `"PIECE: what"`, or undefined for any other panic. */
export const unported = (message) => /^not yet implemented: (.+)$/s.exec(message)?.[1];

/** The daemons that lead in the suites with several: they delegate, or ask the others. By fixture name. */
const LEADS = [
  "a",
  "app-parent-1206",
  "bundled",
  "focused",
  "hub",
  "parent",
  "peers-native",
  "peers-serve-parent",
  "ssh-parent",
];

/**
 * The environment with which an `orrery serve` of `suite` becomes `binary` and leaves proof of it in `log`.
 *
 * `ORRERY_DAEMON_BIN` is a script that notes its process id and then becomes the real program, keeping that
 * id, its arguments and name: the daemon goes by the entry file of the CLI it came from, by which the setup
 * tools and some tests find it. A script is not told its own name, so it takes that file from
 * `ORRERY_DAEMON_HOST`. The program's environment gains only the place where a debug build notes its panics.
 * Windows cannot replace a process, and starts no script as a program. There it is `binary` itself, and the
 * command line, which stays as its parent, notes what it became: `WITNESS_ENV` is for `serve-witness.mjs`.
 * Where `watchTypeScriptDaemons` sees nothing, that also notes a command line that stayed a daemon itself.
 *
 * With `lead` (`rust` or `node`) only the daemon that leads is that one, and the others the other one. Not on
 * Windows.
 */
export function witness(binary, { suite, log, dir, lead }) {
  mkdirSync(dir, { recursive: true });
  const watch =
    process.platform === "linux" ? {} : { [WITNESS_ENV]: JSON.stringify({ suite, log, panics: panicLog(dir) }) };
  if (process.platform === "win32") return { ORRERY_DAEMON_BIN: binary, ...watch };
  const path = join(dir, "orrery-daemon");
  const noted = (start) =>
    `printf '%s,"pid":%s}\\n' ${quoted(JSON.stringify({ suite, start }).slice(0, -1))} "$$" >> ${quoted(log)}`;
  const host = (field) => [`${field}=\${ORRERY_DAEMON_HOST#*'"${field}":"'}`, `${field}=\${${field}%%'"'*}`];
  // The fixture's folder: `orrery-daemon-<name>-<random>/store` (packages/testing/src/two-daemons.ts).
  const typescript = [
    `fixture=\${PWD##*/orrery-daemon-}`,
    `case \${fixture%-*} in ${LEADS.join("|")}) role=lead ;; *) role=other ;; esac`,
    `if [ $role = ${lead === "node" ? "lead" : "other"} ]; then`,
    `  ${noted("node")}`,
    `  unset ORRERY_DAEMON_HOST; ORRERY_DAEMON_IMPL=node exec "$node" "$cli" "$@"`,
    "fi",
  ];
  const script = [
    "#!/bin/bash",
    ...host("cli"),
    ...(lead ? [...host("node"), ...typescript] : []),
    noted("rust"),
    // A shell counts itself there where nothing did.
    '[ "$SHLVL" = 1 ] && unset SHLVL',
    `ORRERY_PANIC_LOG=${quoted(panicLog(dir))} exec -a "\${cli:-$0}" ${quoted(binary)} "$@"`,
  ];
  writeFileSync(path, `${script.join("\n")}\n`);
  chmodSync(path, 0o755);
  return { ORRERY_DAEMON_BIN: path, ...watch };
}

/**
 * Every process here: `{pid, parent, started, exe, args}`. Linux only; elsewhere none are seen. A
 * container's are left out: no test process is their ancestor, and a machine of
 * packages/testing/src/two-machines.ts is told itself which daemon to run.
 */
function processes() {
  if (process.platform !== "linux") return [];
  const own = readlinkSync("/proc/self/ns/pid");
  return readdirSync("/proc")
    .filter((name) => /^\d+$/.test(name))
    .flatMap((pid) => {
      try {
        const stat = readFileSync(`/proc/${pid}/stat`, "utf8");
        // The program's name is in parentheses and may hold spaces.
        const fields = stat.slice(stat.lastIndexOf(")") + 2).split(" ");
        const args = readFileSync(`/proc/${pid}/cmdline`, "utf8").split("\0").slice(0, -1);
        const exe = readlinkSync(`/proc/${pid}/exe`);
        if (readlinkSync(`/proc/${pid}/ns/pid`) !== own) return [];
        return [{ pid: Number(pid), parent: Number(fields[1]), started: fields[19], exe, args }];
      } catch {
        return []; // It ended while we looked.
      }
    });
}

/** How long `orrery serve` may take to hand over to the Rust daemon before it counts as a daemon itself. */
const HANDOVER_MS = 10_000;

/**
 * Watches for a TypeScript daemon while suites run with the Rust one, and notes each in `log` with
 * the suite whose test process it descends from. Returns a function that stops watching.
 */
export function watchTypeScriptDaemons(log) {
  // The published server that a suite sets beside this build is a TypeScript daemon, and is meant to be.
  const published = process.env.ORRERY_OLDER_SERVER_BUNDLE && realpathSync(process.env.ORRERY_OLDER_SERVER_BUNDLE);
  const seen = new Map();
  const look = () => {
    const all = new Map(processes().map((entry) => [entry.pid, entry]));
    for (const { pid, started, exe, args } of all.values()) {
      const [command, ...rest] = args;
      // The Rust daemon goes by the name of the CLI it came from; what it runs is another program.
      if (basename(exe).startsWith("orrery-daemon")) continue;
      if (published && exe.startsWith(published + sep)) continue;
      // `tsx main.ts serve` stays as the parent of the Node process that is the daemon.
      if (!command || !isDaemonStart(command, rest) || rest.some((arg) => /\/tsx\/dist\/cli\.mjs$/.test(arg))) continue;
      const key = `${pid} ${started}`;
      const entry = seen.get(key) ?? { since: Date.now(), noted: false };
      seen.set(key, entry);
      if (entry.noted || Date.now() - entry.since < HANDOVER_MS) continue;
      entry.noted = true;
      const ancestors = [];
      for (let at = all.get(pid); at; at = all.get(at.parent)) ancestors.push(at.pid);
      appendFileSync(log, JSON.stringify({ start: "typescript", ancestors, args }) + "\n");
    }
  };
  const timer = setInterval(look, 1_000);
  return () => clearInterval(timer);
}
