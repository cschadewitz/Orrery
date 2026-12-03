/**
 * What starts the job that tries the memory benchmark's verdicts (#1392;
 * .github/workflows/memory-benchmark-verdicts.yml), held to what its header says: a change to
 * any file the lane's tests load starts it, on a pull request and on `main` alike.
 *
 * The files a test loads are read here from the `import … from "…"` lines of the lane's
 * tests and of every file of this repository those name, and so on. That is the statements a
 * file is written with and no more: a file that one of them reads by a path it makes up at
 * run time is not found this way, which is why the lists name the benchmark's directory and
 * the directory of the reports written out as data whole.
 *
 * Nothing here asks jq or GitHub anything, and nothing is run but this reading.
 */
import { existsSync, readFileSync } from "node:fs";
import { dirname, join, normalize } from "node:path";
import { fileURLToPath } from "node:url";

import { describe, expect, it } from "vitest";

const here = dirname(fileURLToPath(import.meta.url));
const repo = join(here, "../..");
const FILE = ".github/workflows/memory-benchmark-verdicts.yml";
const workflow = readFileSync(join(repo, FILE), "utf8").split("\n");

/** The lines under the line `head`, as far as they are indented more than it is, but for the empty ones. */
const under = (lines, head) => {
  const at = lines.indexOf(head);
  if (at < 0 || lines.indexOf(head, at + 1) >= 0) throw new Error(`not there once: ${head}`);
  const depth = head.length - head.trimStart().length;
  const rest = lines.slice(at + 1).filter((line) => line.trim() !== "");
  const end = rest.findIndex((line) => line.length - line.trimStart().length <= depth);
  return end < 0 ? rest : rest.slice(0, end);
};
/** The paths a change to which starts the workflow on `event`, as the file lists them. */
const pathsOf = (event) =>
  under(under(workflow, `  ${event}:`), "    paths:").map((line) => {
    const listed = /^ {6}- (\S+)$/.exec(line);
    if (!listed) throw new Error(`not a path of a list: ${line}`);
    return listed[1];
  });
/** The lane's tests: the words of `TESTS`. */
const tests = under(workflow, "  TESTS: >-").map((line) => line.trim());

/**
 * Whether a change to `file` (from the repository's root) is one `listed` names: the file
 * itself, a directory with all that is under it (`dir/**`), or the files of one directory by a
 * name with `*` in it, which stands for any characters but a `/`.
 */
const names = (listed, file) => {
  if (listed.endsWith("/**")) return file.startsWith(listed.slice(0, -2));
  const pattern = listed
    .split("*")
    .map((part) => part.replace(/[.+?^${}()|[\]\\]/g, "\\$&"))
    .join("[^/]*");
  return new RegExp(`^${pattern}$`).test(file);
};

/** The files of this repository that `file` names in an `import`, with or without a `from`, or an `export … from`. */
const namedBy = (file) => {
  const text = readFileSync(join(repo, file), "utf8");
  const found = [];
  for (const [, to] of text.matchAll(/^(?:import|export)\s(?:[^;]*?from\s+)?"(\.{1,2}\/[^"]+)";$/gm))
    found.push(normalize(join(dirname(file), to)));
  return found;
};
/** Every file that loading `files` loads, those among them. */
const loadedBy = (files) => {
  const seen = new Set();
  const todo = [...files];
  while (todo.length > 0) {
    const file = todo.pop();
    if (seen.has(file)) continue;
    if (!existsSync(join(repo, file))) throw new Error(`named and not there: ${file}`);
    seen.add(file);
    todo.push(...namedBy(file));
  }
  return [...seen].sort();
};

describe("memory benchmark: what starts the job that tries the verdicts", () => {
  it("is started by the same changes on a pull request and on main", () => {
    expect(pathsOf("pull_request")).toEqual(pathsOf("push"));
    expect(under(workflow, "  push:")[0]).toBe("    branches: [main]");
    expect(under(workflow, "  pull_request:")[0]).toBe("    branches: [main]");
  });

  it("is started by a change to any file its tests load, and to its own file", () => {
    const paths = pathsOf("pull_request");
    expect(tests).toEqual([
      "tools/test/memory-benchmark-grading-verdict.test.js",
      "tools/test/memory-benchmark-boundary-verdicts.test.js",
      "tools/test/memory-benchmark-qualify.test.js",
    ]);
    const loaded = loadedBy(tests);
    // What is read is the lane's own: its tests, what they share, and the programs they try,
    // among them one that only another program names.
    expect(loaded).toEqual(expect.arrayContaining([...tests, "tools/test/memory-benchmark-qualify-files.js"]));
    expect(loaded).toContain("tools/benchmarks/memory/qualify.js");
    expect(loaded).toContain("tools/benchmarks/memory/mark.js");
    expect(loaded.filter((file) => !paths.some((listed) => names(listed, file)))).toEqual([]);
    expect(paths).toContain(FILE);
    // And the reports written out as data, which no `import` names.
    expect(paths).toContain("tools/test/fixtures/memory-benchmark/**");
  });

  it("reads a list as GitHub does where the lists here go: a file, a directory whole, and no more", () => {
    expect(names("a/b.js", "a/b.js")).toBe(true);
    expect(names("a/b.js", "a/bxjs")).toBe(false);
    expect(names("a/b.js", "a/b.js.map")).toBe(false);
    expect(names("a/**", "a/b/c.js")).toBe(true);
    expect(names("a/**", "ab/c.js")).toBe(false);
    expect(names("a/*.jq", "a/b.jq")).toBe(true);
    expect(names("a/*.jq", "a/b/c.jq")).toBe(false);
    // A file the lists do not name is found as one: the benchmark's directory is named, and
    // a file beside it is not.
    const paths = pathsOf("pull_request");
    expect(paths.some((listed) => names(listed, "tools/benchmarks/another.js"))).toBe(false);
    expect(paths.some((listed) => names(listed, "tools/benchmarks/memory/sandbox/stopped.js"))).toBe(true);
  });
});
