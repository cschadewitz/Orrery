/**
 * What a stopped command's sandbox leaves in the workspace (#1068), with the real pinned
 * `codex app-server` and the shared model stand-in, when ORRERY_CODEX_BIN names the pinned Codex
 * (skipped otherwise). A command runs in Codex's own workspace-write sandbox, which makes empty
 * `.agents`, `.aws`, `.codex` and `.git` directories for the run. Codex kills it when the turn is
 * cancelled, when its terminal is stopped and when the session closes, and leaves them; once the
 * session is closed, Orrery has removed them. A directory of the workspace's own stays, empty or
 * not. The ACP route's case is `shell-cancel` in `codex-installed-evidence-1026.test.ts`.
 */
import { mkdir, mkdtemp, readdir, realpath, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { AgentSpecSchema, silentLogger } from "@orrery/core";
import { LocalHost, openCodexAppServerSession } from "@orrery/agents";
import { modelStandIn, script, type ModelStandIn } from "./codex-model-stand-in.js";

const CODEX = process.env.ORRERY_CODEX_BIN;
const MADE = [".agents", ".aws", ".codex", ".git"];

describe.skipIf(!CODEX)("what a stopped command's sandbox leaves, with the real pinned Codex (#1068)", () => {
  let model: ModelStandIn;
  let root: string;
  let workspace: string;
  let codexHome: string;
  beforeAll(async () => {
    model = await modelStandIn();
  });
  afterAll(() => model?.server.close());
  beforeEach(async () => {
    root = await realpath(await mkdtemp(join(tmpdir(), "orrery-1068-")));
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
        `env_key = "ORRERY_1068_KEY"`,
      ].join("\n") + "\n",
    );
    return () => rm(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
  });

  const open = () =>
    openCodexAppServerSession({
      host: new LocalHost({ id: "local", type: "local" }),
      agent: AgentSpecSchema.parse({
        id: "codex",
        command: CODEX,
        driver: "codex-app-server",
        env: {
          CODEX_HOME: codexHome,
          ORRERY_1068_KEY: "sk-orrery-1068-test",
          NO_PROXY: "127.0.0.1",
          no_proxy: "127.0.0.1",
        },
        permissions: { default: "allow" },
      }),
      cwd: workspace,
      thread: { approvalPolicy: "on-request", sandbox: "workspace-write" },
      logger: silentLogger,
      // For the experimental API, which stopping a terminal needs (#1652).
      orreryTools: {},
    });
  const files = async () => (await readdir(workspace)).sort();
  /** Starts a command in the sandbox and returns once it runs, with the prompt's own end. */
  const running = async (session: Awaited<ReturnType<typeof open>>, yieldMs: number) => {
    const cmd = "echo started > started.txt; sleep 30; echo done > done.txt";
    const turn = session.prompt(script({ tool: "exec_command", args: { cmd, yield_time_ms: yieldMs } }));
    void turn.catch(() => undefined);
    await vi.waitFor(async () => expect(await files()).toContain("started.txt"), 20_000);
    expect(await files()).toEqual(expect.arrayContaining(MADE));
    return { turn };
  };

  it("clears the workspace after a cancelled turn", async () => {
    const session = await open();
    try {
      const { turn } = await running(session, 25_000);
      await session.cancel();
      await turn.catch(() => undefined);
    } finally {
      await session.close();
    }
    expect(await files()).toEqual(["started.txt"]);
  }, 60_000);

  it("clears it after a background terminal is stopped, or still runs when the session closes", async () => {
    for (const stop of [true, false]) {
      const session = await open();
      try {
        await (
          await running(session, 500)
        ).turn;
        if (stop) {
          const live = session.liveControls!;
          const { tasks } = await live.diagnostics();
          await live.apply({ kind: "stop-task", taskId: tasks[0]!.taskId });
        }
      } finally {
        await session.close();
      }
      expect(await files()).toEqual(["started.txt"]);
      await rm(join(workspace, "started.txt"));
    }
  }, 90_000);

  it("keeps an empty directory of that name that was there before", async () => {
    await mkdir(join(workspace, ".codex"));
    const session = await open();
    try {
      const { turn } = await running(session, 25_000);
      await session.cancel();
      await turn.catch(() => undefined);
    } finally {
      await session.close();
    }
    expect(await files()).toEqual([".codex", "started.txt"]);
  }, 60_000);
});
