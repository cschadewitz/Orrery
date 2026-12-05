/**
 * Orrery's step tools on the Claude Agent SDK route (#1142): `report_deliverable` and `update_plan`
 * on the in-process `orrery` server. An MCP client stands in for Claude; the updates the tools put
 * on the step are collected as the session's listeners would get them.
 */
import { chmod, mkdtemp, readFile, realpath, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import type * as acp from "@agentclientprotocol/sdk";
import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { InMemoryTransport } from "@modelcontextprotocol/sdk/inMemory.js";
import { silentLogger } from "@orrery/core";
import {
  CLAUDE_ORRERY_PLAN,
  LocalHost,
  ORRERY_STEP_REFUSALS,
  claudeSdkOrreryServer,
  claudeSdkPermissionBridge,
  openClaudeSdkSession,
  summarizeUpdate,
  type TurnDeliverable,
} from "../src/index.js";

let dir: string;
let client: Client | undefined;
beforeEach(async () => {
  dir = await realpath(await mkdtemp(join(tmpdir(), "orrery-claude-sdk-step-")));
});
afterEach(async () => {
  await client?.close().catch(() => undefined);
  client = undefined;
  await rm(dir, { recursive: true, force: true });
});

async function setup(
  opts: { turn?: boolean; deliverables?: TurnDeliverable[]; exists?: (path: string) => Promise<boolean> } = {},
) {
  const state = { turn: opts.turn ?? true, turnId: "turn-1" };
  const updates: acp.SessionUpdate[] = [];
  const host = new LocalHost({ id: "local", type: "local" });
  const server = claudeSdkOrreryServer({
    step: {
      liveTurn: () => (state.turn ? { id: state.turnId } : undefined),
      deliverables: () => opts.deliverables ?? [],
      exists: opts.exists ?? ((path) => host.fs.exists(path)),
      emit: (u) => updates.push(u),
      logger: silentLogger,
    },
  });
  const [clientSide, serverSide] = InMemoryTransport.createLinkedPair();
  await server.instance.connect(serverSide);
  client = new Client({ name: "claude-stand-in", version: "0" });
  await client.connect(clientSide);
  const call = async (name: string, args: Record<string, unknown>) => {
    const r = (await client!.callTool({ name, arguments: args })) as { content: { text: string }[]; isError?: boolean };
    return { text: r.content[0]!.text, isError: r.isError === true };
  };
  return { state, updates, call };
}

describe("Orrery's step tools on the Claude Agent SDK route (#1142)", () => {
  it("lists the step tools, and the read only when it is given", async () => {
    await setup();
    expect((await client!.listTools()).tools.map((t) => t.name)).toEqual(["report_deliverable", "update_plan"]);
  });

  it("puts a plan on the step as TodoWrite's would be", async () => {
    const { call, updates } = await setup();
    const r = await call("update_plan", {
      entries: [
        { content: "Read the spec", status: "completed" },
        { content: "Write the report", status: "in_progress", priority: "high" },
      ],
    });
    expect(r).toEqual({ text: "Plan updated: 2 entries, 1 completed.", isError: false });
    expect(updates).toEqual([
      {
        sessionUpdate: "plan",
        entries: [
          { content: "Read the spec", status: "completed", priority: "medium" },
          { content: "Write the report", status: "in_progress", priority: "high" },
        ],
      },
    ]);
    expect(summarizeUpdate(updates[0]!).kind).toBe("plan");
  });

  it("refuses a plan it cannot show as given, and any plan outside a live turn", async () => {
    const s = await setup();
    for (const entries of [
      [],
      [{ content: "x", status: "done" }],
      [{ content: "x".repeat(501), status: "pending" }],
      [{ content: " ", status: "pending" }],
      Array.from({ length: 51 }, () => ({ content: "x", status: "pending" })),
    ])
      expect((await s.call("update_plan", { entries })).text).toBe(ORRERY_STEP_REFUSALS.badPlan);
    s.state.turn = false;
    expect((await s.call("update_plan", { entries: [{ content: "x", status: "pending" }] })).text).toBe(
      ORRERY_STEP_REFUSALS.noTurn,
    );
    expect(s.updates).toEqual([]);
  });

  it("reports a deliverable that is written, by name or by path, as a notice on the step", async () => {
    const path = join(dir, "report.md");
    const s = await setup({ deliverables: [{ kind: "document", name: "report", path, required: true }] });
    expect((await s.call("report_deliverable", { deliverable: "report" })).text).toBe(
      `Nothing is at ${path} yet. Write the deliverable there first, then report it.`,
    );
    expect(s.updates).toEqual([]);
    await writeFile(path, "# Report\n");
    const r = await s.call("report_deliverable", { deliverable: "report", note: "The findings." });
    expect(r.isError).toBe(false);
    expect(r.text).toContain("Orrery checks every deliverable when your turn ends");
    expect(await s.call("report_deliverable", { deliverable: path })).toMatchObject({ isError: false });
    expect(s.updates[0]).toMatchObject({
      sessionUpdate: "notice",
      severity: "info",
      title: "Deliverable reported: report",
      description: "The findings.",
    });
    expect(summarizeUpdate(s.updates[0]!)).toEqual({
      kind: "notice",
      text: "Deliverable reported: report. The findings.",
    });
  });

  it("refuses a report of anything the step did not ask for, and outside a live turn", async () => {
    const path = join(dir, "report.md");
    await writeFile(path, "x");
    const none = await setup();
    expect((await none.call("report_deliverable", { deliverable: "report" })).text).toBe(
      ORRERY_STEP_REFUSALS.noDeliverables,
    );
    await client!.close();
    const s = await setup({ deliverables: [{ kind: "document", name: "report", path, required: true }] });
    const other = await s.call("report_deliverable", { deliverable: join(dir, "elsewhere.md") });
    expect(other.text).toContain("This step's deliverables: report.");
    expect((await s.call("report_deliverable", { deliverable: "report", note: "x".repeat(501) })).text).toBe(
      ORRERY_STEP_REFUSALS.badReport,
    );
    s.state.turn = false;
    expect((await s.call("report_deliverable", { deliverable: "report" })).text).toBe(ORRERY_STEP_REFUSALS.noTurn);
    expect(s.updates).toEqual([]);
  });

  it("says nothing on a later step when the reporting turn ended while the file was checked", async () => {
    const path = join(dir, "report.md");
    await writeFile(path, "x");
    let answer: (there: boolean) => void = () => undefined;
    let asked: () => void = () => undefined;
    const checking = new Promise<void>((r) => (asked = r));
    const s = await setup({
      deliverables: [{ kind: "document", name: "report", path, required: true }],
      // Inert: the host's answer waits until the test gives it.
      exists: () => {
        asked();
        return new Promise<boolean>((r) => (answer = r));
      },
    });
    const pending = s.call("report_deliverable", { deliverable: "report" });
    await checking;
    // Turn A ends and the pooled session's next step, turn B, is live by the time the host answers.
    s.state.turnId = "turn-2";
    answer(true);
    expect(await pending).toEqual({ text: ORRERY_STEP_REFUSALS.noTurn, isError: true });
    expect(s.updates).toEqual([]);
  });

  it("lets Claude call them without a policy ask, in a live turn", async () => {
    const bridge = claudeSdkPermissionBridge({
      agent: { id: "claude-sdk", permissions: { default: "deny", rules: [] } },
      sessionId: "sess_x",
      cwd: dir,
      liveTurn: () => ({ id: "turn-1", signal: new AbortController().signal }),
      parentOf: () => undefined,
      orreryTools: new Set([CLAUDE_ORRERY_PLAN]),
      logger: silentLogger,
    });
    const asked = await bridge.canUseTool(CLAUDE_ORRERY_PLAN, { entries: [] }, {
      signal: new AbortController().signal,
      toolUseID: "toolu_1",
    } as never);
    expect(asked).toMatchObject({ behavior: "allow" });
  });
});

/** A whole session, with the SDK stand-in as Claude listing the `orrery` server's tools. */
describe.runIf(process.platform !== "win32")("a Claude Agent SDK session's orrery server (#1142)", () => {
  const STAND_IN = fileURLToPath(new URL("./fixtures/claude-sdk-stand-in.mjs", import.meta.url));
  it("serves the step tools on every session with a host", async () => {
    const claude = join(dir, "claude");
    await writeFile(claude, `#!/bin/sh\nexec "${process.execPath}" "${STAND_IN}" "$@"\n`);
    await chmod(claude, 0o755);
    const session = await openClaudeSdkSession({
      agent: { id: "claude-sdk", cancelGraceMs: 2_000 },
      hostId: "local",
      cwd: dir,
      host: new LocalHost({ id: "local", type: "local" }),
      preflight: {
        executable: claude,
        env: { PATH: process.env.PATH ?? "", STAND_IN_LOG: join(dir, "claude.log"), STAND_IN_MCP_EARLY: "orrery" },
      },
      startupTimeoutMs: 10_000,
      exitGraceMs: 1_000,
      logger: silentLogger,
    });
    const logged = () => readFile(join(dir, "claude.log"), "utf8").catch(() => "");
    try {
      for (const end = Date.now() + 10_000; Date.now() < end && !(await logged()).includes('"mcp"');)
        await new Promise((r) => setTimeout(r, 50));
      const log = await logged();
      expect(log).toContain('"name":"report_deliverable"');
      expect(log).toContain('"name":"update_plan"');
      expect(log).not.toContain('"name":"read_file"');
    } finally {
      await session.close();
    }
  });
});
