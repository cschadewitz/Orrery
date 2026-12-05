/**
 * An agent's question on the real Claude ACP adapter (#1133): Claude's `AskUserQuestion`,
 * called by a model stand-in through the pinned adapter and the Claude Code it bundles, reaches
 * Orrery as a live `question` input with its form, and an answer handed to `ControlModel.answerInput`
 * with its live target is delivered through the real adapter and reaches the model as the tool's
 * result. Delivery only: the test injects the authorization decision, so the operator transport
 * and its grant checks are not exercised here. No account, key or model spend is involved.
 *
 * `claude-hook-acceptance.yml` installs the pinned adapter and runs this with
 * `ORRERY_CLAUDE_ADAPTER` set to its entry point; without it there is nothing to run.
 */
import { mkdir, mkdtemp, rm } from "node:fs/promises";
import { realpathSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { AgentRegistry, LocalHost, openAcpSession } from "@orrery/agents";
import {
  AgentSpecSchema,
  ELICITATION_DECLINE,
  encodeElicitationAnswer,
  parseWorkflow,
  TemplateRegistry,
  WorkflowRegistry,
} from "@orrery/core";
import { ControlModel, ReadModel } from "@orrery/daemon";
import { LiveHumanInput, LocalWorkspaceProvider, Orchestrator } from "@orrery/engine";
import { memoryStores } from "@orrery/store";
import { makeSessionFactory } from "../../packages/cli/src/bootstrap.ts";
import { modelStandIn } from "../guard-qualification/connected/model-stand-in.js";

const ADAPTER = process.env["ORRERY_CLAUDE_ADAPTER"];

const ASK = {
  name: "AskUserQuestion",
  input: {
    questions: [
      {
        question: "Which database should the service use?",
        header: "Database",
        multiSelect: false,
        options: [
          { label: "Postgres", description: "Relational, already in the stack." },
          { label: "SQLite", description: "A file, no server." },
        ],
      },
    ],
  },
};

describe.skipIf(ADAPTER === undefined || process.platform === "win32")(
  "an agent question on the real Claude ACP adapter (#1133)",
  () => {
    let root;
    let model;
    beforeAll(async () => {
      root = realpathSync(await mkdtemp(join(tmpdir(), "orrery-acp-question-")));
      await mkdir(join(root, "claude-config"), { recursive: true });
      await mkdir(join(root, "runs"), { recursive: true });
      model = await modelStandIn();
    });
    afterAll(async () => {
      model?.server.close();
      await rm(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
    });

    /** One run whose agent step asks the question; `respond` answers the input it finds. */
    async function ask(respond) {
      const agent = AgentSpecSchema.parse({
        id: "claude",
        command: process.execPath,
        args: [ADAPTER],
        env: {
          ANTHROPIC_BASE_URL: model.url,
          ANTHROPIC_API_KEY: "sk-orrery-1133-test",
          CLAUDE_CONFIG_DIR: join(root, "claude-config"),
          CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: "1",
        },
      });
      const prompt = `CALL:${JSON.stringify(ASK)}`;
      const port = new LiveHumanInput("boot");
      const orc = new Orchestrator({
        stores: memoryStores(),
        agents: new AgentRegistry().addHost(new LocalHost({ id: "local", type: "local" })).addAgent(agent),
        workflows: new WorkflowRegistry().register(
          parseWorkflow(`
id: ask
name: ask
start: s
nodes:
  s: {type: start}
  work: {type: agent, agent: claude, prompt: ${JSON.stringify(prompt)}}
  end: {type: end}
edges: [{from: s, to: work}, {from: work, to: end}]
`),
        ),
        templates: new TemplateRegistry(),
        sessionFactory: makeSessionFactory({ configDir: join(root, "orrery"), storeDir: ".orrery" }, openAcpSession),
        workspaceProvider: new LocalWorkspaceProvider(join(root, "runs")),
        liveInput: { port, executionSignal: () => new AbortController().signal },
      });
      const reads = new ReadModel({ orchestrator: orc });
      const control = new ControlModel({ orchestrator: orc, reads });
      const runId = await orc.startRun({ workflowId: "ask" });
      const done = orc.run(runId);
      done.catch(() => undefined);
      const before = model.log.results.length;
      try {
        await expect
          .poll(async () => (await reads.inputsList({ runId })).inputs.length, { timeout: 120_000, interval: 500 })
          .toBe(1);
        const input = (await reads.inputsList({ runId })).inputs[0];
        const actor = { principalId: "alice" };
        await control.answerInput(
          { runId, requestId: input.id, optionId: respond(input), live: input.live.target, resume: true },
          actor,
          { actor, authorize: async () => {} },
        );
        const state = await done;
        return { input, state, results: model.log.results.slice(before) };
      } finally {
        port.close();
        await done.catch(() => undefined);
      }
    }

    it("puts the question to the person with its form, and their answer reaches the model", async () => {
      const { input, state, results } = await ask(() =>
        encodeElicitationAnswer({
          action: "accept",
          content: { question_0: "Postgres", question_0_custom: "with pgvector" },
        }),
      );
      expect(input).toMatchObject({ kind: "question", question: "Which database should the service use?" });
      expect(input.live?.state).toBe("pending");
      expect(input.context.elicitation.fields.map((f) => [f.key, f.kind])).toEqual([
        ["question_0", "choice"],
        ["question_0_custom", "text"],
      ]);
      expect(input.context.elicitation.fields[0].options.map((o) => o.value)).toEqual(["Postgres", "SQLite"]);
      expect(state.run.status).toBe("completed");
      // The tool's own result, as Claude Code hands it to the model.
      expect(results).toHaveLength(1);
      expect(results[0].isError).toBe(false);
      expect(results[0].text).toContain('"Which database should the service use?"="Postgres" notes: with pgvector');
    }, 240_000);

    it("tells the model the person declined, without an answer", async () => {
      const { state, results } = await ask(() => ELICITATION_DECLINE);
      expect(state.run.status).toBe("completed");
      expect(results).toHaveLength(1);
      expect(results[0]).toMatchObject({ isError: false, text: "The user did not answer the questions." });
    }, 240_000);
  },
);
