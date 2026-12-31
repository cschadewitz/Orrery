/**
 * Runs one esbuild build for `childBundle` in its own process.
 *
 * `childBundle` is synchronous and esbuild's `buildSync` takes no plugins, so the build that
 * needs one runs here and the caller waits on the process. The plugin tells esbuild that a pure
 * barrel (child-bundle-barrels.mjs) has no side effects, so it may drop the re-exports an entry
 * never uses and everything only they reach. Without it a child that imports one function from
 * `@orrery/agents` carries the whole package and its dependencies (the Claude and MCP SDKs among
 * them) and evaluates them on every start.
 *
 * argv: the path esbuild resolves from. stdin: the build options as JSON.
 */
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { isPureBarrel } from "./child-bundle-barrels.mjs";

const [esbuildFrom] = process.argv.slice(2);
const options = JSON.parse(readFileSync(0, "utf8"));
const esbuild = createRequire(esbuildFrom)("esbuild");

const pureBarrels = {
  name: "orrery-pure-barrels",
  setup(build) {
    // Only specifiers that can name a barrel reach JavaScript; the rest stay in esbuild.
    build.onResolve({ filter: /^@orrery\/|(?:^|\/)(?:index|schemas)\.js$/ }, async (args) => {
      if (args.pluginData?.orreryResolving) return null;
      const resolved = await build.resolve(args.path, {
        importer: args.importer,
        resolveDir: args.resolveDir,
        kind: args.kind,
        pluginData: { orreryResolving: true },
      });
      if (resolved.errors.length > 0) return { errors: resolved.errors };
      return isPureBarrel(resolved.path) ? { ...resolved, sideEffects: false } : resolved;
    });
  },
};

try {
  await esbuild.build({ ...options, plugins: [pureBarrels] });
} catch (error) {
  process.stderr.write(`${error?.message ?? error}\n`);
  process.exit(1);
}
