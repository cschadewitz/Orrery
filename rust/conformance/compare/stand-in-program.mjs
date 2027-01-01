/** A stand-in for an agent's program: a file that can be started, and what it is told beside it. */
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { copyFileSync, existsSync, mkdirSync, readFileSync, renameSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const SHEBANG = fileURLToPath(new URL("shebang.rs", import.meta.url));
const TARGET = fileURLToPath(new URL("../../target", import.meta.url));

/** The program that starts a script on Windows (shebang.rs). Whoever builds a daemon can make it: once is enough. */
function starter() {
  const program = join(TARGET, `shebang-${createHash("sha256").update(readFileSync(SHEBANG)).digest("hex")}.exe`);
  if (existsSync(program)) return program;
  mkdirSync(TARGET, { recursive: true });
  const made = `${program}.${process.pid}`;
  // Not in a folder of rust/, for which rustup would first fetch the toolchain that the crates want.
  const { status, stderr, error } = spawnSync("rustc", ["--edition", "2024", "-O", "-o", made, SHEBANG], {
    cwd: tmpdir(),
    encoding: "utf8",
  });
  if (status !== 0) throw new Error(`rustc made no program of ${SHEBANG}: ${error ?? stderr}`);
  renameSync(made, program);
  return program;
}

/**
 * Writes `lines`, a script for Node, as the program `path`. A program of its own, not a shell script: what a
 * process runs must not change while a daemon reads its image.
 */
export function writeScript(path, lines) {
  writeFileSync(path, [`#!${process.execPath}`, ...lines, ""].join("\n"), { mode: 0o755 });
  // Windows starts no script. Told to start `claude`, it takes the `claude.exe` beside it.
  if (process.platform === "win32") copyFileSync(starter(), `${path}.exe`);
}

/** Every stand-in is this same text, so that nothing told becomes code. It runs as CommonJS and as a module. */
const PROGRAM = [
  'const told = process.getBuiltinModule("node:fs").readFileSync(process.argv[1] + ".json", "utf8");',
  "const { module, given } = JSON.parse(told);",
  "import(module).then(({ run }) => run(given));",
];

/** Writes the program `path`, which calls `run(given)` of the file `module`. */
export function writeProgram(path, module, given) {
  writeFileSync(`${path}.json`, JSON.stringify({ module: pathToFileURL(module).href, given }));
  writeScript(path, PROGRAM);
}
