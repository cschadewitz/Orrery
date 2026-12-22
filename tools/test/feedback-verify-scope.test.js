/** The classifier that decides whether a pull request needs the bound verify input tests (#1852). */
import { execFileSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import { afterAll, beforeAll, expect, it } from "vitest";
import { changedPaths, needsVerify } from "../feedback-verify/scope.js";
import { createGitFixture } from "./git-fixture.js";

const script = fileURLToPath(new URL("../feedback-verify/scope.js", import.meta.url));
let fixture;
let base;
const cli = (from, to) =>
  execFileSync(process.execPath, [script, from, to], { cwd: fixture.directory, stdio: ["ignore", "pipe", "pipe"] })
    .toString()
    .trim();
const scenario = (change) => {
  fixture.reset(base);
  change();
  const head = fixture.save();
  return { paths: changedPaths(fixture.directory, base, head), run: cli(base, head) };
};

beforeAll(() => {
  fixture = createGitFixture({ prefix: "orrery-feedback-scope-", message: "scope fixture" });
  fixture.write("packages/engine/src/triggers/verify-inputs.ts", "export const covered = 1;\n".repeat(20));
  fixture.write("docs/guide.md", "# Guide\n");
  base = fixture.save();
});
afterAll(() => fixture.remove());

it("runs for a covered change and not for a genuinely unrelated one", () => {
  expect(
    scenario(() => fixture.write("packages/engine/src/triggers/verify-inputs.ts", "export const covered = 2;\n")),
  ).toMatchObject({ run: "run=true" });
  expect(scenario(() => fixture.write("docs/guide.md", "# Guide, edited\n"))).toEqual({
    paths: ["docs/guide.md"],
    run: "run=false",
  });
});

it("sees both sides of a rename out of the covered paths", () => {
  const moved = scenario(() =>
    fixture.command("mv", "packages/engine/src/triggers/verify-inputs.ts", "docs/verify-inputs.ts"),
  );
  expect(moved.paths.sort()).toEqual(["docs/verify-inputs.ts", "packages/engine/src/triggers/verify-inputs.ts"]);
  expect(moved.run).toBe("run=true");
});

it("runs for a covered deletion", () => {
  const removed = scenario(() => fixture.command("rm", "-q", "packages/engine/src/triggers/verify-inputs.ts"));
  expect(removed).toEqual({ paths: ["packages/engine/src/triggers/verify-inputs.ts"], run: "run=true" });
});

it("reads paths NUL-delimited, never through Git's quoted display", () => {
  const odd = 'packages/engine/src/triggers/a "quoted"\tname\n.ts';
  const added = scenario(() => fixture.write(odd, "x\n"));
  expect(added.paths).toEqual([odd]);
  expect(added.run).toBe("run=true");
  expect(needsVerify(['"packages/engine/src/triggers/x.ts"'])).toBe(false);
});

it("fails, printing nothing, when Git cannot answer", () => {
  let error;
  try {
    execFileSync(process.execPath, [script, "0".repeat(40), "HEAD"], {
      cwd: fixture.directory,
      stdio: ["ignore", "pipe", "pipe"],
    });
  } catch (e) {
    error = e;
  }
  expect(error?.status).not.toBe(0);
  expect(error?.stdout.toString()).toBe("");
  expect(() => changedPaths(fixture.directory, "no-such-ref", "HEAD")).toThrow();
});
