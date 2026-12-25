/**
 * Orrery's own tools inside Codex (#1173) against the real pinned `codex app-server` and the
 * shared model stand-in, when ORRERY_CODEX_BIN names the pinned Codex (skipped otherwise). The
 * session declares them as dynamic tools (namespace `orrery`), and the scripted model calls them:
 *
 * - `orrery.read_file` the policy allows: Orrery reads through the owned fs gate (bound read, the
 *   authorization recorded before the I/O and its outcome after) and Codex hands the model the
 *   numbered contents;
 * - one the policy denies: Codex gets an error item, and Orrery performs no I/O and records none;
 * - one the policy asks about: a person's one-time allow reads it, a decline (with their reason)
 *   does not;
 * - `orrery.update_plan` and `orrery.report_deliverable` reach the step as a plan and a report;
 * - a step's session (the read not admitted) declares only the plan and deliverable tools;
 * - a resumed thread keeps the tools Codex was given, and a session that does not admit the read
 *   refuses a call to it.
 *
 * Such a session also has Codex's experimental API, so its background terminals are listed and
 * stopped here (#1652).
 */
import { mkdir, mkdtemp, realpath, rm, stat, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, beforeEach, describe, expect, it, onTestFailed, vi } from "vitest";
import { AgentSpecSchema, silentLogger } from "@orrery/core";
import {
  CODEX_ORRERY_READ_REFUSALS,
  CODEX_ORRERY_TOOL_REFUSALS,
  LocalHost,
  openCodexAppServerSession,
  type FsAuthorizationRecord,
  type OpenCodexAppServerSessionOptions,
  type SessionUpdateEvent,
} from "@orrery/agents";
import { modelStandIn, script, type ModelStandIn, type Step } from "./codex-model-stand-in.js";

type AskRequest = Parameters<NonNullable<OpenCodexAppServerSessionOptions["askPermission"]>>[0];

const CODEX = process.env.ORRERY_CODEX_BIN;
const orrery = (tool: string, args: Record<string, unknown>): Step => ({ tool, namespace: "orrery", args });

