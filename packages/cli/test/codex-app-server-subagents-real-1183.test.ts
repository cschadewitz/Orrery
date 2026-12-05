/**
 * Codex subagent threads through Orrery (#1183) against the real pinned `codex app-server` and the
 * shared model stand-in, when ORRERY_CODEX_BIN names the pinned Codex (skipped otherwise). With
 * Codex's subagents turned on in the user's own config, the model starts a subagent whose task
 * is a script of its own:
 *
 * - each command the subagent asks about is decided by the same policy as the parent's (a rule
 *   declines without asking, a person is asked otherwise), the ask naming the subagent;
 * - cancelling the parent turn ends the subagent's turn, so what it had still to do never runs;
 *   a command it was already running is let finish by Codex, as the parent's own is (#1299),
 *   and then the session takes no further prompt.
 */
import { access, mkdir, mkdtemp, realpath, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, beforeEach, describe, expect, it, onTestFailed } from "vitest";
import { AgentSpecSchema, silentLogger } from "@orrery/core";
import {
  LocalHost,
  openCodexAppServerSession,
  type OpenCodexAppServerSessionOptions,
  type SessionUpdateEvent,
} from "@orrery/agents";
import { modelStandIn, script, shell, type ModelStandIn, type Step } from "./codex-model-stand-in.js";

type AskRequest = Parameters<NonNullable<OpenCodexAppServerSessionOptions["askPermission"]>>[0];

const CODEX = process.env.ORRERY_CODEX_BIN;
const host = () => new LocalHost({ id: "local", type: "local" });
const escalated = (cmd: string): Step => ({
  tool: "exec_command",
  args: { cmd, sandbox_permissions: "require_escalated", justification: "the subagent's work" },
});
/** The parent starts a subagent named `worker` on `task`, then waits for it. */
const delegate = (...task: Step[]): string =>
  script(
    { tool: "spawn_agent", namespace: "collaboration", args: { message: script(...task), task_name: "worker" } },
    { tool: "wait_agent", namespace: "collaboration", args: {} },
  );

describe.skipIf(!CODEX)("Codex subagents through Orrery against the real pinned Codex", () => {
  let model: ModelStandIn;
  let root: string;
  let workspace: string;
  let codexHome: string;
  beforeAll(async () => {
    model = await modelStandIn();
  });
  afterAll(() => model?.server.close());
  beforeEach(async () => {
    root = await realpath(await mkdtemp(join(tmpdir(), "orrery-1183-")));
    workspace = join(root, "work");
    codexHome = join(root, "codex-home");
    await mkdir(workspace);
    await mkdir(codexHome);
    await writeFile(
      join(codexHome, "config.toml"),
      [
        `model = "gpt-5.5"`,
        `model_provider = "standin"`,
        // The user's own choice to let Codex start subagents.
        `[features]`,
        `multi_agent_v2 = true`,
        `[agents]`,
        `enabled = true`,
        `[model_providers.standin]`,
        `name = "standin"`,
        `base_url = "${model.url}"`,
        `wire_api = "responses"`,
        `env_key = "ORRERY_1183_KEY"`,
      ].join("\n") + "\n",
    );
    model.outputs.length = 0;
    onTestFailed(() => console.error(`tool outputs Codex sent the model:\n${model.outputs.join("\n")}`));
    return () => rm(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
  });

  const session = (answer: (req: AskRequest) => string | undefined) => {
    const asked: AskRequest[] = [];
    const updates: SessionUpdateEvent[] = [];
    const opened = openCodexAppServerSession({
      host: host(),
      agent: AgentSpecSchema.parse({
        id: "codex",
        command: CODEX,
        driver: "codex-app-server",
        env: {
          CODEX_HOME: codexHome,
          ORRERY_1183_KEY: "sk-orrery-1183-test",
          NO_PROXY: "127.0.0.1",
          no_proxy: "127.0.0.1",
        },
        permissions: {
          rules: [{ match: { kind: "execute", titlePattern: "touch ruled\\.txt" }, decision: "deny" }],
          default: "ask",
        },
      }),
      cwd: workspace,
      thread: { approvalPolicy: "on-request", sandbox: "workspace-write" },
      logger: silentLogger,
      onUpdate: (u) => updates.push(u),
      askPermission: async (req) => {
        asked.push(req);
        return answer(req);
      },
    });
    return { opened, asked, updates };
  };
  const exists = (path: string) =>
    access(path).then(
      () => true,
      () => false,
    );

  it("decides the subagent's asks by the parent's policy and names the subagent on each", async () => {
    const run = session((req) =>
      JSON.stringify(req.toolCall.rawInput).includes("allowed.txt") ? "accept" : "decline",
    );
    const s = await run.opened;
    try {
      const turn = await s.prompt(
        delegate(escalated("touch allowed.txt"), escalated("touch declined.txt"), escalated("touch ruled.txt")),
        { timeoutMs: 90_000 },
      );
      expect(turn.stopReason).toBe("end_turn");
    } finally {
      await s.close();
    }
    // The rule declined one without asking; a person was asked about the other two.
    expect(run.asked.map((r) => r.toolCall.title)).toEqual([
      expect.stringMatching(/^\/root\/worker: .*touch allowed\.txt/),
      expect.stringMatching(/^\/root\/worker: .*touch declined\.txt/),
    ]);
    expect(run.asked[0]!.toolCall._meta).toMatchObject({ orrery: { subagent: { path: "/root/worker" } } });
    expect(await exists(join(workspace, "allowed.txt"))).toBe(true);
    expect(await exists(join(workspace, "declined.txt"))).toBe(false);
    expect(await exists(join(workspace, "ruled.txt"))).toBe(false);
    // The step shows the subagent, and its commands under its name.
    const raw = run.updates.map((u) => u.raw as { sessionUpdate: string; toolCallId?: string; title?: string });
    expect(raw).toContainEqual(
      expect.objectContaining({ sessionUpdate: "tool_call", title: "Codex subagent /root/worker" }),
    );
    expect(raw.some((u) => u.sessionUpdate === "tool_call" && u.title?.startsWith("/root/worker: "))).toBe(true);
  }, 180_000);

  it("ends the subagent's turn with a cancelled parent turn, so its next command never runs", async () => {
    const run = session(() => "accept");
    const s = await run.opened;
    const controller = new AbortController();
    try {
      // Cancel once the subagent's first command shows; its second is still to come.
      const stopOnce = s.onUpdate((u) => {
        const raw = u.raw as { sessionUpdate: string; title?: string };
        if (raw.sessionUpdate === "tool_call" && raw.title?.startsWith("/root/worker: ") && raw.title.includes("sleep"))
          controller.abort("stop");
      });
      const turn = await s.prompt(delegate(shell("sleep 3"), shell("touch late.txt")), {
        timeoutMs: 90_000,
        signal: controller.signal,
      });
      stopOnce();
      expect(turn.stopReason).toBe("cancelled");
      await new Promise((r) => setTimeout(r, 5_000));
      // The subagent's turn ended: nothing it had still to do ran.
      expect(await exists(join(workspace, "late.txt"))).toBe(false);
      // Codex lets a command already running finish, as it does the parent's own (#1299): once
      // it reports that, Orrery takes no further prompt on the session.
      await expect(s.prompt(script(), { timeoutMs: 60_000 })).rejects.toMatchObject({
        details: { reason: "codex-cancel-not-carried-out" },
      });
    } finally {
      await s.close();
    }
  }, 180_000);
});
