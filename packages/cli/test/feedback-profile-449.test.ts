// `orrery triggers enroll`'s profile check against a real config (#449; incubating
// `feedback-triggers`, #1852): it writes the vectors' allow rules once, keeping the YAML's
// comments, and only when the profile would be accepted with them.
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { parse as parseYaml } from "yaml";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { FileFeedbackBindingStore } from "@orrery/store";
import { addAgentRules, workspaceProfileCheck } from "../src/feedback-profile.js";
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
    "  gh-read: { host: local, provider: env, name: GH_READ }",
    "  gh-write: { host: local, provider: env, name: GH_WRITE }",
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
  vi.stubEnv("ORRERY_INCUBATING", "feedback-triggers");
});
afterEach(async () => {
  vi.unstubAllEnvs();
  await rm(dir, { recursive: true, force: true });
});

const request = {
  workflowId: "address-feedback",
  agentId: "codex",
  prepare: ["pnpm", "install", "--offline"],
  verify: [["pnpm", "test"]],
};

describe("workspaceProfileCheck", () => {
  it("writes one allow rule per vector, keeps the comments, and digests the profile", async () => {
    await writeFile(file(), config(CODEX));
    const { profileDigest } = await workspaceProfileCheck(dir, undefined, "linux")(request);
    expect(profileDigest).toMatch(/^sha256:/);
    const text = await readFile(file(), "utf8");
    expect(text).toContain("# the workflows this workspace runs");
    expect(text).toContain("# the agent feedback runs use");
    const rules = (parseYaml(text) as { agents: { permissions: { rules: unknown[] } }[] }).agents[0]!.permissions.rules;
    expect(rules).toEqual([
      { match: { kind: "execute", titlePattern: "^pnpm install --offline$" }, decision: "allow" },
      { match: { kind: "execute", titlePattern: "^pnpm test$" }, decision: "allow" },
    ]);
    // Again: nothing is added twice, and the digest is the same.
    expect(await workspaceProfileCheck(dir, undefined, "linux")(request)).toEqual({ profileDigest });
    expect(await readFile(file(), "utf8")).toBe(text);
  });

  it("writes nothing when the profile would be refused anyway", async () => {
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

  it("adds rules to a JSON config as well", () => {
    const json = JSON.stringify({
      agents: [{ id: "codex", permissions: { rules: [{ match: {}, decision: "deny" }] } }],
    });
    const rule = { match: { kind: "execute" as const, titlePattern: "^x$" }, decision: "allow" as const };
    expect(JSON.parse(addAgentRules("c.json", json, "codex", [rule])).agents[0].permissions.rules).toEqual([
      { match: {}, decision: "deny" },
      rule,
    ]);
    expect(() => addAgentRules("c.json", json, "other", [rule])).toThrow(/no agent other/);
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
    await store.update(enrolled!.bindingId, 1, (b) => ({
      ...b,
      state: "suspended",
      reason: "profile-changed",
      profileDigest: `sha256:${"0".repeat(64)}`,
      baseline: { maxPrNumber: 1, completedAt: "2026-12-10T12:00:00Z" },
    }));
    expect(await triggersCommand(ctx(["enroll", enrolled!.bindingId], { update: true }), deps)).toBe(0);
    const updated = (await store.get(enrolled!.bindingId))!;
    expect(updated).toMatchObject({ state: "enabled", profileDigest: enrolled!.profileDigest, revision: 3 });
    expect(updated.reason).toBeUndefined();
  });
});