describe.skipIf(!CODEX)("Orrery's own tools inside the real pinned Codex", () => {
  let model: ModelStandIn;
  let root: string;
  let workspace: string;
  let codexHome: string;
  beforeAll(async () => {
    model = await modelStandIn();
  });
  afterAll(() => model?.server.close());
  beforeEach(async () => {
    root = await realpath(await mkdtemp(join(tmpdir(), "orrery-1173-")));
    workspace = join(root, "work");
    codexHome = join(root, "codex-home");
    await mkdir(workspace);
    await mkdir(codexHome);
    await writeFile(
      join(codexHome, "config.toml"),
      [
        `model = "gpt-5.5"`,
        `model_provider = "standin"`,
        `[model_providers.standin]`,
        `name = "standin"`,
        `base_url = "${model.url}"`,
        `wire_api = "responses"`,
        `env_key = "ORRERY_1173_KEY"`,
      ].join("\n") + "\n",
    );
    await writeFile(join(workspace, "notes.txt"), "first line\nsecond line\n");
    model.outputs.length = 0;
    model.tools.clear();
    onTestFailed(() => console.error(`tool outputs Codex sent the model:\n${model.outputs.join("\n")}`));
    return () => rm(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
  });

  const session = (o: {
    permissions: Record<string, unknown>;
    answer?: (req: AskRequest) => string | undefined;
    note?: string;
    /** `read` (the default here) admits Orrery's read explicitly; `steps` is what a step's session gets. */
    orreryTools?: "read" | "steps";
    resumeThreadId?: string;
  }) => {
    const host = new LocalHost({ id: "local", type: "local" });
    const bound = host.fs.bound!;
    const io: string[] = [];
    (host.fs as { bound: typeof bound }).bound = {
      ...bound,
      read: (binding, options) => {
        io.push("read");
        return bound.read(binding, options);
      },
    };
    const records: (FsAuthorizationRecord | string)[] = [];
    const decisions: string[] = [];
    const asked: AskRequest[] = [];
    const updates: SessionUpdateEvent[] = [];
    const options: OpenCodexAppServerSessionOptions = {
      host,
      agent: AgentSpecSchema.parse({
        id: "codex",
        command: CODEX,
        driver: "codex-app-server",
        env: {
          CODEX_HOME: codexHome,
          ORRERY_1173_KEY: "sk-orrery-1173-test",
          NO_PROXY: "127.0.0.1",
          no_proxy: "127.0.0.1",
        },
        permissions: o.permissions,
      }),
      cwd: workspace,
      thread: { approvalPolicy: "on-request", sandbox: "workspace-write" },
      logger: silentLogger,
      orreryTools: o.orreryTools === "steps" ? {} : { read: true },
      ...(o.resumeThreadId ? { resumeThreadId: o.resumeThreadId } : {}),
      recordFsOperation: async (record) => {
        records.push(record);
        return async (outcome) => {
          records.push(outcome);
        };
      },
      onPermission: (info) => decisions.push(info.decision),
      onUpdate: (e) => updates.push(e),
      ...(o.answer
        ? {
            askPermission: async (req, invocation) => {
              asked.push(req);
              if (o.note !== undefined) invocation?.onNote?.(o.note);
              return o.answer!(req);
            },
          }
        : {}),
    };
    return { opened: openCodexAppServerSession(options), io, records, decisions, asked, updates };
  };
  const allowOnce = (req: AskRequest) => req.options.find((o) => o.kind === "allow_once")?.optionId;
  const notes = () => join(workspace, "notes.txt");

  it("lists a command left running in a background terminal, and stops it (#1652)", async () => {
    const s = session({ permissions: { default: "allow" }, orreryTools: "steps", answer: allowOnce });
    const opened = await s.opened;
    const beats = join(workspace, "beats.txt");
    const size = () =>
      stat(beats).then(
        (f) => f.size,
        () => 0,
      );
    try {
      const live = opened.liveControls!;
      expect(live.kinds).toContain("stop-task");
      expect((await live.diagnostics()).tasks).toEqual([]);
      const cmd = "while :; do echo beat >> beats.txt; sleep 0.1; done";
      await opened.prompt(
        script({
          tool: "exec_command",
          args: { cmd, yield_time_ms: 500, sandbox_permissions: "require_escalated", justification: "test" },
        }),
      );
      const { tasks } = await live.diagnostics();
      expect(tasks).toEqual([
        { taskId: expect.stringMatching(/^[0-9]+$/) as string, type: "terminal", description: cmd },
      ]);
      const before = await size();
      await vi.waitFor(async () => expect(await size()).toBeGreaterThan(before), 5_000);
      await expect(live.apply({ kind: "stop-task", taskId: tasks[0]!.taskId })).resolves.toEqual({
        record: `background terminal ${tasks[0]!.taskId} stopped`,
      });
      await vi.waitFor(async () => expect((await live.diagnostics()).tasks).toEqual([]), 5_000);
      // Stopped, and not only off the list: the file no longer grows.
      const after = await size();
      await new Promise((resolve) => setTimeout(resolve, 600));
      expect(await size()).toBe(after);
      await expect(live.apply({ kind: "stop-task", taskId: tasks[0]!.taskId })).rejects.toMatchObject({
        code: "NOT_SUPPORTED",
      });
    } finally {
      await opened.close();
    }
  }, 60_000);

  it("reads a file the policy allows through Orrery's owned fs gate, and hands Codex its contents", async () => {
    const s = session({ permissions: { default: "allow", rules: [] } });
    const opened = await s.opened;
    try {
      const turn = await opened.prompt(script(orrery("read_file", { file_path: notes() })), { timeoutMs: 60_000 });
      expect(turn.stopReason).toBe("end_turn");
    } finally {
      await opened.close();
    }
    expect(model.tools.has("orrery")).toBe(true);
    expect(model.outputs).toEqual([JSON.stringify("     1\tfirst line\n     2\tsecond line")]);
    expect(s.io).toEqual(["read"]);
    // Recorded before the I/O, and how it went after.
    expect(s.records).toEqual([
      expect.objectContaining({ access: "read", display: "notes.txt", io: "bound", decision: "allow" }),
      "completed",
    ]);
    expect(s.decisions).toContain("fs:allow");
    // The run shows the call as a read, without the file's contents.
    const started = s.updates.find((u) => u.raw.sessionUpdate === "tool_call");
    expect(started?.raw).toMatchObject({ title: "orrery.read_file", kind: "read" });
    expect(JSON.stringify(s.updates.map((u) => u.raw))).not.toContain("second line");
  }, 120_000);

  it("answers a read the policy denies with an error item, and performs no I/O", async () => {
    const s = session({ permissions: { default: "deny", rules: [] } });
    const opened = await s.opened;
    try {
      await opened.prompt(script(orrery("read_file", { file_path: notes() })), { timeoutMs: 60_000 });
    } finally {
      await opened.close();
    }
    expect(model.outputs).toHaveLength(1);
    expect(model.outputs[0]).toContain(CODEX_ORRERY_READ_REFUSALS.denied);
    expect(model.outputs[0]).not.toContain("first line");
    expect(s.io).toEqual([]);
    expect(s.records).toEqual([]);
    expect(s.decisions).toContain("fs:deny");
    const ended = s.updates.filter((u) => u.raw.sessionUpdate === "tool_call_update");
    expect(ended.at(-1)?.raw).toMatchObject({ status: "failed" });
  }, 120_000);

  it("reads after a person's one-time allow, and not after their decline, which carries their reason", async () => {
    const allowed = session({ permissions: { default: "ask", rules: [] }, answer: () => "accept" });
    let opened = await allowed.opened;
    try {
      await opened.prompt(script(orrery("read_file", { file_path: notes(), offset: 2 })), { timeoutMs: 60_000 });
    } finally {
      await opened.close();
    }
    expect(allowed.asked).toHaveLength(1);
    expect(allowed.asked[0]!.toolCall).toMatchObject({ title: `Read ${notes()}`, kind: "read" });
    expect(allowed.asked[0]!.options.map((o) => o.kind)).toEqual(["allow_once", "reject_once"]);
    expect(model.outputs).toEqual([JSON.stringify("     2\tsecond line")]);
    expect(allowed.records[0]).toMatchObject({ decision: "ask:allow_once" });

    model.outputs.length = 0;
    const declined = session({
      permissions: { default: "ask", rules: [] },
      answer: () => "decline",
      note: "use the README instead",
    });
    opened = await declined.opened;
    try {
      await opened.prompt(script(orrery("read_file", { file_path: notes() })), { timeoutMs: 60_000 });
    } finally {
      await opened.close();
    }
    expect(model.outputs[0]).toContain(CODEX_ORRERY_READ_REFUSALS.declined);
    expect(model.outputs[0]).toContain("use the README instead");
    expect(declined.io).toEqual([]);
    expect(declined.records).toEqual([]);
  }, 180_000);

  it("takes the step's plan and a reported deliverable", async () => {
    const s = session({ permissions: { default: "allow", rules: [] } });
    const opened = await s.opened;
    const out = join(workspace, "out.md");
    await writeFile(out, "# result\n");
    try {
      await opened.prompt(
        script(
          orrery("update_plan", {
            entries: [
              { content: "Write the result", status: "completed" },
              { content: "Report it", status: "in_progress", priority: "high" },
            ],
          }),
          orrery("report_deliverable", { deliverable: "result", note: "the summary" }),
          orrery("report_deliverable", { deliverable: "nope" }),
        ),
        {
          timeoutMs: 60_000,
          turn: {
            runId: "r",
            stepRunId: "sr",
            delegationId: "d",
            nodeId: "n",
            attempt: 1,
            followUp: 0,
            task: "t",
            deliverables: [{ kind: "file", name: "result", path: out, required: true }],
          },
        },
      );
    } finally {
      await opened.close();
    }
    expect(model.outputs[0]).toContain("Plan updated: 2 entries, 1 completed.");
    expect(model.outputs[1]).toContain(`Reported result (${out})`);
    expect(model.outputs[2]).toContain("This step's deliverables: result.");
    const raws = s.updates.map((u) => u.raw);
    expect(raws).toContainEqual({
      sessionUpdate: "plan",
      entries: [
        { content: "Write the result", status: "completed", priority: "medium" },
        { content: "Report it", status: "in_progress", priority: "high" },
      ],
    });
    expect(raws).toContainEqual(
      expect.objectContaining({
        sessionUpdate: "tool_call_update",
        title: "Deliverable reported: result",
        _meta: { orrery: { deliverableReported: { path: out, name: "result" } } },
      }),
    );
  }, 120_000);

  it("declares only the step tools when the read is not admitted", async () => {
    const s = session({ permissions: { default: "allow", rules: [] }, orreryTools: "steps" });
    const opened = await s.opened;
    try {
      await opened.prompt(script(), { timeoutMs: 60_000 });
    } finally {
      await opened.close();
    }
    const offered = JSON.parse(model.requests.at(-1)!) as {
      tools: { type: string; name?: string; tools?: { name: string }[] }[];
    };
    const ns = offered.tools.find((t) => t.type === "namespace" && t.name === "orrery");
    expect(ns?.tools?.map((t) => t.name).sort()).toEqual(["report_deliverable", "update_plan"]);
  }, 120_000);

  it("refuses Orrery's read on a resumed thread when the session does not admit it", async () => {
    const first = session({ permissions: { default: "allow", rules: [] } });
    const opened = await first.opened;
    const threadId = opened.acpSessionId;
    try {
      // A thread Codex has run a turn on is one it keeps, with its tools.
      await opened.prompt(script(), { timeoutMs: 60_000 });
    } finally {
      await opened.close();
    }
    model.tools.clear();
    const resumed = session({
      permissions: { default: "allow", rules: [] },
      orreryTools: "steps",
      resumeThreadId: threadId,
    });
    const again = await resumed.opened;
    try {
      await again.prompt(script(orrery("read_file", { file_path: notes() })), { timeoutMs: 60_000 });
    } finally {
      await again.close();
    }
    // Codex kept the read with the thread (it was resumed, not started anew), and Orrery refused the
    // call before looking at anything.
    expect(again.acpSessionId).toBe(threadId);
    expect(model.tools.has("orrery")).toBe(true);
    expect(model.outputs[0]).toContain(CODEX_ORRERY_TOOL_REFUSALS.readOff);
    expect(resumed.decisions).toEqual(["fs:read-not-admitted"]);
    expect(resumed.io).toEqual([]);
    expect(resumed.records).toEqual([]);
  }, 180_000);
});
