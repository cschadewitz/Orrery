/**
 * Codex goals from ORCA's plan (#1178) against the real pinned `codex app-server` and the shared
 * model stand-in, when ORCA_CODEX_BIN names the pinned Codex (skipped otherwise):
 *
 * - the step's task becomes the thread's goal, paused, before the step's first turn: Codex tells
 *   the model about it, and the goal shows in the run;
 * - a goal the model sets active is information, not ORCA's plan: it shows in the run, ORCA sets
 *   it back to paused, and Codex starts no turn of its own once the step's turn ends;
 * - the goal is cleared when the step ends.
 */
import { mkdir, mkdtemp, realpath, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, beforeEach, describe, expect, it, onTestFailed } from "vitest";
import { AgentSpecSchema, silentLogger } from "@orca/core";
import { LocalHost, openCodexAppServerSession, type AgentSession, type SessionUpdateEvent } from "@orca/agents";
import { modelStandIn, type ModelStandIn, type Step } from "./codex-model-stand-in.js";

const CODEX = process.env.ORCA_CODEX_BIN;

const script = (steps: Step[]) => `SCRIPT: ${Buffer.from(JSON.stringify(steps)).toString("base64")}`;
const turnFor = (stepRunId: string, task: string) => ({
  runId: "run_1",
  stepRunId,
  delegationId: stepRunId,
  nodeId: "fix",
  attempt: 1,
  followUp: 0,
  task,
  deliverables: [],
});

describe.skipIf(!CODEX)("Codex goals from ORCA's plan against the real pinned Codex", () => {
  let model: ModelStandIn;
  let root: string;
  let workspace: string;
  let codexHome: string;
  beforeAll(async () => {
    model = await modelStandIn();
  });
  afterAll(() => model?.server.close());
  beforeEach(async () => {
    root = await realpath(await mkdtemp(join(tmpdir(), "orca-1178-")));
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
        `env_key = "ORCA_1178_KEY"`,
      ].join("\n") + "\n",
    );
    model.outputs.length = 0;
    model.requests.length = 0;
    onTestFailed(() => console.error(`tool outputs Codex sent the model:\n${model.outputs.join("\n")}`));
    return () => rm(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
  });

  const openSession = (events: SessionUpdateEvent[]): Promise<AgentSession> =>
    openCodexAppServerSession({
      host: new LocalHost({ id: "local", type: "local" }),
      agent: AgentSpecSchema.parse({
        id: "codex",
        command: CODEX,
        driver: "codex-app-server",
        env: {
          CODEX_HOME: codexHome,
          ORCA_1178_KEY: "sk-orca-1178-test",
          NO_PROXY: "127.0.0.1",
          no_proxy: "127.0.0.1",
        },
      }),
      cwd: workspace,
      thread: { approvalPolicy: "on-request", sandbox: "read-only" },
      logger: silentLogger,
      onUpdate: (e) => events.push(e),
    });
  const goalLines = (events: SessionUpdateEvent[]) =>
    events.filter((e) => e.summary.kind === "goal_update").map((e) => e.summary.text);

  it("sets the step's task as the paused goal Codex tells the model about, and clears it when the step ends", async () => {
    const events: SessionUpdateEvent[] = [];
    const session = await openSession(events);
    try {
      const turn = await session.prompt(script([]), { turn: turnFor("step_1", "Fix the parser"), timeoutMs: 60_000 });
      expect(turn.stopReason).toBe("end_turn");
      // Codex holds the goal and hands it to the model with the turn.
      expect(model.requests[0]).toContain('User set the goal: \\"Fix the parser\\"');
      expect(model.requests[0]).toContain('User set goal status: \\"paused\\"');
      expect(goalLines(events)).toContain("Codex goal (paused): Fix the parser\n");
      await session.clearGoal!();
      await expect.poll(() => goalLines(events)).toContain("Codex goal cleared\n");
    } finally {
      await session.close();
    }
  });

  it("keeps a goal the model sets active paused, so Codex starts no turn of its own", async () => {
    const events: SessionUpdateEvent[] = [];
    const session = await openSession(events);
    try {
      // The model finishes ORCA's goal and makes one of its own, which Codex sets active.
      const turn = await session.prompt(
        script([
          { tool: "update_goal", args: { status: "complete" } },
          { tool: "create_goal", args: { objective: "Model goal" } },
        ]),
        { turn: turnFor("step_1", "Fix the parser"), timeoutMs: 60_000 },
      );
      expect(turn.stopReason).toBe("end_turn");
      expect(goalLines(events)).toContain("Codex goal (active): Model goal\n");
      await expect.poll(() => goalLines(events)).toContain("Codex goal (paused): Model goal\n");
      const requests = model.requests.length;
      // An active goal on an idle thread makes Codex continue on its own within milliseconds.
      await new Promise((r) => setTimeout(r, 2_000));
      expect(model.requests.length).toBe(requests);
      expect(events.some((e) => /Codex started a turn of its own/.test(e.summary.text ?? ""))).toBe(false);
    } finally {
      await session.close();
    }
  });
});
