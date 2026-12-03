/**
 * Winding an interrupted step's files back before its effect review (#1139). A step whose
 * session keeps Claude Code's file checkpoints records, before each turn's prompt, the id the
 * turn's message goes under. Reviewing the step (run again or abandon) first opens that Claude
 * Code session again, resumed and nothing else, and winds the files back to the step's first
 * checkpoint; the outcome is recorded before the review, once, and a rewind that could not run
 * is recorded as such and does not stop the review. Calls no checkpoint covers are listed.
 */
import { describe, expect, it } from "vitest";
import {
  AgentRegistry,
  type AgentSession,
  type FileRewindResult,
  type OpenSessionOptions,
  type PromptOptions,
} from "@orca/agents";
import {
  OrcaError,
  parseOrcaConfig,
  parseWorkflow,
  TemplateRegistry,
  WorkflowRegistry,
  type OrcaEventInput,
} from "@orca/core";
import { LocalWorkspaceProvider, Orchestrator, previewRecovery } from "@orca/engine";
import { memoryStores } from "@orca/store";
import { uncheckpointedCalls } from "../src/file-rewind.js";

const WORKFLOW = `
id: single
name: Single
start: s
nodes:
  s: { type: start }
  work: { type: agent, agent: { role: coder }, prompt: "do it" }
  e: { type: end }
edges: [{ from: s, to: work }, { from: work, to: e }]
`;
const CHECKPOINT = { id: "6f1c2a3b-4d5e-4f60-8a71-92b3c4d5e6f7", session: "0a1b2c3d-4e5f-4a6b-8c7d-8e9f0a1b2c3d" };

interface Opened {
  options: OpenSessionOptions;
  rewinds: string[];
  prompts: PromptOptions[];
  closed: boolean;
}

function setup(rewind: (checkpoint: string) => Promise<FileRewindResult> = async () => restored) {
  const config = parseOrcaConfig({ agents: [{ id: "claude", command: "unused", roles: ["coder"] }] });
  const stores = memoryStores();
  const opened: Opened[] = [];
  const factory = { fail: undefined as Error | undefined, checkpoints: true };
  const orchestrator = new Orchestrator({
    stores,
    agents: AgentRegistry.fromConfig(config),
    workflows: new WorkflowRegistry().register(parseWorkflow(WORKFLOW)),
    templates: new TemplateRegistry(),
    workspaceProvider: new LocalWorkspaceProvider(process.cwd()),
    sessionFactory: async (o: OpenSessionOptions) => {
      if (factory.fail) throw factory.fail;
      const record: Opened = { options: o, rewinds: [], prompts: [], closed: false };
      opened.push(record);
      const session: AgentSession = {
        id: `sess_${opened.length}`,
        agentId: o.agent.id,
        hostId: o.host.id,
        cwd: o.cwd,
        acpSessionId: CHECKPOINT.session,
        closed: Promise.resolve(),
        configOptions: [],
        setConfigOption: async () => [],
        ...(factory.checkpoints
          ? {
              fileCheckpoints: {
                sessionId: CHECKPOINT.session,
                rewind: async (checkpoint: string) => (record.rewinds.push(checkpoint), rewind(checkpoint)),
              },
            }
          : {}),
        prompt: async (_input, options = {}) => {
          record.prompts.push(options);
          return { stopReason: "end_turn" as const, durationMs: 1 };
        },
        onUpdate: () => () => {},
        cancel: async () => {},
        close: async () => void (record.closed = true),
      };
      return session;
    },
  });
  return { orchestrator, stores, opened, factory };
}

const restored: FileRewindResult = {
  canRewind: true,
  files: ["/w/src/a.ts", "/w/notes.md"],
  insertions: 3,
  deletions: 1,
  skippedLinks: 0,
};

