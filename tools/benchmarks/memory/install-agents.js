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
 */
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, writeFileSync } from "node:fs";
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
  mkdirSync(dir, { recursive: true });
  // A manifest of its own, so npm installs here and not into a directory above.
  if (!existsSync(join(dir, "package.json")))
    writeFileSync(
      join(dir, "package.json"),
      `${JSON.stringify({ name: "orca-memory-benchmark-agents", private: true }, null, 2)}\n`,
    );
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
