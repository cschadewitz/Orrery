/**
 * Loaded into a test process by the runner. Sees every daemon a test starts, notes it, and makes sure
 * its environment says which daemon to be: many fixtures give a daemon a clean environment, and a
 * test that ran the TypeScript daemon by mistake would pass and prove nothing.
 */
import childProcess from "node:child_process";
import { appendFileSync } from "node:fs";
import { syncBuiltinESMExports } from "node:module";
import { basename } from "node:path";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";

/** Where starts are noted, a JSON line each. Set by the runner. */
const LOG = process.env.ORRERY_CONFORMANCE_LOG;
/** What `serve-witness.mjs` notes and where, on a system that has no /proc to look in. */
export const WITNESS_ENV = "ORRERY_CONFORMANCE_WITNESS";
/** What a daemon needs to be the Rust one. */
const SWITCH = ["ORRERY_DAEMON_IMPL", "ORRERY_DAEMON_BIN", WITNESS_ENV];
const FLAG = "rust-daemon";

let suite;
/** Add a line to the runner's notes about the test file this process runs. */
export function note(what) {
  if (LOG) appendFileSync(LOG, JSON.stringify({ suite, ...what }) + "\n");
}

/** The program that an operator starts for an installed plugin release: it serves without the word (m10-owned-plugin). */
const LAUNCHER = /[\\/]operator-launch\.mjs$/;

/** Whether `command args` is `orrery serve`, however it is started: node, tsx, a bundle, the CLI or a launcher. */
export function isDaemonStart(command, args) {
  if (command === process.execPath && LAUNCHER.test(args[0] ?? "")) return true;
  if (!args.includes("serve")) return false;
  const program = basename(String(command)).replace(/\.(exe|cmd)$/, "");
  if (program === "orrery" || program === "orrery-daemon") return true;
  if (!/^(node|tsx|electron|orrery-desktop)/.test(program) && command !== process.execPath) return false;
  // The first argument that is a script is the program; Orrery's own tools have a `serve` too.
  const script = args.find((arg) => /\.(ts|js|mjs|cjs)$/.test(arg));
  return script !== undefined && !/feed-(local|arches)\.js$/.test(script);
}

/** `env`, asking for the same daemon as this process's environment does. */
export function withSwitch(env, own = process.env) {
  if (own.ORRERY_DAEMON_IMPL !== "rust") return env;
  const base = env ?? own;
  const flags = (base.ORRERY_INCUBATING ?? "").split(",").filter(Boolean);
  if (!flags.includes(FLAG) && !flags.includes("all")) flags.push(FLAG);
  return watchedEnv({
    ...base,
    ...Object.fromEntries(SWITCH.filter((name) => own[name]).map((name) => [name, own[name]])),
    ORRERY_INCUBATING: flags.join(","),
  });
}

/** `env` for an `orrery serve`, with `serve-witness.mjs` loaded into it where `WITNESS_ENV` asks for that. */
export function watchedEnv(env) {
  const { NODE_OPTIONS: nodeOptions } = env;
  const file = new URL("serve-witness.mjs", import.meta.url).href;
  if (!env[WITNESS_ENV] || nodeOptions?.includes(file)) return env;
  return {
    ...env,
    [WITNESS_ENV]: JSON.stringify({ ...JSON.parse(env[WITNESS_ENV]), nodeOptions }),
    NODE_OPTIONS: [nodeOptions, `--import ${file}`].filter(Boolean).join(" "),
  };
}

/** Commands of this repository that start daemons themselves, with an environment of their own making. */
const STARTS_DAEMONS = /[\\/]tools[\\/]benchmarks[\\/]memory[\\/]run\.js$/;
const IN_COMMAND = fileURLToPath(new URL("./starts-in-command.mjs", import.meta.url));

/** `args` and `env` for such a command run by node, so that its process watches its starts as this one does. */
export function watchedCommand(command, args, env, own = process.env) {
  if (own.ORRERY_DAEMON_IMPL !== "rust" || command !== process.execPath) return undefined;
  // Only as the program itself: a daemon's name among the arguments of another program starts nothing.
  if (!STARTS_DAEMONS.test(args[0] ?? "")) return undefined;
  return {
    args: ["--import", IN_COMMAND, ...args],
    env: { ...withSwitch(env, own), ORRERY_CONFORMANCE_LOG: LOG, ORRERY_CONFORMANCE_SUITE: suite },
  };
}

/** The arguments of `spawn(command, args?, options?)` and its like, with the options a daemon needs. */
function asked([command, ...rest]) {
  const args = Array.isArray(rest[0]) ? rest[0] : [];
  const given = rest[1] !== null && typeof rest[1] === "object" ? rest[1] : undefined;
  const others = rest.slice(given ? 2 : 1);
  const run = watchedCommand(command, args.map(String), given?.env);
  if (run) return [command, run.args, { ...given, env: run.env }, ...others];
  if (!isDaemonStart(command, args.map(String))) return [command, ...rest];
  note({ start: "process", args: args.map(String) });
  const options = { ...given, env: withSwitch(given?.env) };
  if (options.env === undefined) delete options.env;
  return [command, args, options, ...others];
}

function watched(name) {
  const original = childProcess[name];
  const replacement = function (...given) {
    return Reflect.apply(original, this, asked(given));
  };
  // `util.promisify(execFile)` finds its promise form on the function, and that form calls the original.
  const promised = original[promisify.custom];
  if (promised)
    Object.defineProperty(replacement, promisify.custom, { value: (...given) => promised(...asked(given)) });
  for (const key of Reflect.ownKeys(original))
    if (!Object.hasOwn(replacement, key))
      Object.defineProperty(replacement, key, Object.getOwnPropertyDescriptor(original, key));
  childProcess[name] = replacement;
}

/** Watch this process, which runs the test file `file`. */
export function watchStarts(file) {
  suite = file;
  for (const name of ["spawn", "spawnSync", "execFile", "execFileSync"]) watched(name);
  syncBuiltinESMExports();
}
