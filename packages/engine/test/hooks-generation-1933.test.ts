/**
 * #1933: hooks are part of the configuration generation. A run uses the hooks of the generation it
 * was admitted under and of its pinned workflow; an applied hook change reaches only later runs.
 * Program locations are checked when a generation is prepared.
 */
import { mkdir, mkdtemp, realpath, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { parseOrreryConfig, parseWorkflow, runHooks, type OrreryConfig } from "@orrery/core";
import { InMemoryWorkflowVersionStore } from "@orrery/store";
import {
  ConfigurationGenerations,
  restartRequired,
  type GenerationAssets,
  type GenerationMaterial,
  type GenerationSnapshot,
} from "../src/configuration-generation.js";

let base: string;
let configDir: string;
let hooksDir: string;
beforeAll(async () => {
  base = await realpath(await mkdtemp(join(tmpdir(), "orrery-hooks-generation-")));
  configDir = join(base, "workspace");
  hooksDir = join(base, "hooks");
  await mkdir(configDir, { recursive: true });
  await mkdir(hooksDir, { recursive: true });
  await writeFile(join(hooksDir, "a.sh"), "#!/bin/sh\n");
  await writeFile(join(configDir, "inside.sh"), "#!/bin/sh\n");
});
afterAll(async () => {
  await rm(base, { recursive: true, force: true });
});
beforeEach(() => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "hooks");
});
afterEach(() => {
  vi.unstubAllEnvs();
});

const workflow = () =>
  parseWorkflow(`
id: flow
name: Flow
version: '1'
capabilities: { hooks: true }
hooks:
  - { id: flow-finished, event: run.finished, http: { url: "https://hooks.example.com/flow" } }
start: start
nodes:
  start: {type: start}
  set:
    type: set
    vars: { a: 1 }
    hooks:
      - { id: set-started, event: step.started, http: { url: "https://hooks.example.com/set" } }
  done: {type: end}
edges:
  - {from: start, to: set}
  - {from: set, to: done}
`);

const raw = (ids: string[], program = join(hooksDir, "a.sh")) => ({
  version: 3,
  program: { workflow: "flow", itemWorkflow: "flow" },
  hooks: {
    http: { allowedUrls: ["https://hooks.example.com/*"] },
    list: ids.map((id) => ({ id, event: "run.finished", command: { program } })),
  },
});

async function fixture(initial: OrreryConfig) {
  const records = new Map<string, GenerationSnapshot>();
  const assets: GenerationAssets = { workflows: [workflow()], templates: [], workspaceInputs: { configDir } };
  const admitted: GenerationMaterial[] = [];
  const generations = new ConfigurationGenerations({
    store: {
      getGeneration: async (id) => structuredClone(records.get(id)),
      putGeneration: async (id, value) => {
        records.set(id, structuredClone(value));
      },
    },
    workflows: new InMemoryWorkflowVersionStore(),
    loadAssets: async () => assets,
    admission: {
      validateStartRun: async () => undefined,
      startRun: async (_, generation) => {
        admitted.push(generation);
        return `run-${admitted.length}`;
      },
    },
  });
  await generations.initialize(initial, "one", assets);
  return { generations, admitted, records };
}
const hookRefs = (generation: GenerationMaterial) =>
  runHooks(generation.snapshot.config, generation.workflows.get("flow")).map((hook) => hook.ref);

describe("hooks are pinned with the configuration generation (#1933)", () => {
  it("applies a hook change without a restart", () => {
    expect(restartRequired(raw(["a"]), raw(["b"]))).toEqual([]);
  });

  it("keeps a run admitted before a hook change on the hooks of its own generation", async () => {
    const { generations, admitted } = await fixture(parseOrreryConfig(raw(["before"])));
    const earlier = await generations.captureLaunch({ purpose: "workflow", workflowId: "flow" });

    const applied = await generations.apply(raw(["after"]), "two", earlier.generationId, false, async () => {});
    expect(applied.outcome).toBe("applied");

    await earlier.startRun({});
    const later = await generations.captureLaunch({ purpose: "workflow", workflowId: "flow" });
    await later.startRun({});

    expect(hookRefs(admitted[0]!)).toEqual([
      "daemon/before",
      "workflow/flow/flow-finished",
      "node/flow/set/set-started",
    ]);
    expect(hookRefs(admitted[1]!)).toEqual([
      "daemon/after",
      "workflow/flow/flow-finished",
      "node/flow/set/set-started",
    ]);

    // Recovery restores the recorded generation, never the current one.
    const restored = await generations.restore(earlier.generationId);
    expect(hookRefs(restored)).toEqual(["daemon/before", "workflow/flow/flow-finished", "node/flow/set/set-started"]);
  });

  it("refuses a generation whose hook program lies inside the workspace", async () => {
    const { generations } = await fixture(parseOrreryConfig(raw(["a"])));
    const result = await generations.apply(
      raw(["a"], join(configDir, "inside.sh")),
      "two",
      generations.current.snapshot.id,
      true,
      async () => {},
    );
    expect(result.outcome).toBe("invalid");
    expect(result.validation.errors).toEqual([
      { path: "hooks.list[0].command.program", message: expect.stringContaining("inside workspace.root") },
    ]);
    expect(JSON.stringify(result)).not.toContain(base);
  });

  it("will not restore a generation with hooks into a process with the flag off", async () => {
    const { generations } = await fixture(parseOrreryConfig(raw(["a"])));
    const id = generations.current.snapshot.id;
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
    await expect(generations.restore(id)).rejects.toMatchObject({ code: "RUN_STATE" });
  });
});
