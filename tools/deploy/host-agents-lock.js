#!/usr/bin/env node
/**
 * Regenerate the pinned agent packages a managed server can be given (#1236, #2414): one reviewed
 * lock per server platform, each written twice from the same data. The JSON beside this file is
 * what the server-side program (`orrery-host-agents.py`, `orrery-host-agents.ps1` on Windows)
 * checks every carried package against; it ships beside it. The TypeScript in
 * `packages/protocol/src` is what the client downloads and carries. A test holds the two equal.
 * Run this after changing a version below, and review the diff: every tarball and its sha512
 * integrity come from npm's own lockfile resolution for the server's platform, so the client
 * installs exactly this list there and npm never runs on the server.
 *
 *   node tools/deploy/host-agents-lock.js            # every agent
 *   node tools/deploy/host-agents-lock.js codex      # only the agents named
 *
 * Name the agent whose version moved: the others then keep the packages already reviewed for
 * them, rather than whatever newer dependencies npm resolves today.
 */
import { execFileSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

/** The versions the acceptance workflows pin; change them together. `version` names the install. */
const AGENTS = {
  codex: { version: "0.180.0", specs: () => ["@agentclientprotocol/codex-acp@2.18.0", "@openai/codex@0.180.0"] },
  copilot: { version: "1.0.114", specs: (os) => [`@github/copilot-${os}-x64@1.0.114`] },
  // The ACP adapter Orrery runs Claude through, and the Claude Code binary its SDK ships, unmodified.
  claude: { version: "0.109.1", specs: () => ["@agentclientprotocol/claude-agent-acp@0.109.1"] },
};

/** The server platforms: npm's names for them, and where each lock is written. */
const PLATFORMS = [
  {
    platform: "linux-x64",
    os: "linux",
    libc: "glibc",
    json: "host-agents.lock.json",
    module: "host-agents-lock.ts",
    name: "HOST_AGENT_LOCK",
    about: "Linux x64 (glibc)",
  },
  {
    platform: "win-x64",
    os: "win32",
    json: "host-agents.win-x64.lock.json",
    module: "host-agents-lock-windows.ts",
    name: "WINDOWS_HOST_AGENT_LOCK",
    about: "Windows x64",
  },
];

const here = dirname(fileURLToPath(import.meta.url));
const source = join(here, "../../packages/protocol/src");
const matches = (list, value) => !list || !value || list.includes(value);

/**
 * npm's lockfile for `specs`. It lists every platform's optional packages, so one resolution serves
 * every server: an agent's shared packages are the same versions on all of them.
 */
const resolved = new Map();
function lockfile(specs) {
  const key = specs.join(" ");
  if (resolved.has(key)) return resolved.get(key);
  const dir = mkdtempSync(join(tmpdir(), "orrery-host-agents-"));
  try {
    writeFileSync(join(dir, "package.json"), '{"name":"orrery-host-agent","private":true}\n');
    execFileSync(
      "npm",
      // --force: npm refuses a package named outright for another system than this one. Nothing is installed here.
      ["install", "--package-lock-only", "--ignore-scripts", "--no-audit", "--no-fund", "--force", ...specs],
      { cwd: dir, stdio: ["ignore", "ignore", "inherit"] },
    );
    const { packages } = JSON.parse(readFileSync(join(dir, "package-lock.json"), "utf8"));
    resolved.set(key, packages);
    return packages;
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

/** One agent's packages on one platform. */
function resolve(specs, { os, libc }) {
  return Object.entries(lockfile(specs))
    .filter(
      ([path, pkg]) =>
        path &&
        matches(pkg.os, os) &&
        matches(pkg.cpu, "x64") &&
        matches(pkg.libc, libc) &&
        // A musl build that does not declare its libc (the Claude Agent SDK's) is not for this server.
        !/-musl$/.test(path),
    )
    .map(([path, pkg]) => {
      if (!pkg.resolved?.startsWith("https://registry.npmjs.org/") || !pkg.integrity?.startsWith("sha512-"))
        throw new Error(`${path} has no registry tarball with a sha512 integrity`);
      return { path, version: pkg.version, tarball: pkg.resolved, integrity: pkg.integrity };
    })
    .sort((a, b) => a.path.localeCompare(b.path));
}

const TYPES = `export interface HostAgentPackage {
  /** Where it goes in the install, as npm lays it out (\`node_modules/…\`). */
  path: string;
  version: string;
  tarball: string;
  integrity: string;
}

export interface HostAgentLock {
  /** The install's version: the agent's own. */
  version: string;
  packages: readonly HostAgentPackage[];
}
`;

const named = process.argv.slice(2);
for (const id of named) if (!Object.hasOwn(AGENTS, id)) throw new Error(`no agent named ${id} to lock`);

const written = [];
for (const target of PLATFORMS) {
  const json = join(here, target.json);
  const current = named.length > 0 ? JSON.parse(readFileSync(json, "utf8")).agents : {};
  const lock = {};
  for (const [id, { version, specs }] of Object.entries(AGENTS)) {
    const keep = named.length > 0 && !named.includes(id);
    if (keep && current[id]?.version !== version)
      throw new Error(`${id} is locked at ${current[id]?.version}, not ${version}: name it too`);
    lock[id] = keep ? current[id] : { version, packages: resolve(specs(target.os), target) };
  }
  const out = join(source, target.module);
  writeFileSync(
    json,
    JSON.stringify({ schema: "orrery-host-agents-lock/1", platform: target.platform, agents: lock }, null, 2) + "\n",
  );
  writeFileSync(
    out,
    `/**
 * Generated by tools/deploy/host-agents-lock.js: do not edit by hand. The npm packages a managed
 * server is given for each agent (#1236), resolved for ${target.about}, with npm's sha512
 * integrity for every tarball.
 */
${target.platform === "linux-x64" ? TYPES : 'import type { HostAgentLock } from "./host-agents-lock.js";\n'}
export const ${target.name}: Readonly<Record<string, HostAgentLock>> = ${JSON.stringify(lock, null, 2)};
`,
  );
  written.push(out, json);
}
execFileSync("npx", ["prettier", "--write", ...written], { stdio: "inherit" });
