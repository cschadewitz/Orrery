/**
 * The Vite plugin of rust/tools/capture.mjs: a module named in `capture` is replaced by one that
 * exports the same things, its named functions writing their arguments down before they run.
 */
import { join } from "node:path";

const REAL = "?captured-real";

export function captured(root, capture, out) {
  const modules = new Map(Object.entries(capture).map(([file, functions]) => [join(root, file), functions]));
  return {
    name: "orrery-capture",
    enforce: "pre",
    load(id) {
      const functions = modules.get(id);
      if (!functions) return null;
      return [
        `import { expect } from "vitest";`,
        `import * as real from ${JSON.stringify(id + REAL)};`,
        `import { keep } from ${JSON.stringify(new URL("./capture-keep.mjs", import.meta.url).pathname)};`,
        `export * from ${JSON.stringify(id + REAL)};`,
        ...Object.entries(functions).map(
          ([name, group]) =>
            `export const ${name} = (...args) => { keep(${JSON.stringify(out)}, ${JSON.stringify(group)}, () => expect.getState().currentTestName, args); return real.${name}(...args); };`,
        ),
      ].join("\n");
    },
  };
}
