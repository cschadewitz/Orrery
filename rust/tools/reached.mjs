#!/usr/bin/env node
/**
 * Which top-level TypeScript code `orrery serve` can reach, so that nobody ports the rest.
 *
 *   node rust/tools/reached.mjs > rust/port-map/unreached.txt
 *
 * It bundles the daemon with esbuild, whose tree shaking drops what nothing uses, and lists what
 * was dropped. Types are not listed: they go with the code that uses them. Something listed here
 * may still be reached by the `orrery` command line, the desktop app or tests.
 */
import { createRequire } from "node:module";
import { existsSync, readFileSync, readdirSync } from "node:fs";
import { dirname, join, relative, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("../../", import.meta.url));
const need = createRequire(join(root, "packages/app/package.json"));
const { build } = need("esbuild");
const store = join(root, "node_modules/.pnpm");
// TypeScript 7 has no JavaScript interface; an earlier one is there for the linter.
const ts = createRequire(import.meta.url)(
  join(
    store,
    readdirSync(store)
      .filter((name) => /^typescript@[56]\./.test(name))
      .sort()
      .at(-1),
    "node_modules/typescript",
  ),
);

const PACKAGES = ["core", "protocol", "store", "agents", "engine", "daemon", "integrations", "cli"];
/** What runs in the daemon, or as a program that it starts. */
const ROOTS = {
  "packages/cli/src/commands/index.ts": ["serveWithInstalledPluginRelease"],
  "packages/integrations/src/mcp/session.ts": undefined,
  "packages/integrations/src/jev/plugin.ts": undefined,
  "packages/agents/src/bin/hook-output-guard.ts": undefined,
  "packages/agents/src/bin/claude-pre-tool-hook.ts": undefined,
  "packages/daemon/src/host-resources/native-io-worker.ts": undefined,
};

const files = new Map();

/** The file's text with every unused constant removable, and its top-level declarations. */
function read(path) {
  const name = relative(root, path);
  let text = readFileSync(path, "utf8");
  if (name === "packages/cli/src/commands/index.ts") {
    // The table of every command. `serve` is reached through the exported function beside it.
    const from = text.indexOf("export const commands:");
    const to = text.indexOf("\n};\n", from) + 4;
    text = text.slice(0, from) + text.slice(from, to).replace(/[^\n]/g, " ") + text.slice(to);
  }
  const source = ts.createSourceFile(path, text, ts.ScriptTarget.Latest, true);
  const line = (position) => source.getLineAndCharacterOfPosition(position).line + 1;
  const declared = [];
  const edits = [];
  for (const node of source.statements) {
    const size = line(node.end) - line(node.getStart(source)) + 1;
    const at = line(node.getStart(source));
    if ((ts.isFunctionDeclaration(node) && node.body) || ts.isClassDeclaration(node) || ts.isEnumDeclaration(node)) {
      if (node.name) declared.push({ name: node.name.text, at, size });
    } else if (
      ts.isVariableStatement(node) &&
      !node.modifiers?.some((one) => one.kind === ts.SyntaxKind.DeclareKeyword)
    ) {
      for (const one of node.declarationList.declarations) {
        if (!ts.isIdentifier(one.name)) continue;
        declared.push({ name: one.name.text, at, size });
        const code = one.initializer;
        // What waits at the top of a file runs in any case.
        if (code && ![ts.isArrowFunction, ts.isFunctionExpression, ts.isAwaitExpression].some((is) => is(code)))
          edits.push([one.initializer.getStart(source), one.initializer.end]);
      }
    }
  }
  files.set(name, { declared, lines: text.split("\n").length - 1 });
  for (const [from, to] of edits.reverse())
    text = `${text.slice(0, from)}/* @__PURE__ */ (() => (${text.slice(from, to)}))()${text.slice(to)}`;
  // esbuild keeps all of a module that is imported while running, and all that module imports.
  const imports = [];
  text = text
    .replace(/const \{([^}]*)\} = await import\(("[^"]+")\);/g, (_, names, from) => {
      const each = names.split(",").map((name) => name.trim());
      const at = imports.length;
      imports.push(`import { ${each.map((name) => `${name} as ${name}${at}_`).join(", ")} } from ${from};`);
      return `const ${each.map((name) => `${name} = ${name}${at}_`).join(", ")};`;
    })
    .replace(/const (\w+) = await import\(("@orrery[^"]+")\);/g, (_, name, from) => {
      imports.push(`import * as ${name} from ${from};`);
      return "";
    });
  return `${imports.join(" ")} ${text.replace(/^#!.*/, "")}`;
}

const everything = (dir) =>
  readdirSync(dir, { withFileTypes: true }).flatMap((entry) =>
    entry.isDirectory() ? everything(join(dir, entry.name)) : /\.ts$/.test(entry.name) ? [join(dir, entry.name)] : [],
  );
for (const name of PACKAGES) for (const path of everything(join(root, "packages", name, "src"))) read(path);

