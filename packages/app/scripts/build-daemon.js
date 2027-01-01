/**
 * Bundle `orrery serve` into the single file the desktop app ships and spawns.
 *
 * Input is the *built* CLI (`packages/cli/dist/main.js`), so `pnpm run build` comes first
 * and the bundle is made of the same JavaScript `node packages/cli/dist/main.js` runs — the
 * daemon in the desktop artifact and the daemon on the release page are one build of one
 * commit, which is the whole reason their protocol versions agree by construction
 * (docs/RELEASING.md).
 *
 * Output is `packages/app/dist/daemon/orrery-daemon.mjs`: one ESM file with every workspace
 * package and every third-party dependency inlined, and no `node_modules` beside it. That
 * matters twice over. electron-builder would otherwise have to copy a pnpm store's worth of
 * symlinked directories into the app's resources, and the daemon has to keep working when
 * it is spawned from inside a signed, read-only application bundle.
 *
 * Nothing here is Electron-specific: the same file is the release's standalone daemon
 * artifact, runnable on any Node the repository supports.
 *
 * Beside the bundle it also writes `native-io-worker.js` (the host-resources telemetry worker,
 * which the daemon starts from a path relative to its own module) and a `package.json` with
 * `"type": "module"`, since the worker is ESM. `--server` adds `scripted-agent/main.js` (the
 * scripted agent `orrery demo` drives) for the headless server bundle
 * (tools/deploy/server-bundle.py, #876).
 *
 * `--rust-daemon <program>` carries the Rust daemon too (incubating flag `rust-daemon`, #2519),
 * which `orrery serve` hands over to only when it is asked for (packages/cli/src/rust-daemon.ts),
 * and the Node programs it starts: `claude-sdk-adapter.mjs`, which holds the Claude Agent SDK, and
 * `plugin-host.mjs`, which runs `plugins`. The server bundle has the program beside the entry. The
 * desktop app is built for several architectures at once, so there each program, given once per
 * architecture, goes to `dist/rust-daemon/<os>-<arch>/` and electron-builder takes the one that
 * fits. Without the option none of them is there.
 *
 * Usage: node packages/app/scripts/build-daemon.js [--outfile <path>] [--server] [--rust-daemon <program>]…
 */
import { chmodSync, copyFileSync, existsSync, mkdirSync, rmSync } from "node:fs";
import { join, dirname } from "node:path";
import { parseArgs } from "node:util";
import { build } from "esbuild";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import { checkModuleManifest, placeModuleManifest } from "./daemon-manifest.js";
import { NATIVE_TARGETS, nativeTarget } from "./native-target.js";

const repoRoot = fileURLToPath(new URL("../../../", import.meta.url));
const appDir = fileURLToPath(new URL("../", import.meta.url));

// The CLI reads the release version out of the root package.json at a path relative to the
// module doing the reading. Bundling moves that module, so the path stops meaning what it
// meant: it resolved to `packages/app/package.json` while the bundle sat in the app's dist
// (same version by coincidence, so nothing looked wrong) and to nothing once
// electron-builder relocated it to `resources/daemon/`, where the daemon died on startup
// before it could serve. Read the version here, where the layout is known, and substitute
// it below — the same manifest the CLI reads, so this is a second *route* to the version
// and not a second source of it.
const { version: releaseVersion } = createRequire(import.meta.url)("../../../package.json");

const { values } = parseArgs({
  options: {
    outfile: { type: "string" },
    server: { type: "boolean" },
    "rust-daemon": { type: "string", multiple: true, default: [] },
  },
});

const cliDist = fileURLToPath(new URL("../../cli/dist/", import.meta.url));

const outfile = values.outfile ?? fileURLToPath(new URL("../dist/daemon/orrery-daemon.mjs", import.meta.url));
// Checked before anything is built: an existing manifest in the output directory is kept when it
// already makes `.js` files ESM, and a conflicting one stops the build (daemon-manifest.js).
let manifest;
try {
  manifest = checkModuleManifest(dirname(outfile));
} catch (error) {
  console.error(`build-daemon: ${error.message}`);
  process.exit(1);
}

