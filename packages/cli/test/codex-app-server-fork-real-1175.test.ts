/**
 * Forking and rewinding a Codex thread (#1175) against the real pinned `codex app-server` and the
 * shared model stand-in, when ORRERY_CODEX_BIN names the pinned Codex (skipped otherwise):
 *
 * - a fork keeps the source's turns up to its fork point, and the fork and the source go on
 *   independently of each other;
 * - a rewind (`thread/revert`) drops the later turns from what the model sees next, and leaves
 *   the files those turns wrote as they are: Codex restores no files;
 * - a fork's token totals start from its source's at the fork point, which is what a run's usage
 *   takes off so that nothing is counted twice (#345).
 */
import { access, mkdir, mkdtemp, readFile, realpath, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, beforeEach, describe, expect, it, onTestFailed } from "vitest";
import { AgentSpecSchema, silentLogger } from "@orrery/core";
import { LocalHost, openCodexAppServerSession, type CodexFork } from "@orrery/agents";
import { modelStandIn, script, type ModelStandIn, type Step } from "./codex-model-stand-in.js";

const CODEX = process.env.ORRERY_CODEX_BIN;

/** A command the model asks to run outside the sandbox, which Orrery's answerer allows. */
const escalated = (cmd: string): Step => ({
  tool: "exec_command",
  args: { cmd, sandbox_permissions: "require_escalated", justification: "Orrery's fork test" },
});

describe.skipIf(!CODEX)("forking and rewinding a thread against the real pinned Codex", () => {
  let model: ModelStandIn;
  let root: string;
  let codexHome: string;
  beforeAll(async () => {
    model = await modelStandIn();
  });
  afterAll(() => model?.server.close());
  beforeEach(async () => {
    root = await realpath(await mkdtemp(join(tmpdir(), "orrery-1175-")));
    codexHome = join(root, "codex-home");
    await mkdir(codexHome);
    await mkdir(join(root, "work"));
    await mkdir(join(root, "fork"));
    await writeFile(
      join(codexHome, "config.toml"),
      [
        `model = "gpt-5.5"`,
        `model_provider = "standin"`,
        `[model_providers.standin]`,
        `name = "standin"`,
        `base_url = "${model.url}"`,
        `wire_api = "responses"`,
        `env_key = "ORRERY_1175_KEY"`,
      ].join("\n") + "\n",
    );
    model.requests.length = 0;
    onTestFailed(() => console.error(`tool outputs Codex sent the model:\n${model.outputs.join("\n")}`));
    return () => rm(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
  });

  const open = (cwd: string, fork?: CodexFork) =>
    openCodexAppServerSession({
      host: new LocalHost({ id: "local", type: "local" }),
      agent: AgentSpecSchema.parse({
        id: "codex",
        command: CODEX,
        driver: "codex-app-server",
        env: {
          CODEX_HOME: codexHome,
          ORRERY_1175_KEY: "sk-orrery-1175-test",
          NO_PROXY: "127.0.0.1",
          no_proxy: "127.0.0.1",
        },
        permissions: { default: "ask" },
      }),
      cwd,
      thread: { approvalPolicy: "on-request", sandbox: "workspace-write" },
      logger: silentLogger,
      askPermission: async () => "accept",
      ...(fork ? { fork } : {}),
    });
  /** The prompt the model was asked to play last, with a marker the test can look for. */
  const say = (marker: string, ...steps: Step[]) => `${script(...steps)}\n\n${marker}`;
  const lastRequest = () => model.requests[model.requests.length - 1]!;
  const exists = (path: string) =>
    access(path).then(
      () => true,
      () => false,
    );

  it("rewinds the conversation and leaves the files the dropped turns wrote", async () => {
    const work = join(root, "work");
    const s = await open(work);
    try {
      await s.prompt(script(escalated("echo one > one.txt")), { timeoutMs: 60_000 });
      const start = s.forkPoint;
      expect(start).toBeTruthy();
      await s.prompt(script(escalated("echo two > two.txt")), { timeoutMs: 60_000 });
      await expect(s.rewindConversation!(start)).resolves.toEqual({ removedTurns: 1 });
      expect(s.forkPoint).toBe(start);
      await s.prompt(script(), { timeoutMs: 60_000 });
    } finally {
      await s.close();
    }
    // The model no longer sees the dropped turn; the file it wrote is still there.
    expect(lastRequest()).toContain("one.txt");
    expect(lastRequest()).not.toContain("two.txt");
    expect(await exists(join(work, "two.txt"))).toBe(true);
  }, 180_000);

  it("forks a thread that goes on independently of its source", async () => {
    const source = await open(join(root, "work"));
    let point: string | undefined;
    // The stand-in reports one input and one output token for each model call.
    const calls = (session: typeof source) => {
      const said: (number | undefined)[] = [];
      session.onUpdate(({ summary }) => {
        if (summary.tokens) said.push(summary.tokens.input);
      });
      return said;
    };
    const sourceCalls = calls(source);
    try {
      await source.prompt(say("orrery-1175-shared", escalated("true")), { timeoutMs: 60_000 });
      point = source.forkPoint;
      await source.prompt(say("orrery-1175-source-only"), { timeoutMs: 60_000 });
      const fork = await open(join(root, "fork"), {
        sessionId: source.acpSessionId,
        at: point!,
        sourceCwd: join(root, "work"),
        sourceRoots: source.workspaceRoots!,
        authorize: async (boundary) => void expect(boundary).toEqual({ sessionId: source.acpSessionId, at: point }),
      });
      try {
        expect(fork.acpSessionId).not.toBe(source.acpSessionId);
        expect(fork.forkedFrom).toEqual({ sessionId: source.acpSessionId, at: point });
        expect(fork.workspaceRoots).toEqual([join(root, "fork")]);
        const forkCalls = calls(fork);
        await fork.prompt(say("orrery-1175-fork-only"), { timeoutMs: 60_000 });
        // One call before the fork point (the marker keeps the script from playing), then one on each side.
        expect(sourceCalls).toEqual([1, 2]);
        expect(forkCalls).toEqual([2]);
        // The fork has the shared history up to its point, and not what the source did after it.
        expect(lastRequest()).toContain("orrery-1175-shared");
        expect(lastRequest()).not.toContain("orrery-1175-source-only");
      } finally {
        await fork.close();
      }
      await source.prompt(say("orrery-1175-source-again"), { timeoutMs: 60_000 });
      // The source never sees the fork's turns.
      expect(lastRequest()).toContain("orrery-1175-source-only");
      expect(lastRequest()).not.toContain("orrery-1175-fork-only");
    } finally {
      await source.close();
    }
    // Neither thread had Codex record a project as trusted in the user's config.
    expect(await readFile(join(codexHome, "config.toml"), "utf8")).not.toMatch(/trust_level/);
  }, 240_000);
});
