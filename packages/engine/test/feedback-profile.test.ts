// The feedback execution profile (#449; incubating `feedback-triggers`, #1852): one accepted
// class, every other one refused with its problem named, and a digest that moves exactly when
// something that decides what a run may do moves.
import { describe, expect, it } from "vitest";
import {
  AgentSpecSchema,
  DEFAULT_PERMISSION_POLICY,
  WorkspaceProviderConfigSchema,
  type AgentSpec,
  type PermissionPolicy,
} from "@orrery/core";
import { codexCommandLine } from "@orrery/agents";
import {
  checkFeedbackProfile,
  feedbackCommandAllowRule,
  feedbackProfileCurrent,
  type FeedbackProfileInput,
} from "../src/triggers/profile.js";

const verify = [
  ["pnpm", "test"],
  ["pnpm", "run", "lint", "--", "--max-warnings=0"],
];
const prepare = ["pnpm", "install", "--offline", "--frozen-lockfile"];
const own = [prepare, ...verify].map(feedbackCommandAllowRule);

const agent: AgentSpec = AgentSpecSchema.parse({
  id: "codex",
  command: "/opt/codex/bin/codex",
  driver: "codex-app-server",
});
const policy: PermissionPolicy = { default: "ask", rules: [...own, ...DEFAULT_PERMISSION_POLICY.rules] };
const input: FeedbackProfileInput = {
  platform: "linux",
  workspace: WorkspaceProviderConfigSchema.parse({ provider: "git-worktree", repo: "/srv/repo", isolateRoots: true }),
  agentId: "codex",
  agent,
  workflow: { id: "address-feedback", revision: `sha256:${"a".repeat(64)}` },
  policy,
  prepare,
  verify,
};

const check = (patch: Partial<FeedbackProfileInput>) => checkFeedbackProfile({ ...input, ...patch });
const problems = (patch: Partial<FeedbackProfileInput>) => {
  const result = check(patch);
  return result.ok ? [] : result.problems;
};
const withAgent = (patch: Record<string, unknown>) =>
  problems({ agent: AgentSpecSchema.parse({ ...agent, ...patch }) });
const withRules = (...extra: PermissionPolicy["rules"]) =>
  problems({ policy: { ...policy, rules: [...policy.rules, ...extra] } });

