/**
 * #2008: the lint boundary on `packages/dashboard`. The workspace's own ESLint config, resolved
 * for a source file and for a test file of the package, refuses an import of any workspace
 * package but `@orrery/protocol` and `@orrery/design`, and a reach into another package's sources.
 */
import { describe, expect, it } from "vitest";
import { ESLint, Linter } from "eslint";
import { fileURLToPath } from "node:url";

const repoRoot = fileURLToPath(new URL("../../../", import.meta.url));
const FORBIDDEN = [
  "@orrery/core",
  "@orrery/core/schemas",
  "@orrery/daemon",
  "@orrery/store",
  "@orrery/engine",
  "@orrery/agents",
  "@orrery/cli",
  "@orrery/testing",
  "@orrery/integrations",
  "@orrery/app",
  "@orrery/dashboard/embedded",
  "../../daemon/src/server.js",
  "../../../packages/core/src/index.js",
];
const ALLOWED = ["@orrery/protocol", "@orrery/design", "@orrery/design/css/tokens.css", "react", "./Shell.js"];

/** The import-boundary rule exactly as the workspace config applies it to `file`. */
async function boundaryFor(file: string) {
  const config = (await new ESLint({ cwd: repoRoot }).calculateConfigForFile(file)) as {
    rules?: Record<string, Linter.RuleEntry>;
  };
  const rule = config.rules?.["no-restricted-imports"];
  expect(rule, `${file} has an import boundary`).toBeDefined();
  return (specifier: string) =>
    new Linter({ configType: "flat" }).verify(`import x from ${JSON.stringify(specifier)};\nexport default x;\n`, {
      languageOptions: { sourceType: "module", ecmaVersion: "latest" },
      rules: { "no-restricted-imports": rule! },
    });
}

describe("the dashboard's import boundary", () => {
  for (const file of [
    "packages/dashboard/src/Shell.tsx",
    "packages/dashboard/src/read-packet.ts",
    "packages/dashboard/src/screens/overview.tsx",
    "packages/dashboard/test/shell.test.tsx",
  ]) {
    it(`refuses every other workspace package in ${file}`, async () => {
      const lint = await boundaryFor(file);
      for (const specifier of FORBIDDEN)
        expect(
          lint(specifier).map((m) => m.ruleId),
          specifier,
        ).toEqual(["no-restricted-imports"]);
      for (const specifier of ALLOWED) expect(lint(specifier), specifier).toEqual([]);
    });
  }
});