/** A run whose interpreter died inside `work` after its first turn started: Bash and Edit ran. */
async function interrupted(app: ReturnType<typeof setup>, checkpoint: boolean = true): Promise<string> {
  const runId = await app.orchestrator.startRun({ workflowId: "single" });
  const e = (event: Omit<OrcaEventInput, "runId">) => app.stores.events.append({ ...event, runId } as OrcaEventInput);
  await e({ type: "run.started", payload: {} } as never);
  await e({ type: "step.scheduled", payload: { stepRunId: "s_w", nodeId: "work", nodeType: "agent", attempt: 1 } });
  await e({ type: "step.started", payload: { stepRunId: "s_w", inputArtifactIds: [] } });
  await e({
    type: "agent.session.opened",
    payload: { stepRunId: "s_w", sessionId: "ses_a", agentId: "claude", hostId: "local", cwd: "/w" },
  });
  await e({
    type: "agent.turn.started",
    payload: {
      stepRunId: "s_w",
      sessionId: "ses_a",
      promptHash: "h",
      promptPreview: "do it",
      followUp: 0,
      ...(checkpoint ? { fileCheckpoint: CHECKPOINT } : {}),
    },
  });
  const call = (toolCallId: string, title: string, toolKind: string, args?: unknown) =>
    e({
      type: "agent.update",
      payload: {
        stepRunId: "s_w",
        sessionId: "ses_a",
        update: {
          kind: "tool_call",
          toolCallId,
          title,
          toolKind,
          ...(args ? { args: { text: JSON.stringify(args), length: JSON.stringify(args).length } } : {}),
        },
      },
    });
  await call("t1", "Edit", "edit", { file_path: "/w/src/a.ts" });
  await call("t2", "Bash", "execute", { command: "npm version patch" });
  await call("t3", "mcp__db__migrate", "other");
  // A later turn of the same step names its own checkpoint; the step's first one is what counts.
  if (checkpoint)
    await e({
      type: "agent.turn.started",
      payload: {
        stepRunId: "s_w",
        sessionId: "ses_a",
        promptHash: "h2",
        promptPreview: "fix it",
        followUp: 1,
        fileCheckpoint: { ...CHECKPOINT, id: "7e2d3c4b-5a69-4b70-9c81-a3b4c5d6e7f8" },
      },
    });
  return runId;
}

