/**
 * Installs the agents the memory benchmark runs (#1390): every package an agent definition
 * lists under `packages`, at the one version it is pinned to, into a directory of its own.
 *
 *   node tools/benchmarks/memory/install-agents.js <dir> [--definitions DIR]...
 *
 * `<dir>` is then what `run.js --agents <dir>` takes, and what `{agents}` stands for in a
 * definition. The packages are installed with npm and without their install scripts, outside
 * the repository's workspace, so they never become dependencies of ORCA. A package two
 * definitions pin to different versions is an error: one directory holds one version of it.
 *
 * `<dir>` has to be a directory this script made, or one that is empty or not there yet: it
 * writes a manifest of its own there and installs beside it. Anything else is refused and
 * left as it was, so a mistyped path never has packages installed into someone's project.
 *
 * Only the packages a definition names are pinned. What they depend on is resolved by npm when
 * this runs, so two installs can differ below the top. That is enough for runs with the
 * stand-in model and no key, which is all there is. A run that holds a provider key, or whose
 * report is to qualify for the gate, has to install the whole graph from a lock committed with
 * the definitions instead; that lock and its install are not built.
 */
import { execFileSync } from "node:child_process";
import { lstatSync, mkdirSync, readFileSync, readdirSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { parseArgs } from "node:util";
import { BENCHMARK_DIR, loadDefinitions } from "./definitions.js";

/** Every package the agents of `definitions` need, as sorted `name@version`. */
export function packagesOf(definitions) {
  const versions = new Map();
  for (const agent of definitions.agents.values())
    for (const spec of agent.packages ?? []) {
      const at = spec.lastIndexOf("@");
      const [name, version] = [spec.slice(0, at), spec.slice(at + 1)];
      const other = versions.get(name);
      if (other !== undefined && other.version !== version)
        throw new Error(
          `${name} is pinned to ${other.version} by agent ${other.agent} and to ${version} by ${agent.id}`,
        );
      versions.set(name, { version, agent: agent.id });
    }
  return [...versions].map(([name, { version }]) => `${name}@${version}`).sort();
}

/** The name in the manifest this script writes, by which it knows a directory as its own. */
export const AGENTS_PACKAGE = "orca-memory-benchmark-agents";

/**
 * Make `dir` a directory to install agents in, or find it to be one already. It is created
 * when it is not there, and given this script's manifest when it is empty. A directory with
 * that manifest is used as it is. Anything else throws, and is not changed: a path that is
 * not a directory (a link to one among them), a directory with another package's manifest or
 * one that cannot be read, and a directory with anything in it and no manifest.
 */
export function prepareAgentsDirectory(dir) {
  const manifest = join(dir, "package.json");
  let found;
  try {
    found = lstatSync(dir);
  } catch (error) {
    if (error.code !== "ENOENT") throw error;
    mkdirSync(dir, { recursive: true });
  }
  if (found && !found.isDirectory()) throw new Error(`${dir} is not a directory`);
  const entries = readdirSync(dir);
  if (entries.includes("package.json")) {
    let name;
    try {
      name = JSON.parse(readFileSync(manifest, "utf8"))?.name;
    } catch {
      name = undefined;
    }
    if (name !== AGENTS_PACKAGE)
      throw new Error(`${dir} holds another package: agents are installed only into a directory of their own`);
    return;
  }
  if (entries.length > 0)
    throw new Error(`${dir} is not empty and is not a directory this script made: agents are not installed into it`);
  // A manifest of its own, so npm installs here and not into a directory above.
  writeFileSync(manifest, `${JSON.stringify({ name: AGENTS_PACKAGE, private: true }, null, 2)}\n`, { flag: "wx" });
}

function main() {
  let args;
  try {
    args = parseArgs({
      allowPositionals: true,
      options: { definitions: { type: "string", multiple: true, default: [] } },
    });
  } catch (error) {
    process.stderr.write(`${error.message}\nusage: install-agents.js <dir> [--definitions DIR]...\n`);
    process.exit(2);
  }
  if (args.positionals.length !== 1) {
    process.stderr.write("usage: install-agents.js <dir> [--definitions DIR]...\n");
    process.exit(2);
  }
  const dir = resolve(args.positionals[0]);
  const packages = packagesOf(loadDefinitions([BENCHMARK_DIR, ...args.values.definitions.map((d) => resolve(d))]));
  try {
    prepareAgentsDirectory(dir);
  } catch (error) {
    process.stderr.write(`${error.message}\n`);
    process.exit(2);
  }
  if (packages.length === 0) {
    process.stdout.write("No agent definition lists a package to install.\n");
    return;
  }
  execFileSync("npm", ["install", "--no-audit", "--no-fund", "--ignore-scripts", "--save-exact", ...packages], {
    cwd: dir,
    stdio: "inherit",
    shell: process.platform === "win32",
  });
  process.stdout.write(`Installed in ${dir}:\n${packages.map((spec) => `  ${spec}`).join("\n")}\n`);
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) main();
