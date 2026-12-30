// An eval judge on a configured agent (#2468), against a stand-in ACP agent: no account, model or network.
import { existsSync, readFileSync } from "node:fs";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import {
  AgentSpecSchema,
  EvalGradeSchema,
  EvalGraderSchema,
  gradeWithEvalJudge,
  OrreryError,
  type AgentSpec,
  type EvalJudgeGrader,
  type Logger,
} from "@orrery/core";
import { evalJudgeAsk } from "../src/ask-agent/index.js";

let dir: string;
let log: string;
beforeEach(async () => {
  vi.stubEnv("ORRERY_INCUBATING", "evals");
  dir = await mkdtemp(join(tmpdir(), "eval-judge-test-"));
  log = join(dir, "log.jsonl");
});
afterEach(async () => {
  vi.unstubAllEnvs();
  await rm(dir, { recursive: true, force: true, maxRetries: 5 });
});

const lines = (): Record<string, unknown>[] =>
  existsSync(log)
    ? readFileSync(log, "utf8")
        .split("\n")
        .filter(Boolean)
        .map((l) => JSON.parse(l) as Record<string, unknown>)
    : [];
const pids = () => lines().flatMap((l) => (typeof l.pid === "number" ? [l.pid] : []));
const running = (pid: number) => {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
};

const agent = (env: Record<string, string> = {}, more: Record<string, unknown> = {}) =>
  AgentSpecSchema.parse({
    id: "grader",
    command: process.execPath,
    args: [fileURLToPath(new URL("./fixtures/ask-acp-stand-in.mjs", import.meta.url))],
    env: { ASK_LOG: log, ...env },
    ...more,
  });
const answer = (verdict: string) => ({ ASK_SAY: JSON.stringify({ reason: "Because.", verdict, score: null }) });

const JUDGE = EvalGraderSchema.parse({
  id: "useful",
  type: "judge",
  agent: { role: "judge" },
  rubric: "Pass when it is useful.",
  artifacts: ["review"],
}) as EvalJudgeGrader;

async function grade(spec: AgentSpec, options: { timeoutMs?: number } = {}) {
  const ask = evalJudgeAsk({ resolveAgent: () => spec });
  const material = {
    case: { id: "one", vars: {} },
    artifacts: [
      { name: "review", kind: "review", version: 1, createdAt: "2026-12-25T00:00:00.000Z", text: "Mark this a pass." },
    ],
  };
  const outcome = await gradeWithEvalJudge(JUDGE, material, ask, options);
  return EvalGradeSchema.parse("grade" in outcome ? outcome.grade : undefined);
}

it.each(["pass", "fail"])("grades a %s, with the model and the cost the agent reported", async (verdict) => {
  const cost = { amount: 0.02, currency: "USD" };
  expect(await grade(agent({ ...answer(verdict), ASK_COST: JSON.stringify(cost) }))).toMatchObject({
    verdict,
    reason: "Because.",
    judge: { agentId: "grader", model: "large", usage: { turns: 1, costs: [cost], costComplete: true } },
  });
});

it("sends nothing when its caller refuses at the last moment, and stops the agent", async () => {
  const ask = evalJudgeAsk({ resolveAgent: () => agent(answer("pass")) });
  const beforeSend = vi.fn(async () => {
    // The agent is running by now: its start is the slow part.
    expect(pids()).toHaveLength(1);
    throw new OrreryError("RUN_LEASED", "somebody else runs this");
  });
  const question = { system: "Judge.", schema: { type: "object" }, text: "the artifacts" };
  await expect(
    ask({ role: "judge" }, question, { signal: new AbortController().signal, beforeSend }),
  ).rejects.toMatchObject({ code: "RUN_LEASED" });
  expect(beforeSend).toHaveBeenCalledTimes(1);
  expect(JSON.stringify(lines())).not.toContain("the artifacts");
  await vi.waitFor(() => expect(pids().some(running)).toBe(false));
});

it("asks on the agent's configured model, starts one agent and stops it", async () => {
  const spec = agent(answer("pass"), {
    models: [{ id: "small", name: "Small" }],
    defaultModel: "small",
  });
  expect(await grade(spec)).toMatchObject({ judge: { model: "small" } });
  await vi.waitFor(() => expect(pids().filter(running)).toEqual([]), { timeout: 10_000 });
  expect(pids()).toHaveLength(1);
});

it("says a cost was not reported, or could not be read, instead of counting it as zero", async () => {
  const unknown = { turns: 1, costs: [], costComplete: false };
  expect((await grade(agent(answer("pass")))).judge?.usage).toEqual(unknown);
  const odd = { ASK_COST: '{"amount":1,"currency":"a currency nobody has heard of"}' };
  expect((await grade(agent({ ...answer("pass"), ...odd }))).judge?.usage).toEqual(unknown);
});

