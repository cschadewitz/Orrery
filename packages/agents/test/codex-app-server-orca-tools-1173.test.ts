/**
 * ORCA's own tools on the Codex app-server route (#1173), answered without a Codex: each call
 * as `item/tool/call` brings it, on a real local host and real files.
 */
import { mkdir, mkdtemp, realpath, rm, symlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AgentSpecSchema, silentLogger, type PermissionPolicy } from "@orca/core";
import {
  answerCodexOrcaTool,
  CODEX_ORCA_NAMESPACE,
  codexOrcaToolSpecs,
  numbered,
  ORCA_READ_MAX_FILE_BYTES,
  ORCA_READ_REFUSALS,
  ORCA_STEP_REFUSALS,
  ORCA_TOOL_REFUSALS,
  type CodexOrcaToolsOptions,
  type CodexOrcaTurn,
} from "../src/codex-app-server-orca-tools.js";
import { LocalHost, openCodexAppServerSession } from "../src/index.js";

const policy = (decision: "allow" | "ask" | "deny", rules: PermissionPolicy["rules"] = []): PermissionPolicy => ({
  default: decision,
  rules,
});

describe("ORCA's own tools for Codex (#1173)", () => {
  let root: string;
  let work: string;
  let file: string;
  let live: boolean;
  let reads: number;
  let current: PermissionPolicy;
  let records: unknown[];
  let decisions: string[];
  let emitted: unknown[];
  const controller = new AbortController();
  const turn = (): CodexOrcaTurn => ({
    id: "turn-1",
    signal: controller.signal,
    live: () => live,
    deliverables: [{ kind: "file", name: "report", path: join(work, "report.md"), required: true }],
  });

  beforeEach(async () => {
    root = await realpath(await mkdtemp(join(tmpdir(), "orca-1173-unit-")));
    work = join(root, "work");
    await mkdir(work);
    file = join(work, "a.txt");
    await writeFile(file, "one\ntwo\nthree\n");
    live = true;
    reads = 0;
    current = policy("allow");
    records = [];
    decisions = [];
    emitted = [];
  });
  afterEach(() => rm(root, { recursive: true, force: true }));

  const options = (more: Partial<CodexOrcaToolsOptions> = {}): CodexOrcaToolsOptions => {
    const host = new LocalHost({ id: "local", type: "local" });
    const bound = host.fs.bound!;
    (host.fs as { bound: typeof bound }).bound = {
      ...bound,
      read: (b, o) => {
        reads++;
        return bound.read(b, o);
      },
    };
    return {
      sessionId: "sess",
      threadId: () => "thr",
      liveTurn: async (id) => (id === "turn-1" && live ? turn() : undefined),
      roots: [work],
      protectedPaths: { readOnly: [], noAccess: [join(work, ".orca")], agentAreas: [] },
      host,
      policy: async () => current,
      scope: { workspaceCwd: work },
      read: {
        recordFsOperation: async (record) => {
          records.push(record);
          return async (outcome) => {
            records.push(outcome);
          };
        },
      },
      onPermission: (info) => decisions.push(info.decision),
      emit: (u) => emitted.push(u),
      logger: silentLogger,
      ...more,
    };
  };
  const call = (tool: string, args: unknown, more: Record<string, unknown> = {}) => ({
    threadId: "thr",
    turnId: "turn-1",
    callId: "call_1",
    namespace: CODEX_ORCA_NAMESPACE,
    tool,
    arguments: args,
    ...more,
  });
  const text = (r: { contentItems: { type: string; text?: string }[] }) => r.contentItems[0]!.text;

  it("declares one namespace, orca, with the plan and deliverable tools, and the read only when admitted", () => {
    const [steps] = codexOrcaToolSpecs({ read: false });
    expect((steps as { tools: { name: string }[] }).tools.map((t) => t.name)).toEqual([
      "update_plan",
      "report_deliverable",
    ]);
    const [spec] = codexOrcaToolSpecs({ read: true });
    expect(spec).toMatchObject({ type: "namespace", name: "orca" });
    expect((spec as { tools: { name: string }[] }).tools.map((t) => t.name)).toEqual([
      "read_file",
      "update_plan",
      "report_deliverable",
    ]);
  });

  it("reads an allowed file, recording it before and after", async () => {
    const r = await answerCodexOrcaTool(options(), call("read_file", { file_path: file, offset: 2, limit: 1 }));
    expect(r).toEqual({
      success: true,
      contentItems: [{ type: "inputText", text: expect.stringContaining("     2\ttwo") }],
    });
    expect(reads).toBe(1);
    expect(records).toEqual([
      expect.objectContaining({ turnId: "turn-1", display: "a.txt", decision: "allow" }),
      "completed",
    ]);
  });

  it("refuses without I/O: denied, protected, outside, bad input, no live turn, another thread", async () => {
    const cases: [() => Promise<{ success: boolean; contentItems: { type: string; text?: string }[] }>, string][] = [
      [
        () => {
          current = policy("deny");
          return answerCodexOrcaTool(options(), call("read_file", { file_path: file }));
        },
        ORCA_READ_REFUSALS.denied,
      ],
      [
        () => answerCodexOrcaTool(options(), call("read_file", { file_path: join(work, ".orca", "k") })),
        ORCA_READ_REFUSALS.protected,
      ],
      [
        () => answerCodexOrcaTool(options(), call("read_file", { file_path: "/etc/hostname" })),
        ORCA_READ_REFUSALS.outside,
      ],
      [() => answerCodexOrcaTool(options(), call("read_file", { file_path: "a.txt" })), ORCA_READ_REFUSALS.badInput],
      [
        () => answerCodexOrcaTool(options(), call("read_file", { file_path: file, limit: 0 })),
        ORCA_READ_REFUSALS.badInput,
      ],
      [
        () => answerCodexOrcaTool(options(), call("read_file", { file_path: file }, { turnId: "old" })),
        ORCA_READ_REFUSALS.noTurn,
      ],
      [
        () => answerCodexOrcaTool(options(), call("read_file", { file_path: file }, { threadId: "sub" })),
        ORCA_TOOL_REFUSALS.otherThread,
      ],
      [
        () => answerCodexOrcaTool(options(), call("read_file", { file_path: file }, { namespace: null })),
        ORCA_TOOL_REFUSALS.unknown,
      ],
      [() => answerCodexOrcaTool(options(), call("shell", {})), ORCA_TOOL_REFUSALS.unknown],
      [() => answerCodexOrcaTool(undefined, call("read_file", { file_path: file })), ORCA_TOOL_REFUSALS.off],
    ];
    for (const [run, why] of cases) {
      current = policy("allow");
      const r = await run();
      expect(r.success, why).toBe(false);
      expect(text(r)).toBe(why);
    }
    expect(reads).toBe(0);
    expect(records).toEqual([]);
  });

  it("decides a link out of the workspace as written first, and only then says where it leads", async () => {
    await symlink("/etc/hostname", join(work, "out"));
    current = policy("deny");
    let r = await answerCodexOrcaTool(options(), call("read_file", { file_path: join(work, "out") }));
    expect(text(r)).toBe(ORCA_READ_REFUSALS.denied);
    current = policy("allow");
    r = await answerCodexOrcaTool(options(), call("read_file", { file_path: join(work, "out") }));
    expect(text(r)).toBe(ORCA_READ_REFUSALS.outsideLinked);
    expect(reads).toBe(0);
  });

  it("refuses a file larger than ORCA reads, after the policy", async () => {
    const big = join(work, "big.bin");
    await writeFile(big, Buffer.alloc(ORCA_READ_MAX_FILE_BYTES + 1, 97));
    const r = await answerCodexOrcaTool(options(), call("read_file", { file_path: big }));
    expect(text(r)).toBe(ORCA_READ_REFUSALS.tooLarge);
    expect(records.at(-1)).toBe("failed");
  });

  it("does not start a read the policy stopped allowing once it was recorded", async () => {
    const o = options({
      read: {
        recordFsOperation: async () => {
          current = policy("deny");
          return async (outcome) => {
            records.push(outcome);
          };
        },
      },
    });
    const r = await answerCodexOrcaTool(o, call("read_file", { file_path: file }));
    expect(text(r)).toBe(ORCA_READ_REFUSALS.changed);
    expect(reads).toBe(0);
    expect(records).toEqual(["not-dispatched"]);
  });

  it("withholds the contents when the turn ended during the read", async () => {
    const o = options({
      read: {
        recordFsOperation: async () => async (outcome) => {
          records.push(outcome);
          live = false;
        },
      },
    });
    const r = await answerCodexOrcaTool(o, call("read_file", { file_path: file }));
    expect(text(r)).toBe(ORCA_READ_REFUSALS.withheld);
    expect(reads).toBe(1);
    expect(records).toEqual(["completed"]);
  });

  it("refuses a read that is not admitted, or has no recorder, before looking at anything", async () => {
    const policyRead = vi.fn(async () => current);
    const liveTurn = vi.fn(async () => turn());
    for (const read of [undefined, {}, { recordFsOperation: "no" }] as unknown[]) {
      const r = await answerCodexOrcaTool(
        options({ read: read as CodexOrcaToolsOptions["read"], policy: policyRead, liveTurn }),
        call("read_file", { file_path: file }),
      );
      expect(r).toEqual({ success: false, contentItems: [{ type: "inputText", text: ORCA_TOOL_REFUSALS.readOff }] });
    }
    // Not the turn, not the policy, not the file: nothing.
    expect(liveTurn).not.toHaveBeenCalled();
    expect(policyRead).not.toHaveBeenCalled();
    expect(reads).toBe(0);
    expect(records).toEqual([]);
    expect(decisions).toEqual(["fs:read-not-admitted", "fs:read-not-admitted", "fs:read-not-admitted"]);
    // The step tools still answer in such a session.
    const plan = await answerCodexOrcaTool(
      options({ read: undefined }),
      call("update_plan", { entries: [{ content: "a", status: "pending" }] }),
    );
    expect(plan.success).toBe(true);
  });

  it("refuses a read whose recorder hands back no outcome recorder, before I/O", async () => {
    const r = await answerCodexOrcaTool(
      options({ read: { recordFsOperation: async () => undefined as never } }),
      call("read_file", { file_path: file }),
    );
    expect(text(r)).toBe(ORCA_READ_REFUSALS.unrecorded);
    expect(reads).toBe(0);
  });

  it("refuses to open a session that admits the read without its record", async () => {
    await expect(
      openCodexAppServerSession({
        host: new LocalHost({ id: "local", type: "local" }),
        agent: AgentSpecSchema.parse({ id: "codex", command: "codex", driver: "codex-app-server" }),
        cwd: work,
        thread: { approvalPolicy: "on-request", sandbox: "workspace-write" },
        orcaTools: { read: true },
      }),
    ).rejects.toMatchObject({ code: "NOT_SUPPORTED", details: { reason: "codex-orca-read-unrecorded" } });
  });

  it("refuses a read that no one could record", async () => {
    const r = await answerCodexOrcaTool(
      options({ read: { recordFsOperation: () => Promise.reject(new Error("store down")) } }),
      call("read_file", { file_path: file }),
    );
    expect(text(r)).toBe(ORCA_READ_REFUSALS.unrecorded);
    expect(reads).toBe(0);
  });

  it("asks a person with one-time options, and fails the turn when the answerer fails", async () => {
    current = policy("ask");
    const r = await answerCodexOrcaTool(
      options({ askPermission: async () => undefined }),
      call("read_file", { file_path: file }),
    );
    expect(text(r)).toBe(ORCA_READ_REFUSALS.unanswered);
    const none = await answerCodexOrcaTool(options(), call("read_file", { file_path: file }));
    expect(text(none)).toBe(ORCA_READ_REFUSALS.noAnswerer);
    const onAskFailed = vi.fn();
    const failed = await answerCodexOrcaTool(
      options({ askPermission: () => Promise.reject(new Error("no ui")), onAskFailed }),
      call("read_file", { file_path: file }),
    );
    expect(text(failed)).toBe(ORCA_READ_REFUSALS.failed);
    expect(onAskFailed).toHaveBeenCalledWith("turn-1", expect.any(Error));
    // A person's allow does not hold once the policy denies it.
    const allowed = await answerCodexOrcaTool(
      options({
        askPermission: async () => {
          current = policy("deny");
          return "accept";
        },
      }),
      call("read_file", { file_path: file }),
    );
    expect(text(allowed)).toBe(ORCA_READ_REFUSALS.changed);
    expect(reads).toBe(0);
    expect(decisions).toContain("fs:ask:allow_once:denied-since");
  });

  it("replaces the plan, and checks each entry", async () => {
    const ok = await answerCodexOrcaTool(
      options(),
      call("update_plan", {
        entries: [
          { content: "a", status: "completed" },
          { content: "b", status: "pending", priority: "low" },
        ],
      }),
    );
    expect(text(ok)).toBe("Plan updated: 2 entries, 1 completed.");
    expect(emitted).toEqual([
      {
        sessionUpdate: "plan",
        entries: [
          { content: "a", status: "completed", priority: "medium" },
          { content: "b", status: "pending", priority: "low" },
        ],
      },
    ]);
    for (const bad of [
      {},
      { entries: [] },
      { entries: [{ content: " ", status: "pending" }] },
      { entries: [{ content: "a", status: "done" }] },
    ])
      expect(text(await answerCodexOrcaTool(options(), call("update_plan", bad)))).toBe(ORCA_STEP_REFUSALS.badPlan);
    live = false;
    expect(
      text(
        await answerCodexOrcaTool(options(), call("update_plan", { entries: [{ content: "a", status: "pending" }] })),
      ),
    ).toBe(ORCA_STEP_REFUSALS.noTurn);
    expect(emitted).toHaveLength(1);
  });

  it("reports a deliverable only once its file is there, and names the step's deliverables otherwise", async () => {
    const report = join(work, "report.md");
    let r = await answerCodexOrcaTool(options(), call("report_deliverable", { deliverable: "report" }));
    expect(text(r)).toBe(`Nothing is at ${report} yet. Write the deliverable there first, then report it.`);
    r = await answerCodexOrcaTool(options(), call("report_deliverable", { deliverable: "other" }));
    expect(text(r)).toBe(`${ORCA_STEP_REFUSALS.badReport} This step's deliverables: report.`);
    await writeFile(report, "# r\n");
    r = await answerCodexOrcaTool(options(), call("report_deliverable", { deliverable: report, note: "done" }));
    expect(r.success).toBe(true);
    expect(emitted).toEqual([
      expect.objectContaining({
        sessionUpdate: "tool_call_update",
        toolCallId: "call_1",
        title: "Deliverable reported: report",
        _meta: { orca: { deliverableReported: { path: report, name: "report" } } },
      }),
    ]);
  });

  it("numbers lines from the offset and says where to read on", () => {
    expect(numbered("a\nb\nc\n", 2, 1)).toBe(
      "     2\tb\n<system-reminder>Showing lines 2-2 of 3; read on with offset 3.</system-reminder>",
    );
    expect(numbered("", 1, 10)).toContain("empty");
    expect(numbered("a\n", 5, 1)).toContain("past its end");
  });
});
