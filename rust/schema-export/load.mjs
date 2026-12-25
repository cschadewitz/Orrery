/**
 * Loads the TypeScript sources with every Zod schema and constant in reach.
 *
 * The packages are bundled with esbuild, so there is one Zod and every module runs once. A plugin
 * adds to each source file: a registration of its top-level names, and a wrapper around each function
 * given to `refine`, `superRefine`, `transform`, `preprocess` and `error`, which records where the
 * function is, a hash of its source, and what it takes from the functions around it. The Rust port of
 * that function is found by that name, and the hash says when the TypeScript has changed since.
 */
import { createHash } from "node:crypto";
import { mkdirSync, readFileSync, readdirSync, realpathSync, rmSync } from "node:fs";
import { createRequire } from "node:module";
import { dirname, join, relative, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

export const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
const store = join(ROOT, "node_modules/.pnpm");

/** A package from pnpm's store: these are not dependencies of the root. */
function fromStore(name, version) {
  const folder = readdirSync(store).find((entry) => entry.startsWith(`${name}@${version}`));
  if (folder === undefined) throw new Error(`${name}@${version} is not installed: run pnpm install`);
  const require = createRequire(join(store, folder, "node_modules", name, "package.json"));
  return require(name);
}

export const ts = fromStore("typescript", "6.");
const esbuild = fromStore("esbuild", "");

/** The packages whose schemas the daemon uses. */
export const PACKAGES = ["core", "protocol", "store", "agents", "engine", "daemon", "integrations"];

function* sourceFiles(folder) {
  for (const entry of readdirSync(folder, { withFileTypes: true }).sort((a, b) => (a.name < b.name ? -1 : 1))) {
    const path = join(folder, entry.name);
    if (entry.isDirectory()) yield* sourceFiles(path);
    else if (/\.ts$/.test(entry.name) && !entry.name.endsWith(".d.ts")) yield path;
  }
}

export const FILES = PACKAGES.flatMap((name) => [...sourceFiles(join(ROOT, "packages", name, "src"))]).map((path) =>
  relative(ROOT, path),
);

/**
 * Files of core and protocol that are left out as long as no program here runs them. The others are written
 * all the same, for their types are used where their functions are not.
 */
const UNUSED = new Set([
  // Trackers (#348) are read by nothing yet. They need a `nonoptional` schema, which orrery-schema has not got.
  "packages/core/src/model/trackers.ts",
]);

/** Files that no program here runs: nothing asks for a schema or a type of theirs. */
export const UNREACHED = new Set(
  readFileSync(join(ROOT, "rust/port-map/unreached.txt"), "utf8")
    .split("\n")
    .map((line) => /^(packages\/\S+) {2}\(all /.exec(line)?.[1])
    .filter((file) => file !== undefined && (UNUSED.has(file) || !/^packages\/(core|protocol)\//.test(file))),
);

export const sha = (text) => createHash("sha256").update(text).digest("hex").slice(0, 16);

/** Schemas that a function makes for its caller, added to a file as a table so that the graph has them. */
const MADE = new Map([
  [
    "packages/core/src/hooks/scope.ts",
    `
/** The hooks one scope may declare, by scope. */
export const HOOK_LIST_SCHEMAS = Object.fromEntries(HOOK_SCOPES.map((scope) => [scope, hookListSchema(scope)]));
`,
  ],
]);

const sources = new Map();
/** The syntax tree of a source file, by its path from the root of the repository. */
export function syntax(file) {
  let tree = sources.get(file);
  if (tree === undefined) {
    const text = readFileSync(join(ROOT, file), "utf8") + (MADE.get(file) ?? "");
    tree = ts.createSourceFile(file, text, ts.ScriptTarget.Latest, true);
    sources.set(file, tree);
  }
  return tree;
}

/** Calls that take a function as an argument, and which argument it is. */
const FUNCTION_CALLS = new Map([
  ["refine", 0],
  ["superRefine", 0],
  ["check", 0],
  ["transform", 0],
  ["overwrite", 0],
  ["preprocess", 0],
  ["custom", 0],
  ["pipe", 0],
  ["catch", 0],
]);
const SHAPE_CALLS = new Set(["object", "strictObject", "looseObject", "extend", "safeExtend"]);

/** The top-level declaration a node is in, for a name that people can follow. */
function owner(node) {
  for (let at = node; at !== undefined; at = at.parent) {
    if (ts.isVariableDeclaration(at) && at.parent.parent.parent && ts.isSourceFile(at.parent.parent.parent))
      return at.name.getText();
    if (ts.isFunctionDeclaration(at) && at.name && ts.isSourceFile(at.parent)) return at.name.text;
  }
  return "module";
}

/** The names a function declares: its parameters, and the variables in its own body. */
function declared(scope) {
  const names = new Set();
  const add = (name) => {
    if (ts.isIdentifier(name)) names.add(name.text);
    else for (const element of name.elements) if (element.name) add(element.name);
  };
  for (const parameter of scope.parameters) add(parameter.name);
  const visit = (node) => {
    if (ts.isVariableDeclaration(node)) add(node.name);
    if (!ts.isFunctionLike(node)) ts.forEachChild(node, visit);
  };
  if (scope.body) ts.forEachChild(scope.body, visit);
  return names;
}

/** What a function takes from the functions around it, such as the limit given to a schema factory. */
function captured(node) {
  const around = new Set();
  for (let at = node.parent; at !== undefined; at = at.parent)
    if (ts.isFunctionLike(at)) for (const name of declared(at)) around.add(name);
  const own = ts.isFunctionLike(node) ? declared(node) : new Set();
  const names = new Set();
  const visit = (at) => {
    const isKey =
      (ts.isPropertyAccessExpression(at.parent) || ts.isPropertyAssignment(at.parent)) && at.parent.name === at;
    if (ts.isIdentifier(at) && around.has(at.text) && !own.has(at.text) && !isKey) names.add(at.text);
    ts.forEachChild(at, visit);
  };
  if (ts.isFunctionLike(node)) visit(node);
  return [...names].sort();
}

/** The declaration behind an imported name, so that its hash is that of the function itself. */
function imported(tree, name) {
  for (const statement of tree.statements) {
    if (!ts.isImportDeclaration(statement)) continue;
    const bindings = statement.importClause?.namedBindings;
    if (!bindings || !ts.isNamedImports(bindings)) continue;
    const found = bindings.elements.find((element) => element.name.text === name);
    if (found === undefined) continue;
    const wanted = (found.propertyName ?? found.name).text;
    for (const file of FILES) {
      const declaration = syntax(file).statements.find(
        (at) => ts.isFunctionDeclaration(at) && at.name?.text === wanted && at.body && at.modifiers,
      );
      if (declaration) return declaration;
    }
  }
  return undefined;
}

export function docOf(node) {
  const docs = ts.getJSDocCommentsAndTags(node).filter((doc) => ts.isJSDoc(doc));
  const last = docs.at(-1);
  if (last === undefined) return undefined;
  const text = ts.getTextOfJSDocComment(last.comment) ?? "";
  return text.trim() === "" ? undefined : text.trim();
}

/** The source text with registrations added. */
function instrument(file) {
  const tree = syntax(file);
  const text = tree.text;
  const edits = [];
  const names = [];
  const functions = new Map();
  for (const statement of tree.statements) {
    if (ts.isVariableStatement(statement)) {
      if (statement.modifiers?.some((m) => m.kind === ts.SyntaxKind.DeclareKeyword)) continue;
      for (const declaration of statement.declarationList.declarations)
        if (ts.isIdentifier(declaration.name)) names.push(declaration.name.text);
    } else if (ts.isFunctionDeclaration(statement) && statement.name && statement.body) {
      functions.set(statement.name.text, statement);
    }
  }
  if (/from "zod"/.test(text)) {
    const counts = new Map();
    const visit = (node) => {
      if (ts.isCallExpression(node) && ts.isPropertyAccessExpression(node.expression)) {
        const method = node.expression.name.text;
        const at = FUNCTION_CALLS.get(method);
        const argument = at === undefined ? undefined : node.arguments[at];
        const callable =
          argument !== undefined &&
          (ts.isArrowFunction(argument) ||
            ts.isFunctionExpression(argument) ||
            (ts.isIdentifier(argument) && functions.has(argument.text)) ||
            (ts.isIdentifier(argument) &&
              ["refine", "superRefine", "transform", "preprocess", "custom"].includes(method)));
        if (callable) {
          const named = ts.isIdentifier(argument) ? argument.text : undefined;
          const base = named ?? owner(node);
          let name = `${file}#${base}`;
          if (named === undefined) {
            const count = (counts.get(name) ?? 0) + 1;
            counts.set(name, count);
            if (count > 1) name += `.${count}`;
          }
          const body = (named && (functions.get(named) ?? imported(tree, named))?.getText()) ?? argument.getText();
          edits.push([argument.getStart(), `__orrery.fn(${JSON.stringify(name)}, ${JSON.stringify(sha(body))}, `]);
          const values = captured(argument);
          edits.push([argument.getEnd(), values.length > 0 ? `, { ${values.join(", ")} })` : ")"]);
        }
        if (SHAPE_CALLS.has(method) && node.arguments[0] && ts.isObjectLiteralExpression(node.arguments[0])) {
          const docs = {};
          for (const property of node.arguments[0].properties)
            if (property.name) docs[property.name.text ?? property.name.getText()] = docOf(property) ?? null;
          edits.push([node.arguments[0].getStart(), `__orrery.shape(${JSON.stringify(docs)}, `]);
          edits.push([node.arguments[0].getEnd(), ")"]);
        }
      }
      if (ts.isPropertyAssignment(node) && node.name.getText() === "error" && ts.isArrowFunction(node.initializer)) {
        const made = node.initializer;
        if (made.parameters.length > 0) {
          const wrapper = `__orrery.fn(${JSON.stringify(`${file}#${owner(node)}.error`)}, ${JSON.stringify(sha(made.getText()))}, `;
          edits.push([made.getStart(), wrapper], [made.getEnd(), ")"]);
        }
      }
      ts.forEachChild(node, visit);
    };
    visit(tree);
  }
  // Later edits first; at one position, an opening wrapper that was found first stays outside.
  edits.sort((a, b) => b[0] - a[0] || edits.indexOf(b) - edits.indexOf(a));
  let out = text;
  for (const [position, insert] of edits) out = out.slice(0, position) + insert + out.slice(position);
  const entries = [...new Set([...names, ...functions.keys()])].map((name) => `${name}: () => ${name}`);
  return `${out}\n;__orrery.module(${JSON.stringify(file)}, { ${entries.join(", ")} });\n`;
}

/** Keeps the function given to `superRefine`, which Zod hides in a wrapper of its own, and lets a test replace it. */
function keepSuperRefine(text) {
  const start = text.indexOf("export function _superRefine(fn, params) {");
  const call = "return fn(payload.value, payload);";
  const at = text.indexOf(call, start);
  const end = text.indexOf("return ch;", at);
  if (start < 0 || at < 0 || end < 0)
    throw new Error("Zod's _superRefine has changed: update rust/schema-export/load.mjs");
  const called = `${text.slice(0, at)}return ch._zod.userFn(payload.value, payload);`;
  return `${called}${text.slice(at + call.length, end)}ch._zod.userFn = fn;\n    ${text.slice(end)}`;
}

/** Only files that declare something wanted: some of the others are programs, and would start. */
const declares = (file) => /^packages\/(core|protocol)\//.test(file) || /from "zod"/.test(syntax(file).text);

/** Keeps the list given to `z.enum`: two enums of one list are one Rust type. */
function keepEnumSource(text) {
  const at = "...util.normalizeParams(params),";
  const start = text.indexOf("function _enum(values, params) {");
  const found = text.indexOf(at, start);
  if (start < 0 || found < 0) throw new Error("Zod's z.enum has changed: update rust/schema-export/load.mjs");
  return `${text.slice(0, found)}source: values,\n        ${text.slice(found)}`;
}

/** Bundles and runs the sources. Returns what the modules registered. */
export async function load() {
  // A folder for each run, so that two can go at once. It is in the repository for the sake of what stays unbundled.
  const folder = join(ROOT, "node_modules/.cache/orrery-schema-export", String(process.pid));
  mkdirSync(folder, { recursive: true });
  const outfile = join(folder, "bundle.mjs");
  const contents = [
    'import { toJSONSchema } from "./packages/core/node_modules/zod/index.js";',
    "globalThis.__orrery.toJSONSchema = toJSONSchema;",
    ...FILES.filter(declares).map((file) => `import ${JSON.stringify(`./${file}`)};`),
  ].join("\n");
  await esbuild.build({
    stdin: { contents, resolveDir: ROOT, loader: "js" },
    bundle: true,
    platform: "node",
    format: "esm",
    target: "node22",
    outfile,
    logLevel: "error",
    keepNames: false,
    banner: {
      js: `import { createRequire as __createRequire } from "node:module"; const require = __createRequire(${JSON.stringify(join(ROOT, "package.json"))});`,
    },
    plugins: [
      {
        name: "orrery-schema-export",
        setup(build) {
          build.onResolve({ filter: /^@orrery\// }, ({ path }) => {
            const [, name, ...rest] = path.split("/");
            const target = rest.length === 0 ? "index.ts" : `${rest.join("/")}.ts`;
            if (rest.length > 0) {
              const manifest = JSON.parse(readFileSync(join(ROOT, "packages", name, "package.json"), "utf8"));
              const file = manifest.exports[`./${rest.join("/")}`]?.import;
              if (file)
                return { path: join(ROOT, "packages", name, file.replace("./dist/", "src/").replace(/\.js$/, ".ts")) };
            }
            return { path: join(ROOT, "packages", name, "src", target) };
          });
          // Every package's own Zod is the same version: one copy, so one set of classes.
          build.onLoad({ filter: /\/zod\/v4\/core\/api\.js$/ }, ({ path }) => ({
            contents: keepSuperRefine(readFileSync(path, "utf8")),
            loader: "js",
          }));
          build.onLoad({ filter: /\/zod\/v4\/classic\/schemas\.js$/ }, ({ path }) => ({
            contents: keepEnumSource(readFileSync(path, "utf8")),
            loader: "js",
          }));
          build.onLoad({ filter: /\.ts$/ }, ({ path }) => {
            const file = relative(realpathSync(ROOT), realpathSync(path));
            if (!FILES.includes(file)) return undefined;
            return { contents: instrument(file), loader: "ts" };
          });
        },
      },
    ],
  });
  const modules = new Map();
  const functions = new Map();
  const docs = new Map();
  globalThis.__orrery = {
    module: (file, names) => modules.set(file, names),
    fn: (name, hash, fn, captured) => {
      if (typeof fn === "function" && !functions.has(fn)) functions.set(fn, { name, hash, captured });
      return fn;
    },
    shape: (text, shape) => {
      for (const [key, doc] of Object.entries(text)) {
        const field = shape[key];
        if (typeof field !== "object" || field === null) continue;
        if (!docs.has(field)) docs.set(field, []);
        docs.get(field).push({ key, doc, shape });
      }
      return shape;
    },
  };
  await import(pathToFileURL(outfile).href);
  rmSync(folder, { recursive: true, force: true });
  return { modules, functions, docs, toJSONSchema: globalThis.__orrery.toJSONSchema };
}