// The daemon dashboard's web bundle (#2008). The CLI imports `@orrery/dashboard/embedded` and
// esbuild inlines it, so this one file serves `/dashboard/` with nothing beside it. A source run
// without it answers 503 there; a bundle never ships without it, so its absence is a build error.
const embeddedDashboard = fileURLToPath(new URL("../../dashboard/dist/embedded.js", import.meta.url));
if (!existsSync(embeddedDashboard)) {
  console.error("build-daemon: packages/dashboard/dist/embedded.js is missing; run `pnpm run build` first");
  process.exit(1);
}

// Substituted into `packages/cli/src/version.ts`, which falls back to reading the
// root package.json itself only when this is absent. The root's version and not a
// package's: it is the version the tag, the changelog and the release page carry, and the
// packages under packages/ never move off 0.1.0 (docs/RELEASING.md). So the bundled
// daemon reports exactly what `orrery serve` reports from the same commit, and both report
// the release (#229).
// The server bundle's Windows addons are inside its release directory, not beside it.
const define = {
  __ORRERY_VERSION__: JSON.stringify(releaseVersion),
  __ORRERY_FIRST_RUN_BUNDLED__: "true",
  __ORRERY_SERVER_BUNDLE__: values.server ? "true" : "false",
};
// `ws`'s optional native accelerators. They are `try`-ed at runtime and absent here by
// design — bundling a prebuilt binary per platform to shave a memcpy is not a trade
// worth making for a loopback socket.
const external = ["bufferutil", "utf-8-validate"];

const result = await build({
  // A generated entry rather than `packages/cli/dist/main.js` itself. That file only runs
  // its own `main()` when `process.argv[1]` ends in `main.js` — the guard that lets the
  // rest of the repository import it as a module — and the bundle is called something
  // else, so imported as-is it would parse, export `main`, and exit 0 having served
  // nothing. Calling `main()` explicitly is the honest way to say "this file is a program".
  // The same guard keeps `main.js` from installing its handlers for what escapes a command, so
  // the entry installs them too, as `main.js` does when it is the program: before `main()`, and
  // `serve` anywhere in the arguments is the daemon, which logs and keeps serving (#268).
  stdin: {
    contents: [
      'import { installProcessErrorHandlers, main } from "./main.js";',
      'installProcessErrorHandlers({ keepRunning: process.argv.slice(2).includes("serve") });',
      "process.exitCode = await main(process.argv.slice(2), { program: true });",
      "",
    ].join("\n"),
    resolveDir: cliDist,
    sourcefile: "orrery-daemon.mjs",
  },
  outfile,
  bundle: true,
  platform: "node",
  format: "esm",
  // The floor in the root package.json's `engines`, also met by Electron's bundled Node.
  target: "node24",
  // An ESM bundle has no `require`, and a CommonJS dependency inlined into one can still
  // reach for it (`ws` does, for its optional native speedups). This is the documented
  // shim: a real `require` resolved relative to the bundle.
  banner: {
    js: "import { createRequire as __createRequire } from 'node:module';\nconst require = __createRequire(import.meta.url);",
  },
  define,
  external,
  // A stack trace out of the daemon is something an operator pastes into an issue, and a
  // bundle without a map makes it unreadable. The map stays on the machine that built it:
  // both the app's `extraResources` filter and the workflow's upload glob take `.mjs` only,
  // so a release carries the bundle and a CI run's failure can still be read where it
  // happened. Not minifying is the other half of that — the bundle is 1.7 MB of an artifact
  // measured in hundreds, and shrinking it would buy nothing but unreadable frames.
  sourcemap: true,
  minify: false,
  logLevel: "info",
  metafile: true,
});

// Orrery's Claude tool-call hook (#704), which a Claude agent runs once per tool call with the
// daemon's own runtime. It sits beside the bundle, where `claudePreToolHookScript()` looks
// for it, and is `.mjs` so the desktop app's `extraResources` filter carries it too.
await build({
  entryPoints: [fileURLToPath(new URL("../../agents/dist/bin/claude-pre-tool-hook.js", import.meta.url))],
  outfile: join(dirname(outfile), "claude-pre-tool-hook.mjs"),
  bundle: true,
  platform: "node",
  format: "esm",
  target: "node24",
  banner: {
    js: "import { createRequire as __createRequire } from 'node:module';\nconst require = __createRequire(import.meta.url);",
  },
  minify: false,
  logLevel: "info",
});

