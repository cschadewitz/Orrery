/**
 * A typed step result through a run (#1172): a step with `output` asks its session for a final
 * answer of that shape, the engine checks the answer, records it as a JSON artifact the next
 * step reads, and fails the step on an answer of another shape or a session that cannot ask.
 */
import { describe, expect, it, vi } from "vitest";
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
import { RunContext } from "../src/run-context.js";

const typed = `
id: typed
name: Typed
start: s
nodes:
  s: { type: start }
  verdict:
    type: agent
    agent: { role: coder }
    prompt: "judge it"
    output:
      kind: decision
      schema:
        type: object
        properties: { approve: { type: boolean }, reason: { type: string } }
        required: [approve, reason]
        additionalProperties: false
  next:
    type: agent
    agent: { role: coder }
    prompt: "approve={{ inputs.verdict.data.approve }} reason={{ inputs.verdict.data.reason }}"
    inputs: [{ name: verdict }]
  e: { type: end }
edges: [{ from: s, to: verdict }, { from: verdict, to: next }, { from: next, to: e }]
`;

// A synthetic secret value, standing in for one a session of the run read (#336).
const SECRET = "ghp_typed-output-synthetic-secret-1172";
// One whose JSON form differs from the value: a quote and a backslash are escaped (#1137 review).
const QUOTED_SECRET = 'dummy"secret\\1137';

function setup(
  answer: string | undefined,
  structuredOutput = true,
  workflow = typed,
  stopReason: "end_turn" | "refusal" | "max_tokens" | "cancelled" = "end_turn",
  timedOut?: true,
) {
  const config = parseOrreryConfig({ agents: [{ id: "codex", command: "unused", roles: ["coder"] }] });
  const workflows = new WorkflowRegistry();
  workflows.register(parseWorkflow(workflow));
  const stores = memoryStores();
  const prompts: { text: string; options: PromptOptions | undefined }[] = [];
  const orchestrator = new Orchestrator({
    stores,
    agents: AgentRegistry.fromConfig(config),
    workflows,
    templates: new TemplateRegistry(),
    workspaceProvider: new LocalWorkspaceProvider(process.cwd()),
    secretUse: async () => {},
    clock: new FakeClock(Date.parse("2026-12-02T10:00:00.000Z")),
    sessionFactory: async (o: OpenSessionOptions) => {
      o.onSecretValues?.([SECRET, QUOTED_SECRET]);
      let close!: () => void;
      const closed = new Promise<void>((r) => (close = r));
      const session: AgentSession = {
        id: `sess_${prompts.length}`,
        agentId: o.agent.id,
        hostId: o.host.id,
        cwd: o.cwd,
        acpSessionId: "acp",
        closed,
        terminated: closed,
        configOptions: [],
        ...(structuredOutput ? { structuredOutput: true } : {}),
        setConfigOption: async () => [],
        prompt: async (input, options) => {
          prompts.push({ text: typeof input === "string" ? input : JSON.stringify(input), options });
          return {
            stopReason: prompts.length === 1 ? stopReason : ("end_turn" as const),
            ...(timedOut ? { timedOut } : {}),
            durationMs: 1,
            ...(options?.outputSchema && answer !== undefined ? { finalAnswer: answer } : {}),
          };
        },
        onUpdate: () => () => {},
        cancel: async () => {},
        close: async () => close(),
      };
      return session;
    },
  });
  return { orchestrator, stores, prompts };
}

