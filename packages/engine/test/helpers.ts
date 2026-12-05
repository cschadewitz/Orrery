/** Shared temporary scripted-agent harness, resolving file URLs portably. */
import { fileURLToPath } from "node:url";
import { mkdtemp } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { AgentRegistry, LocalHost } from "@orrery/agents";
import {
  loadTemplates,
  loadWorkflows,
  parseOrreryConfig,
  readJsonl,
  silentLogger,
  type JsonlParser,
  type TemplateRegistry,
  type WorkflowRegistry,
} from "@orrery/core";
import { LocalWorkspaceProvider, Orchestrator, type OrchestratorOptions } from "@orrery/engine";
import { memoryStores } from "@orrery/store";
import { scriptedAgentSpec, type PlaybookInput } from "@orrery/testing";

export const repoRoot = join(fileURLToPath(new URL(".", import.meta.url)), "..", "..", "..");

/** Same glob patterns `orrery run` uses by default, so the tests exercise the file set the CLI does. */
const shipped = parseOrreryConfig({});

export function loadShippedWorkflows(): Promise<WorkflowRegistry> {
  return loadWorkflows(shipped.workflows, repoRoot);
}

export function loadShippedTemplates(): Promise<TemplateRegistry> {
  return loadTemplates(shipped.templates, repoRoot);
}

/** The scripted agent's prompt log is untyped; tests only read these two fields. */
const promptRecord: JsonlParser<{ text: string; turn: number }> = {
  parse: (raw) => raw as { text: string; turn: number },
};

export interface TestHarness {
  dir: string;
  orchestrator: Orchestrator;
  promptLog: string;
  prompts(): Promise<{ text: string; turn: number }[]>;
}

export async function harness(
  playbook: PlaybookInput,
  overrides: Partial<OrchestratorOptions> = {},
  opts: { sessionMode?: "per-step" | "per-run"; turnTimeoutMs?: number; cancelGraceMs?: number } = {},
): Promise<TestHarness> {
  const dir = await mkdtemp(join(tmpdir(), "orrery-e2e-"));
  const promptLog = join(dir, ".orrery-test", "prompts.jsonl");
  const agents = new AgentRegistry().addHost(new LocalHost({ id: "local", type: "local" })).addAgent(
    scriptedAgentSpec({
      playbookJson: playbook,
      stateFile: join(dir, ".orrery-test", "state.json"),
      promptLog,
      ...opts,
    }),
  );
  const orchestrator = new Orchestrator({
    stores: memoryStores(),
    agents,
    workflows: await loadShippedWorkflows(),
    templates: await loadShippedTemplates(),
    workspaceProvider: new LocalWorkspaceProvider(dir),
    logger: silentLogger,
    ...overrides,
  });
  return {
    dir,
    orchestrator,
    promptLog,
    prompts: () => readJsonl(promptLog, promptRecord),
  };
}
