/**
 * #2009: the dashboard's UI runtime is Preact. Its source imports React's names (`react`,
 * `react/jsx-runtime`); the build resolves them to Preact (`REACT_TO_PREACT` in vite.config.ts),
 * and so do these tests (vitest.config.ts), so the components are tested on the runtime the page
 * ships.
 */
import { describe, expect, it } from "vitest";
import * as compat from "preact/compat";
import * as jsx from "preact/jsx-runtime";
import * as react from "react";
import * as reactJsx from "react/jsx-runtime";
import { REACT_TO_PREACT } from "../vite.config.js";

describe("the dashboard's runtime", () => {
  it("resolves React's names to Preact in its tests", () => {
    expect(react.useState).toBe(compat.useState);
    expect(react.useEffect).toBe(compat.useEffect);
    expect(reactJsx.jsx).toBe(jsx.jsx);
  });

  it("resolves every React module name the source can reach to Preact in its build", () => {
    const table = REACT_TO_PREACT.map(({ find, replacement }) => [String(find), replacement]);
    expect(table).toEqual([
      ["/^react$/", "preact/compat"],
      ["/^react-dom$/", "preact/compat"],
      ["/^react-dom\\/client$/", "preact/compat/client"],
      ["/^react\\/jsx-runtime$/", "preact/jsx-runtime"],
      ["/^react\\/jsx-dev-runtime$/", "preact/jsx-dev-runtime"],
    ]);
  });
});
