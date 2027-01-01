// `orrery triggers enroll`'s profile check against a real config (#449; experimental
// `feedback-triggers`, #1852): it reads the config and writes nothing, and the binding's own
// vectors need no allow rule in the agent's shared policy (an exact one is refused).
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { featureEnabled, setProcessOptIns } from "@orrery/core";
import { FileFeedbackBindingStore } from "@orrery/store";
import { workspaceProfileCheck } from "../src/feedback-profile.js";
import { triggersCommand } from "../src/commands/triggers.js";

const WORKFLOW = `
id: address-feedback
name: Address feedback
start: s
nodes:
  s: { type: start }
  done: { type: end }
edges:
  - { from: s, to: done }
`;

const config = (agent: string, workspace = "{ provider: git-worktree, repo: ., isolateRoots: true }") =>
  [
    "version: 1",
    "# the workflows this workspace runs",
    "workflows: [address-feedback.yaml]",
    "templates: []",
    `workspace: ${workspace}`,
    "secrets:",
    '  gh-read: { host: local, provider: env, name: GH_READ, destination: "https://api.github.com", purpose: feedback-source }',
    '  gh-write: { host: local, provider: env, name: GH_WRITE, destination: "https://api.github.com", purpose: feedback-publisher }',
    "agents:",
    `  - ${agent} # the agent feedback runs use`,
    "",
  ].join("\n");
const CODEX = "{ id: codex, command: /opt/codex/bin/codex, driver: codex-app-server }";

let dir: string;
const file = () => join(dir, "orrery.config.yaml");
beforeEach(async () => {
  dir = await mkdtemp(join(tmpdir(), "orrery-feedback-profile-"));
  await writeFile(join(dir, "address-feedback.yaml"), WORKFLOW);
  vi.stubEnv("ORRERY_EXPERIMENTAL", "feedback-triggers");
});
afterEach(async () => {
  vi.unstubAllEnvs();
  setProcessOptIns({});
  await rm(dir, { recursive: true, force: true });
});

const request = {
  workflowId: "address-feedback",
  agentId: "codex",
  prepare: ["pnpm", "install", "--offline"],
  verify: [["pnpm", "test"]],
};

describe("workspaceProfileCheck", () => {
  it("digests the profile without writing anything, and the same config gives the same digest", async () => {
    await writeFile(file(), config(CODEX));
    const before = await readFile(file(), "utf8");
    const { profileDigest } = await workspaceProfileCheck(dir, undefined, "linux")(request);
    expect(profileDigest).toMatch(/^sha256:/);
    expect(await readFile(file(), "utf8")).toBe(before);
    expect(await workspaceProfileCheck(dir, undefined, "linux")(request)).toEqual({ profileDigest });
  });

  // The daemon checks the profile while it runs, and `experimental:` waits for its next restart.
  it("leaves this process's experimental features as they were, whatever the file says now", async () => {
    setProcessOptIns({ "feedback-triggers": true });
    await writeFile(file(), `${config(CODEX)}experimental: { feedback-triggers: false, hooks: true }\n`);
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
    const { profileDigest } = await workspaceProfileCheck(dir, undefined, "linux")(request);
    expect(profileDigest).toMatch(/^sha256:/);
    expect(featureEnabled("hooks")).toBe(false);
    expect(featureEnabled("feedback-triggers")).toBe(true);
  });

  it("refuses a standing allow rule for a vector in the agent's policy (synthetic rule)", async () => {
    const allowing =
      "{ id: codex, command: /opt/codex/bin/codex, driver: codex-app-server, permissions: { rules: [{ match: { kind: execute, titlePattern: '^pnpm test$' }, decision: allow }] } }";
    await writeFile(file(), config(allowing));
    await expect(workspaceProfileCheck(dir, undefined, "linux")(request)).rejects.toThrow(
      /a permission rule allows execute titled \^pnpm test\$/,
    );
  });

  it("refuses every other profile, writing nothing", async () => {
    for (const text of [
      config("{ id: codex, command: codex-acp }"),
      config(CODEX, "{ provider: git-worktree, repo: . }"),
      config("{ id: codex, command: /opt/codex/bin/codex, driver: codex-app-server, permissions: { default: allow } }"),
    ]) {
      await writeFile(file(), text);
      await expect(workspaceProfileCheck(dir, undefined, "linux")(request)).rejects.toMatchObject({
        code: "CONFIG_INVALID",
        details: { reason: "profile-unsupported" },
      });
      expect(await readFile(file(), "utf8")).toBe(text);
    }
    await writeFile(file(), config(CODEX));
    await expect(workspaceProfileCheck(dir, undefined, "darwin")(request)).rejects.toThrow(/not Linux/);
    await expect(workspaceProfileCheck(dir, undefined, "linux")({ ...request, workflowId: "missing" })).rejects.toThrow(
      /workflow is not configured/,
    );
  });
});

describe("orrery triggers enroll --update", () => {
  it("re-verifies the profile, takes the new digest, and lifts a profile suspension", async () => {
    await writeFile(file(), config(CODEX));
    const check = workspaceProfileCheck(dir, undefined, "linux");
    const deps = {
      directory: async () => ({
        repository: async (fullName: string) => ({ id: 7001, fullName }),
        user: async (login: string) => ({ id: 5001, login }),
        tokenAccount: async () => ({ id: 6001, login: "bot" }),
        label: async (_repo: number, name: string) => ({ id: 1, name }),
      }),
      checkProfile: () => check,
    };
    const ctx = (positionals: string[], flags: Record<string, unknown>) => ({
      cwd: dir,
      flags: flags as never,
      positionals,
      out: () => {},
      err: () => {},
    });
    await triggersCommand(
      ctx(["enroll", "github", "acme/widgets"], {
        reviewer: ["reviewer-a"],
        "source-secret": "gh-read",
        "publish-secret": "gh-write",
        agent: ["codex"],
        verify: ['["pnpm","test"]'],
      }),
      deps,
    );
    const store = FileFeedbackBindingStore.forConfigDir(dir);
    const [enrolled] = await store.list();
    // The baseline completes, then the profile changes and the binding is suspended.
    await store.update(enrolled!.bindingId, enrolled!.revision, (b) => ({
      ...b,
      state: "suspended",
      reason: "profile-changed",
      profileDigest: `sha256:${"0".repeat(64)}`,
      baseline: { maxPrNumber: 1, completedAt: "2026-12-10T12:00:00Z" },
    }));
    expect(await triggersCommand(ctx(["enroll", enrolled!.bindingId], { update: true }), deps)).toBe(0);
    const updated = (await store.get(enrolled!.bindingId))!;
    expect(updated).toMatchObject({
      state: "enabled",
      profileDigest: enrolled!.profileDigest,
      revision: enrolled!.revision + 2,
    });
    expect(updated.reason).toBeUndefined();
  });
});
