/**
 * #701: a plain-language rule judge on one of the person's own agents. What its config may say, what a
 * grant for it covers, and what its answer may do. The agent is a fake here; `ask-agent.test.ts` covers
 * the real sessions.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AgentSpecSchema, setProcessOptIns } from "@orrery/core";
import {
  plainRuleDisclosureQuery,
  preparePlainRuleJudge,
  type PlainRuleAgentService,
  type PlainRuleAgentSetup,
  type PlainRuleDisclosureQuery,
} from "../src/review-judge/index.js";
import type { PlainRuleActionClass, PlainRuleJudgeInput } from "../src/review-judge/plain-rule.js";
import type { AskedSession } from "../src/ask-agent/index.js";
import { judgedLane, judgedNetworkLane } from "../src/judged-lane.js";

const claude = AgentSpecSchema.parse({ id: "claude", driver: "claude-agent-sdk", command: "" });
const codex = AgentSpecSchema.parse({ id: "codex", driver: "codex-app-server", command: "codex" });
const other = AgentSpecSchema.parse({ id: "other", command: "agent", args: ["--acp"], env: { REGION: "a" } });
const agents = [claude, codex, other];
const onClaude = { provider: { kind: "claude-agent-sdk", agent: "claude", model: "claude-haiku-5-5" } };
const onCodex = { provider: { kind: "codex-app-server", agent: "codex", model: "gpt-6-luna" } };
const onAcp = { provider: { kind: "acp", agent: "other", billing: "unverified" } };
const signal = new AbortController().signal;

beforeEach(() => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "");
  setProcessOptIns({ "claude-agent-sdk": true, "codex-app-server": true });
});
afterEach(() => {
  setProcessOptIns({});
  vi.unstubAllEnvs();
});

const read: PlainRuleJudgeInput = {
  rules: [{ ruleId: "config:0", ruleRevision: "r1", criterion: "Reading docs." }],
  restrictions: { deny: false, ask: false },
  action: { kind: "read", title: "Read a.md", locations: ["a.md"], inWorkspace: true, targetsVerified: true },
};
const network: PlainRuleJudgeInput = {
  ...read,
  action: {
    kind: "fetch",
    title: "Network access to example.com (https)",
    locations: [],
    inWorkspace: false,
    targetsVerified: true,
    network: { host: "example.com", protocol: "https" },
  },
};
const covered = (frame: string) => {
  const { requestId, rules } = JSON.parse(frame) as { requestId: string; rules: { id: string; revision: string }[] };
  return JSON.stringify({
    schema: "orca-plain-rule-verdict/v1", // rename-keep: judge wire format
    requestId,
    verdicts: rules.map((r) => ({
      ruleId: r.id,
      ruleRevision: r.revision,
      verdict: "covered",
      reasonCode: "matches-criterion",
    })),
  });
};

/** Prepares a judge with a grant for `granted` (the config itself by default) and a fake agent. */
async function prepare(
  config: unknown,
  over: {
    actionClass?: PlainRuleActionClass;
    grant?: PlainRuleDisclosureQuery | null;
    /** The session the question goes to. */
    session?: Partial<AskedSession>;
    reserve?: () => Promise<boolean>;
    /** Runs while the agent is starting, between the awaited check and the send. */
    whileStarting?: () => void;
    answer?: (frame: string) => string;
  } = {},
) {
  const actionClass = over.actionClass ?? "read";
  const grant = over.grant === undefined ? plainRuleDisclosureQuery(config, actionClass, agents) : over.grant;
  const state = { revoked: false };
  const now = () => (state.revoked ? null : { revision: "1", expiresAt: "2999-01-01T00:00:00Z" });
  const sent: string[] = [];
  const warmed: PlainRuleAgentSetup[] = [];
  const service: PlainRuleAgentService = {
    warm: (setup) => void warmed.push(setup),
    ask: async (_setup, text, { beforeSend }) => {
      over.whileStarting?.();
      beforeSend({ ownTools: "none", account: "plan", ...over.session });
      sent.push(text);
      return (over.answer ?? covered)(text);
    },
  };
  const budgetKeys: string[] = [];
  const prepared = await preparePlainRuleJudge(
    config,
    {
      credentials: {
        describe: () => Promise.reject(new Error("no key is looked up")),
        withCredential: () => Promise.reject(new Error("no key is leased")),
      },
      disclosure: {
        find: async (q) =>
          grant && JSON.stringify(q) === JSON.stringify(grant) ? { ...q, grantRef: "g", ...now()! } : null,
        current: async () => now(),
        currentNow: now,
      },
      budget: {
        durable: true,
        reserve: async (key) => {
          budgetKeys.push(key);
          return (await over.reserve?.()) ?? true;
        },
      },
      agents: { specs: agents, service },
    },
    signal,
    actionClass,
  );
  return { prepared, sent, warmed, budgetKeys, revoke: () => (state.revoked = true) };
}

