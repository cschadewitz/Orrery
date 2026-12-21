import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, expect, it } from "vitest";
import { silentLogger } from "@orrery/core";
import { selectedModel } from "../../engine/src/session-model.js";
import { bootstrap } from "../src/bootstrap.js";
import { ConfigModel } from "../../daemon/src/config-model.js";
import { operatorGenerationCollections } from "../../daemon/src/operator-read-model.js";
import type { Principal } from "../../daemon/src/auth/principal.js";

const directories: string[] = [];
afterEach(async () => {
  await Promise.all(directories.splice(0).map((directory) => rm(directory, { recursive: true, force: true })));
});

it("loads a saved model choice and default after the daemon restarts", async () => {
  const directory = await mkdtemp(join(tmpdir(), "orrery-model-reload-"));
  directories.push(directory);
  const configPath = join(directory, "orrery.config.yaml");
  await writeFile(configPath, "agents: []\n", "utf8");

  const first = await bootstrap({ cwd: directory, ephemeral: true, logger: silentLogger });
  try {
    const config = new ConfigModel({
      configDir: first.configDir,
      configFile: first.configFile,
      generations: first.generations,
    });
    const before = await config.get();
    await config.set({
      document: "config",
      expectedRevision: before.config.revision,
      text: [
        "agents:",
        "  - id: model-test",
        "    command: model-test-agent",
        "    roles: [builder]",
        "    models:",
        "      - id: discovered-model",
        "        name: Discovered model",
        "    defaultModel: discovered-model",
        "",
      ].join("\n"),
    });
    const saved = await config.get();
    const applied = await config.apply({
      expectedRevision: saved.config.revision,
      expectedGeneration: before.generation!.activeGeneration,
    });
    expect(applied.outcome).toBe("restart-required");
    expect(await readFile(configPath, "utf8")).toContain("defaultModel: discovered-model");
  } finally {
    first.orchestrator.stores.close?.();
  }

  const reopened = await bootstrap({ cwd: directory, ephemeral: true, logger: silentLogger });
  try {
    const principal: Principal = {
      id: "operator",
      kind: "credential",
      credentialId: "test",
      scope: { runs: "all", workflows: "*" },
      permissions: new Set(["config.read", "workflows.read"]),
    };
    const choices = await operatorGenerationCollections(reopened.generations).choices!(
      {
        target: { workspaceId: "workspace", instanceId: "daemon" },
        collection: "choices",
        limit: 100,
      },
      principal,
    );
    const rows = [];
    for await (const row of choices.rows) rows.push(row);
    expect(rows).toContainEqual(
      expect.objectContaining({ kind: "model", agentId: "model-test", modelId: "discovered-model" }),
    );

    const agent = reopened.agents.resolve("model-test").agent;
    expect(selectedModel(undefined, agent)).toBe("discovered-model");
  } finally {
    reopened.orchestrator.stores.close?.();
  }
});
