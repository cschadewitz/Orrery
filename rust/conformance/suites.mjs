/**
 * Which test files start a daemon, found by reading them: a file does if it, or a fixture it imports,
 * calls `startDaemon`, runs the `serve` command or starts a program with a `serve` argument.
 */
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { dirname, join, relative, sep } from "node:path";
import { fileURLToPath } from "node:url";

export const ROOT = fileURLToPath(new URL("../../", import.meta.url));

const TEST = /\.(test|spec)\.(ts|tsx|js|mjs)$/;
const DIRS = ["packages", "tools"];
const SKIP = new Set(["node_modules", "dist", "target"]);

/** What a file does that starts a daemon, by how. */
const STARTS = [
  // In this process, `serve` called as a function included.
  ["in-process", /\bstartDaemon\(/],
  ["in-process", /\bcommands(?:\.serve\b|\[["']serve["']\])/],
  // A process of its own.
  ["process", /\bstart(Test|Two)Daemons?\(|\bstart(Machines|Containers|Tailnet)\(/],
  ["process", /["'`]serve["'`],/],
  ["process", /\bstartBundledDaemon\(/],
  // The app's package starts the one it carries.
  ["process", /\blaunchInstalled\(/],
];
/** Files whose `serve` is another program's, or that only name a daemon's parts. */
export const NOT_A_DAEMON = [
  // `tailscale serve`.
  "packages/protocol/test/tailnet-ingress-version.test.ts",
  "packages/cli/test/dashboard-serve-2010.test.ts",
  // Stand-ins for the CLI, the updater or a container runtime.
  "tools/test/bundled-daemon-probe.test.js",
  "tools/test/docker-compose-hardening.test.js",
  "tools/test/feed-arches.test.js",
  "tools/test/store-compat-rehearsal/rehearsal.test.js",
  "packages/app/test/daemon-process.test.ts",
  "packages/app/test/revision-fixture.test.ts",
  "packages/app/test/runtime-auth-startup.test.ts",
  "packages/integrations/test/acp-diagnostic-privacy.test.ts",
  "packages/cli/test/typed-workspace-compatibility.test.ts",
  // `serve --help`, which has printed its usage and gone before a daemon would start.
  "packages/cli/test/bundle-stray-error.test.ts",
  // Parts of a fixture that starts one: its timeouts, reports and checksums.
  "packages/integrations/test/fixture-helper-timeout.test.ts",
  "packages/integrations/test/mcp-replay-diagnostics.test.ts",
  "packages/integrations/test/operator-readiness-classification.test.ts",
  "tools/test/native-mac-candidate-identity.test.js",
  "tools/test/native-mac-identity.test.js",
  "tools/test/native-mac-validator-integration.test.js",
  "tools/test/packaged-mac-acceptance-packet.test.js",
  "tools/test/packaged-mac-packaging-plan.test.js",
  "tools/test/server-native-files.test.js",
  // A configuration that names an MCP server's command.
  "packages/engine/test/config-generation.test.ts",
  // The server it sets up runs a published release, and the machine beside it only runs commands.
  "packages/cli/test/tailnet-setup-2448.test.ts",
  // The installed app before it has a workspace, when it runs no daemon.
  "packages/app/test/native-linux/release-notice.spec.ts",
  "packages/app/test/native-linux/remote-profile-keyring.spec.ts",
  // The handover itself, with a stand-in for the Rust daemon.
  "packages/cli/test/rust-daemon-2519.test.ts",
];

function* files(dir) {
  for (const entry of readdirSync(join(ROOT, dir), { withFileTypes: true })) {
    const path = `${dir}/${entry.name}`;
    if (entry.isDirectory()) {
      if (!SKIP.has(entry.name)) yield* files(path);
    } else if (/\.(ts|tsx|js|mjs|cjs)$/.test(entry.name)) yield path;
  }
}

const IMPORTED = /(?:from|import)\s*\(?\s*["']([^"']+)["']/g;
/** A fixture that a test runs as a program of its own. */
const RUN = /new URL\(\s*["'](\.[^"']*fixtures\/[^"']+)["'],\s*import\.meta\.url/g;

/** The repository files `file` imports or runs: relative ones, and the fixtures `@orrery/testing` exports. */
function imports(file, text) {
  const found = [];
  for (const [, specifier] of [...text.matchAll(IMPORTED), ...text.matchAll(RUN)]) {
    let base;
    if (specifier.startsWith(".")) base = join(dirname(file), specifier);
    else if (specifier.startsWith("@orrery/testing/"))
      base = `packages/testing/src/${specifier.slice("@orrery/testing/".length)}`;
    else continue;
    const stem = base.replace(/\.(js|mjs)$/, "");
    const hit = [base, `${stem}.ts`, `${stem}.tsx`, `${base}.ts`, `${base}/index.ts`].find(
      (path) => /\.\w+$/.test(path) && existsSync(join(ROOT, path)),
    );
    if (hit) found.push(relative(ROOT, join(ROOT, hit)).split(sep).join("/"));
  }
  return found;
}

/** Product code is what a daemon is made of; only tests and fixtures are followed. */
const isFixture = (file) =>
  !/^packages\/[^/]+\/(src|renderer\/src)\//.test(file) || file.startsWith("packages/testing/src/");

/** Every test file that starts a daemon, and how: `Map<file, Set<"process" | "in-process">>`. */
export function daemonSuites() {
  const known = new Map();
  const read = (file) => {
    let entry = known.get(file);
    if (!entry) {
      const text = readFileSync(join(ROOT, file), "utf8");
      const how = new Set(
        NOT_A_DAEMON.includes(file) ? [] : STARTS.filter(([, re]) => re.test(text)).map(([kind]) => kind),
      );
      known.set(file, (entry = { how, uses: imports(file, text).filter(isFixture) }));
    }
    return entry;
  };
  const suites = new Map();
  for (const file of DIRS.flatMap((dir) => [...files(dir)]).filter((f) => TEST.test(f) && f.includes("/test/"))) {
    if (NOT_A_DAEMON.includes(file)) continue;
    const how = new Set();
    const seen = new Set();
    const visit = (path) => {
      if (seen.has(path)) return;
      seen.add(path);
      const entry = read(path);
      // `two-daemons.ts` defines what others call: importing its `rpc` helper starts nothing.
      if (path === file || !path.startsWith("packages/testing/src/")) for (const kind of entry.how) how.add(kind);
      entry.uses.forEach(visit);
    };
    visit(file);
    if (how.size > 0) suites.set(file, how);
  }
  return suites;
}