describe("checkFeedbackProfile", () => {
  it("accepts the one profile class and digests it", () => {
    const result = check({});
    expect(result).toMatchObject({ ok: true, profileDigest: expect.stringMatching(/^sha256:[0-9a-f]{64}$/) });
    expect(check({})).toEqual(result);
  });

  it("refuses anything but a local Linux git-worktree workspace with isolated roots", () => {
    expect(problems({ platform: "darwin" })).toEqual(["the daemon runs on darwin, not Linux"]);
    expect(problems({ workspace: WorkspaceProviderConfigSchema.parse({ provider: "local" }) })).toEqual([
      "workspace.provider is local, not git-worktree",
    ]);
    expect(problems({ workspace: { ...input.workspace, isolateRoots: false } as typeof input.workspace })).toEqual([
      "workspace.isolateRoots is not true",
    ]);
    expect(problems({ workspace: { ...input.workspace, hostId: "build-box" } })).toEqual([
      "the workspace is on host build-box, not Orrery's own",
    ]);
    expect(problems({ workflow: undefined })).toEqual(["the workflow is not configured"]);
  });

  it("refuses an agent that is not codex-app-server on this host with nothing extra", () => {
    expect(problems({ agent: undefined })).toEqual(["no configured agent has id codex"]);
    expect(withAgent({ driver: "acp" })).toEqual(["agent codex is not on driver: codex-app-server"]);
    expect(withAgent({ hostId: "build-box" })).toEqual(["agent codex runs on host build-box, not Orrery's own"]);
    expect(withAgent({ mcpServers: [{ name: "fs", command: "mcp-fs" }] })).toEqual(["agent codex has MCP servers"]);
    expect(withAgent({ env: { A: "1", TOKEN: { secret: "gh" } } })).toEqual(["agent codex reads secrets into TOKEN"]);
    expect(withAgent({ codexExecGate: "experimental" })).toContain("agent codex is on the exec gate route");
  });

  it("refuses every way a command other than the binding's own could be allowed", () => {
    expect(withRules({ match: { kind: "execute" }, decision: "allow" })).toEqual(["a permission rule allows execute"]);
    expect(withRules({ match: { titlePattern: "^pnpm" }, decision: "allow" })).toEqual([
      "a permission rule allows any kind of call titled ^pnpm",
    ]);
    expect(withRules({ match: { kind: "fetch" }, decision: "allow" })).toEqual(["a permission rule allows fetch"]);
    expect(withRules({ match: { kind: "other" }, decision: "allow" })).toEqual(["a permission rule allows other"]);
    expect(withRules({ match: { kind: "execute", command: "git push" }, decision: "deny" })).toEqual([
      "the agent has command-word rules, under which no allow rule lets a command step run",
    ]);
    expect(problems({ policy: { ...policy, default: "allow" } })).toEqual(["the permission policy allows by default"]);
    expect(problems({ policy: { ...policy, commandsRestricted: true } })).toEqual([
      "a permission file could not be read",
    ]);
    // Denials and asks are always fine.
    expect(withRules({ match: { kind: "execute" }, decision: "deny" })).toEqual([]);
  });

  it("refuses when a vector has no allow rule of its own", () => {
    const rules = policy.rules.filter((r) => r !== own[1]);
    expect(problems({ policy: { ...policy, rules } })).toEqual(["no config rule allows the command pnpm test"]);
  });

  it("moves the digest with what decides a run, and not with a literal environment value", () => {
    const base = check({});
    const digest = (patch: Partial<FeedbackProfileInput>) => {
      const result = check(patch);
      return result.ok ? result.profileDigest : "refused";
    };
    const moved = [
      digest({ workflow: { id: "address-feedback", revision: `sha256:${"b".repeat(64)}` } }),
      digest({ agent: AgentSpecSchema.parse({ ...agent, command: "/other/codex" }) }),
      digest({ workspace: { ...input.workspace, repo: "/srv/other" } as typeof input.workspace }),
      digest({ policy: { ...policy, rules: [...policy.rules, { match: { kind: "read" }, decision: "allow" }] } }),
      digest({ verify: verify.slice(0, 1), policy: { ...policy, rules: policy.rules.filter((r) => r !== own[2]) } }),
    ];
    for (const other of moved) expect(other).not.toBe(base.ok && base.profileDigest);
    expect(digest({ agent: AgentSpecSchema.parse({ ...agent, env: {} }) })).toBe(
      digest({ agent: AgentSpecSchema.parse({ ...agent, env: {} }) }),
    );
    const a = digest({ agent: AgentSpecSchema.parse({ ...agent, env: { MODE: "x" } }) });
    expect(digest({ agent: AgentSpecSchema.parse({ ...agent, env: { MODE: "y" } }) })).toBe(a);
  });
});

describe("feedbackCommandAllowRule", () => {
  it("matches exactly the title a command step gets, and nothing longer or shorter", () => {
    for (const argv of [...verify, prepare, ["sh", "-c", "echo 'a b' && exit 1"], ["a.b", "x*y", "(z)"]]) {
      const pattern = new RegExp(feedbackCommandAllowRule(argv).match.titlePattern!);
      const line = codexCommandLine(argv);
      expect(pattern.test(line)).toBe(true);
      expect(pattern.test(`${line} --extra`)).toBe(false);
      expect(pattern.test(`x${line}`)).toBe(false);
    }
    expect(new RegExp(feedbackCommandAllowRule(["a.b"]).match.titlePattern!).test("aXb")).toBe(false);
  });
});

describe("feedbackProfileCurrent", () => {
  it("admits the same digest and suspends on any other answer", () => {
    const now = check({});
    if (!now.ok) throw new Error("expected the profile");
    expect(feedbackProfileCurrent({ profileDigest: now.profileDigest }, now)).toEqual({ ok: true });
    expect(feedbackProfileCurrent({ profileDigest: `sha256:${"0".repeat(64)}` }, now)).toEqual({
      ok: false,
      reason: "profile-changed",
    });
    expect(feedbackProfileCurrent({ profileDigest: now.profileDigest }, check({ platform: "win32" }))).toEqual({
      ok: false,
      reason: "profile-changed",
    });
  });
});