describe("a typed step result (#1172)", () => {
  it("asks for the shape, records the matching answer as a JSON artifact, and the next step reads it", async () => {
    const { orchestrator, stores, prompts } = setup('{"approve":true,"reason":"tests pass"}');
    const { run } = await orchestrator.startAndRun({ workflowId: "typed" });
    expect(run.status, JSON.stringify(run.error)).toBe("completed");
    expect(prompts[0]!.options?.outputSchema).toMatchObject({ type: "object", required: ["approve", "reason"] });
    // The step that declares no output asks for no shape.
    expect(prompts[1]!.options).not.toHaveProperty("outputSchema");
    expect(prompts[1]!.text).toContain("approve=true reason=tests pass");
    const [artifact] = (await stores.artifacts.list({ runId: run.id })).filter((a) => a.name === "verdict");
    expect(artifact).toMatchObject({
      kind: "decision",
      mediaType: "application/json",
      data: { approve: true, reason: "tests pass" },
    });
  });

  it.each([
    ["JSON of another shape", '{"approve":"yes"}', /does not match the output schema/],
    ["text that is not JSON", "Looks good to me.", /is not JSON/],
    ["no final answer", undefined, /gave no final answer/],
  ])("fails the step on %s", async (_what, answer, message) => {
    const { orchestrator, stores, prompts } = setup(answer);
    const { run } = await orchestrator.startAndRun({ workflowId: "typed" });
    expect(run.status).toBe("failed");
    expect(run.error?.code).toBe("ARTIFACT_INVALID");
    expect(run.error?.message).toMatch(message);
    // Nothing was recorded and the next step never ran.
    expect(prompts).toHaveLength(1);
    expect((await stores.artifacts.list({ runId: run.id })).some((a) => a.name === "verdict")).toBe(false);
  });

  it("stores the redacted answer when it still matches, so no secret value reaches the artifact", async () => {
    const { orchestrator, stores } = setup(JSON.stringify({ approve: true, reason: `token ${SECRET} works` }));
    const { run } = await orchestrator.startAndRun({ workflowId: "typed" });
    expect(run.status, JSON.stringify(run.error)).toBe("completed");
    const [artifact] = (await stores.artifacts.list({ runId: run.id })).filter((a) => a.name === "verdict");
    expect(artifact!.data).toMatchObject({ approve: true });
    expect(JSON.stringify(artifact!.data)).not.toContain(SECRET);
    const body = await stores.artifacts.content(artifact!.id);
    expect(body).not.toContain(SECRET);
    // The stored bytes are JSON that still matches the schema.
    expect(JSON.parse(body)).toEqual(artifact!.data);
  });

  it.each(["refusal", "max_tokens"] as const)(
    "takes no answer from a turn that ended with %s, even one that matches",
    async (stop) => {
      const { orchestrator, stores, prompts } = setup('{"approve":true,"reason":"fine"}', true, typed, stop);
      const { run } = await orchestrator.startAndRun({ workflowId: "typed" });
      expect(run.status).toBe("failed");
      expect(run.error?.code).toBe("ARTIFACT_INVALID");
      expect(run.error?.message).toMatch(new RegExp(`ended with ${stop}`));
      // No typed artifact, and the step that reads it never ran.
      expect((await stores.artifacts.list({ runId: run.id })).some((a) => a.name === "verdict")).toBe(false);
      expect(prompts).toHaveLength(1);
    },
  );

  it("takes no answer from a turn over its time limit, also with a required deliverable (#2671)", async () => {
    const withFile = typed.replace(
      '    prompt: "judge it"\n',
      '    prompt: "judge it"\n    produces: [{ kind: generic, name: notes, path: "never-written-2671.md" }]\n' +
        "    completion: { mode: turn-end, maxFollowUps: 2, maxAttempts: 1, timeoutMs: 5000 }\n",
    );
    const { orchestrator, stores, prompts } = setup('{"approve":true}', true, withFile, "cancelled", true);
    const { run } = await orchestrator.startAndRun({ workflowId: "typed" });
    expect(run.status).toBe("failed");
    expect(run.error).toMatchObject({ code: "STEP_TIMEOUT", details: { timeoutMs: 5000 } });
    expect(prompts).toHaveLength(1);
    expect(await stores.artifacts.list({ runId: run.id })).toEqual([]);
  });

  it("stops at a refused typed turn: no collection, no follow-up prompt, no retry", async () => {
    // An ordinary deliverable the agent did not write, with room for follow-ups and retries:
    // a refusal must reach none of them.
    const withFile = typed.replace(
      '    prompt: "judge it"\n',
      '    prompt: "judge it"\n    produces: [{ kind: generic, name: notes, path: "never-written-1137.md" }]\n' +
        "    completion: { mode: turn-end, maxFollowUps: 2, maxAttempts: 3 }\n",
    );
    expect(withFile).not.toEqual(typed);
    const { orchestrator, stores, prompts } = setup('{"approve":true,"reason":"fine"}', true, withFile, "refusal");
    const state = await orchestrator.startAndRun({ workflowId: "typed" });
    const run = state.run;
    expect(run.status).toBe("failed");
    expect(run.error?.code).toBe("ARTIFACT_INVALID");
    expect(run.error?.message).toMatch(/ended with refusal/);
    // One prompt only: no follow-up about the missing file, and no second attempt.
    expect(prompts).toHaveLength(1);
    expect(await stores.artifacts.list({ runId: run.id })).toEqual([]);
    const steps = Object.values(state.steps).filter((st) => st.nodeId === "verdict");
    expect(steps).toHaveLength(1);
  });

  it("redacts the parsed answer, keys and nested fields included, before it becomes JSON", async () => {
    const open = typed.replace(
      "properties: { approve: { type: boolean }, reason: { type: string } }",
      "properties: { approve: { type: boolean }, reason: { type: string }, notes: { type: object, additionalProperties: { type: object, additionalProperties: { type: string } } } }",
    );
    const answer = JSON.stringify({
      approve: true,
      reason: `quoted ${QUOTED_SECRET} here`,
      notes: { [`key ${QUOTED_SECRET}`]: { deeper: `and ${QUOTED_SECRET} again`, plain: SECRET } },
    });
    // The JSON text spells the secret escaped, so redacting the text alone would miss it.
    expect(answer).not.toContain(QUOTED_SECRET);
    const { orchestrator, stores } = setup(answer, true, open);
    const { run } = await orchestrator.startAndRun({ workflowId: "typed" });
    expect(run.status, JSON.stringify(run.error)).toBe("completed");
    const [artifact] = (await stores.artifacts.list({ runId: run.id })).filter((a) => a.name === "verdict");
    const body = await stores.artifacts.content(artifact!.id);
    const stored = JSON.parse(body) as Record<string, unknown>;
    for (const text of [body, JSON.stringify(stored), JSON.stringify(artifact!.data)]) {
      expect(text).not.toContain(SECRET);
      expect(text).not.toContain(JSON.stringify(QUOTED_SECRET).slice(1, -1));
    }
    expect(JSON.stringify(stored)).not.toContain("secret");
    expect(stored).toEqual({
      approve: true,
      reason: "quoted [REDACTED] here",
      notes: { "key [REDACTED]": { deeper: "and [REDACTED] again", plain: "[REDACTED]" } },
    });
    expect(artifact!.data).toEqual(stored);
  });

  it("fails the step, recording nothing, when the redacted answer no longer matches", async () => {
    const pinned = typed.replace(
      "properties: { approve: { type: boolean }, reason: { type: string } }",
      'properties: { approve: { type: boolean }, reason: { type: string, pattern: "^ghp_" } }',
    );
    const { orchestrator, stores, prompts } = setup(JSON.stringify({ approve: true, reason: SECRET }), true, pinned);
    const { run } = await orchestrator.startAndRun({ workflowId: "typed" });
    expect(run.status).toBe("failed");
    expect(run.error?.code).toBe("ARTIFACT_INVALID");
    expect(run.error?.message).toMatch(/once Orrery redacts it the answer no longer matches/);
    expect(JSON.stringify(run.error)).not.toContain(SECRET);
    expect(prompts).toHaveLength(1);
    expect((await stores.artifacts.list({ runId: run.id })).some((a) => a.name === "verdict")).toBe(false);
  });

  it("checks the bytes the store keeps: one redaction, at the write, between the check and the store", async () => {
    // A redactor whose output would differ on a second pass over the typed result: if the
    // result were checked after one redaction and stored after another, the stored bytes would
    // no longer match the schema the check passed.
    let passes = 0;
    // eslint-disable-next-line @typescript-eslint/unbound-method -- called below with the RunContext as `this`.
    const real = RunContext.prototype.redactRuntimeSecrets;
    const spy = vi.spyOn(RunContext.prototype, "redactRuntimeSecrets").mockImplementation(function <T>(
      this: RunContext,
      value: T,
    ): T {
      if (typeof value === "string" && value.includes('"approve"') && ++passes > 1)
        return value.replace('"approve": true', '"approve": "changed"') as T;
      return real.call(this, value) as T;
    });
    try {
      const { orchestrator, stores } = setup('{"approve":true,"reason":"ok"}');
      const { run } = await orchestrator.startAndRun({ workflowId: "typed" });
      expect(run.status, JSON.stringify(run.error)).toBe("completed");
      expect(passes).toBe(1);
      const [artifact] = (await stores.artifacts.list({ runId: run.id })).filter((a) => a.name === "verdict");
      expect(JSON.parse(await stores.artifacts.content(artifact!.id))).toEqual({ approve: true, reason: "ok" });
    } finally {
      spy.mockRestore();
    }
  });

  it("refuses the step before any turn when the session cannot ask for a shape", async () => {
    const { orchestrator, prompts } = setup('{"approve":true,"reason":"x"}', false);
    const { run } = await orchestrator.startAndRun({ workflowId: "typed" });
    expect(run.status).toBe("failed");
    expect(run.error?.code).toBe("NOT_SUPPORTED");
    expect(run.error?.message).toMatch(/only the claude-agent-sdk and codex-app-server drivers can/);
    expect(prompts).toHaveLength(0);
  });

  it("refuses an output schema Orrery cannot use when the workflow is validated", () => {
    const check = (output: string, completion = "") =>
      validateWorkflow(
        parseWorkflow(`
id: bad
name: Bad
start: s
nodes:
  s: { type: start }
  a: { type: agent, agent: { role: coder }, prompt: "x", output: ${output}${completion} }
  e: { type: end }
edges: [{ from: s, to: a }, { from: a, to: e }]
`),
      ).errors.map((e) => e.message);
    expect(check("{ schema: { type: array } }")).toContain("the output schema's root must be 'type: object'");
    expect(check("{ schema: { type: object } }", ", completion: { mode: artifact-present }")).toContain(
      "a step with a typed result (output) needs completion.mode 'turn-end'",
    );
    expect(check("{ schema: { type: object } }")).toEqual([]);
  });
});