const judgeOf = (p: Awaited<ReturnType<typeof prepare>>["prepared"]) => {
  if (p.status !== "prepared") throw new Error(p.reason);
  return p.judge;
};

describe("a judge on the person's own agent: config", () => {
  it("names a configured agent by its driver, and a model", () => {
    for (const [config, destination] of [
      [onClaude, "agent:claude-agent-sdk:claude"],
      [onCodex, "agent:codex-app-server:codex"],
      [onAcp, "agent:acp:other"],
    ] as const)
      expect(plainRuleDisclosureQuery(config, "read", agents)).toMatchObject({ purpose: "review-judge", destination });
  });

  it.each([
    ["an agent the config does not have", { provider: { ...onClaude.provider, agent: "nobody" } }],
    ["another agent's driver", { provider: { ...onClaude.provider, agent: "codex" } }],
    ["no model where the agent has a choice", { provider: { kind: "claude-agent-sdk", agent: "claude" } }],
    ["an ACP agent whose billing the person has not accepted", { provider: { kind: "acp", agent: "other" } }],
    ["unverified billing where Orrery can tell", { provider: { ...onClaude.provider, billing: "unverified" } }],
    ["an address", { ...onClaude, destination: "https://api.anthropic.com/v1/messages" }],
    ["a key", { ...onClaude, credential: "judge-key" }],
    ["an unknown setting", { provider: { ...onClaude.provider, tools: true } }],
    ["a bad limit", { ...onClaude, limits: { timeoutMs: 0 } }],
  ])("refuses %s", (_what, config) => {
    expect(plainRuleDisclosureQuery(config, "read", agents)).toBeUndefined();
  });

  it("refuses an agent on another machine", () => {
    const away = AgentSpecSchema.parse({ id: "other", command: "agent", hostId: "box" });
    expect(plainRuleDisclosureQuery(onAcp, "read", [away])).toBeUndefined();
  });

  it("needs a new grant when the model, the effort or how the agent starts changes, not for a limit", () => {
    const version = (config: unknown, specs = agents) =>
      plainRuleDisclosureQuery(config, "read", specs)!.providerVersion;
    const base = version(onAcp);
    const changed = [
      version({ provider: { ...onAcp.provider, model: "small" } }),
      version({ provider: { ...onAcp.provider, effort: "low" } }),
      version(onAcp, [{ ...other, command: "another" }]),
      version(onAcp, [{ ...other, args: [] }]),
      version(onAcp, [{ ...other, env: { REGION: "b" } }]),
    ];
    expect(new Set([base, ...changed]).size).toBe(6);
    expect(version({ ...onAcp, limits: { maxCallsPerDay: 5 } })).toBe(base);
    expect(version(onAcp, [{ ...other, name: "Other" }])).toBe(base);
  });
});

describe("a judge on the person's own agent: preparation", () => {
  it.each([
    [onClaude, "claude-agent-sdk"],
    [onCodex, "codex-app-server"],
  ])("needs the route's experimental feature", async (config, feature) => {
    setProcessOptIns({ "claude-agent-sdk": true, "codex-app-server": true, [feature]: false });
    const { prepared, warmed } = await prepare(config);
    expect(prepared).toEqual({ status: "unavailable", reason: "agent-route-off" });
    expect(warmed).toEqual([]);
  });

  it("needs a grant for this agent, and starts nothing without it", async () => {
    const { prepared, warmed } = await prepare(onClaude, { grant: null });
    expect(prepared).toEqual({ status: "unavailable", reason: "disclosure-grant-missing" });
    expect(warmed).toEqual([]);
    const elsewhere = plainRuleDisclosureQuery(onAcp, "read", agents)!;
    expect((await prepare(onClaude, { grant: elsewhere })).prepared).toMatchObject({
      reason: "disclosure-grant-missing",
    });
  });

  it("looks up no key, and starts the agent ahead of the first question", async () => {
    const { prepared, warmed, sent } = await prepare(onClaude);
    expect(prepared).toMatchObject({ status: "prepared", durableBudget: true });
    expect(warmed).toMatchObject([{ model: "claude-haiku-5-5", account: "plan", spec: { id: "claude" } }]);
    expect(sent).toEqual([]);
  });
});