/** What the Rust daemon starts with this machine's Node, by its name beside the bundle. */
const rustDaemonPrograms = {
  "claude-sdk-adapter.mjs": "../../agents/dist/claude-sdk-adapter.js",
  "plugin-host.mjs": "../../cli/dist/plugin-host.js",
};
const rustProgram = (target) =>
  join(
    dirname(outfile),
    // By electron-builder's names for platforms, which its `${os}` gives.
    values.server ? "" : join("../rust-daemon", target.replace("win32", "win").replace("darwin", "mac")),
    target.startsWith("win32") ? "orrery-daemon.exe" : "orrery-daemon",
  );
// What an earlier build with `--rust-daemon` left must not go out with this one.
for (const target of NATIVE_TARGETS) rmSync(rustProgram(target), { force: true });
for (const name of Object.keys(rustDaemonPrograms)) rmSync(join(dirname(outfile), name), { force: true });
for (const program of values["rust-daemon"]) {
  const target = nativeTarget(program);
  const placed = rustProgram(target);
  if (existsSync(placed)) throw new Error(`build-daemon: one Rust daemon fits here, and ${program} is another`);
  mkdirSync(dirname(placed), { recursive: true });
  copyFileSync(program, placed);
  chmodSync(placed, 0o755);
  console.log(`Rust daemon for ${target}: ${placed.replace(repoRoot, "")}`);
}
if (values["rust-daemon"].length > 0)
  for (const [name, entry] of Object.entries(rustDaemonPrograms))
    await build({
      entryPoints: [fileURLToPath(new URL(entry, import.meta.url))],
      outfile: join(dirname(outfile), name),
      bundle: true,
      platform: "node",
      format: "esm",
      target: "node24",
      banner: {
        js: "import { createRequire as __createRequire } from 'node:module';\nconst require = __createRequire(import.meta.url);",
      },
      define,
      external,
      minify: false,
      logLevel: "info",
    });

// The host-resources telemetry worker, which the daemon starts from `./native-io-worker.js`
// beside its own module. The desktop app needs it as much as the server bundle does: without it
// every host reading is "source-failed". It is ESM in a `.js` file, so a `package.json` with
// `"type": "module"` goes beside it (kept if one is already there, see above); the app's
// `extraResources` filter carries both.
// Built from the compiled packages, the same JavaScript the unbundled daemon starts.
const helpers = [["../../daemon/dist/host-resources/native-io-worker.js", "native-io-worker.js"]];
if (values.server) helpers.push(["../../testing/dist/scripted-agent/main.js", "scripted-agent/main.js"]);
placeModuleManifest(dirname(outfile), manifest);
for (const [entry, target] of helpers) {
  await build({
    entryPoints: [fileURLToPath(new URL(entry, import.meta.url))],
    outfile: join(dirname(outfile), target),
    bundle: true,
    platform: "node",
    format: "esm",
    target: "node24",
    banner: {
      js: "import { createRequire as __createRequire } from 'node:module';\nconst require = __createRequire(import.meta.url);",
    },
    minify: false,
    logLevel: "info",
  });
}

const bytes = Object.values(result.metafile.outputs).reduce((total, out) => total + out.bytes, 0);
console.log(`daemon bundle: ${outfile.replace(repoRoot, "")} (${(bytes / 1024 / 1024).toFixed(1)} MiB)`);
const dashboardBytes = Object.values(result.metafile.outputs)
  .flatMap((out) => Object.entries(out.inputs))
  .filter(([input]) => input.endsWith("dashboard/dist/embedded.js"))
  .reduce((total, [, input]) => total + input.bytesInOutput, 0);
if (dashboardBytes === 0) {
  console.error("build-daemon: the bundle does not carry the dashboard's web bundle");
  process.exit(1);
}
console.log(`  of which the dashboard's web bundle: ${(dashboardBytes / 1024).toFixed(1)} KiB`);
console.log(`run it with: node ${outfile.replace(appDir, "")} --cwd <workspace> serve`);

// The fixed daemon loader resolves only beside this exact bundle. Windows first-run
// refuses when either source-built addon is absent; no repository/runtime fallback.
// The server bundle's are placed by tools/deploy/server-bundle.py (--native-dir).
if (process.platform === "win32" && !values.server) {
  const native = join(dirname(outfile), "../native/diagnostics", `win32-${process.arch}`);
  for (const name of ["first_run_windows.node", "diagnostics_clock.node"]) {
    const source = join(appDir, "native/diagnostics/build/Release", name);
    if (existsSync(source)) {
      mkdirSync(native, { recursive: true });
      copyFileSync(source, join(native, name));
    }
  }
}
