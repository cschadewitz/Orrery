/**
 * Which workspace modules a test child bundle may treat as free of side effects: a package's
 * `src/index.ts`, `src/schemas.ts` or `src/<dir>/index.ts` whose whole text is re-exports.
 *
 * The path alone says nothing: `packages/app/src/main/index.ts` has a barrel's name and starts the
 * desktop app. So the text decides, and anything but `export ... from` and type-only imports (a
 * declaration, a bare import, a call, syntax this doesn't know) makes the module an ordinary one.
 */
import { readFileSync } from "node:fs";

const BARREL_PATH = /[\\/]packages[\\/][^\\/]+[\\/]src[\\/](?:[^\\/]+[\\/])?(?:index|schemas)\.ts$/;
const COMMENT = /\/\*[^]*?\*\/|\/\/[^\n]*/g;
const NAMES = String.raw`\{[\w$\s,]*\}`;
const FROM = String.raw`\s*from\s*(?:"[^"\n]+"|'[^'\n]+')\s*;`;
const REEXPORTS = new RegExp(
  String.raw`^\s*(?:(?:export\s*(?:type\s*)?(?:\*(?:\s*as\s+[\w$]+)?|${NAMES})|import\s+type\s+(?:[\w$]+|\*\s*as\s+[\w$]+|${NAMES}))${FROM}\s*)+$`,
);

/** Whether `source` holds re-exports and nothing else. A comment marker inside a specifier reads as "no". */
export const onlyReexports = (source) => REEXPORTS.test(source.replace(COMMENT, " "));

export const isPureBarrel = (path) => BARREL_PATH.test(path) && onlyReexports(readFileSync(path, "utf8"));
