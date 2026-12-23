/**
 * #701: the daemon's running judge agents (`judgeAgents`), and a judge on one of them prepared and
 * asked end to end, over ACP against a stand-in agent: no account, no model and no network.
 */
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { AgentAskFailed, type AgentAsker, type AgentAskerOptions } from "@orrery/agents/ask-agent";
import { plainRuleDisclosureQuery, type PlainRuleAgentSetup } from "@orrery/agents/review-judge";
import { AgentSpecSchema } from "@orrery/core";
import { CredentialStore } from "../src/auth/credentials.js";
import { OwnershipStore } from "../src/auth/ownership.js";
import { judgeAgents, type JudgeAgents } from "../src/judge-agents.js";
import type { QualifiedJudgeBudget } from "../src/judge-budget.js";
import { plainRuleJudgeSource } from "../src/plain-rule-judge.js";

const spec = AgentSpecSchema.parse({ id: "other", command: "agent" });
const setup = (system = "s"): PlainRuleAgentSetup => ({ spec, system, schema: {} });
const signal = new AbortController().signal;
const beforeSend = () => {};

const pools: JudgeAgents[] = [];
afterEach(async () => {
  vi.useRealTimers();
  await Promise.all(pools.splice(0).map((p) => p.close()));
});

/** A pool of fake agents that answer when told to. */
function pool(options: { idleMs?: number; perSetup?: number; total?: number; fail?: boolean } = {}) {
  const started: { system: string; closed: boolean; answer: () => void }[] = [];
  const open = async (o: AgentAskerOptions): Promise<AgentAsker> => {
    if (options.fail) throw new AgentAskFailed("not-signed-in", o.agent.id);
    const one = { system: o.system, closed: false, answer: () => {} };
    started.push(one);
    return {
      route: "acp",
      ownTools: "present",
      identity: { account: "unknown" },
      ready: async () => {},
      ask: () => new Promise((resolve) => (one.answer = () => resolve({ text: "yes", warm: true }))),
      close: async () => void (one.closed = true),
    };
  };
  const agents = judgeAgents({ ...options, open });
  pools.push(agents);
  return { agents, started };
}
const tick = () => new Promise((resolve) => setImmediate(resolve));
const code = (work: Promise<unknown>) =>
  work.then(
    () => "answered",
    (e: AgentAskFailed) => e.code,
  );

describe("the judge's running agents", () => {
  it("shares one agent, starts a second for a call that arrives meanwhile, and refuses past that", async () => {
    const { agents, started } = pool();
    agents.warm(setup());
    agents.warm(setup());
    const first = agents.ask(setup(), "1", { signal, beforeSend });
    await tick();
    expect(started).toHaveLength(1);
    const second = agents.ask(setup(), "2", { signal, beforeSend });
    await tick();
    expect(started).toHaveLength(2);
    expect(await code(agents.ask(setup(), "3", { signal, beforeSend }))).toBe("busy");
    started.forEach((s) => s.answer());
    expect(await Promise.all([first, second])).toEqual([
      { text: "yes", ownTools: "present" },
      { text: "yes", ownTools: "present" },
    ]);
    void agents.ask(setup(), "4", { signal, beforeSend }).catch(() => {});
    await tick();
    expect(started).toHaveLength(2);
  });

  it("makes room by stopping the agent longest idle, for a question but not for a guess", async () => {
    const { agents, started } = pool({ total: 2 });
    agents.warm(setup("a"));
    agents.warm(setup("b"));
    agents.warm(setup("c"));
    await tick();
    expect(started.map((s) => s.system)).toEqual(["a", "b"]);
    void agents.ask(setup("c"), "?", { signal, beforeSend }).catch(() => {});
    await tick();
    expect(started.map((s) => [s.system, s.closed])).toEqual([
      ["a", true],
      ["b", false],
      ["c", false],
    ]);
  });

  it("stops an agent nobody asks", async () => {
    vi.useFakeTimers();
    const { agents, started } = pool({ idleMs: 1_000 });
    agents.warm(setup());
    await vi.advanceTimersByTimeAsync(999);
    expect(started[0]!.closed).toBe(false);
    await vi.advanceTimersByTimeAsync(1);
    expect(started[0]!.closed).toBe(true);
  });

  it("fails the call when the agent does not start, and tries again at the next", async () => {
    const { agents } = pool({ fail: true });
    for (const n of ["1", "2"])
      expect(await code(agents.ask(setup(), n, { signal, beforeSend }))).toBe("not-signed-in");
  });

  it("refuses questions once closed", async () => {
    const { agents, started } = pool();
    agents.warm(setup());
    await tick();
    await agents.close();
    expect(started[0]!.closed).toBe(true);
    expect(await code(agents.ask(setup(), "?", { signal, beforeSend }))).toBe("cancelled");
  });
});