const workspace = {
  name: "workspace",
  setup(at) {
    at.onResolve({ filter: /^@orrery\// }, ({ path }) => {
      const [, name, ...rest] = path.split("/");
      const manifest = JSON.parse(readFileSync(join(root, "packages", name, "package.json"), "utf8"));
      const entry = manifest.exports[rest.length ? `./${rest.join("/")}` : "."];
      const file = (typeof entry === "string" ? entry : entry.import)
        .replace("./dist/", "src/")
        .replace(/\.js$/, ".ts");
      const found = join(root, "packages", name, file);
      return existsSync(found) && PACKAGES.includes(name)
        ? { path: found, sideEffects: false }
        : { path, external: true };
    });
    at.onResolve({ filter: /^\.\.?\// }, ({ path, importer }) => {
      const found = resolve(dirname(importer), path.replace(/\.js$/, ".ts"));
      return existsSync(found) ? { path: found, sideEffects: false } : { path, external: true };
    });
    at.onResolve({ filter: /^[^./]/ }, ({ path }) => ({ path, external: true, sideEffects: false }));
    at.onLoad({ filter: /\/packages\/[^/]+\/src\/.*\.ts$/ }, ({ path }) => ({ contents: read(path), loader: "ts" }));
  },
};
const entry = Object.entries(ROOTS)
  .map(([file, names], index) =>
    names
      ? `export { ${names.join(", ")} } from ${JSON.stringify(`./${file}`)};`
      : `export * as root${index} from ${JSON.stringify(`./${file}`)};`,
  )
  .join("\n");
const { outputFiles } = await build({
  stdin: { contents: entry, resolveDir: root, loader: "ts" },
  bundle: true,
  write: false,
  format: "esm",
  platform: "node",
  target: "node24",
  treeShaking: true,
  logLevel: "error",
  absWorkingDir: root,
  plugins: [workspace],
});

const kept = new Map();
const bundle = outputFiles[0].text;
if (/__(esm|commonJS)\(/.test(bundle))
  throw new Error("a module is imported while running in a way this does not know");
for (const part of bundle.split(/^\/\/ (?=packages\/)/m).slice(1)) {
  const name = part.slice(0, part.indexOf("\n"));
  const names = kept.get(name) ?? new Set();
  kept.set(name, names);
  for (const [, declared] of part.matchAll(/^(?:async )?(?:function\*?|class|var|let|const) (\w+)/gm))
    names.add(declared);
}
// The generated Rust leaves out what is listed here, so a list of everything must not be written.
if (!kept.has("packages/daemon/src/methods.ts"))
  throw new Error("the bundle has no method table of the daemon: is every package installed?");

let dropped = 0;
let total = 0;
const report = [];
for (const [name, { declared, lines }] of [...files].sort(([a], [b]) => (a < b ? -1 : 1))) {
  total += lines;
  const names = kept.get(name);
  // esbuild adds a number to a name that another file has too.
  const has = (one) =>
    names && [...names].some((kept) => kept === one || (kept.startsWith(one) && /^\d+$/.test(kept.slice(one.length))));
  const gone = declared.filter((one) => !has(one.name));
  if (declared.length === 0) continue;
  if (gone.length === declared.length) {
    dropped += lines;
    report.push(`${name}  (all ${lines} lines)`);
  } else if (gone.length) {
    dropped += gone.reduce((sum, one) => sum + one.size, 0);
    report.push(
      name,
      ...gone.map((one) => `    ${one.name}  ${one.at}${one.size > 1 ? `-${one.at + one.size - 1}` : ""}`),
    );
  }
}
console.log(`# Top-level TypeScript code that the daemon cannot reach: do not port it.
# Written by \`node rust/tools/reached.mjs\`. A name is followed by its lines. Types are not listed.
# A schema here is one that the daemon does not parse with; it may still use the type.
# A test may still need something from here: leave the test to TypeScript if it tests only that.
# ${dropped} of ${total} lines.
`);
console.log(report.join("\n"));

/** Tests of nothing but the code above. */
const all = new Set([...files.values()].flatMap(({ declared }) => declared.map((one) => one.name)));
const reached = new Set([...kept.values()].flatMap((names) => [...names]));
console.log("\n# Tests that import nothing the daemon reaches: do not port them either.\n");
/** What a test imports from the packages, itself or through the files beside it. */
function imports(path, seen = new Set()) {
  if (seen.has(path) || !existsSync(path)) return [];
  seen.add(path);
  const found = readFileSync(path, "utf8").matchAll(
    /^import (?:\{([^}]*)\}|\* as \w+) from "((?:@orrery\/|\.)[^"]*)";/gm,
  );
  return [...found].flatMap(([, names, from]) => {
    if (from.startsWith("@orrery/testing")) return ["testing"];
    const beside = resolve(dirname(path), from.replace(/\.js$/, ".ts"));
    if (from.startsWith(".") && !beside.includes("/src/")) return imports(beside, seen);
    return (names ?? "main").split(",").map((one) => one.trim().split(" as ")[0]);
  });
}
for (const name of PACKAGES) {
  for (const path of everything(join(root, "packages", name, "test"))
    .filter((path) => path.endsWith(".test.ts"))
    .sort()) {
    const names = imports(path).filter((one) => all.has(one) || one === "testing");
    if (names.length && !names.includes("main") && names.every((one) => all.has(one) && !reached.has(one)))
      console.log(`${relative(root, path)}  (all)`);
  }
}