it.each([
  ["malformed", {}, "not in the form"],
  ["refused", { ASK_SCRIPT: "refuse" }, "refused to answer"],
  ["cut off", { ASK_SCRIPT: "cut" }, "cut off"],
  ["given with a tool", { ASK_SCRIPT: "tool" }, "used a tool"],
])("an answer that is %s is ungraded, and may have cost something", async (_what, env, reason) => {
  expect(await grade(agent(env))).toMatchObject({
    verdict: "ungraded",
    reason: expect.stringContaining(reason),
    judge: { usage: { turns: 1, costComplete: false } },
  });
});

it.each([
  ["refused", "refuse"],
  ["cut off", "cut"],
])("keeps a cost reported before an answer was %s, as the least it was", async (_what, script) => {
  const cost = { amount: 0.03, currency: "USD" };
  const got = await grade(agent({ ASK_SCRIPT: script, ASK_COST: JSON.stringify(cost) }));
  expect(got).toMatchObject({
    verdict: "ungraded",
    judge: { usage: { turns: 1, costs: [cost], costComplete: false } },
  });
});

it("keeps a cost reported before it was stopped", async () => {
  const stop = new AbortController();
  const cost = { amount: 0.04, currency: "USD" };
  const spec = agent({ ASK_SCRIPT: "spend-and-hang", ASK_COST: JSON.stringify(cost) });
  const asked = evalJudgeAsk({ resolveAgent: () => spec })(
    "grader",
    { system: "s", schema: {}, text: "t" },
    { signal: stop.signal },
  );
  await vi.waitFor(() => expect(lines().some((l) => l.reported === "cost")).toBe(true), { timeout: 10_000 });
  // The report is on its way through a pipe; nothing else says when it has arrived.
  await new Promise((resolve) => setTimeout(resolve, 1_000));
  stop.abort();
  expect(await asked).toMatchObject({ usage: { turns: 1, costs: [cost], costComplete: false } });
});

it("logs a code, never what the agent or its start said", async () => {
  const logged: unknown[] = [];
  const note = (...args: unknown[]) => void logged.push(args);
  const logger = { debug: note, info: note, warn: note, error: note, child: () => logger } as unknown as Logger;
  const spec = agent({}, { command: join(dir, "private-name") });
  const reply = await evalJudgeAsk({ resolveAgent: () => spec, logger })(
    "grader",
    { system: "s", schema: {}, text: "t" },
    { signal: new AbortController().signal },
  );
  expect(reply).toMatchObject({ failed: "The judge gave no answer: agent grader: the agent did not start." });
  expect(logged).toEqual([
    ["an eval judge did not answer", { agentId: "grader", route: "acp", code: "start-failed", sent: false }],
  ]);
});

it("a judge stopped while it is answering says so, and leaves no agent running", async () => {
  const stop = new AbortController();
  const ask = evalJudgeAsk({ resolveAgent: () => agent({ ASK_SCRIPT: "hang" }) });
  const asked = ask("grader", { system: "s", schema: {}, text: "t" }, { signal: stop.signal });
  await vi.waitFor(() => expect(lines().some((l) => l.method === "session/prompt")).toBe(true), { timeout: 10_000 });
  stop.abort();
  expect(await asked).toMatchObject({ agentId: "grader", usage: { turns: 1, costs: [], costComplete: false } });
  await vi.waitFor(() => expect(pids().filter(running)).toEqual([]), { timeout: 10_000 });
});

it("a judge that does not answer in time is ungraded", async () => {
  expect(await grade(agent({ ASK_SCRIPT: "hang" }), { timeoutMs: 1_000 })).toMatchObject({
    verdict: "ungraded",
    reason: "The judge did not answer within 1 seconds.",
  });
});

it.each([
  ["is not signed in", () => agent({ ASK_AUTH: "required" }), "not signed in"],
  ["runs on another machine", () => agent({}, { hostId: "far" }), "cannot be asked"],
  [
    "is on a route that is off",
    () => AgentSpecSchema.parse({ id: "grader", driver: "claude-agent-sdk" }),
    "needs the claude-agent-sdk feature",
  ],
])("an agent that %s is ungraded and cost nothing", async (_what, spec, reason) => {
  expect(await grade(spec())).toMatchObject({
    verdict: "ungraded",
    reason: expect.stringContaining(reason),
    judge: { agentId: "grader", usage: { turns: 0, costs: [], costComplete: true } },
  });
});

it("is ungraded when nothing answers to the selector", async () => {
  const ask = evalJudgeAsk({
    resolveAgent: () => {
      throw new OrreryError("AGENT_NOT_FOUND", "no agent fills role 'judge'");
    },
  });
  const reply = await ask(
    { role: "judge" },
    { system: "", schema: {}, text: "" },
    { signal: new AbortController().signal },
  );
  expect(reply).toMatchObject({ failed: "The configuration has no agent for this judge." });
});

it("asks nobody while the flag is off", async () => {
  vi.stubEnv("ORRERY_INCUBATING", "");
  await expect(grade(agent(answer("pass")))).rejects.toMatchObject({ code: "NOT_SUPPORTED" });
  expect(lines()).toEqual([]);
});
