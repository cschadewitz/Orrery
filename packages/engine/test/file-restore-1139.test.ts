/**
 * Restoring an interrupted step's files to its file checkpoint (#1139). A step whose session keeps
 * Claude Code's file checkpoints records, before each turn's prompt, the id the turn's message
 * goes under, and a digest of each file Claude's edit tools were about to change and had changed.
 * Reviewing the step touches no file. Restoring is the operator's own action: it opens the Claude
 * Code session again (resumed, nothing else), refuses unless every file Claude Code would put back
 * still holds what Claude's last edit left, records that it started before asking for the rewind,
 * and confirms each file by reading it again. Calls no checkpoint covers are listed.
 */
import { mkdtempSync, readFileSync, rmSync, writeFileSync, existsSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import {
  AgentRegistry,
  fileDigest,
  type AgentSession,
  type FileEditObservation,
  type FileRewindApplied,
  type FileRewindPreview,
  type OpenSessionOptions,
  type PromptOptions,
} from "@orrery/agents";
import {
  OrreryError,
  parseOrreryConfig,
  parseWorkflow,
  TemplateRegistry,
  WorkflowRegistry,
  type OrreryEventInput,
} from "@orrery/core";
import { LocalWorkspaceProvider, Orchestrator, previewRecovery } from "@orrery/engine";
import { memoryStores } from "@orrery/store";
import { uncheckpointedCalls } from "../src/file-restore.js";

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

const dirs: string[] = [];
afterEach(() => {
  for (const d of dirs.splice(0)) rmSync(d, { recursive: true, force: true });
});

interface Opened {
  options: OpenSessionOptions;
  previews: string[];
  rewinds: string[];
  prompts: PromptOptions[];
  closed: boolean;
}

interface Behaviour {
  /** What Claude Code says winding back would put back. */
  preview(checkpoint: string): Promise<FileRewindPreview>;
  /** Claude Code's rewind: by default puts back what each file held before the step. */
  rewind(checkpoint: string): Promise<FileRewindApplied>;
}

function setup() {
  const dir = mkdtempSync(join(tmpdir(), "orrery-1139-"));
  dirs.push(dir);
  const a = join(dir, "a.ts");
  const notes = join(dir, "notes.md");
  /** What each file held before the step's first edit of it (undefined: the step created it). */
  const original = new Map<string, string | undefined>([
    [a, "export const a = 1;\n"],
    [notes, undefined],
  ]);
  const putBack = () => {
    for (const [path, content] of original)
      if (content === undefined) rmSync(path, { force: true });
      else writeFileSync(path, content);
  };
  const behaviour: Behaviour = {
    preview: async () => ({ canRewind: true, files: [a, notes], insertions: 3, deletions: 1 }),
    rewind: async () => (putBack(), { canRewind: true, skippedLinks: 0 }),
  };
  const config = parseOrreryConfig({ agents: [{ id: "claude", command: "unused", roles: ["coder"] }] });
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
      const record: Opened = { options: o, previews: [], rewinds: [], prompts: [], closed: false };
      opened.push(record);
      const listeners = new Set<(o: FileEditObservation) => Promise<void> | void>();
      const tell = async (o: FileEditObservation) => {
        for (const l of listeners) await l(o);
      };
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
                observe: (listener) => (listeners.add(listener), () => void listeners.delete(listener)),
                preview: async (checkpoint: string) => (
                  record.previews.push(checkpoint),
                  behaviour.preview(checkpoint)
                ),
                rewind: async (checkpoint: string) => (record.rewinds.push(checkpoint), behaviour.rewind(checkpoint)),
              },
            }
          : {}),
        prompt: async (_input, options = {}) => {
          record.prompts.push(options);
          // Claude's Write tool, seen before and after it runs.
          await tell({ toolUseId: "toolu_w", phase: "before", path: a, digest: await fileDigest(a) });
          writeFileSync(a, "export const a = 2;\n");
          await tell({ toolUseId: "toolu_w", phase: "after", path: a, digest: await fileDigest(a) });
          return { stopReason: "end_turn" as const, durationMs: 1 };
        },
        onUpdate: () => () => {},
        cancel: async () => {},
        close: async () => void (record.closed = true),
      };
      return session;
    },
  });
  return { orchestrator, stores, opened, factory, behaviour, dir, a, notes };
}

