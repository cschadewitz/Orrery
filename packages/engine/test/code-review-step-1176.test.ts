/**
 * A code review step through a run (#1176): a step with `review` opens a session of its own,
 * read-only, sends no prompt, asks the session for the agent's own review of the target, records
 * the findings (redacted) as a markdown artifact the next step reads, and fails the step on a
 * review without findings or a session that cannot review.
 */
import { describe, expect, it } from "vitest";
import { AgentRegistry, type AgentSession, type OpenSessionOptions, type PromptOptions } from "@orrery/agents";
import {
  FakeClock,
  parseOrreryConfig,
  parseWorkflow,
  TemplateRegistry,
  validateWorkflow,
  WorkflowRegistry,
} from "@orrery/core";
import { LocalWorkspaceProvider, Orchestrator } from "@orrery/engine";
import { memoryStores } from "@orrery/store";

const reviewed = (review = "{ target: uncommitted-changes }") => `
id: reviewed
name: Reviewed
start: s
nodes:
  s: { type: start }
  code:
    type: agent
    agent: { role: coder }
    prompt: "write it"
  check:
    type: agent
    agent: { role: coder }
    review: ${review}
  fix:
    type: agent
    agent: { role: coder }
    prompt: "fix: {{ inputs.check.content }}"
    inputs: [{ name: check }]
  e: { type: end }
edges: [{ from: s, to: code }, { from: code, to: check }, { from: check, to: fix }, { from: fix, to: e }]
`;

// A synthetic secret value, standing in for one a session of the run read (#336).
const SECRET = "ghp_code-review-synthetic-secret-1176";

function setup(
  findings: string | undefined,
  opts: { codeReview?: boolean; sessionMode?: "per-run" | "per-step"; workflow?: string } = {},
) {
  const config = parseOrreryConfig({
    agents: [{ id: "codex", command: "unused", roles: ["coder"], sessionMode: opts.sessionMode ?? "per-run" }],
  });
  const workflows = new WorkflowRegistry();
  workflows.register(parseWorkflow(opts.workflow ?? reviewed()));
  const stores = memoryStores();
  const opened: OpenSessionOptions[] = [];
  const prompts: { session: string; text: string; options: PromptOptions | undefined }[] = [];
  const orchestrator = new Orchestrator({
    stores,
    agents: AgentRegistry.fromConfig(config),
    workflows,
    templates: new TemplateRegistry(),
    workspaceProvider: new LocalWorkspaceProvider(process.cwd()),
    secretUse: async () => {},
    clock: new FakeClock(Date.parse("2026-12-03T10:00:00.000Z")),
    sessionFactory: async (o: OpenSessionOptions) => {
      o.onSecretValues?.([SECRET]);
      const id = `sess_${opened.length}`;
      opened.push(o);
      let close!: () => void;
      const closed = new Promise<void>((r) => (close = r));
      const session: AgentSession = {
        id,
        agentId: o.agent.id,
        hostId: o.host.id,
        cwd: o.cwd,
        acpSessionId: "acp",
        closed,
        terminated: closed,
        configOptions: [],
        ...((opts.codeReview ?? true) ? { codeReview: true } : {}),
        setConfigOption: async () => [],
        prompt: async (input, options) => {
          prompts.push({ session: id, text: typeof input === "string" ? input : JSON.stringify(input), options });
          return {
            stopReason: "end_turn" as const,
            durationMs: 1,
            ...(options?.review && findings !== undefined ? { finalAnswer: findings } : {}),
          };
        },
        onUpdate: () => () => {},
        cancel: async () => {},
        close: async () => close(),
      };
      return session;
    },
  });
  return { orchestrator, stores, prompts, opened };
}

