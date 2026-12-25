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
  writeFileSync,
} from "node:fs";
import { basename, join } from "node:path";
import { fileURLToPath } from "node:url";
import { isDaemonStart } from "./starts.mjs";

const ROOT = fileURLToPath(new URL("../../", import.meta.url));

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

/**
 * A program that notes that `suite` started it, and its process id, and then becomes `binary`, keeping
 * that id and its arguments. Its environment gains only the place where a debug build notes its panics.
 * On Windows, where a script cannot stand in for a program, `binary` itself.
 */
export function witness(binary, { suite, log, dir }) {
  if (process.platform === "win32") return binary;
  mkdirSync(dir, { recursive: true });
  const path = join(dir, "orrery-daemon");
  const line = JSON.stringify({ suite, start: "rust" }).slice(0, -1);
  const script = [
    "#!/bin/sh",
    `printf '%s,"pid":%s}\\n' ${quoted(line)} "$$" >> ${quoted(log)}`,
    `ORRERY_PANIC_LOG=${quoted(panicLog(dir))} exec ${quoted(binary)} "$@"`,
  ];
  writeFileSync(path, `${script.join("\n")}\n`);
  chmodSync(path, 0o755);
  return path;
}

/** Every process here: `{pid, parent, started, exe, args}`. Linux only; elsewhere none are seen. */
function processes() {
  if (process.platform !== "linux") return [];
  return readdirSync("/proc")
    .filter((name) => /^\d+$/.test(name))
    .flatMap((pid) => {
      try {
        const stat = readFileSync(`/proc/${pid}/stat`, "utf8");
        // The program's name is in parentheses and may hold spaces.
        const fields = stat.slice(stat.lastIndexOf(")") + 2).split(" ");
        const args = readFileSync(`/proc/${pid}/cmdline`, "utf8").split("\0").slice(0, -1);
        const exe = readlinkSync(`/proc/${pid}/exe`);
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
  const seen = new Map();
  const look = () => {
    const all = new Map(processes().map((entry) => [entry.pid, entry]));
    for (const { pid, started, exe, args } of all.values()) {
      const [command, ...rest] = args;
      // The Rust daemon goes by the name of the CLI it came from; what it runs is another program.
      if (basename(exe).startsWith("orrery-daemon")) continue;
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