describe("winding a step's files back before its review (#1139)", () => {
  it("records each turn's checkpoint before the prompt and sends the same id with it", async () => {
    const app = setup();
    const { run } = await app.orchestrator.startAndRun({ workflowId: "single" });
    expect(run.status).toBe("completed");
    const started = (await app.stores.events.read(run.id)).filter((e) => e.type === "agent.turn.started");
    expect(started).toHaveLength(1);
    const checkpoint = (started[0]!.payload as { fileCheckpoint?: { id: string; session: string } }).fileCheckpoint;
    expect(checkpoint?.session).toBe(CHECKPOINT.session);
    expect(app.opened[0]!.prompts[0]!.fileCheckpoint).toBe(checkpoint?.id);
    const state = await app.orchestrator.getState(run.id);
    expect(Object.values(state.steps).find((s) => s.nodeId === "work")?.fileCheckpoint).toEqual(checkpoint);
  });

  it("a session without checkpoints gets no id, and its turns record none", async () => {
    const app = setup();
    app.factory.checkpoints = false;
    const { run } = await app.orchestrator.startAndRun({ workflowId: "single" });
    const started = (await app.stores.events.read(run.id)).find((e) => e.type === "agent.turn.started")!;
    expect(started.payload).not.toHaveProperty("fileCheckpoint");
    expect(app.opened[0]!.prompts[0]!.fileCheckpoint).toBeUndefined();
  });

  it("run again winds the step's edits back to its first checkpoint first, once, in the resumed session", async () => {
    const app = setup();
    const runId = await interrupted(app);
    const preview = await previewRecovery(app.stores, runId);
    expect(preview.uncertain[0]).toMatchObject({ stepRunId: "s_w", fileCheckpoint: true });

    const state = await app.orchestrator.reviewEffect(runId, "s_w", "run-again");
    expect(app.opened).toHaveLength(1);
    const [rewound] = app.opened;
    // Claude Code's session resumed, required, where the step ran; no MCP server, no turn.
    expect(rewound!.options).toMatchObject({
      resumeSessionId: CHECKPOINT.session,
      requireContextRecovery: true,
      cwd: "/w",
      agent: { id: "claude", mcpServers: [] },
    });
    expect(rewound!.options.host.id).toBe("local");
    expect(rewound!.rewinds).toEqual([CHECKPOINT.id]);
    expect(rewound!.prompts).toEqual([]);
    expect(rewound!.closed).toBe(true);

    const events = await app.stores.events.read(runId);
    const types = events.map((e) => e.type);
    expect(types.indexOf("step.files.rewound")).toBe(types.indexOf("step.effect.reviewed") - 1);
    expect(events.find((e) => e.type === "step.files.rewound")!.payload).toEqual({
      stepRunId: "s_w",
      outcome: "restored",
      checkpoint: CHECKPOINT,
      files: ["/w/src/a.ts", "/w/notes.md"],
      insertions: 3,
      deletions: 1,
      skippedLinks: 0,
      notRestored: [
        { toolCallId: "t2", title: "Bash", command: "npm version patch" },
        { toolCallId: "t3", title: "mcp__db__migrate" },
      ],
    });
    expect(state.steps.s_w!.filesRewound).toMatchObject({ outcome: "restored", files: ["/w/src/a.ts", "/w/notes.md"] });

    // The same review again winds nothing back a second time.
    await app.orchestrator.reviewEffect(runId, "s_w", "run-again");
    expect(app.opened).toHaveLength(1);
    expect((await app.stores.events.read(runId)).filter((e) => e.type === "step.files.rewound")).toHaveLength(1);

    const after = await previewRecovery(app.stores, runId);
    const resume = after.options.find((o) => o.kind === "resume")!;
    expect(resume.runsAgain.find((s) => s.stepRunId === "s_w")?.filesRewound).toEqual({
      outcome: "restored",
      files: 2,
      notRestored: 2,
    });
  });

  it("abandon winds back too; a rewind that cannot run is recorded and the run still ends", async () => {
    const app = setup();
    const runId = await interrupted(app);
    app.factory.fail = new OrcaError("AGENT_TRANSPORT", "agent claude: could not load the earlier session");
    const state = await app.orchestrator.reviewEffect(runId, "s_w", "abandon");
    expect(state.run.status).toBe("cancelled");
    expect(state.steps.s_w!.effectReview?.decision).toBe("abandon");
    expect(state.steps.s_w!.filesRewound).toMatchObject({
      outcome: "failed",
      files: [],
      reason: "agent claude: could not load the earlier session",
      notRestored: [{ toolCallId: "t2" }, { toolCallId: "t3" }],
    });
  });

  it("records Claude Code's refusal, and a session that no longer keeps checkpoints, as failed", async () => {
    const refusing = setup(async () => ({
      canRewind: false,
      error: "No file checkpoint found for this message.",
      files: [],
    }));
    const a = await interrupted(refusing);
    expect((await refusing.orchestrator.reviewEffect(a, "s_w", "run-again")).steps.s_w!.filesRewound).toMatchObject({
      outcome: "failed",
      reason: "No file checkpoint found for this message.",
    });
    expect(refusing.opened[0]!.closed).toBe(true);

    const off = setup();
    off.factory.checkpoints = false;
    const b = await interrupted(off);
    expect((await off.orchestrator.reviewEffect(b, "s_w", "run-again")).steps.s_w!.filesRewound).toMatchObject({
      outcome: "failed",
      reason: expect.stringMatching(/does not keep file checkpoints now/),
    });
  });

  it("says unchanged when the edit tools changed nothing", async () => {
    const app = setup(async () => ({ canRewind: true, files: [] }));
    const runId = await interrupted(app);
    expect((await app.orchestrator.reviewEffect(runId, "s_w", "run-again")).steps.s_w!.filesRewound).toMatchObject({
      outcome: "unchanged",
      files: [],
    });
  });

  it("a step without a checkpoint is reviewed as before: nothing is opened", async () => {
    const app = setup();
    const runId = await interrupted(app, false);
    const state = await app.orchestrator.reviewEffect(runId, "s_w", "run-again");
    expect(app.opened).toEqual([]);
    expect(state.steps.s_w!.filesRewound).toBeUndefined();
    expect((await app.stores.events.read(runId)).some((e) => e.type === "step.files.rewound")).toBe(false);
  });

  it("lists a call once, and claims no command from a body cut at the log's bound", () => {
    const update = (toolCallId: string, text?: string) => ({
      type: "agent.update" as const,
      runId: "r",
      seq: 0,
      at: "",
      payload: {
        stepRunId: "s",
        sessionId: "x",
        update: {
          kind: "tool_call",
          toolCallId,
          title: "Bash",
          toolKind: "execute",
          ...(text ? { args: { text, length: 5000 } } : {}),
        },
      },
    });
    expect(
      uncheckpointedCalls([update("a", '{"command":"rm -'), update("a", '{"command":"x"}'), update("b")] as never, "s"),
    ).toEqual([
      { toolCallId: "a", title: "Bash" },
      { toolCallId: "b", title: "Bash" },
    ]);
  });
});