type App = ReturnType<typeof setup>;

/**
 * A run whose interpreter died inside `work` after Claude edited `a.ts`, created `notes.md`,
 * ran a shell command and an MCP tool: the files on disk hold what Claude's edits left.
 */
async function interrupted(app: App, checkpoint: boolean = true): Promise<string> {
  writeFileSync(app.a, "export const a = 1;\n");
  const runId = await app.orchestrator.startRun({ workflowId: "single" });
  const e = (event: Omit<OrreryEventInput, "runId">) =>
    app.stores.events.append({ ...event, runId } as OrreryEventInput);
  await e({ type: "run.started", payload: {} } as never);
  await e({ type: "step.scheduled", payload: { stepRunId: "s_w", nodeId: "work", nodeType: "agent", attempt: 1 } });
  await e({ type: "step.started", payload: { stepRunId: "s_w", inputArtifactIds: [] } });
  await e({
    type: "agent.session.opened",
    payload: { stepRunId: "s_w", sessionId: "ses_a", agentId: "claude", hostId: "local", cwd: app.dir },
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
  const observed = async (toolCallId: string, phase: "before" | "after", path: string) =>
    e({
      type: "agent.file.observed",
      payload: { stepRunId: "s_w", sessionId: "ses_a", toolCallId, phase, path, digest: await fileDigest(path) },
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
  await call("t1", "Edit", "edit", { file_path: app.a });
  await observed("t1", "before", app.a);
  writeFileSync(app.a, "export const a = 2;\n");
  await observed("t1", "after", app.a);
  await call("t2", "Write", "edit", { file_path: app.notes });
  await observed("t2", "before", app.notes);
  writeFileSync(app.notes, "# notes\n");
  await observed("t2", "after", app.notes);
  await call("t3", "Bash", "execute", { command: "npm version patch" });
  await call("t4", "mcp__db__migrate", "other");
  // A second edit of a.ts: the last digest moves on, the first stays what the step began from.
  await observed("t5", "before", app.a);
  writeFileSync(app.a, "export const a = 3;\n");
  await observed("t5", "after", app.a);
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

/** The operator states nothing else writes the files until the restore ends. */
const EXCLUSIVE = { exclusive: true };

const NOT_RESTORED = [
  { toolCallId: "t3", title: "Bash", command: "npm version patch" },
  { toolCallId: "t4", title: "mcp__db__migrate" },
];

const typesOf = async (app: App, runId: string) => (await app.stores.events.read(runId)).map((e) => e.type);
const restoreEvents = async (app: App, runId: string) =>
  (await app.stores.events.read(runId)).filter((e) => e.type.startsWith("step.files."));

describe("recording a step's file checkpoint and edits (#1139)", () => {
  it("records each turn's checkpoint before the prompt, sends the same id, and records each edit's file", async () => {
    const app = setup();
    writeFileSync(app.a, "export const a = 1;\n");
    const { run } = await app.orchestrator.startAndRun({ workflowId: "single" });
    expect(run.status).toBe("completed");
    const events = await app.stores.events.read(run.id);
    const started = events.filter((e) => e.type === "agent.turn.started");
    expect(started).toHaveLength(1);
    const checkpoint = (started[0]!.payload as { fileCheckpoint?: { id: string; session: string } }).fileCheckpoint;
    expect(checkpoint?.session).toBe(CHECKPOINT.session);
    expect(app.opened[0]!.prompts[0]!.fileCheckpoint).toBe(checkpoint?.id);
    const state = await app.orchestrator.getState(run.id);
    const work = Object.values(state.steps).find((s) => s.nodeId === "work")!;
    expect(work.fileCheckpoint).toEqual(checkpoint);

    const observed = events.filter((e) => e.type === "agent.file.observed").map((e) => e.payload);
    expect(observed).toEqual([
      expect.objectContaining({ stepRunId: work.id, toolCallId: "toolu_w", phase: "before", path: app.a }),
      expect.objectContaining({ stepRunId: work.id, toolCallId: "toolu_w", phase: "after", path: app.a }),
    ]);
    expect((observed[0] as { digest: string }).digest).not.toBe((observed[1] as { digest: string }).digest);
    expect((observed[1] as { digest: string }).digest).toBe(await fileDigest(app.a));
  });

  it("a session without checkpoints gets no id, and its turns record none", async () => {
    const app = setup();
    app.factory.checkpoints = false;
    const { run } = await app.orchestrator.startAndRun({ workflowId: "single" });
    const events = await app.stores.events.read(run.id);
    expect(events.find((e) => e.type === "agent.turn.started")!.payload).not.toHaveProperty("fileCheckpoint");
    expect(events.some((e) => e.type === "agent.file.observed")).toBe(false);
    expect(app.opened[0]!.prompts[0]!.fileCheckpoint).toBeUndefined();
  });
});

describe("restoring an interrupted step's files (#1139)", () => {
  it("reviewing the step touches no file and opens no session", async () => {
    const app = setup();
    const runId = await interrupted(app);
    const preview = await previewRecovery(app.stores, runId);
    expect(preview.uncertain[0]).toMatchObject({ stepRunId: "s_w", fileCheckpoint: true });
    await app.orchestrator.reviewEffect(runId, "s_w", "abandon");
    expect(app.opened).toEqual([]);
    expect(readFileSync(app.a, "utf8")).toBe("export const a = 3;\n");
    expect(readFileSync(app.notes, "utf8")).toBe("# notes\n");
    expect(await restoreEvents(app, runId)).toEqual([]);
  });

  it("puts back exactly what each file held before the step, in the resumed session, once", async () => {
    const app = setup();
    const runId = await interrupted(app);
    const { restore, state } = await app.orchestrator.restoreFiles(runId, "s_w", {
      ...EXCLUSIVE,
      actor: { principalId: "operator" },
    });

    expect(app.opened).toHaveLength(1);
    const [session] = app.opened;
    // Claude Code's session resumed, required, where the step ran; no MCP server, no turn.
    expect(session!.options).toMatchObject({
      resumeSessionId: CHECKPOINT.session,
      requireContextRecovery: true,
      cwd: app.dir,
      agent: { id: "claude", mcpServers: [] },
    });
    expect(session!.options.host.id).toBe("local");
    expect(session!.previews).toEqual([CHECKPOINT.id]);
    expect(session!.rewinds).toEqual([CHECKPOINT.id]);
    expect(session!.prompts).toEqual([]);
    expect(session!.closed).toBe(true);

    // Byte for byte what the step began from; the file it created is gone.
    expect(readFileSync(app.a, "utf8")).toBe("export const a = 1;\n");
    expect(existsSync(app.notes)).toBe(false);

    expect(restore).toEqual({
      outcome: "restored",
      checkpoint: CHECKPOINT,
      files: [
        { path: app.a, status: "restored" },
        { path: app.notes, status: "restored" },
      ],
      skippedLinks: 0,
      notRestored: NOT_RESTORED,
    });
    const recorded = await restoreEvents(app, runId);
    expect(recorded.map((e) => e.type)).toEqual(["step.files.restore.started", "step.files.restored"]);
    expect(recorded[0]!.payload).toEqual({
      stepRunId: "s_w",
      checkpoint: CHECKPOINT,
      files: [app.a, app.notes],
      actor: { principalId: "operator" },
    });
    expect(recorded[1]!.payload).toEqual({ stepRunId: "s_w", ...restore });
    expect(state.steps.s_w!.filesRestore).toMatchObject({ state: "ended", outcome: "restored" });

    // A second restore is refused before anything is opened.
    await expect(app.orchestrator.restoreFiles(runId, "s_w", EXCLUSIVE)).rejects.toMatchObject({
      code: "RUN_STATE",
      message: expect.stringMatching(/already restored/),
    });
    expect(app.opened).toHaveLength(1);

    const after = await previewRecovery(app.stores, runId);
    expect(after.uncertain[0]?.filesRestore).toEqual({
      state: "restored",
      restored: 2,
      unconfirmed: 0,
      notRestored: 2,
    });
  });

  it("someone's edit after the interruption survives: nothing is restored and nothing is recorded", async () => {
    const app = setup();
    const runId = await interrupted(app);
    // The operator fixes a.ts by hand before restoring.
    writeFileSync(app.a, "export const a = 42; // mine\n");

    const { restore } = await app.orchestrator.restoreFiles(runId, "s_w", EXCLUSIVE);
    expect(restore).toMatchObject({
      outcome: "refused",
      files: [
        { path: app.a, status: "changed" },
        { path: app.notes, status: "ours" },
      ],
      notRestored: NOT_RESTORED,
      reason: expect.stringMatching(/^1 of the files Claude Code would put back is not as Claude's last edit left it/),
    });
    expect(app.opened[0]!.rewinds).toEqual([]);
    expect(app.opened[0]!.closed).toBe(true);
    expect(readFileSync(app.a, "utf8")).toBe("export const a = 42; // mine\n");
    expect(readFileSync(app.notes, "utf8")).toBe("# notes\n");
    expect(await restoreEvents(app, runId)).toEqual([]);

    // A refusal recorded nothing, so restoring stays open once the files are Claude's again.
    writeFileSync(app.a, "export const a = 3;\n");
    expect((await app.orchestrator.restoreFiles(runId, "s_w", EXCLUSIVE)).restore.outcome).toBe("restored");
  });

  it("refuses when Claude Code would put back a file Orrery never saw an edit of", async () => {
    const app = setup();
    const runId = await interrupted(app);
    const stranger = join(app.dir, "stranger.txt");
    writeFileSync(stranger, "not ours\n");
    app.behaviour.preview = async () => ({ canRewind: true, files: [app.a, stranger] });
    const { restore } = await app.orchestrator.restoreFiles(runId, "s_w", EXCLUSIVE);
    expect(restore.outcome).toBe("refused");
    expect(restore.files).toEqual([
      { path: app.a, status: "ours" },
      { path: stranger, status: "unobserved" },
    ]);
    expect(app.opened[0]!.rewinds).toEqual([]);
    expect(readFileSync(stranger, "utf8")).toBe("not ours\n");
  });

  it("refuses, recording nothing, when Claude Code cannot wind back or would put back nothing", async () => {
    const app = setup();
    const runId = await interrupted(app);
    app.behaviour.preview = async () => ({
      canRewind: false,
      error: "No file checkpoint found for this message.",
      files: [],
    });
    expect((await app.orchestrator.restoreFiles(runId, "s_w", EXCLUSIVE)).restore).toMatchObject({
      outcome: "refused",
      reason: "No file checkpoint found for this message.",
    });
    app.behaviour.preview = async () => ({ canRewind: true, files: [] });
    expect((await app.orchestrator.restoreFiles(runId, "s_w", EXCLUSIVE)).restore).toMatchObject({
      outcome: "refused",
      reason: expect.stringMatching(/changed no file/),
    });
    app.factory.checkpoints = false;
    expect((await app.orchestrator.restoreFiles(runId, "s_w", EXCLUSIVE)).restore).toMatchObject({
      outcome: "refused",
      reason: expect.stringMatching(/does not keep file checkpoints now/),
    });
    expect(app.opened.every((o) => o.rewinds.length === 0 && o.closed)).toBe(true);
    expect(await restoreEvents(app, runId)).toEqual([]);
  });

  it("a session that will not resume throws, with nothing written or recorded", async () => {
    const app = setup();
    const runId = await interrupted(app);
    app.factory.fail = new OrreryError("AGENT_TRANSPORT", "agent claude: could not load the earlier session");
    await expect(app.orchestrator.restoreFiles(runId, "s_w", EXCLUSIVE)).rejects.toMatchObject({
      code: "AGENT_TRANSPORT",
    });
    expect(await restoreEvents(app, runId)).toEqual([]);
    expect(readFileSync(app.a, "utf8")).toBe("export const a = 3;\n");
  });

  it("a lost answer is recorded as uncertain, and a restore whose outcome is unknown is never repeated", async () => {
    const app = setup();
    const runId = await interrupted(app);
    app.behaviour.rewind = async () => {
      throw new OrreryError("AGENT_TRANSPORT", "Claude Code exited");
    };
    const { restore } = await app.orchestrator.restoreFiles(runId, "s_w", EXCLUSIVE);
    expect(restore).toMatchObject({
      outcome: "uncertain",
      files: [
        { path: app.a, status: "unconfirmed" },
        { path: app.notes, status: "unconfirmed" },
      ],
      reason: "Claude Code exited",
    });
    expect(restore).not.toHaveProperty("skippedLinks");
    expect(await typesOf(app, runId)).toEqual(
      expect.arrayContaining(["step.files.restore.started", "step.files.restored"]),
    );
    await expect(app.orchestrator.restoreFiles(runId, "s_w", EXCLUSIVE)).rejects.toMatchObject({
      message: expect.stringMatching(/already ran \(uncertain\); check the files yourself/),
    });
    expect(app.opened).toHaveLength(1);
  });

  it("an outcome that cannot be recorded leaves the restore started, and it is not repeated", async () => {
    const app = setup();
    const runId = await interrupted(app);
    const append = app.stores.events.append.bind(app.stores.events);
    app.behaviour.rewind = async () => {
      // The rewind runs; the log refuses every write after it.
      writeFileSync(app.a, "export const a = 1;\n");
      rmSync(app.notes);
      app.stores.events.append = async () => {
        throw new Error("disk full");
      };
      return { canRewind: true, skippedLinks: 0 };
    };
    await expect(app.orchestrator.restoreFiles(runId, "s_w", EXCLUSIVE)).rejects.toThrow("disk full");
    app.stores.events.append = append;

    const types = await typesOf(app, runId);
    expect(types).toContain("step.files.restore.started");
    expect(types).not.toContain("step.files.restored");
    const state = await app.orchestrator.getState(runId);
    expect(state.steps.s_w!.filesRestore).toMatchObject({ state: "started", files: [app.a, app.notes] });
    expect((await previewRecovery(app.stores, runId)).uncertain[0]?.filesRestore?.state).toBe("started");

    await expect(app.orchestrator.restoreFiles(runId, "s_w", EXCLUSIVE)).rejects.toMatchObject({
      code: "RUN_STATE",
      message: expect.stringMatching(/outcome is unknown/),
    });
    expect(app.opened).toHaveLength(1);
  });

  it("restores nothing unless the operator says nothing else is editing the files", async () => {
    const app = setup();
    const runId = await interrupted(app);
    expect((await app.orchestrator.restoreFiles(runId, "s_w")).restore).toMatchObject({
      outcome: "refused",
      reason: expect.stringMatching(/Orrery cannot keep other writers out of the workspace/),
    });
    expect(app.opened).toEqual([]);
    expect(await restoreEvents(app, runId)).toEqual([]);
    expect(readFileSync(app.a, "utf8")).toBe("export const a = 3;\n");
  });

  it("an inert edit after the preview and before the rewind withdraws the restore, and survives", async () => {
    const app = setup();
    const runId = await interrupted(app);
    // Someone saves a.ts in the moment between the first check and the handoff to Claude Code.
    const append = app.stores.events.append.bind(app.stores.events);
    app.stores.events.append = async (event) => {
      const done = await append(event);
      if (event.type === "step.files.restore.started") writeFileSync(app.a, "export const a = 42; // mine\n");
      return done;
    };
    const { restore, state } = await app.orchestrator.restoreFiles(runId, "s_w", EXCLUSIVE);
    app.stores.events.append = append;

    expect(restore).toMatchObject({
      outcome: "withdrawn",
      files: [
        { path: app.a, status: "changed" },
        { path: app.notes, status: "ours" },
      ],
      reason: expect.stringMatching(/^changed after the restore started: 1 of the files/),
    });
    expect(app.opened[0]!.previews).toEqual([CHECKPOINT.id]);
    expect(app.opened[0]!.rewinds).toEqual([]);
    expect(readFileSync(app.a, "utf8")).toBe("export const a = 42; // mine\n");
    expect(readFileSync(app.notes, "utf8")).toBe("# notes\n");
    expect((await restoreEvents(app, runId)).map((e) => e.type)).toEqual([
      "step.files.restore.started",
      "step.files.restored",
    ]);
    expect(state.steps.s_w!.filesRestore).toMatchObject({ state: "ended", outcome: "withdrawn" });

    // Claude Code was never asked, so a later restore may be tried once the file is Claude's again.
    writeFileSync(app.a, "export const a = 3;\n");
    expect((await app.orchestrator.restoreFiles(runId, "s_w", EXCLUSIVE)).restore.outcome).toBe("restored");
    expect(readFileSync(app.a, "utf8")).toBe("export const a = 1;\n");
  });

  it("an edit made while Claude Code writes is not prevented; only one whose bytes survive shows (unconfirmed)", async () => {
    const app = setup();
    const runId = await interrupted(app);
    app.behaviour.rewind = async () => {
      writeFileSync(app.a, "export const a = 1;\n");
      rmSync(app.notes);
      // Someone saves a.ts the instant after Claude Code wrote it.
      writeFileSync(app.a, "export const a = 99; // racing\n");
      return { canRewind: true, skippedLinks: 0 };
    };
    expect((await app.orchestrator.restoreFiles(runId, "s_w", EXCLUSIVE)).restore).toMatchObject({
      outcome: "partial",
      files: [
        { path: app.a, status: "unconfirmed" },
        { path: app.notes, status: "restored" },
      ],
    });
  });

  it("an edit Claude Code overwrites during the rewind is not noticed: `restored` proves only the bytes", async () => {
    const app = setup();
    const runId = await interrupted(app);
    app.behaviour.rewind = async () => {
      // Someone saves a.ts mid-restore, and Claude Code's write then lands on top of it.
      writeFileSync(app.a, "export const a = 99; // lost\n");
      writeFileSync(app.a, "export const a = 1;\n");
      rmSync(app.notes);
      return { canRewind: true, skippedLinks: 0 };
    };
    expect((await app.orchestrator.restoreFiles(runId, "s_w", EXCLUSIVE)).restore.outcome).toBe("restored");
  });

  it("tells a refused rewind that changed nothing (failed) from one that put back only some files (partial)", async () => {
    const refused = setup();
    const a = await interrupted(refused);
    refused.behaviour.rewind = async () => ({ canRewind: false, error: "Rewind failed" });
    expect((await refused.orchestrator.restoreFiles(a, "s_w", EXCLUSIVE)).restore).toMatchObject({
      outcome: "failed",
      reason: "Rewind failed",
      files: [
        { path: refused.a, status: "unconfirmed" },
        { path: refused.notes, status: "unconfirmed" },
      ],
    });
    expect(readFileSync(refused.a, "utf8")).toBe("export const a = 3;\n");

    const some = setup();
    const b = await interrupted(some);
    some.behaviour.rewind = async () => (
      writeFileSync(some.a, "export const a = 1;\n"),
      { canRewind: true, skippedLinks: 1 }
    );
    expect((await some.orchestrator.restoreFiles(b, "s_w", EXCLUSIVE)).restore).toMatchObject({
      outcome: "partial",
      skippedLinks: 1,
      files: [
        { path: some.a, status: "restored" },
        { path: some.notes, status: "unconfirmed" },
      ],
    });
  });

  it("refuses a step without a checkpoint, one that finished, and one the run went on after", async () => {
    const none = setup();
    const a = await interrupted(none, false);
    await expect(none.orchestrator.restoreFiles(a, "s_w", EXCLUSIVE)).rejects.toMatchObject({
      code: "RUN_STATE",
      message: expect.stringMatching(/no file checkpoint/),
    });
    expect(none.opened).toEqual([]);

    const done = setup();
    writeFileSync(done.a, "export const a = 1;\n");
    const { run } = await done.orchestrator.startAndRun({ workflowId: "single" });
    const work = Object.values((await done.orchestrator.getState(run.id)).steps).find((s) => s.nodeId === "work")!;
    await expect(done.orchestrator.restoreFiles(run.id, work.id, EXCLUSIVE)).rejects.toMatchObject({
      code: "RUN_STATE",
      message: expect.stringMatching(/only an interrupted step/),
    });
    expect(done.opened).toHaveLength(1);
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
