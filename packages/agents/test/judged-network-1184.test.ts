/**
 * The `networkHosts` judge class (#1184 on the Codex route, #1150 on the Claude SDK route): network access an agent
 * asks for, judged from the host and protocol only, allowed once by a judged rule with `network`.
 *
 * Deterministic fakes only: no network, key, model or paid call.
 */
import { mkdtemp, realpath, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type * as acp from "@agentclientprotocol/sdk";
import { AgentSpecSchema, OrreryConfigSchema, PermissionPolicyFileSchema, type PermissionPolicy } from "@orrery/core";
import {
  explainPermission,
  judgedLane,
  loadEffectivePermissionPolicy,
  type PermissionEvalContext,
} from "@orrery/agents";
import {
  createPlainRuleJudge,
  PLAIN_RULE_VERDICT_SCHEMA,
  type JudgePermission,
  type PlainRuleJudgeInput,
  type PlainRuleJudgeOutcome,
} from "../src/review-judge/plain-rule.js";
import { plainRuleSystemPrompt } from "../src/review-judge/plain-rule-providers.js";
import { judgedNetworkLane, type JudgedNetworkCall } from "../src/judged-lane.js";

const signal = () => new AbortController().signal;
const redact = (text: string) => text.replaceAll("s3cret", "[redacted]");

let ws: string;
let ctx: PermissionEvalContext;
beforeEach(async () => {
  ws = await realpath(await mkdtemp(join(tmpdir(), "orrery-network-")));
  ctx = { workspaceCwd: ws };
});
afterEach(async () => {
  await rm(ws, { recursive: true, force: true });
});

async function policyOf(rules: unknown[]): Promise<PermissionPolicy> {
  const agent = AgentSpecSchema.parse({ id: "a", command: "x", permissions: { default: "ask", rules } });
  return loadEffectivePermissionPolicy(agent, []);
}

function fakeJudge(answer?: Partial<PlainRuleJudgeOutcome>) {
  return vi.fn<JudgePermission>(async (input) => ({
    outcome: "allow",
    verdict: "covered",
    ruleId: input.rules[0]!.ruleId,
    ruleRevision: input.rules[0]!.ruleRevision,
    reasonCode: "matches-criterion",
    verdicts: [],
    judgeConfigRef: "judge-ref",
    ...answer,
  }));
}

const rule = (network: Record<string, unknown> = {}, match: Record<string, unknown> = {}) => ({
  match,
  network,
  judge: { criterion: "May fetch packages from the npm registry." },
});

/** A network access as a route maps it: kind `fetch`, a URL of protocol and host, no command. */
// A network access as an ACP ask: the lane takes the neutral call or an ACP ask (#1155).
const access = (host: string, protocol = "https"): JudgedNetworkCall & { request: acp.RequestPermissionRequest } => ({
  host,
  protocol,
  request: {
    sessionId: "s",
    options: [],
    toolCall: {
      toolCallId: "t",
      title: `Network access to ${host} (${protocol})`,
      kind: "fetch",
      rawInput: { url: `${protocol}://${host}` },
    },
  },
  ctx,
});

const laneFor = (judge: JudgePermission, policy: () => Promise<PermissionPolicy>, call: JudgedNetworkCall) =>
  judgedNetworkLane({ judge, reload: policy, explain: (p) => explainPermission(p, call.request, call.ctx), redact });

describe("the network judge class", () => {
  const input = (network: unknown, extra: Partial<PlainRuleJudgeInput["action"]> = {}): PlainRuleJudgeInput => ({
    rules: [{ ruleId: "config:0", ruleRevision: "r1", criterion: "npm registry" }],
    restrictions: { deny: false, ask: false },
    action: {
      kind: "fetch",
      title: "Network access",
      locations: [],
      inWorkspace: false,
      targetsVerified: true,
      network: network as { host: string; protocol: string },
      ...extra,
    },
  });
  const covering = () =>
    vi.fn(async (frame: string) => {
      const sent = JSON.parse(frame) as { requestId: string; rules: { id: string; revision: string }[] };
      return JSON.stringify({
        schema: PLAIN_RULE_VERDICT_SCHEMA,
        requestId: sent.requestId,
        verdicts: sent.rules.map((r) => ({
          ruleId: r.id,
          ruleRevision: r.revision,
          verdict: "covered",
          reasonCode: "matches-criterion",
        })),
      });
    });

  it("tells the judge only the host and protocol are known", () => {
    expect(plainRuleSystemPrompt("network")).toContain("orca-plain-rule-request/network/v1"); // rename-keep: the judge's wire format keeps its pre-rename name
    expect(plainRuleSystemPrompt("network")).toContain("not the path");
  });

  it("allows a bare host and protocol, and refuses anything shaped like more", async () => {
    const send = covering();
    const judge = createPlainRuleJudge({ transport: { version: "fixture/v1", send }, actionClass: "network" });
    expect((await judge(input({ host: "registry.npmjs.org", protocol: "https" }), signal())).outcome).toBe("allow");
    expect((await judge(input({ host: "[::1]", protocol: "http" }), signal())).outcome).toBe("allow");
    for (const bad of [
      input({ host: "registry.npmjs.org/evil", protocol: "https" }),
      input({ host: "user@registry.npmjs.org", protocol: "https" }),
      input({ host: "registry.npmjs.org", protocol: "HTTPS://" }),
      input({ host: "a b", protocol: "https" }),
      input({ host: "registry.npmjs.org", protocol: "https" }, { locations: ["x"] }),
      input({ host: "registry.npmjs.org", protocol: "https" }, { command: "curl x" }),
      input({ host: "registry.npmjs.org", protocol: "https" }, { kind: "execute" }),
    ])
      expect(await judge(bad, signal())).toMatchObject({ outcome: "no-match", verdict: "outside-envelope" });
    expect((await judge(input({ host: 7, protocol: "https" }), signal())).verdict).toBe("malformed");
    expect(send).toHaveBeenCalledTimes(2);
  });
});

describe("the network lane", () => {
  it("allows the one access once by a rule with `network`, showing only host and protocol", async () => {
    const policy = await policyOf([rule()]);
    const call = access("registry.npmjs.org");
    const judge = fakeJudge();
    const out = await laneFor(judge, async () => policy, call)(policy, call, signal());
    expect(out).toMatchObject({ allowed: true, judged: { kind: "network", ruleId: "config:0", verdict: "covered" } });
    const sent = judge.mock.calls[0]![0].action;
    expect(sent).toEqual({
      kind: "fetch",
      title: "Network access to registry.npmjs.org (https)",
      locations: [],
      inWorkspace: false,
      targetsVerified: true,
      network: { host: "registry.npmjs.org", protocol: "https" },
    });
    // Once: the lane keeps nothing, so the next access to the same host is judged again.
    await laneFor(judge, async () => policy, call)(policy, call, signal());
    expect(judge).toHaveBeenCalledTimes(2);
  });

  it("asks about a host outside a rule's `hosts` list without contacting the judge", async () => {
    const policy = await policyOf([rule({ hosts: ["Registry.NPMJS.org"] })]);
    const judge = fakeJudge();
    const listed = access("registry.npmjs.org");
    expect((await laneFor(judge, async () => policy, listed)(policy, listed, signal())).allowed).toBe(true);
    const other = access("evil.example");
    expect(await laneFor(judge, async () => policy, other)(policy, other, signal())).toEqual({ allowed: false });
    expect(judge).toHaveBeenCalledTimes(1);
  });

  it("is closed by a typed deny or ask, and leaves a typed allow or deny alone", async () => {
    const call = access("registry.npmjs.org");
    const judge = fakeJudge();
    const asks = await policyOf([rule(), { match: { kind: "fetch" }, decision: "ask" }]);
    expect(await laneFor(judge, async () => asks, call)(asks, call, signal())).toMatchObject({
      allowed: false,
      judged: { kind: "network", verdict: "hard-boundary" },
    });
    const denies = await policyOf([rule(), { match: { titlePattern: "npmjs" }, decision: "deny" }]);
    expect((await laneFor(judge, async () => denies, call)(denies, call, signal())).allowed).toBe(false);
    const allows = await policyOf([{ match: { kind: "fetch" }, decision: "allow" }, rule()]);
    expect(await laneFor(judge, async () => allows, call)(allows, call, signal())).toEqual({ allowed: false });
    expect(judge).not.toHaveBeenCalled();
  });

  it("refuses a command-like or mis-kinded access, and a host holding a session secret", async () => {
    const policy = await policyOf([rule()]);
    const judge = fakeJudge();
    const commandLike = access("registry.npmjs.org");
    commandLike.request.toolCall.rawInput = { command: "curl https://registry.npmjs.org" };
    expect(await laneFor(judge, async () => policy, commandLike)(policy, commandLike, signal())).toMatchObject({
      allowed: false,
      judged: { verdict: "outside-envelope" },
    });
    const secret = access("s3cret.example");
    expect(await laneFor(judge, async () => policy, secret)(policy, secret, signal())).toMatchObject({
      allowed: false,
      judged: { verdict: "outside-envelope" },
    });
    expect(judge).not.toHaveBeenCalled();
  });

  it("does not allow on a verdict short of covered, a rule never sent, or a policy changed meanwhile", async () => {
    const policy = await policyOf([rule()]);
    const call = access("registry.npmjs.org");
    const unsure = fakeJudge({ outcome: "no-match", verdict: "unsure", reasonCode: "criterion-ambiguous" });
    expect(await laneFor(unsure, async () => policy, call)(policy, call, signal())).toMatchObject({
      allowed: false,
      judged: { verdict: "unsure" },
    });
    const stray = fakeJudge({ ruleId: "config:9" });
    expect((await laneFor(stray, async () => policy, call)(policy, call, signal())).judged?.verdict).toBe("malformed");
    const asksNow = await policyOf([rule(), { match: { kind: "fetch" }, decision: "ask" }]);
    expect((await laneFor(fakeJudge(), async () => asksNow, call)(policy, call, signal())).judged?.verdict).toBe(
      "changed-since",
    );
    const failing = fakeJudge();
    failing.mockRejectedValueOnce(new Error("down"));
    expect((await laneFor(failing, async () => policy, call)(policy, call, signal())).judged?.verdict).toBe(
      "unavailable",
    );
  });

  it("holds an allow at the handoff only while the whole first check still passes", async () => {
    const policy = await policyOf([rule()]);
    const call = access("registry.npmjs.org");
    const out = await laneFor(fakeJudge(), async () => policy, call)(policy, call, signal());
    expect(out.allowed && out.stillCovered(policy)).toBe(true);
    const asksNow = await policyOf([rule(), { match: { kind: "fetch" }, decision: "ask" }]);
    expect(out.allowed && out.stillCovered(asksNow)).toBe(false);
    expect(out.allowed && out.stillCovered(await policyOf([]))).toBe(false);
  });

  it("is the only lane that reads a network rule", async () => {
    const policy = await policyOf([rule()]);
    const judge = fakeJudge();
    const read: acp.RequestPermissionRequest = {
      sessionId: "s",
      toolCall: { toolCallId: "t", title: "Read README.md", kind: "read", locations: [], rawInput: {} },
      options: [],
    };
    const out = await judgedLane({ judge, reload: async () => policy, localHost: true, redact })(
      policy,
      read,
      ctx,
      signal(),
    );
    expect(out.decision).toBe("ask");
    expect(judge).not.toHaveBeenCalled();
  });
});

describe("where a network rule may be written", () => {
  it("narrows by `hosts` only: its match is empty or { kind: fetch }", async () => {
    await expect(policyOf([rule({}, { kind: "fetch" })])).resolves.toBeDefined();
    await expect(policyOf([rule({}, { kind: "read" })])).rejects.toThrow();
    await expect(policyOf([rule({}, { titlePattern: "npm" })])).rejects.toThrow();
    await expect(policyOf([rule({ hosts: ["https://registry.npmjs.org"] })])).rejects.toThrow();
    await expect(policyOf([{ ...rule(), mcp: { server: "s", tool: "t" } }])).rejects.toThrow();
  });

  it("gives a rule's host list its own revision", async () => {
    const a = await policyOf([rule()]);
    const b = await policyOf([rule({ hosts: ["registry.npmjs.org"] })]);
    expect(a.judged![0]!.ruleRevision).not.toBe(b.judged![0]!.ruleRevision);
    expect(b.judged![0]!.network).toEqual({ hosts: ["registry.npmjs.org"] });
  });

  it("is refused in the sidecar", () => {
    const doc = {
      version: 4,
      agents: { a: { rules: [{ match: { kind: "read" }, network: {}, judge: { criterion: "c" } }] } },
    };
    expect(PermissionPolicyFileSchema.safeParse(doc).success).toBe(false);
  });

  it("is switched on by `networkHosts` only, off unless written", () => {
    const on = OrreryConfigSchema.parse({
      review: { plainRules: { experimental: { kinds: { networkHosts: true } } } },
    });
    expect(on.review?.plainRules?.experimental?.kinds).toEqual({ networkHosts: true });
    expect(OrreryConfigSchema.parse({}).review).toBeUndefined();
  });
});