/** Answers every rule as covered; `ASK_LOG` gets each question. */
const STAND_IN = `
import { appendFileSync } from "node:fs";
import { createInterface } from "node:readline";
const out = (m) => process.stdout.write(JSON.stringify({ jsonrpc: "2.0", ...m }) + "\\n");
createInterface({ input: process.stdin }).on("line", (line) => {
  const m = JSON.parse(line);
  if (m.method === "initialize") return out({ id: m.id, result: { protocolVersion: 1, agentCapabilities: {} } });
  if (m.method === "session/new") return out({ id: m.id, result: { sessionId: "s" } });
  if (m.method !== "session/prompt") return;
  const text = m.params.prompt[0].text;
  appendFileSync(process.env.ASK_LOG, JSON.stringify(text) + "\\n");
  const { requestId, rules } = JSON.parse(text.split("\\n").at(-1));
  const verdicts = rules.map((r) => ({ ruleId: r.id, ruleRevision: r.revision, verdict: "covered", reasonCode: "matches-criterion" }));
  const answer = JSON.stringify({ schema: "orca-plain-rule-verdict/v1", requestId, verdicts }); // rename-keep: judge wire format
  const update = { sessionUpdate: "agent_message_chunk", content: { type: "text", text: answer } };
  out({ method: "session/update", params: { sessionId: "s", update } });
  out({ id: m.id, result: { stopReason: "end_turn" } });
});
`;

describe("a judge on an ACP agent, end to end", () => {
  it("is prepared under the owner's grant, asks the agent, and only advises", async () => {
    const dir = await mkdtemp(join(tmpdir(), "judge-agents-"));
    try {
      await writeFile(join(dir, "agent.mjs"), STAND_IN);
      const log = join(dir, "log");
      await writeFile(log, "");
      const agent = AgentSpecSchema.parse({
        id: "other",
        command: process.execPath,
        args: [join(dir, "agent.mjs")],
        env: { ASK_LOG: log },
      });
      const judge = { provider: { kind: "acp", agent: "other" }, limits: { timeoutMs: 20_000 } };
      const config = { review: { plainRules: { enabled: true, judge } }, agents: [agent] };
      const credentials = new CredentialStore();
      const ownership = new OwnershipStore();
      ownership.record("run-1", "casey");
      const issued = await credentials.issue({
        principal: "casey",
        preset: "owner",
        disclosures: [plainRuleDisclosureQuery(judge, "read", [agent])!],
      });
      const agents = judgeAgents();
      pools.push(agents);
      const source = plainRuleJudgeSource({
        config: () => config,
        agents,
        budget: async () =>
          ({
            status: "durable",
            budget: { durable: true, reserve: async () => true },
          }) as unknown as QualifiedJudgeBudget,
        resolver: {
          run: async () => ({ workflowId: "w" }),
          inputRun: async () => undefined,
          artifactRun: async () => undefined,
          claimRun: async () => undefined,
          workflowExists: () => true,
        },
        ownership,
        credentials,
      });
      const host = { id: "local", spec: { id: "local", type: "local" as const } };
      const session = { runId: "run-1", agentId: "a", host, secrets: {}, pinned: { review: config.review } };
      const prepared = await source.prepare(session, signal);
      if (prepared.status !== "prepared") throw new Error(prepared.reason);
      const ask = () =>
        prepared.judge(
          {
            rules: [{ ruleId: "config:0", ruleRevision: "r1", criterion: "Reading docs." }],
            restrictions: { deny: false, ask: false },
            action: { kind: "read", title: "Read a.md", locations: ["a.md"], inWorkspace: true, targetsVerified: true },
          },
          signal,
        );
      expect(await ask()).toMatchObject({ outcome: "advise", verdict: "covered", ruleId: "config:0" });
      const asked = async () => (await readFile(log, "utf8")).split("\n").filter(Boolean).length;
      expect(await asked()).toBe(1);
      // Revoked: the agent is still running, and is asked nothing.
      await credentials.revoke(issued.credential.id);
      expect(await ask()).toMatchObject({ outcome: "no-match", verdict: "unavailable" });
      expect(await asked()).toBe(1);
    } finally {
      await Promise.all(pools.splice(0).map((p) => p.close()));
      await rm(dir, { recursive: true, force: true });
    }
  });
});
