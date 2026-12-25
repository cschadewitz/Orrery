/** Writes the generated Rust. Usage: `node rust/schema-export/main.mjs [--check]`. */
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { crateOf } from "./crates.mjs";
import { describe } from "./describe.mjs";
import { FILES, ROOT, UNREACHED, load } from "./load.mjs";
import { Rust } from "./rust.mjs";
import { Types } from "./types.mjs";

/** orrery-sys is below the schemas, so what little it has is written by hand. */
const BY_HAND = new Set(["orrery-sys"]);

const loaded = await load();
const types = new Types(loaded, crateOf);
const consts = new Map();
for (const file of FILES) {
  const names = loaded.modules.get(file);
  if (names === undefined || UNREACHED.has(file) || !/^packages\/(core|protocol)\//.test(file)) continue;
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
const owners = [...new Set([...types.roots.values()].map((root) => crateOf(root.file)))];
const graphs = describe(types, loaded, owners);
const rust = new Rust(types, consts, graphs);
const check = process.argv.includes("--check");
let stale = false;
const crates = owners.filter((crate) => !BY_HAND.has(crate));
for (const crate of crates) {
  const folder = join(ROOT, "rust/crates", crate, "src/generated");
  const files = rust.crate(crate);
  mkdirSync(folder, { recursive: true });
  const paths = [];
  const formatted = new Map();
  for (const [name, source] of files) {
    if (!name.endsWith(".rs")) {
      formatted.set(name, source);
      continue;
    }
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
