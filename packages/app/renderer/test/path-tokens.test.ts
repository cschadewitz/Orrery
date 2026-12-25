/** Which parts of a text are links to a file (#2541), and which only look like one. */
import { describe, expect, it } from "vitest";
import { MAX_PATHS_IN_TEXT, pathsIn, pathsInArguments, reportedPath, type RunPlace } from "../src/files/path-tokens.js";

const RUN: RunPlace = { runId: "run-1", root: "/work/repo" };
const STEP: RunPlace = { ...RUN, step: { id: "step-1", cwd: "/work/repo/.worktrees/one" } };
const WINDOWS: RunPlace = { runId: "run-1", root: "C:\\work\\repo" };

/** What would be drawn as a link, as it stands in the text. */
const shown = (text: string, place = RUN, cut = false): string[] =>
  pathsIn(text, place, cut).map(({ start, end }) => text.slice(start, end));

describe("a path in a sentence", () => {
  it.each([
    ["Edited src/app/main.ts and docs/a.md.", ["src/app/main.ts", "docs/a.md"]],
    ["see ./src/main.ts, then `lib/x.py`", ["./src/main.ts", "lib/x.py"]],
    ["in /work/repo/Makefile", ["/work/repo/Makefile"]],
    ["(src/a.ts) [src/b.ts] {src/c.ts}", ["src/a.ts", "src/b.ts", "src/c.ts"]],
    ["[the file](src/a.ts), [b](src/b.ts:3)", ["src/a.ts", "src/b.ts:3"]],
    ["app/(group)/[id].tsx", ["app/(group)/[id].tsx"]],
    ["--out=dist/a.js", ["dist/a.js"]],
    ["src/naïve/één.ts", ["src/naïve/één.ts"]],
    [".github/workflows/ci.yml", [".github/workflows/ci.yml"]],
  ])("%s", (text, links) => expect(shown(text)).toEqual(links));

  it.each([
    ["src/a.ts:12", 12],
    ["src/a.ts:12:5", 12],
    ["src/a.ts:12:5: error", 12],
    ["src/a.ts:12: const x", 12],
    ["src/a.ts:12:const x", 12],
    ["(src/a.ts:12)", 12],
  ])("names its line: %s", (text, line) => {
    expect(pathsIn(text, RUN)).toMatchObject([{ ref: { path: "src/a.ts" }, line }]);
  });

  it("has no line that is not a number, or is zero", () => {
    for (const text of ["src/a.ts:const", "src/a.ts:0", "src/a.ts:12345678", "src/a.ts:1x"])
      expect(pathsIn(text, RUN), text).toEqual([
        { start: 0, end: 8, ref: { kind: "workspace", runId: "run-1", path: "src/a.ts" } },
      ]);
  });
});

describe("plain text", () => {
  it.each([
    "main.ts",
    "README.md",
    "and/or, he/she, 1/2.5, n/a",
    "src/app",
    "src/",
    "https://example.com/a/b.ts",
    "http://localhost:3000/src/a.ts",
    "file:///work/repo/src/a.ts",
    "orrery://file/run/run-1/src/a.ts",
    "github.com/owner/repo.git",
    "git@github.com:owner/repo.git",
    "/etc/passwd /etc/ssl/a.pem",
    "/work/repository/a.ts",
    "/work/repo",
    "/work/repo/",
    "/work/repo/../../etc/passwd",
    "../secrets/a.env",
    "src/../../../etc/hosts.conf",
    "~/notes/a.md",
    "$HOME/a/b.ts",
    "%APPDATA%/a.ts",
    "@scope/pkg.js",
    "//comment/like.ts",
    "C:\\work\\repo\\a.ts",
  ])("%s", (text) => expect(shown(text)).toEqual([]));

  it("is a path with a character nobody sees in it", () => {
    for (const hidden of ["\u202e", "\u2066", "\u200b", "\u200d", "\u00ad", "\ufeff", "\u001b[32m", "\u0007", "\ue000"])
      for (const text of [`src/${hidden}a.ts`, `${hidden}src/a.ts`, `src/a.ts${hidden}`])
        expect(shown(text), JSON.stringify(text)).toEqual([]);
  });

  it("is what the text was cut in, or what is still being written", () => {
    expect(shown("one/a.ts two/b.ts", RUN, true)).toEqual(["one/a.ts"]);
    expect(shown("one/a.ts two/b.ts ", RUN, true)).toEqual(["one/a.ts", "two/b.ts"]);
  });

  it("is an absolute path while no workspace is known", () => {
    expect(shown("/work/repo/a.ts src/a.ts", { runId: "run-1" })).toEqual(["src/a.ts"]);
  });
});

describe("the file a path names", () => {
  const refs = (text: string, place: RunPlace) => pathsIn(text, place).map(({ ref }) => ref);

  it("is the step's when it is relative, or in the folder the step worked in", () => {
    expect(refs("src/a.ts /work/repo/.worktrees/one/b.ts /work/repo/c.ts", STEP)).toEqual([
      { kind: "workspace", runId: "run-1", stepRunId: "step-1", path: "src/a.ts" },
      { kind: "workspace", runId: "run-1", stepRunId: "step-1", path: "/work/repo/.worktrees/one/b.ts" },
      { kind: "workspace", runId: "run-1", path: "/work/repo/c.ts" },
    ]);
  });

  it("is found on a Windows machine, whose paths are read as Windows reads them", () => {
    const text = "c:\\Work\\repo\\src\\a.ts:7 src\\b.ts d:\\other\\c.ts";
    expect(shown(text, WINDOWS)).toEqual(["c:\\Work\\repo\\src\\a.ts:7", "src\\b.ts"]);
    expect(shown("src\\b.ts", RUN)).toEqual([]);
  });
});

describe("what a tool reported as a path", () => {
  it("may be a name alone, and is still inside the workspace", () => {
    expect(reportedPath("README.md", STEP)).toEqual({
      kind: "workspace",
      runId: "run-1",
      stepRunId: "step-1",
      path: "README.md",
    });
    expect(reportedPath("my notes/a b.md", RUN)?.path).toBe("my notes/a b.md");
    for (const path of ["", ".", "src/", "/etc/passwd", "../a.md", "~/a.md", "https://x/a.md", "a\u202eb.md", " a.md"])
      expect(reportedPath(path, RUN), path).toBeUndefined();
  });

  it("is read from the parameters that are paths, as they are written", () => {
    const text = `{"file_path":"README.md","content":"see src/a.ts:4 and NOTES.md","path":"a\\u202eb.md"}`;
    expect(pathsInArguments(text, RUN).map(({ start, end }) => text.slice(start, end))).toEqual([
      "README.md",
      "src/a.ts:4",
    ]);
  });

  it("is not read from parameters that were cut before the path ended", () => {
    expect(pathsInArguments(`{"path":"src/a.t`, RUN, true)).toEqual([]);
  });
});

it("stops at a number of links a row can hold, and reads a hostile line in a moment", () => {
  expect(pathsIn("a/b.ts ".repeat(500), RUN)).toHaveLength(MAX_PATHS_IN_TEXT);
  const started = performance.now();
  for (const line of ["(".repeat(2000) + "/a.ts", "a/".repeat(1000), "a.".repeat(1000) + "/", "/:1".repeat(660)])
    pathsIn(line, RUN);
  expect(performance.now() - started).toBeLessThan(200);
});