describe("a judge on the person's own agent: answers", () => {
  it("lets Claude allow a read", async () => {
    const { prepared } = await prepare(onClaude);
    expect(await judgeOf(prepared)(read, signal)).toMatchObject({ outcome: "allow", verdict: "covered" });
  });

  it("sends Claude nothing when the session it would go to has tools after all", async () => {
    const { prepared, sent } = await prepare(onClaude, { session: { ownTools: "present" } });
    expect(await judgeOf(prepared)(read, signal)).toMatchObject({ outcome: "no-match", verdict: "unavailable" });
    expect(sent).toEqual([]);
  });

  it.each([
    [onClaude, "api-key"],
    [onClaude, "unknown"],
    [onCodex, "api-key"],
    [onCodex, "unknown"],
  ] as const)("sends nothing to a Claude or Codex session that is not on a plan", async (config, account) => {
    const { prepared, sent } = await prepare(config, { session: { account } });
    expect(await judgeOf(prepared)(read, signal)).toMatchObject({ outcome: "no-match", verdict: "unavailable" });
    expect(sent).toEqual([]);
  });

  it.each([
    ["Codex", onCodex],
    ["an ACP agent", onAcp],
  ])("never lets %s allow, whatever it reports", async (_name, config) => {
    for (const ownTools of ["none", "present"] as const) {
      const account = config === onAcp ? "unknown" : "plan";
      const { prepared } = await prepare(config, { session: { ownTools, account } });
      expect(await judgeOf(prepared)(read, signal)).toMatchObject({
        outcome: "advise",
        verdict: "covered",
        ruleId: "config:0",
      });
    }
  });

  it("lets Claude only advise on anything but a read", async () => {
    const { prepared } = await prepare(onClaude, { actionClass: "network" });
    expect(await judgeOf(prepared)(network, signal)).toMatchObject({ outcome: "advise", verdict: "covered" });
  });

  it("takes only the bare JSON answer", async () => {
    const { prepared } = await prepare(onClaude, { answer: (f) => "```json\n" + covered(f) + "\n```" });
    expect(await judgeOf(prepared)(read, signal)).toMatchObject({ outcome: "no-match", verdict: "unavailable" });
  });

  it("asks nothing once the daily budget is spent, which every setup of one agent shares", async () => {
    const spent = await prepare(onClaude, { reserve: async () => false });
    expect(await judgeOf(spent.prepared)(read, signal)).toMatchObject({ outcome: "no-match", verdict: "unavailable" });
    expect(spent.sent).toEqual([]);
    const sonnet = await prepare({ provider: { ...onClaude.provider, model: "claude-sonnet-5-6" } });
    await judgeOf(sonnet.prepared)(read, signal);
    expect(sonnet.budgetKeys).toEqual(spent.budgetKeys);
  });

  it("sends nothing when the grant is revoked or the feature turned off while the agent starts", async () => {
    let revoke = () => {};
    const revoked = await prepare(onClaude, { whileStarting: () => revoke() });
    revoke = revoked.revoke;
    expect(await judgeOf(revoked.prepared)(read, signal)).toMatchObject({ verdict: "unavailable" });
    expect(revoked.sent).toEqual([]);
    const off = await prepare(onClaude, { whileStarting: () => setProcessOptIns({}) });
    expect(await judgeOf(off.prepared)(read, signal)).toMatchObject({ verdict: "unavailable" });
    expect(off.sent).toEqual([]);
  });
});

describe("the judged lanes with a judge that only advises", () => {
  const rule = { ruleId: "config:0", ruleRevision: "r1", criterion: "Fine.", match: {} };
  const judged = { kind: "read" as const };

  it("asks the person about a covered read, and marks the verdict as advice", async () => {
    const { mkdtemp, realpath, rm, writeFile } = await import("node:fs/promises");
    const { tmpdir } = await import("node:os");
    const { join } = await import("node:path");
    const cwd = await realpath(await mkdtemp(join(tmpdir(), "judge-agent-")));
    try {
      await writeFile(join(cwd, "a.md"), "x");
      const policy = { rules: [], default: "ask" as const, judged: [{ ...rule, match: judged }] };
      const { prepared } = await prepare(onAcp);
      const lane = judgedLane({
        judge: judgeOf(prepared),
        reload: async () => policy,
        localHost: true,
        redact: (t) => t,
      });
      const call = { kind: "read", title: "Read", locations: [join(cwd, "a.md")] };
      expect(
        await lane(
          policy as never,
          call as never,
          { workspaceCwd: cwd, protectedPaths: { readOnly: [], noAccess: [] } },
          signal,
        ),
      ).toMatchObject({
        decision: "ask",
        judged: { verdict: "covered", advisory: true, ruleId: "config:0" },
      });
    } finally {
      await rm(cwd, { recursive: true, force: true });
    }
  });

  it("does not allow a covered network access", async () => {
    const policy = { rules: [], default: "ask" as const, judged: [{ ...rule, match: { kind: "fetch" }, network: {} }] };
    const { prepared } = await prepare(onClaude, { actionClass: "network" });
    const lane = judgedNetworkLane({
      judge: judgeOf(prepared),
      reload: async () => policy as never,
      explain: () => ({ decision: "ask", basis: "default" }),
      redact: (t) => t,
    });
    const request = { kind: "fetch", title: "example.com", locations: [] } as never;
    expect(
      await lane(policy as never, { host: "example.com", protocol: "https", request, ctx: undefined }, signal),
    ).toMatchObject({
      allowed: false,
      judged: { kind: "network", verdict: "covered", advisory: true },
    });
  });
});
