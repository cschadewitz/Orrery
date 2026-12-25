/** #2073: Windows starts a file by its extension, so a program's pinned copy keeps it there. */
import { join } from "node:path";
import { expect, it } from "vitest";
import { pinnedProgramExtension, pinnedProgramPath } from "../src/hook-pinned-program.js";

const HEX = "a".repeat(64);

it.each([
  ["C:\\hooks\\Guard.CMD", ".cmd"],
  ["C:\\hooks\\guard.ps1", ".ps1"],
  ["C:\\hooks.d\\guard", ""],
  ["C:\\hooks\\guard.exe:stream", ""],
  ["C:\\hooks\\guard.a b", ""],
])("on Windows %s is pinned as <digest>%s", (path, extension) => {
  expect(pinnedProgramExtension(path, "win32")).toBe(extension);
  expect(pinnedProgramPath("hooks", `sha256:${HEX}`, extension)).toBe(join("hooks", "pinned", HEX + extension));
});

it("elsewhere the copy is named by its digest alone", () => {
  expect(pinnedProgramExtension("/hooks/guard.sh", "linux")).toBe("");
  expect(pinnedProgramPath("hooks", `sha256:${HEX}`)).toBe(join("hooks", "pinned", HEX));
});
