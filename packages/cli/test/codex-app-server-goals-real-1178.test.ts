/**
 * Codex's thread goals (#1178), against the real pinned `codex app-server` and the shared model
 * stand-in, when ORCA_CODEX_BIN names the pinned Codex (skipped otherwise). With an active goal
 * Codex 0.171.0 starts turns of its own on an idle thread, and the model can make one with its
 * `create_goal` tool.
 *
 * Goals off (`features.goals = false`):
 * - the session opens, Codex confirming goals are off (config/read), and the model is offered no
 *   goal tool;
 * - a model that calls `create_goal` anyway is told it is not a tool, and Codex starts no turn
 *   after the step's ends: the model hears nothing more.
 *
 * Goals on, a step's task is Codex's goal:
 * - the turn Codex takes on its own after the step's first is the step's, until the model marks
 *   the goal complete; the step then ends, the goal cleared, and the session serves another step.
 * - a goal still active when Codex takes no next turn is paused and cleared at the step's end.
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

describe.skipIf(!CODEX)("Codex's thread goals stay off, against the real pinned Codex", () => {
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

  const openSession = (
    events: SessionUpdateEvent[],
    more: { goals?: boolean; goalContinueMs?: number } = {},
  ): Promise<AgentSession> =>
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
      thread: { approvalPolicy: "on-request", sandbox: "read-only", ...(more.goals ? { goals: true } : {}) },
      logger: silentLogger,
      onUpdate: (e) => events.push(e),
      ...(more.goalContinueMs !== undefined ? { goalContinueMs: more.goalContinueMs } : {}),
    });
  const goalLines = (events: SessionUpdateEvent[]) =>
    events.filter((e) => e.summary.kind === "goal_update").map((e) => e.summary.text);

  it("runs a step with goals off: no goal tool is offered, and a goal call makes no turn of Codex's own", async () => {
    const events: SessionUpdateEvent[] = [];
    const session = await openSession(events);
    try {
      const turn = await session.prompt(script([{ tool: "create_goal", args: { objective: "Model goal" } }]), {
        turn: turnFor("step_1", "Fix the parser"),
        timeoutMs: 60_000,
      });
      expect(turn.stopReason).toBe("end_turn");
      for (const name of ["create_goal", "update_goal", "get_goal"]) expect(model.tools.has(name)).toBe(false);
      expect(model.outputs.join("\n")).toContain("unsupported call: create_goal");
      // Codex told the model of no goal.
      expect(model.requests.some((r) => r.includes("User set the goal"))).toBe(false);
      expect(events.some((e) => /Codex started a turn of its own/.test(e.summary.text ?? ""))).toBe(false);
    } finally {
      await session.close();
    }
  });

  it("runs a step with goals on: Codex's next turn is the step's until the model marks the goal complete", async () => {
    const events: SessionUpdateEvent[] = [];
    const session = await openSession(events, { goals: true });
    try {
      const turn = await session.prompt(
        script([{ say: "first pass" }, { tool: "update_goal", args: { status: "complete" } }]),
        { turn: turnFor("step_1", "Fix the parser"), timeoutMs: 120_000 },
      );
      expect(turn.stopReason).toBe("end_turn");
      expect(model.tools.has("update_goal")).toBe(true);
      expect(model.requests.some((r) => r.includes("Continue working toward the active thread goal"))).toBe(true);
      // The model worked on in a turn Codex took on its own, which the step took as its own.
      expect(model.outputs.join("\n")).toMatch(/complete/i);
      expect(events.some((e) => /Codex started a turn of its own/.test(e.summary.text ?? ""))).toBe(false);
      expect(goalLines(events)).toContain("Codex goal (active): Fix the parser\n");
      expect(goalLines(events)).toContain("Codex goal (complete): Fix the parser\n");
      expect(goalLines(events).at(-1)).toBe("Codex goal cleared\n");
      // The session serves the next step: no goal and no turn of Codex's own is left over.
      const next = await session.prompt(script([{ tool: "update_goal", args: { status: "complete" } }]), {
        turn: turnFor("step_2", "Write the docs"),
        timeoutMs: 120_000,
      });
      expect(next.stopReason).toBe("end_turn");
      expect(goalLines(events).at(-1)).toBe("Codex goal cleared\n");
    } finally {
      await session.close();
    }
  });

  it("ends the step after its turn when the model marks the goal blocked, and clears the goal", async () => {
    const events: SessionUpdateEvent[] = [];
    const session = await openSession(events, { goals: true });
    try {
      const turn = await session.prompt(script([{ tool: "update_goal", args: { status: "blocked" } }]), {
        turn: turnFor("step_1", "Fix the parser"),
        timeoutMs: 120_000,
      });
      expect(turn.stopReason).toBe("end_turn");
      expect(goalLines(events)).toContain("Codex goal (blocked): Fix the parser\n");
      expect(goalLines(events).at(-1)).toBe("Codex goal cleared\n");
      expect(events.some((e) => /Codex started a turn of its own/.test(e.summary.text ?? ""))).toBe(false);
      // One turn: Codex took none of its own on a blocked goal.
      expect(model.requests.filter((r) => r.includes("Continue working toward the active thread goal"))).toEqual([]);
    } finally {
      await session.close();
    }
  });
});
