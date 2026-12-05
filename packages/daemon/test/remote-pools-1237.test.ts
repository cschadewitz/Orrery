/**
 * Delegation pools in the config (#1237, experimental flag `tailnet-hosts`): `pools[]` names
 * groups of `remotes[]`, and a `type: orrery-daemon` agent targets one with `pool:` instead of
 * `profile:`. The engine picks a member at session open (`session-slots.test.ts`); here, the
 * configuration, the delegating factory's refusal of a spec with no chosen member, and the
 * receipt lookup that sends a retried delegation back to its member.
 */
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { AgentSpecSchema, OrreryConfigSchema } from "@orrery/core";
import type { AgentHost } from "@orrery/agents";
import { DelegationReceipts, delegatingSessionFactory, delegationKey, receiptMember } from "../src/index.js";

const dirs: string[] = [];
afterEach(async () => {
  for (const d of dirs.splice(0)) await rm(d, { recursive: true, force: true });
});
const tempDir = async () => {
  const dir = await mkdtemp(join(tmpdir(), "orrery-1237-"));
  dirs.push(dir);
  return dir;
};

const remote = (id: string) => ({ id, destination: `orrery@${id}` });
const poolAgent = { id: "worker", type: "orrery-daemon", pool: "builders", workflow: "build" };

function issues(raw: unknown): string[] {
  const parsed = OrreryConfigSchema.safeParse(raw);
  return parsed.success ? [] : parsed.error.issues.map((i) => `${i.path.join(".")}: ${i.message}`);
}

describe("pools in the config (#1237)", () => {
  it("accepts a pool of enrolled remotes and an agent that targets it", () => {
    const config = OrreryConfigSchema.parse({
      remotes: [remote("box-a"), remote("box-b")],
      pools: [{ id: "builders", name: "Build boxes", remotes: ["box-a", "box-b"] }],
      agents: [poolAgent],
    });
    expect(config.pools).toEqual([{ id: "builders", name: "Build boxes", remotes: ["box-a", "box-b"] }]);
    expect(config.agents[0]).toMatchObject({ pool: "builders" });
    expect(config.agents[0]!.profile).toBeUndefined();
  });

  it("defaults to no pools", () => {
    expect(OrreryConfigSchema.parse({}).pools).toEqual([]);
  });

  it("refuses a member that is not a remote, a member listed twice and a duplicate pool id", () => {
    expect(
      issues({
        remotes: [remote("box-a")],
        pools: [
          { id: "builders", remotes: ["box-a", "box-z", "box-a"] },
          { id: "builders", remotes: ["box-a"] },
        ],
      }),
    ).toEqual([
      "pools.0.remotes.1: no remotes[] entry has id box-z",
      "pools.0.remotes.2: remote box-a is listed twice in pool builders",
      "pools.1.id: duplicate pool id builders",
    ]);
  });

  it("refuses an empty pool, unknown keys and an id that is not lowercase", () => {
    expect(issues({ remotes: [remote("box-a")], pools: [{ id: "builders", remotes: [] }] })).toHaveLength(1);
    expect(
      issues({ remotes: [remote("box-a")], pools: [{ id: "builders", remotes: ["box-a"], drain: true }] }),
    ).toHaveLength(1);
    expect(issues({ remotes: [remote("box-a")], pools: [{ id: "Builders", remotes: ["box-a"] }] })).toHaveLength(1);
  });

  it("takes draining members, each a member of the pool and listed once", () => {
    expect(
      OrreryConfigSchema.parse({
        remotes: [remote("box-a"), remote("box-b")],
        pools: [{ id: "builders", remotes: ["box-a", "box-b"], draining: ["box-a"] }],
      }).pools[0]!.draining,
    ).toEqual(["box-a"]);
    expect(
      issues({
        remotes: [remote("box-a"), remote("box-b")],
        pools: [{ id: "builders", remotes: ["box-a"], draining: ["box-b", "box-a", "box-a"] }],
      }),
    ).toEqual([
      "pools.0.draining.0: remote box-b is not a member of pool builders, so it cannot be draining there",
      "pools.0.draining.2: remote box-a is listed twice under draining in pool builders",
    ]);
    // Every member draining is valid config: such a pool's steps are refused at dispatch.
    expect(
      issues({ remotes: [remote("box-a")], pools: [{ id: "builders", remotes: ["box-a"], draining: ["box-a"] }] }),
    ).toEqual([]);
  });

  it("refuses an agent naming a pool that does not exist", () => {
    expect(issues({ remotes: [remote("box-a")], agents: [poolAgent] })).toEqual([
      "agents.0.pool: no pools[] entry has id builders",
    ]);
  });

  it("takes profile or pool on an orrery-daemon agent, never both and never neither", () => {
    expect(AgentSpecSchema.safeParse({ ...poolAgent, profile: "box-a" }).error?.issues).toMatchObject([
      { path: ["pool"], message: "an orrery-daemon agent delegates to one remote profile or one pool, not both" },
    ]);
    expect(
      AgentSpecSchema.safeParse({ id: "worker", type: "orrery-daemon", workflow: "build" }).error?.issues,
    ).toMatchObject([{ path: ["profile"] }]);
  });

  it("refuses a per-run session for a pool agent", () => {
    expect(AgentSpecSchema.safeParse({ ...poolAgent, sessionMode: "per-run" }).error?.issues).toMatchObject([
      { path: ["sessionMode"], message: expect.stringMatching(/opens a session per step/) },
    ]);
  });

  it("refuses pool on an ACP agent", () => {
    expect(AgentSpecSchema.safeParse({ id: "a", command: "agent", pool: "builders" }).error?.issues).toMatchObject([
      { path: ["pool"], message: "pool applies only to type: orrery-daemon" },
    ]);
  });
});

describe("dispatching to a pool (#1237)", () => {
  it("refuses a spec that still names its pool, before reading remotes or opening anything", async () => {
    const base = vi.fn();
    const remotes = vi.fn(() => []);
    const factory = delegatingSessionFactory(base, {
      remotes,
      configDir: await tempDir(),
      receiptsDir: await tempDir(),
    });
    await expect(
      factory({ host: {} as AgentHost, agent: AgentSpecSchema.parse(poolAgent), cwd: tmpdir() }),
    ).rejects.toMatchObject({
      code: "DELEGATION_REFUSED",
      details: { reason: "profile-invalid", profile: "builders" },
      message: expect.stringMatching(/no chosen member\. Nothing was sent/),
    });
    expect(remotes).not.toHaveBeenCalled();
    expect(base).not.toHaveBeenCalled();
  });

  it("finds the member a delegation's receipt names, and none without a receipt", async () => {
    const dir = await tempDir();
    const lookup = receiptMember(dir);
    expect(lookup("run_1", "srun_1")).toBeUndefined();
    new DelegationReceipts(dir).write({
      profile: "box-b",
      binding: {
        workspaceId: "ws",
        principalId: "prn",
        credentialId: "cred",
        workflowId: "build",
        configGeneration: "gen",
        enrollment: "enr",
        target: "tgt",
      },
      parentRunId: "run_1",
      delegationId: "srun_1",
      generation: 0,
      key: delegationKey("run_1", "srun_1", 0),
      state: "reserved",
    });
    expect(lookup("run_1", "srun_1")).toBe("box-b");
    expect(lookup("run_1", "srun_2")).toBeUndefined();
  });
});
