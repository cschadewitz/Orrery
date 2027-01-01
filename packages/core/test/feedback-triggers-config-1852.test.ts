/**
 * The `feedbackTriggers:` config section (#1852, experimental flag `feedback-triggers`): absent by
 * default, sealed verify only when written, and toolchain directories a verify command may never
 * read refused from their spelling (the daemon checks each again where it runs).
 */
import { expect, it } from "vitest";
import {
  FEEDBACK_TOOLCHAIN_PRIVATE_ROOTS,
  FEEDBACK_TOOLCHAIN_WHOLE_ROOTS,
  OrreryConfigSchema,
  feedbackScratchPathIssue,
  feedbackToolchainPathIssue,
  parseOrreryConfig,
} from "@orrery/core";

const issues = (feedbackTriggers: unknown) =>
  OrreryConfigSchema.safeParse({ feedbackTriggers }).error?.issues.map((i) => i.path.join(".")) ?? [];
const toolchainIssues = (...toolchain: string[]) => issues({ verifyIsolation: { toolchain } });

it("is absent unless written: no sealed verify", () => {
  expect(parseOrreryConfig({}).feedbackTriggers).toBeUndefined();
  expect(parseOrreryConfig({ feedbackTriggers: {} }).feedbackTriggers).toEqual({});
});

it("takes toolchain directories, or none beyond the system's", () => {
  expect(
    parseOrreryConfig({ feedbackTriggers: { verifyIsolation: { toolchain: ["/opt/node", "/opt/pnpm/9"] } } })
      .feedbackTriggers,
  ).toEqual({ verifyIsolation: { toolchain: ["/opt/node", "/opt/pnpm/9"] } });
  expect(
    parseOrreryConfig({ feedbackTriggers: { verifyIsolation: { toolchain: [] } } }).feedbackTriggers?.verifyIsolation,
  ).toEqual({ toolchain: [] });
});

it("names the toolchain explicitly, and refuses an unknown key", () => {
  expect(issues({ verifyIsolation: {} })).toEqual(["feedbackTriggers.verifyIsolation.toolchain"]);
  expect(issues({ verifyIsolation: { toolchain: [], network: true } })).toEqual(["feedbackTriggers.verifyIsolation"]);
  expect(issues({ verifyIsloation: { toolchain: [] } })).toEqual(["feedbackTriggers"]);
  expect(issues({ verifyIsolation: { toolchain: "/opt/node" } })).toEqual([
    "feedbackTriggers.verifyIsolation.toolchain",
  ]);
});

it("refuses a directory a verify command may never read: /opt, /etc, a home and the like", () => {
  const refused = [
    "/",
    "/opt",
    "/usr",
    "/usr/local",
    "/etc",
    "/etc/node",
    "/home",
    "/home/alice",
    "/home/alice/.nvm/versions/node/v24",
    "/root",
    "/root/.local",
    "/var",
    "/var/lib/node",
    "/tmp",
    "/tmp/node",
    "/run",
    "/srv",
    "/mnt/data",
    "/media/usb",
    "/usr/local/etc",
    "/usr/local/etc/x",
    "/proc",
    "/sys",
    "/dev",
    "opt/node",
    "/opt/node/",
    "/opt//node",
    "/opt/./node",
    "/opt/../etc",
    "/usr/../etc",
  ];
  for (const path of refused) {
    expect(feedbackToolchainPathIssue(path), path).toBeDefined();
    expect(toolchainIssues(path), path).toEqual(["feedbackTriggers.verifyIsolation.toolchain.0"]);
  }
  // Inside a whole root is fine; the daemon checks it is a real directory where it runs.
  for (const path of ["/opt/node", "/usr/local/node", "/usr/bin", "/nix/store/abc-nodejs-24"])
    expect(feedbackToolchainPathIssue(path), path).toBeUndefined();
  // Every root of each list is refused, and so is a directory inside a private one.
  for (const root of [...FEEDBACK_TOOLCHAIN_PRIVATE_ROOTS, ...FEEDBACK_TOOLCHAIN_WHOLE_ROOTS])
    expect(feedbackToolchainPathIssue(root), root).toBeDefined();
  for (const root of FEEDBACK_TOOLCHAIN_PRIVATE_ROOTS)
    expect(feedbackToolchainPathIssue(`${root}/x`), root).toBeDefined();
});

it("refuses the same directory twice, and more than sixteen", () => {
  expect(toolchainIssues("/opt/node", "/opt/node")).toEqual(["feedbackTriggers.verifyIsolation.toolchain"]);
  const many = Array.from({ length: 17 }, (_, i) => `/opt/tool${i}`);
  expect(toolchainIssues(...many)).toEqual(["feedbackTriggers.verifyIsolation.toolchain"]);
});

it("takes scratch directories inside the work directory, and refuses any other path (#453)", () => {
  const scratchIssues = (...scratch: string[]) => issues({ verifyIsolation: { toolchain: [], scratch } });
  const scratch = ["node_modules/.vite-temp", "coverage", "packages/app/.cache"];
  expect(
    parseOrreryConfig({ feedbackTriggers: { verifyIsolation: { toolchain: [], scratch } } }).feedbackTriggers,
  ).toEqual({ verifyIsolation: { toolchain: [], scratch } });
  const refused = [
    "",
    "/",
    "/tmp",
    ".",
    "..",
    "../x",
    "a/../b",
    "./a",
    "a//b",
    "a/",
    ".git",
    "a/.GIT/b",
    "a b",
    "a\\b",
  ];
  for (const path of refused) {
    expect(feedbackScratchPathIssue(path), path).toBeDefined();
    expect(scratchIssues(path), path).toEqual(["feedbackTriggers.verifyIsolation.scratch.0"]);
  }
  const listed = ["feedbackTriggers.verifyIsolation.scratch"];
  expect(scratchIssues("coverage", "coverage")).toEqual(listed);
  expect(scratchIssues("node_modules/.vite", "node_modules")).toEqual(listed);
  expect(scratchIssues("node_modules/.vite", "node_modules/.vite-temp")).toEqual([]);
  expect(scratchIssues(...Array.from({ length: 17 }, (_, i) => `s${i}`))).toEqual(listed);
});
