/** Loads recorders and runs their cases. Used by `rust/tools/vectors.mjs`. */
import { readdirSync } from "node:fs";
import { join, relative, sep } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { decode, encode, encodeError } from "./codec.mjs";

export const VECTORS_DIR = fileURLToPath(new URL("../../vectors/", import.meta.url));
const SUFFIX = ".rec.mjs";

/** Every recorder's name (`core/templates`), in order, those starting with one of `prefixes` if any. */
export function recorders(prefixes = [], dir = VECTORS_DIR) {
  return readdirSync(dir, { recursive: true })
    .filter((file) => file.endsWith(SUFFIX))
    .map((file) => relative(dir, join(dir, file)).split(sep).join("/").slice(0, -SUFFIX.length))
    .filter((name) => prefixes.length === 0 || prefixes.some((p) => name === p || name.startsWith(`${p}/`)))
    .sort();
}

/** A recorder's groups: `{ [group]: { run, cases? } }`, checked. */
export async function load(name, dir = VECTORS_DIR) {
  const { default: groups } = await import(pathToFileURL(join(dir, `${name}${SUFFIX}`)).href);
  for (const [group, spec] of Object.entries(groups ?? {})) {
    if (!/^[a-z0-9][a-z0-9-]*$/.test(group)) throw new Error(`${name}: group "${group}" is not kebab-case`);
    if (typeof spec?.run !== "function") throw new Error(`${name}.${group}: run is not a function`);
  }
  if (!groups || Object.keys(groups).length === 0) throw new Error(`${name}: exports no groups`);
  return groups;
}

/** Numbers in [0, 1) that are the same on every run (mulberry32). */
export function seeded(text) {
  let state = 0x811c9dc5;
  for (let i = 0; i < text.length; i++) state = Math.imul(state ^ text.charCodeAt(i), 0x01000193);
  return () => {
    state = (state + 0x6d2b79f5) | 0;
    let t = Math.imul(state ^ (state >>> 15), 1 | state);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

/** One answer: `{ output }`, or `{ error }` when `run` threw. */
export async function answer(run, input) {
  let output;
  try {
    output = await run(input);
  } catch (error) {
    return { error: encodeError(error) };
  }
  // Outside the `try`: an output no vector can hold is a mistake in the recorder.
  return { output: encode(output) };
}

/** A group's lines, one case each. */
export async function record(name, group, spec) {
  const id = `${name}.${group}`;
  if (!spec.cases) throw new Error(`${id}: has no cases to record`);
  const random = seeded(id);
  const cases = typeof spec.cases === "function" ? spec.cases({ random }) : spec.cases;
  const lines = [];
  const names = new Set();
  for await (const { name: label = `${lines.length + 1}`, input } of cases) {
    if (names.has(label)) throw new Error(`${id}: two cases are called "${label}"`);
    names.add(label);
    // Written and read back first, so the case runs on exactly what the Rust test will be given.
    const text = JSON.stringify(encode(input));
    lines.push(
      JSON.stringify({ case: label, input: encode(input), ...(await answer(spec.run, decode(JSON.parse(text)))) }),
    );
  }
  if (lines.length === 0) throw new Error(`${id}: recorded no case`);
  return lines;
}
