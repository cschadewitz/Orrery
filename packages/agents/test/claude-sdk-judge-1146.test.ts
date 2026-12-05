/**
 * The plain-language rule judge on the Claude Agent SDK route (#1146, #1147): what it may say
 * about Claude's asks, and that it never answers one on its own where it only advises.
 *
 * `claude` is the stand-in (fixtures/claude-sdk-stand-in.mjs): its `call` script makes one tool
 * use the way Claude Code does (hook first, then its own ask) and reports the hook's decision and
 * the permission answer. No account and no model are involved; the judge is a fake.
 */
import { chmod, mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { realpathSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import type * as acp from "@agentclientprotocol/sdk";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { JudgedDecision, PermissionRule } from "@orrery/core";
import {
  openClaudeSdkSession,
  type AgentSession,
  type ClaudeSdkSessionOptions,
  type PermissionRuleRecord,
  type PromptOptions,
  type SessionUpdateEvent,
} from "../src/index.js";
import type { JudgePermission, PlainRuleJudgeOutcome } from "../src/review-judge/plain-rule.js";

const STAND_IN = fileURLToPath(new URL("./fixtures/claude-sdk-stand-in.mjs", import.meta.url));

let dir: string;
let ws: string;
let claude: string;
const sessions: AgentSession[] = [];
beforeEach(async () => {
  dir = realpathSync(await mkdtemp(join(tmpdir(), "orrery-claude-sdk-judge-")));
  ws = join(dir, "ws");
  await mkdir(join(ws, "docs"), { recursive: true });
  await writeFile(join(ws, "docs", "a.md"), "before\n");
  claude = join(dir, "claude");
  await writeFile(claude, `#!/bin/sh\ncd "${ws}"\nexec "${process.execPath}" "${STAND_IN}" "$@"\n`);
  await chmod(claude, 0o755);
});
afterEach(async () => {
  await Promise.all(sessions.splice(0).map((s) => s.close()));
  await rm(dir, { recursive: true, force: true });
});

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

type Seen = {
  asked: acp.RequestPermissionRequest[];
  advice: (JudgedDecision | undefined)[];
  decisions: { decision: string; rule?: PermissionRuleRecord | undefined }[];
};

async function open(rules: PermissionRule[], extra: Partial<ClaudeSdkSessionOptions>, answer = "reject") {
  const seen: Seen = { asked: [], advice: [], decisions: [] };
  const session = await openClaudeSdkSession({
    agent: { id: "claude-sdk", cancelGraceMs: 2_000, permissions: { default: "ask", rules } },
    hostId: "local",
    cwd: ws,
    preflight: { executable: claude, env: { PATH: process.env.PATH ?? "" } },
    startupTimeoutMs: 10_000,
    exitGraceMs: 2_000,
    // As the CLI binds them: the target check needs to know Orrery's own files.
    protectedPaths: { readOnly: [], noAccess: [join(dir, "orrery")] },
    askPermission: async (request, _invocation, judged) => {
      seen.asked.push(request);
      seen.advice.push(judged);
      return answer;
    },
    onPermission: (info) => seen.decisions.push({ decision: info.decision, rule: info.rule }),
    ...extra,
  });
  sessions.push(session);
  return { session, seen };
}

type CallResult = { ran: string; answer: { hook: string | null; behavior: string } | null };

async function call(
  session: AgentSession,
  c: { name: string; input: Record<string, unknown>; asks?: boolean; extra?: Record<string, unknown>; cwd?: string },
  turn?: PromptOptions["turn"],
) {
  const events: SessionUpdateEvent[] = [];
  const off = session.onUpdate((e) => events.push(e));
  try {
    await session.prompt(`call ${JSON.stringify(c)}`, turn ? { turn } : {});
  } finally {
    off();
  }
  const text = events
    .filter((e) => e.summary.kind === "agent_message_chunk")
    .map((e) => e.summary.text ?? "")
    .at(-1)!;
  return JSON.parse(text) as CallResult;
}

const EDIT_RULE = { match: { kind: "edit", pathPrefix: "docs" }, judge: { criterion: "Editing the docs." } };
const COMMAND_RULE = { match: { kind: "execute", command: "git *" }, judge: { criterion: "Read-only git." } };
const edit = () => ({
  name: "Edit",
  input: { file_path: join(ws, "docs", "a.md"), old_string: "before", new_string: "after" },
});
const bash = (command: string) => ({ name: "Bash", input: { command } });

describe("the judge's advice on Claude's asks (#1146)", () => {
  it("shows an edit judge's verdict with the ask, and the person still answers", async () => {
    const judge = fakeJudge();
    const { session, seen } = await open([EDIT_RULE as unknown as PermissionRule], {
      judgePermission: fakeJudge(),
      judgeKinds: { edit: judge },
    });
    const r = await call(session, edit());
    // The person declined: the judge's covered verdict decided nothing.
    expect(r.answer).toMatchObject({ hook: "ask", behavior: "deny" });
    expect(seen.asked).toHaveLength(1);
    expect(seen.advice).toEqual([
      expect.objectContaining({ kind: "edit", advisory: true, verdict: "covered", reasonCode: "matches-criterion" }),
    ]);
    // Orrery's own words and the verified workspace-relative path: never the agent's text.
    expect(judge.mock.calls[0]![0].action).toMatchObject({
      kind: "edit",
      title: "Write docs/a.md",
      locations: ["docs/a.md"],
    });
    expect(JSON.stringify(judge.mock.calls[0]![0])).not.toContain("after");
    expect(seen.decisions.map((d) => d.decision)).toEqual(["judged:advisory", "ask:reject_once"]);
    expect(seen.decisions[0]!.rule).toMatchObject({ judge: { kind: "edit", advisory: true, verdict: "covered" } });
  });

  it("shows a command judge's verdict with the ask; it never allows the command", async () => {
    const command = fakeJudge({ outcome: "advise" });
    const { session, seen } = await open([COMMAND_RULE as unknown as PermissionRule], {
      judgePermission: fakeJudge(),
      judgeKinds: { command },
    });
    const r = await call(session, bash("git status"));
    expect(r.answer).toMatchObject({ hook: "ask", behavior: "deny" });
    expect(seen.advice).toEqual([expect.objectContaining({ kind: "command", advisory: true, verdict: "covered" })]);
    expect(command.mock.calls[0]![0].action).toMatchObject({
      kind: "execute",
      title: "Run a command",
      command: "git status",
    });
  });

  it("asks nothing of a judge for a class that is off, or with no judge at all", async () => {
    const read = fakeJudge();
    const off = await open([EDIT_RULE as unknown as PermissionRule, COMMAND_RULE as unknown as PermissionRule], {
      judgePermission: read,
    });
    await call(off.session, edit());
    await call(off.session, bash("git status"));
    expect(read).not.toHaveBeenCalled();
    expect(off.seen.advice).toEqual([undefined, undefined]);

    const none = await open([EDIT_RULE as unknown as PermissionRule], { judgeKinds: { edit: fakeJudge() } });
    await call(none.session, edit());
    expect(none.seen.advice).toEqual([undefined]);
  });

  it("keeps the lane closed under a typed ask rule, and never sends a call that holds a session secret", async () => {
    const judge = fakeJudge();
    const restricted = await open(
      [EDIT_RULE as unknown as PermissionRule, { match: { kind: "edit", pathPrefix: "docs" }, decision: "ask" }],
      { judgePermission: fakeJudge(), judgeKinds: { edit: judge } },
    );
    await call(restricted.session, edit());
    expect(judge).not.toHaveBeenCalled();
    expect(restricted.seen.advice).toEqual([expect.objectContaining({ verdict: "hard-boundary" })]);

    const command = fakeJudge({ outcome: "advise" });
    const secret = await open([COMMAND_RULE as unknown as PermissionRule], {
      judgePermission: fakeJudge(),
      judgeKinds: { command },
      secretValues: ["hunter2-token"],
    });
    await call(secret.session, bash("git push https://hunter2-token@example.com"));
    expect(command).not.toHaveBeenCalled();
    expect(secret.seen.advice).toEqual([expect.objectContaining({ verdict: "outside-envelope" })]);
  });
});

const NETWORK_RULE = {
  match: { kind: "fetch" },
  network: { hosts: ["docs.example.com"] },
  judge: { criterion: "Reading public documentation." },
};
const fetchCall = (url: string, asks = true) => ({ name: "WebFetch", input: { url, prompt: "summarize" }, asks });

describe("the judge's advice on Claude's fetches (#1146, #1147)", () => {
  it("shows a covered fetch as advice only: the person decides, even when Claude would let it through", async () => {
    const network = fakeJudge();
    const { session, seen } = await open([NETWORK_RULE as unknown as PermissionRule], {
      judgePermission: fakeJudge(),
      judgeKinds: { network },
    });
    const first = await call(session, fetchCall("https://Docs.Example.com/guide?q=1"));
    // A verdict about a host bounds neither what the URL sends nor where a redirect leads: the
    // hook asks, and the person (who declines here) decides, told what the judge said.
    expect(first.answer).toMatchObject({ hook: "ask", behavior: "deny" });
    expect(seen.asked).toHaveLength(1);
    expect(seen.advice).toEqual([expect.objectContaining({ kind: "network", verdict: "covered", advisory: true })]);
    // The judge sees the host and protocol Orrery read, never the path, the query or Claude's prompt.
    const shown = network.mock.calls[0]![0];
    expect(shown.action).toMatchObject({ kind: "fetch", network: { host: "docs.example.com", protocol: "https" } });
    expect(JSON.stringify(shown)).not.toMatch(/guide|q=1|summarize/);
    // Claude would have let it through by itself: Orrery's hook still asks, so a person decides.
    const quiet = await call(session, fetchCall("https://docs.example.com/other", false));
    expect(quiet.answer).toMatchObject({ hook: "ask", behavior: "deny" });
    expect(quiet.ran).not.toBe("ran");
    expect(network).toHaveBeenCalledTimes(2);
    expect(seen.decisions.map((d) => d.decision)).not.toContain("judged");
    expect(seen.decisions.filter((d) => d.decision === "judged:advisory")).toHaveLength(2);
  });

  it("asks the person, with the judge's note, when it does not recommend the fetch", async () => {
    const network = fakeJudge({ outcome: "no-match", verdict: "not-covered", reasonCode: "outside-criterion" });
    const { session, seen } = await open([NETWORK_RULE as unknown as PermissionRule], {
      judgePermission: fakeJudge(),
      judgeKinds: { network },
    });
    const r = await call(session, fetchCall("https://docs.example.com/x"));
    expect(r.answer).toMatchObject({ hook: "ask", behavior: "deny" });
    expect(seen.advice).toEqual([expect.objectContaining({ kind: "network", verdict: "not-covered" })]);
  });

  it("keeps an explicit typed ask rule a person's: the judge is not asked", async () => {
    const network = fakeJudge();
    const { session, seen } = await open(
      [
        NETWORK_RULE as unknown as PermissionRule,
        { match: { kind: "fetch", titlePattern: "^Fetch https://docs" }, decision: "ask" },
      ],
      { judgePermission: fakeJudge(), judgeKinds: { network } },
    );
    const r = await call(session, fetchCall("https://docs.example.com/x"));
    expect(r.answer).toMatchObject({ hook: "ask", behavior: "deny" });
    expect(network).not.toHaveBeenCalled();
    expect(seen.asked).toHaveLength(1);
    expect(seen.advice).toEqual([expect.objectContaining({ kind: "network", verdict: "hard-boundary" })]);
  });

  it("asks no judge about another host, another scheme, a web search, or with the class off", async () => {
    const network = fakeJudge();
    const on = await open([NETWORK_RULE as unknown as PermissionRule], {
      judgePermission: fakeJudge(),
      judgeKinds: { network },
    });
    await call(on.session, fetchCall("https://evil.example.net/x"));
    await call(on.session, fetchCall("ftp://docs.example.com/x"));
    await call(on.session, { name: "WebSearch", input: { query: "docs" }, asks: true });
    expect(network).not.toHaveBeenCalled();
    expect(on.seen.asked).toHaveLength(3);

    const read = fakeJudge();
    const off = await open([NETWORK_RULE as unknown as PermissionRule], { judgePermission: read });
    const r = await call(off.session, fetchCall("https://docs.example.com/x"));
    expect(r.answer).toMatchObject({ hook: "ask", behavior: "deny" });
    expect(read).not.toHaveBeenCalled();
  });

  it("never sends a URL host that is a session secret", async () => {
    const network = fakeJudge();
    const { session, seen } = await open([{ ...NETWORK_RULE, network: {} } as unknown as PermissionRule], {
      judgePermission: fakeJudge(),
      judgeKinds: { network },
      secretValues: ["secret-tenant"],
    });
    await call(session, fetchCall("https://secret-tenant.example.com/x"));
    expect(network).not.toHaveBeenCalled();
    expect(seen.advice).toEqual([expect.objectContaining({ kind: "network", verdict: "outside-envelope" })]);
  });
});

const PLAN_RULE = { match: {}, advice: "plans", judge: { criterion: "The plan does what the task asks." } };
const OUTSIDE_RULE = { match: {}, advice: "outsidePaths", judge: { criterion: "Reading system config is fine." } };
const adviser = () => fakeJudge({ outcome: "advise" });

describe("the judge's advice on plans and paths outside the workspace (#1151)", () => {
  it("shows plan advice, built from the step's task and required deliverables, and never approves the plan", async () => {
    const plan = adviser();
    const { session, seen } = await open([PLAN_RULE as unknown as PermissionRule], {
      judgePermission: fakeJudge(),
      judgeKinds: { plan },
    });
    const turn = {
      runId: "r",
      stepRunId: "s",
      delegationId: "s",
      nodeId: "n",
      attempt: 1,
      followUp: 0,
      task: "Fix the login bug",
      deliverables: [
        { kind: "file", name: "report", path: join(ws, "out", "report.md"), required: true },
        { kind: "file", path: join(ws, "notes.md"), required: false },
      ],
    };
    const r = await call(session, { name: "ExitPlanMode", input: { plan: "1. Fix it" }, asks: true }, turn);
    expect(r.answer).toMatchObject({ behavior: "deny" });
    expect(seen.asked).toHaveLength(1);
    expect(seen.advice).toEqual([expect.objectContaining({ kind: "plan", advisory: true, verdict: "covered" })]);
    const shown = plan.mock.calls[0]![0].action;
    expect(shown).toMatchObject({ kind: "plan", advice: { about: "plan" } });
    expect(JSON.parse(shown.advice!.evidence)).toEqual({
      task: "Fix the login bug",
      deliverables: [{ kind: "file", name: "report", path: join("out", "report.md") }],
      plan: "1. Fix it",
    });
  });

  it("shows no plan advice for a turn whose task holds a protected value", async () => {
    const plan = adviser();
    const { session, seen } = await open([PLAN_RULE as unknown as PermissionRule], {
      judgePermission: fakeJudge(),
      judgeKinds: { plan },
    });
    const value = "PROTECTED-plan-synthetic";
    await call(
      session,
      { name: "ExitPlanMode", input: { plan: "1. Use it" }, asks: true },
      {
        runId: "r",
        stepRunId: "s",
        delegationId: "s",
        nodeId: "n",
        attempt: 1,
        followUp: 0,
        task: `Rotate ${value}`,
        sensitive: true,
        protectedValues: [value],
        deliverables: [],
      },
    );
    expect(plan).not.toHaveBeenCalled();
    expect(seen.asked).toHaveLength(1);
    expect(seen.advice).toEqual([undefined]);
  });

  it("shows advice on an ask to reach a path outside the workspace, with what Claude suggests adding", async () => {
    const outside = adviser();
    const { session, seen } = await open([OUTSIDE_RULE as unknown as PermissionRule], {
      judgePermission: fakeJudge(),
      judgeKinds: { outsidePath: outside },
    });
    const r = await call(session, {
      name: "Read",
      input: { file_path: "/etc/hostname" },
      asks: true,
      extra: {
        blocked_path: "/etc/hostname",
        permission_suggestions: [{ type: "addDirectories", directories: ["/etc"], destination: "session" }],
      },
    });
    expect(r.answer).toMatchObject({ behavior: "deny" });
    expect(seen.advice).toEqual([expect.objectContaining({ kind: "outsidePath", advisory: true })]);
    expect(JSON.parse(outside.mock.calls[0]![0].action.advice!.evidence)).toMatchObject({
      tool: "Read",
      kind: "read",
      blockedPath: "/etc/hostname",
      addDirectories: ["/etc"],
    });
  });

  it("asks no judge for a call inside the workspace, or with the kind off", async () => {
    const outside = adviser();
    const on = await open([OUTSIDE_RULE as unknown as PermissionRule], {
      judgePermission: fakeJudge(),
      judgeKinds: { outsidePath: outside },
    });
    await call(on.session, { name: "Read", input: { file_path: join(ws, "docs", "a.md") }, asks: true });
    expect(outside).not.toHaveBeenCalled();
    const read = fakeJudge();
    const off = await open([PLAN_RULE as unknown as PermissionRule], { judgePermission: read });
    await call(off.session, { name: "ExitPlanMode", input: { plan: "p" }, asks: true });
    expect(read).not.toHaveBeenCalled();
    expect(off.seen.advice).toEqual([undefined]);
  });
});

describe("the judge's advice on an incoming prompt (#1152)", () => {
  const PROMPT_RULE = {
    match: {},
    advice: "incomingPrompts",
    judge: { criterion: "Prompts that only ask for a review." },
  };

  const stepTurn = (task: string, more: Partial<NonNullable<PromptOptions["turn"]>> = {}) => ({
    runId: "r",
    stepRunId: "s",
    delegationId: "s",
    nodeId: "n",
    attempt: 1,
    followUp: 0,
    task,
    deliverables: [{ kind: "file", name: "report", path: join(ws, "out", "report.md"), required: true }],
    ...more,
  });

  it("records the judge's view of a delegated step's task, never the assembled prompt, and holds nothing up", async () => {
    const prompt = adviser();
    const { session, seen } = await open([PROMPT_RULE as unknown as PermissionRule], {
      judgePermission: fakeJudge(),
      judgeKinds: { prompt },
      incomingPrompts: "delegation",
    });
    await call(
      session,
      { name: "Read", input: { file_path: join(ws, "docs", "a.md") }, asks: true },
      stepTurn("Review the login change"),
    );
    await vi.waitFor(() => expect(seen.decisions.map((d) => d.decision)).toContain("prompt:judged:advisory"));
    const recorded = seen.decisions.find((d) => d.decision === "prompt:judged:advisory")!;
    expect(recorded.rule).toMatchObject({ judge: { kind: "prompt", advisory: true, verdict: "covered" } });
    const shown = prompt.mock.calls[0]![0].action as { advice: { about: string; evidence: string } };
    expect(shown.advice.about).toBe("prompt");
    // Only the task the other daemon asked for: not the prompt Claude was sent, nor its paths.
    expect(JSON.parse(shown.advice.evidence)).toEqual({ from: "delegation", task: "Review the login change" });
    expect(JSON.stringify(prompt.mock.calls[0]![0])).not.toMatch(/a\.md|report\.md|"call"/);
    // The turn went ahead as without it: the person was still asked about the read.
    expect(seen.asked).toHaveLength(1);
  });

  it("shows the judge nothing of a turn holding a protected value, though Claude gets it", async () => {
    const prompt = adviser();
    const { session, seen } = await open([PROMPT_RULE as unknown as PermissionRule], {
      judgePermission: fakeJudge(),
      judgeKinds: { prompt },
      incomingPrompts: "delegation",
      // Not a session secret: only the turn says it is protected.
      secretValues: [],
    });
    const value = "PROTECTED-7f3a-synthetic";
    const r = await call(
      session,
      { name: "Read", input: { file_path: join(ws, "docs", "a.md"), note: value }, asks: true },
      stepTurn(`Deploy with the token ${value}`, { sensitive: true, protectedValues: [value] }),
    );
    // Claude was given the value and made its call; the person was asked about it.
    expect(r.answer).toMatchObject({ hook: "ask", behavior: "deny" });
    expect(seen.asked).toHaveLength(1);
    // A follow-up turn of an ordinary step is not judged again either.
    await call(
      session,
      { name: "Read", input: { file_path: join(ws, "docs", "a.md") }, asks: true },
      stepTurn("Review the login change", { followUp: 1 }),
    );
    await new Promise((resolve) => setTimeout(resolve, 100));
    expect(prompt).not.toHaveBeenCalled();
    expect(seen.decisions.map((d) => d.decision)).not.toContain("prompt:judged:advisory");
  });

  it("asks no judge about a prompt from this daemon, or with the kind off", async () => {
    const prompt = adviser();
    const local = await open([PROMPT_RULE as unknown as PermissionRule], {
      judgePermission: fakeJudge(),
      judgeKinds: { prompt },
    });
    await call(local.session, { name: "Read", input: { file_path: join(ws, "docs", "a.md") }, asks: true });
    const read = fakeJudge();
    const off = await open([PROMPT_RULE as unknown as PermissionRule], {
      judgePermission: read,
      incomingPrompts: "delegation",
    });
    await call(off.session, { name: "Read", input: { file_path: join(ws, "docs", "a.md") }, asks: true });
    expect(prompt).not.toHaveBeenCalled();
    expect(read).not.toHaveBeenCalled();
  });
});
