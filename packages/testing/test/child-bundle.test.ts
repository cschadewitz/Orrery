/** Child bundles drop only what a pure barrel re-exports and the entry never uses. */
import { execFileSync, spawnSync } from "node:child_process";
import { globSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { afterAll, describe, expect, it } from "vitest";
import { isPureBarrel, onlyReexports } from "../src/child-bundle-barrels.mjs";
import { repoRoot } from "../src/child-bundle.js";

const dir = realpathSync(mkdtempSync(join(tmpdir(), "orrery-child-bundle-")));
afterAll(() => rmSync(dir, { recursive: true, force: true }));

describe("a pure barrel", () => {
  it.each([
    'export * from "./a.js";',
    'export * as a from "./a.js";',
    'export { a, b as c, type D } from "./a.js";\nexport type { E } from "./e.js";',
    '/** What it holds. */\n// more\nimport type { A } from "./a.js";\nexport {\n  a, // why\n} from "./a.js";',
  ])("is re-exports only: %s", (source) => expect(onlyReexports(source)).toBe(true));

  it.each([
    "",
    'import "./register.js";\nexport * from "./a.js";',
    'import { a } from "./a.js";\nexport { a };',
    'export * from "./a.js";\nstart();',
    'export * from "./a.js";\nexport const a = 1;',
    'export * from "./a.js";\nexport function a() {}',
    'export * from "./a.js"; /* */ start(); // export * from "./b.js";',
    'export * from "./a.js"; "*/"; start(); "/*";',
    "export default start();",
  ])("is nothing else: %s", (source) => expect(onlyReexports(source)).toBe(false));

  it("is told by its text, not its path", () => {
    const pure = (path: string) => isPureBarrel(join(repoRoot, path));
    expect(pure("packages/core/src/index.ts")).toBe(true);
    // Has a barrel's name and starts the desktop app.
    expect(pure("packages/app/src/main/index.ts")).toBe(false);
    expect(pure("packages/agents/src/providers/index.ts")).toBe(false);
    // Re-exports, but not where a package keeps its barrels.
    expect(isPureBarrel(join(dir, "index.ts"))).toBe(false);
  });

  it("agrees with TypeScript's own reading of every barrel in the repository", () => {
    // The API-bearing TypeScript that typed lint uses.
    const ts = createRequire(join(repoRoot, "tools/eslint-config/package.json"))("typescript") as Record<string, any>;
    const paths = ["index.ts", "schemas.ts", "*/index.ts"].flatMap((name) =>
      globSync(`packages/*/src/${name}`, { cwd: repoRoot }),
    );
    expect(paths.length).toBeGreaterThan(30);
    for (const path of paths) {
      const file = ts.createSourceFile(path, readFileSync(join(repoRoot, path), "utf8"), ts.ScriptTarget.Latest);
      const reexports = file.statements.every(
        (statement: any) =>
          (ts.isExportDeclaration(statement) && statement.moduleSpecifier) ||
          (ts.isImportDeclaration(statement) && statement.importClause?.isTypeOnly),
      );
      if (isPureBarrel(join(repoRoot, path))) expect(reexports, path).toBe(true);
    }
  });
});

it("keeps an index with a real initializer whose exports are unused, and drops a pure one's", () => {
  const write = (path: string, text: string) => {
    mkdirSync(dirname(join(dir, path)), { recursive: true });
    writeFileSync(join(dir, path), text);
  };
  write("packages/pure/src/index.ts", 'export * from "./used.js";\nexport * from "./unused.js";\n');
  write("packages/pure/src/used.ts", 'export const used = "used";\n');
  write("packages/pure/src/unused.ts", 'console.log("unused ran");\nexport const unused = 1;\n');
  write("packages/main/src/index.ts", 'console.log("initializer ran");\nexport const main = 1;\n');
  write(
    "entry.ts",
    'import { used } from "./packages/pure/src/index.js";\nimport { main } from "./packages/main/src/index.js";\nconsole.log(used);\nexport type M = typeof main;\nif (process.argv.length > 9) console.log(main);\n',
  );
  write("bare.ts", 'import "./packages/main/src/index.js";\nconsole.log("bare");\n');
  const built = spawnSync(
    process.execPath,
    [
      join(repoRoot, "packages/testing/src/child-bundle-build.mjs"),
      createRequire(join(repoRoot, "package.json")).resolve("tsx/package.json"),
    ],
    {
      encoding: "utf8",
      input: JSON.stringify({
        absWorkingDir: dir,
        entryPoints: { entry: join(dir, "entry.ts"), bare: join(dir, "bare.ts") },
        outdir: join(dir, "out"),
        outExtension: { ".js": ".mjs" },
        bundle: true,
        platform: "node",
        format: "esm",
      }),
    },
  );
  expect(built.status, built.stderr).toBe(0);
  const run = (name: string) => execFileSync(process.execPath, [join(dir, "out", `${name}.mjs`)], { encoding: "utf8" });
  expect(run("entry")).toBe("initializer ran\nused\n");
  expect(run("bare")).toBe("initializer ran\nbare\n");
});
