/** A stand-in for an agent's program: a file that can be started, and what it is told beside it. */
import { writeFileSync } from "node:fs";
import { needsPosix } from "./systems.mjs";

/** Every stand-in is this same text, so that nothing told becomes code. It runs as CommonJS and as a module. */
const PROGRAM = `#!${process.execPath}
const told = process.getBuiltinModule("node:fs").readFileSync(process.argv[1] + ".json", "utf8");
const { module, given } = JSON.parse(told);
import(module).then(({ run }) => run(given));
`;

/**
 * Writes the program `path`, which calls `run(given)` of the file `module`. A program of its own, not a shell
 * script: what a process runs must not change while a daemon reads its image.
 */
export function writeProgram(path, module, given) {
  needsPosix("its agent is a script that starts as a program");
  writeFileSync(`${path}.json`, JSON.stringify({ module, given }));
  writeFileSync(path, PROGRAM, { mode: 0o755 });
}
