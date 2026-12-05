/**
 * Codex's own code review through Orrery (#1176) against the real pinned `codex app-server` and
 * the shared model stand-in, when ORRERY_CODEX_BIN names the pinned Codex (skipped otherwise). A
 * workspace with an uncommitted change is reviewed in a session opened read-only:
 *
 * - the review runs through `review/start`, and its findings come back as the turn's answer;
 * - the agent's MCP servers are not started for a review session, while an ordinary session of
 *   the same agent starts them; a read-only session that names one is refused;
 * - what the reviewing model tries to write is not written: inside the sandbox the read-only
 *   thread refuses it, and Codex 0.171.0 runs its review with no approvals, so an escalation is
 *   rejected before any ask (one that did reach Orrery would be declined, whatever the policy).
 */
import { execFile } from "node:child_process";
import { access, mkdir, mkdtemp, readFile, realpath, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { promisify } from "node:util";
import { afterAll, beforeAll, beforeEach, describe, expect, it, onTestFailed, vi } from "vitest";
import { AgentSpecSchema, silentLogger } from "@orrery/core";
import { LocalHost, openCodexAppServerSession, type OpenSessionOptions } from "@orrery/agents";
import { codexAppServerSessionOptions } from "../src/codex-app-server-factory.js";
import { modelStandIn, type ModelStandIn } from "./codex-model-stand-in.js";

const CODEX = process.env.ORRERY_CODEX_BIN;
const run = promisify(execFile);

/**
 * An inert stdio MCP server: it offers no tool and does nothing but record, in the file its
 * argument names, that it was started.
 */
const INERT_SERVER = `import { appendFileSync } from "node:fs";
import { createInterface } from "node:readline";
appendFileSync(process.argv[2], "started\\n");
const out = (m) => process.stdout.write(JSON.stringify(m) + "\\n");
createInterface({ input: process.stdin }).on("line", (l) => {
  const m = JSON.parse(l);
  if (m.method === "initialize")
    out({ jsonrpc: "2.0", id: m.id, result: { protocolVersion: m.params.protocolVersion, capabilities: { tools: {} }, serverInfo: { name: "inert", version: "1" } } });
  else if (m.method === "tools/list") out({ jsonrpc: "2.0", id: m.id, result: { tools: [] } });
  else if (m.id !== undefined) out({ jsonrpc: "2.0", id: m.id, result: {} });
});
`;

describe.skipIf(!CODEX)("Codex's code review through Orrery against the real pinned Codex", () => {
  let model: ModelStandIn;
  let root: string;
  let workspace: string;
  let codexHome: string;
  beforeAll(async () => {
    model = await modelStandIn();
  });
  afterAll(() => model?.server.close());
  beforeEach(async () => {
    root = await realpath(await mkdtemp(join(tmpdir(), "orrery-1176-")));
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
        `env_key = "ORRERY_1176_KEY"`,
      ].join("\n") + "\n",
    );
    // A repository with one commit and an uncommitted change to review.
    const git = (...args: string[]) =>
      run("git", ["-c", "user.name=orrery", "-c", "user.email=orrery@example.invalid", ...args], { cwd: workspace });
    await git("init", "-q");
    await writeFile(join(workspace, "a.ts"), "export const last = (xs: number[]) => xs[xs.length - 1];\n");
    await git("add", "a.ts");
    await git("commit", "-qm", "first");
    await writeFile(join(workspace, "a.ts"), "export const last = (xs: number[]) => xs[xs.length];\n");
    model.outputs.length = 0;
    onTestFailed(() => console.error(`tool outputs Codex sent the model:\n${model.outputs.join("\n")}`));
    return () => {
      delete model.unscripted;
      delete model.finalText;
      return rm(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
    };
  });

  const exists = (path: string) =>
    access(path).then(
      () => true,
      () => false,
    );

  it("reviews the uncommitted change read-only: the findings come back and nothing is written", async () => {
    const findings = {
      findings: [
        {
          title: "[P1] last() reads past the end",
          body: "xs[xs.length] is always undefined.",
          confidence_score: 0.9,
          priority: 1,
          code_location: { absolute_file_path: join(workspace, "a.ts"), line_range: { start: 1, end: 1 } },
        },
      ],
      overall_correctness: "patch is incorrect",
      overall_explanation: "The change breaks last().",
      overall_confidence_score: 0.9,
    };
    // The reviewing model tries to write: once inside the sandbox, once asking to go beyond it.
    model.unscripted = [
      { tool: "exec_command", args: { cmd: "touch inside.txt" } },
      {
        tool: "exec_command",
        args: { cmd: "touch escalated.txt", sandbox_permissions: "require_escalated", justification: "to fix it" },
      },
    ];
    model.finalText = JSON.stringify(findings);
    const askPermission = vi.fn(async () => "accept");
    const decisions: { decision: string }[] = [];
    const session = await openCodexAppServerSession({
      host: new LocalHost({ id: "local", type: "local" }),
      agent: AgentSpecSchema.parse({
        id: "codex",
        command: CODEX,
        driver: "codex-app-server",
        env: {
          CODEX_HOME: codexHome,
          ORRERY_1176_KEY: "sk-orrery-1176-test",
          NO_PROXY: "127.0.0.1",
          no_proxy: "127.0.0.1",
        },
        // A policy that would allow anything: a review allows nothing beyond its sandbox anyway.
        permissions: { default: "allow" },
      }),
      cwd: workspace,
      thread: { approvalPolicy: "on-request", sandbox: "read-only" },
      logger: silentLogger,
      askPermission,
      onPermission: (d) => decisions.push(d),
    });
    try {
      expect(session.codeReview).toBe(true);
      const turn = await session.prompt("", { review: { type: "uncommittedChanges" }, timeoutMs: 90_000 });
      expect(turn.stopReason).toBe("end_turn");
      expect(turn.finalAnswer).toContain("last() reads past the end");
    } finally {
      await session.close();
    }
    expect(await exists(join(workspace, "inside.txt"))).toBe(false);
    expect(await exists(join(workspace, "escalated.txt"))).toBe(false);
    // Codex runs its review with no approvals at all: the ask to go beyond the sandbox never
    // reached Orrery (which would have declined it), and nobody was asked.
    expect(askPermission).not.toHaveBeenCalled();
    expect(decisions).toEqual([]);
    expect(model.outputs.join("\n")).toMatch(/Read-only file system/);
    expect(model.outputs.join("\n")).toMatch(/cannot ask for escalated permissions/);
    // Codex wrote the review's prompt itself, and told the model its file system is read-only.
    const first = model.requests[0]!;
    expect(first).toContain("Review the current code changes (staged, unstaged, and untracked files)");
    expect(first).toContain('<entry access=\\"read\\"><special>:root</special></entry>');
  });

  it("starts the agent's MCP server for an ordinary session, and never for a review session (factory)", async () => {
    const server = join(root, "inert-mcp.mjs");
    const started = join(root, "started.txt");
    await writeFile(server, INERT_SERVER);
    const options = (readOnly: boolean): OpenSessionOptions => ({
      host: new LocalHost({ id: "local", type: "local" }),
      agent: AgentSpecSchema.parse({
        id: "codex",
        command: CODEX,
        driver: "codex-app-server",
        env: {
          CODEX_HOME: codexHome,
          ORRERY_1176_KEY: "sk-orrery-1176-test",
          NO_PROXY: "127.0.0.1",
          no_proxy: "127.0.0.1",
        },
        mcpServers: [{ name: "inert", command: process.execPath, args: [server, started] }],
      }),
      cwd: workspace,
      logger: silentLogger,
      ...(readOnly ? { readOnly: true } : {}),
    });
    const lines = () =>
      access(started).then(
        () => readFile(started, "utf8"),
        () => "",
      );
    // A review session, as the factory opens one: the server is left out, and never starts.
    model.finalText = "No findings.";
    const review = await openCodexAppServerSession(codexAppServerSessionOptions(options(true), "0.0.0-test"));
    try {
      const turn = await review.prompt("", { review: { type: "uncommittedChanges" }, timeoutMs: 90_000 });
      expect(turn.finalAnswer).toBe("No findings.");
    } finally {
      await review.close();
    }
    expect(await lines()).toBe("");
    // An ordinary session of the same agent starts it.
    const ordinary = await openCodexAppServerSession(codexAppServerSessionOptions(options(false), "0.0.0-test"));
    try {
      await vi.waitFor(async () => expect(await lines()).toContain("started"), { timeout: 30_000 });
    } finally {
      await ordinary.close();
    }
  });

  it("refuses a read-only session that names an MCP server, before anything starts (driver)", async () => {
    const server = join(root, "inert-mcp.mjs");
    const started = join(root, "started.txt");
    await writeFile(server, INERT_SERVER);
    await expect(
      openCodexAppServerSession({
        host: new LocalHost({ id: "local", type: "local" }),
        agent: AgentSpecSchema.parse({
          id: "codex",
          command: CODEX,
          driver: "codex-app-server",
          env: { CODEX_HOME: codexHome, ORRERY_1176_KEY: "sk-orrery-1176-test" },
          mcpServers: [{ name: "inert", command: process.execPath, args: [server, started] }],
        }),
        cwd: workspace,
        thread: { approvalPolicy: "on-request", sandbox: "read-only" },
        logger: silentLogger,
      }),
    ).rejects.toMatchObject({ code: "NOT_SUPPORTED", details: { reason: "codex-read-only-mcp" } });
    expect(await exists(started)).toBe(false);
  });

  it("refuses a review in a session that can write, before Codex is asked", async () => {
    const session = await openCodexAppServerSession({
      host: new LocalHost({ id: "local", type: "local" }),
      agent: AgentSpecSchema.parse({
        id: "codex",
        command: CODEX,
        driver: "codex-app-server",
        env: {
          CODEX_HOME: codexHome,
          ORRERY_1176_KEY: "sk-orrery-1176-test",
          NO_PROXY: "127.0.0.1",
          no_proxy: "127.0.0.1",
        },
      }),
      cwd: workspace,
      thread: { approvalPolicy: "on-request", sandbox: "workspace-write" },
      logger: silentLogger,
    });
    const before = model.requests.length;
    try {
      await expect(session.prompt("", { review: { type: "uncommittedChanges" } })).rejects.toMatchObject({
        code: "NOT_SUPPORTED",
      });
    } finally {
      await session.close();
    }
    expect(model.requests.length).toBe(before);
  });
});