describe("a code review step (#1176)", () => {
  it("runs the review in a read-only session of its own and records the findings the next step reads", async () => {
    const { orchestrator, stores, prompts, opened } = setup("- [P1] the loop never ends (src/a.ts:3)");
    const { run } = await orchestrator.startAndRun({ workflowId: "reviewed" });
    expect(run.status, JSON.stringify(run.error)).toBe("completed");
    // The review got a session of its own, read-only; the writing steps' sessions are not.
    expect(opened.map((o) => o.readOnly === true)).toEqual([false, true, false]);
    const review = prompts.find((p) => p.options?.review)!;
    expect(review.text).toBe("");
    expect(review.options?.review).toEqual({ type: "uncommittedChanges" });
    expect(review.options).not.toHaveProperty("outputSchema");
    expect(opened[Number(review.session.slice(5))]!.readOnly).toBe(true);
    for (const p of prompts.filter((q) => !q.options?.review))
      expect(opened[Number(p.session.slice(5))]!.readOnly).not.toBe(true);
    expect(prompts.at(-1)!.text).toContain("fix: - [P1] the loop never ends (src/a.ts:3)");
    const [artifact] = (await stores.artifacts.list({ runId: run.id })).filter((a) => a.name === "check");
    expect(artifact).toMatchObject({ kind: "review", mediaType: "text/markdown" });
  });

  it.each([
    ["{ target: base-branch, branch: main }", { type: "baseBranch", branch: "main" }],
    ["{ target: commit, sha: 1a2b3c4d, title: Fix it }", { type: "commit", sha: "1a2b3c4d", title: "Fix it" }],
  ])("asks for the review of %s", async (review, target) => {
    const { orchestrator, prompts } = setup("No findings.", { workflow: reviewed(review) });
    const { run } = await orchestrator.startAndRun({ workflowId: "reviewed" });
    expect(run.status, JSON.stringify(run.error)).toBe("completed");
    expect(prompts.find((p) => p.options?.review)!.options?.review).toEqual(target);
  });

  it("stores the findings redacted, so no secret value of the run reaches the artifact", async () => {
    const { orchestrator, stores } = setup(`the token ${SECRET} is committed in .env`);
    const { run } = await orchestrator.startAndRun({ workflowId: "reviewed" });
    expect(run.status, JSON.stringify(run.error)).toBe("completed");
    const [artifact] = (await stores.artifacts.list({ runId: run.id })).filter((a) => a.name === "check");
    const body = await stores.artifacts.content(artifact!.id);
    expect(body).toContain("is committed in .env");
    expect(body).not.toContain(SECRET);
  });

  it.each([
    ["no findings at all", undefined],
    ["empty findings", "   "],
  ])("fails the step on a review with %s, recording nothing", async (_what, findings) => {
    const { orchestrator, stores, prompts } = setup(findings);
    const { run } = await orchestrator.startAndRun({ workflowId: "reviewed" });
    expect(run.status).toBe("failed");
    expect(run.error?.code).toBe("ARTIFACT_MISSING");
    expect(run.error?.message).toMatch(/without its findings/);
    // The review was asked once; the next step never ran.
    expect(prompts.filter((p) => p.options?.review)).toHaveLength(1);
    expect(prompts.at(-1)!.options?.review).toBeDefined();
    expect((await stores.artifacts.list({ runId: run.id })).some((a) => a.name === "check")).toBe(false);
  });

  it("refuses the step before any review when the session cannot run one", async () => {
    const { orchestrator, prompts } = setup("x", { codeReview: false });
    const { run } = await orchestrator.startAndRun({ workflowId: "reviewed" });
    expect(run.status).toBe("failed");
    expect(run.error?.code).toBe("NOT_SUPPORTED");
    expect(run.error?.message).toMatch(/only the codex-app-server driver can/);
    expect(prompts.some((p) => p.options?.review)).toBe(false);
  });

  it("refuses a review step that would send a prompt, read inputs, write files or ask for a shape", () => {
    const check = (extra: string) =>
      validateWorkflow(
        parseWorkflow(`
id: bad
name: Bad
start: s
nodes:
  s: { type: start }
  a: { type: agent, agent: { role: coder }, review: { target: uncommitted-changes }${extra} }
  e: { type: end }
edges: [{ from: s, to: a }, { from: a, to: e }]
`),
      ).errors.map((e) => e.message);
    expect(check("")).toEqual([]);
    expect(check(', prompt: "x"')).toContain(
      "a code review step (review) sends no prompt: remove 'template' and 'prompt'",
    );
    expect(check(", inputs: [{ name: x }]")).toContain(
      "a code review step (review) sends no prompt, so it takes no inputs",
    );
    expect(check(", produces: [{ kind: report, path: r.md }]")).toContain(
      "a code review step (review) cannot write, so it has no deliverables (produces)",
    );
    expect(check(", output: { schema: { type: object } }")).toContain(
      "a code review step (review) records its findings; it takes no typed result (output)",
    );
    expect(check(", completion: { mode: artifact-present }")).toContain(
      "a code review step (review) needs completion.mode 'turn-end'",
    );
  });

  it.each([
    "{ target: base-branch, branch: --output=x }",
    "{ target: base-branch }",
    "{ target: commit, sha: HEAD }",
    "{ target: custom }",
  ])("rejects the malformed review target %s when the workflow is read", (review) => {
    expect(() =>
      parseWorkflow(`
id: bad
name: Bad
start: s
nodes:
  s: { type: start }
  a: { type: agent, agent: { role: coder }, review: ${review} }
  e: { type: end }
edges: [{ from: s, to: a }, { from: a, to: e }]
`),
    ).toThrow();
  });
});
