/** Lint runs one package per ESLint process, as many at once as the memory the lint process may use holds. */
import { expect, it } from "vitest";
import { chooseConcurrency, memoryLimit, REST, shardPaths, splitInclude } from "../lint.js";

const GIB = 1024 ** 3;
const memory = (gib, source = "process limit") => ({ bytes: gib * GIB, source });

it("lints one shard at a time unless more are requested, without a note", () => {
  for (const requested of [undefined, "", "  ", "off"])
    expect(chooseConcurrency(requested, { cores: 32, memory: memory(64) })).toEqual({ parallel: 1 });
});

it("honours a request the memory holds, and says what it chose", () => {
  expect(chooseConcurrency("4", { cores: 32, memory: memory(64, "machine memory") })).toEqual({
    parallel: 4,
    note: "lint: ESLINT_CONCURRENCY=4 asks for 4 at once; 64.0 GiB (machine memory) fits 15; linting 4 shard(s) at once",
  });
  // "auto" is half the cores.
  expect(chooseConcurrency("auto", { cores: 16, memory: memory(64) }).parallel).toBe(8);
});

it("caps parallel shards at what the process limit fits", () => {
  // A 12 GiB limit holds two 4 GiB shards after the 1 GiB reserve; auto on 22 cores asks for 11.
  expect(chooseConcurrency("auto", { cores: 22, memory: memory(12) })).toEqual({
    parallel: 2,
    note: "lint: ESLINT_CONCURRENCY=auto asks for 11 at once; 12.0 GiB (process limit) fits 2; linting 2 shard(s) at once",
  });
  // A 16 GiB limit holds three.
  expect(chooseConcurrency("3", { cores: 22, memory: memory(16) }).parallel).toBe(3);
  // Room for one only means one at a time.
  expect(chooseConcurrency("8", { cores: 32, memory: memory(4) }).parallel).toBe(1);
});

it("refuses anything else", () => {
  for (const requested of ["abc", "0", "-2", "1.5"])
    expect(chooseConcurrency(requested, { cores: 8, memory: memory(64) }).error).toMatch(/ESLINT_CONCURRENCY must be/);
});

it("uses the process's own limit when it is known and below the machine's memory", () => {
  // Known and lower than the host.
  expect(memoryLimit(12 * GIB, 64 * GIB)).toEqual({ bytes: 12 * GIB, source: "process limit" });
  // Unknown (0, or no process.constrainedMemory at all).
  expect(memoryLimit(0, 64 * GIB)).toEqual({ bytes: 64 * GIB, source: "machine memory" });
  expect(memoryLimit(null, 64 * GIB)).toEqual({ bytes: 64 * GIB, source: "machine memory" });
  // Unlimited: reported at or above the machine's memory.
  expect(memoryLimit(2 ** 64, 64 * GIB)).toEqual({ bytes: 64 * GIB, source: "machine memory" });
  expect(memoryLimit(64 * GIB, 64 * GIB)).toEqual({ bytes: 64 * GIB, source: "machine memory" });
  // Defaults read this process.
  expect(memoryLimit().bytes).toBeGreaterThan(0);
});

it("gives each package its share of the root project's include, and the rest to the shard outside packages", () => {
  const shards = splitInclude(
    [
      "packages/*/src/**/*.ts",
      "packages/app/src/preload/**/*.cts",
      "packages/*/test/**/*.ts",
      "packages/cli/native-probe/**/*.ts",
      "packages/gone/src/**/*.ts",
      "examples/**/*.ts",
      "vitest.config.ts",
    ],
    ["app", "cli", "core"],
  );
  expect(Object.fromEntries(shards)).toEqual({
    app: ["packages/app/src/**/*.ts", "packages/app/src/preload/**/*.cts", "packages/app/test/**/*.ts"],
    cli: ["packages/cli/src/**/*.ts", "packages/cli/test/**/*.ts", "packages/cli/native-probe/**/*.ts"],
    core: ["packages/core/src/**/*.ts", "packages/core/test/**/*.ts"],
    // A pattern for a directory that is not a package stays with the rest rather than vanishing.
    [REST]: ["packages/gone/src/**/*.ts", "examples/**/*.ts", "vitest.config.ts"],
  });
});

it("lints each package directory, and everything else outside packages/", () => {
  expect(shardPaths("core")).toEqual(["packages/core"]);
  expect(shardPaths(REST)).toEqual([".", "--ignore-pattern", "packages/*/**"]);
});
