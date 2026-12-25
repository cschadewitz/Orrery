/** Writes the generated Rust. Usage: `node rust/schema-export/main.mjs [--check]`. */
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { FILES, ROOT, load } from "./load.mjs";
import { Rust } from "./rust.mjs";
import { Types } from "./types.mjs";

const rules = readFileSync(join(ROOT, "rust/port-map/crates.txt"), "utf8")
  .split("\n")
  .map((line) => line.replace(/#.*$/, "").trim().split(/\s+/))
  .filter(([pattern, crate]) => pattern && crate)
  .map(([pattern, crate]) => ({ matches: glob(pattern), crate }));

function glob(pattern) {
  const source = pattern
    .replace(/[.+^${}()|[\]\\]/g, "\\$&")
    .replaceAll("**", "\0")
    .replaceAll("*", "[^/]*")
    .replaceAll("\0", ".*");
  const expression = new RegExp(`^${source}$`);
  return (file) => expression.test(file);
}

/** Every schema of core is in orrery-model, whichever crate has the logic of its file. */
function crateOf(file) {
  if (file.startsWith("packages/core/")) return "orrery-model";
  if (file.startsWith("packages/protocol/")) return "orrery-protocol";
  return rules.find((rule) => rule.matches(file)).crate;
}

/** orrery-sys is below the schemas, so what little it has is written by hand. */
const BY_HAND = new Set(["orrery-sys"]);

const loaded = await load();
const types = new Types(loaded, crateOf);
const consts = new Map();
for (const file of FILES) {
  const names = loaded.modules.get(file);
  if (names === undefined || !/^packages\/(core|protocol)\//.test(file)) continue;
  const info = types.file(file);
  const found = [];
  for (const name of info.order) {
    if (!info.exported.has(name)) continue;
    const value = names[name]();
    if (value === null || value === undefined || value._zod) continue;
    found.push({ name, value, doc: info.docs.get(name) });
  }
  if (found.length > 0) consts.set(file, found);
}
const rust = new Rust(types, consts);
const check = process.argv.includes("--check");
let stale = false;
const crates = [...new Set(types.decls.map((decl) => decl.crate))].filter((crate) => !BY_HAND.has(crate));
for (const crate of crates) {
  const folder = join(ROOT, "rust/crates", crate, "src/generated");
  const files = rust.crate(crate);
  mkdirSync(folder, { recursive: true });
  const paths = [];
  const formatted = new Map();
  for (const [name, source] of files) {
    const out = execFileSync("rustfmt", ["--edition", "2024", "--config-path", join(ROOT, "rust/rustfmt.toml")], {
      input: source,
      encoding: "utf8",
      maxBuffer: 1 << 28,
    });
    formatted.set(name, out);
  }
  for (const name of existsSync(folder) ? readdirSync(folder) : [])
    if (!formatted.has(name)) {
      stale = true;
      if (!check) rmSync(join(folder, name));
    }
  for (const [name, source] of formatted) {
    const path = join(folder, name);
    paths.push(path);
    if (existsSync(path) && readFileSync(path, "utf8") === source) continue;
    stale = true;
    if (!check) writeFileSync(path, source);
  }
  process.stdout.write(`${crate}: ${paths.length} files\n`);
}
for (const warning of new Set(types.warnings)) console.warn(warning);
if (check && stale) {
  console.error("The generated Rust is out of date: run `node rust/schema-export/main.mjs`.");
  process.exit(1);
}
process.exit(0);
