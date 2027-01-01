// Which pull requests need the bound verify input tests (`.github/workflows/feedback-verify-inputs.yml`,
// #1852). The workflow's required job always reports; it runs the tests only when this says a
// covered path changed.
//
// Fail closed: the changed paths are read NUL-delimited, with rename detection off, so a file
// renamed or moved out of a covered path shows as its deletion (covered) plus an addition, and no
// path is ever read through Git's quoted display form. Any Git error throws, and the CLI then
// exits non-zero, which fails the check: it never reads as "nothing to run".
//
//   node tools/feedback-verify/scope.js <base> <head>   prints run=true or run=false
import { execFileSync } from "node:child_process";
import { fileURLToPath } from "node:url";

/** The paths the bound verify input tests cover. */
export const FEEDBACK_VERIFY_PATHS = [
  /^packages\/engine\/src\/triggers\//,
  /^packages\/engine\/src\/executors\/agent-step\.ts$/,
  /^packages\/engine\/test\/feedback-verify-inputs\.test\.ts$/,
  /^packages\/engine\/test\/address-feedback-e2e-1852\.test\.ts$/,
  // The publish token's hand-off to git (a real git against a local smart-HTTP stand-in).
  /^packages\/engine\/test\/feedback-git-[^/]*\.ts$/,
  /^packages\/daemon\/src\/triggers\//,
  /^packages\/daemon\/src\/auth\/feedback-secret\.ts$/,
  /^packages\/store\/src\//,
  /^packages\/integrations\/src\/github\//,
  // The composition under test (feedback-intake.ts, feedback-pipeline.ts and their kin).
  /^packages\/cli\/src\/feedback-[^/]*\.ts$/,
  /^packages\/cli\/test\/feedback-[^/]*\.ts$/,
  // Sealed verify: the setting, its toolchain lists, and what `triggers status` reports of it.
  /^packages\/core\/src\/config\.ts$/,
  /^packages\/core\/src\/model\/feedback-triggers\.ts$/,
  /^packages\/cli\/src\/commands\/triggers(-status)?\.ts$/,
  /^packages\/cli\/test\/triggers-status-1852\.test\.ts$/,
  /^packages\/testing\/src\//,
  /^packages\/agents\/src\/session\.ts$/,
  // The Codex session that calls a grant's bound runner in place of `command/exec`.
  /^packages\/agents\/src\/codex-app-server[^/]*\.ts$/,
  /^packages\/agents\/src\/codex-exec-isolation\.ts$/,
  /^workflows\/address-feedback\.yaml$/,
  /^templates\/feedback\//,
  // The tests' own workflow and this classifier.
  /^\.github\/workflows\/feedback-verify-inputs\.yml$/,
  /^tools\/feedback-verify\//,
  // The lockfile and the toolchain the tests run on.
  /^pnpm-lock\.yaml$/,
  /^package\.json$/,
];

/** Every path that differs between `base` and `head`, both sides of a move. Throws on any Git error. */
export function changedPaths(repo, base, head) {
  const out = execFileSync(
    "git",
    ["--no-replace-objects", "diff", "--name-only", "-z", "--no-renames", "--no-ext-diff", base, head, "--"],
    { cwd: repo, stdio: ["ignore", "pipe", "pipe"], maxBuffer: 64 * 1024 * 1024, timeout: 60_000 },
  );
  return out.toString("utf8").split("\0").filter(Boolean);
}

/** Whether any of `paths` is covered. */
export function needsVerify(paths) {
  return paths.some((path) => FEEDBACK_VERIFY_PATHS.some((pattern) => pattern.test(path)));
}

if (process.argv[1] && fileURLToPath(import.meta.url) === process.argv[1]) {
  const [base, head] = process.argv.slice(2);
  if (!base || !head) {
    console.error("usage: node tools/feedback-verify/scope.js <base> <head>");
    process.exit(2);
  }
  // A throw exits non-zero with nothing on stdout: the step fails and the check with it.
  const run = needsVerify(changedPaths(process.cwd(), base, head));
  process.stdout.write(`run=${run}\n`);
}
