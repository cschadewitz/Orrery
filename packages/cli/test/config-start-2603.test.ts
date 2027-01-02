/**
 * #2603: a saved configuration that waits for a restart is refused when no daemon could start with it. Each case is
 * asked twice: of a running daemon's `config.set`, and of a start with exactly that file, which is what decides.
 */
import { copyFile, mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { featureEnabled, setProcessOptIns, silentLogger } from "@orrery/core";
import { START_PROBLEM } from "@orrery/protocol";
import { ConfigModel } from "../../daemon/src/config-model.js";
import { bootstrap } from "../src/bootstrap.js";

const directories: string[] = [];
beforeEach(() => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "");
});
afterEach(async () => {
  vi.unstubAllEnvs();
  setProcessOptIns({});
  await Promise.all(directories.splice(0).map((directory) => rm(directory, { recursive: true, force: true })));
});

const workflow = (step: string, top = "") => `id: team
name: Team
version: "1"
${top}start: s
nodes:
  s: { type: start }
  a: { type: agent, ${step} }
  e: { type: end }
edges:
  - { from: s, to: a }
  - { from: a, to: e }
`;
const AGENTS = "agents:\n  - { id: fake, command: /bin/true, roles: [builder] }\nworkflows: [workflows/*.yaml]\n";
const PEERS = "collaboration:\n  groups:\n    team: {}\n";
const REMOTE =
  "remotes:\n  - { id: box, destination: me@box, tailnet: { node: nABC123CNTRL, name: box.example.ts.net } }\n";
const HOOKED = `capabilities: { hooks: true }
hooks:
  - { id: note, event: run.finished, http: { url: "https://hooks.example.com/x" } }
`;

async function daemon(config: string, files: Record<string, string>) {
  const directory = await mkdtemp(join(tmpdir(), "orrery-config-start-"));
  directories.push(directory);
  for (const [name, text] of Object.entries({ ...files, "orrery.config.yaml": config })) {
    await mkdir(dirname(join(directory, name)), { recursive: true });
    await writeFile(join(directory, name), text);
  }
  const start = async () => {
    const app = await bootstrap({ cwd: directory, ephemeral: true, logger: silentLogger });
    app.orchestrator.stores.close?.();
    return app;
  };
  const app = await start();
  const model = new ConfigModel({
    configDir: app.configDir,
    configFile: app.configFile,
    generations: app.generations,
  });
  return { directory, file: join(directory, "orrery.config.yaml"), model, start };
}

describe("a change that waits for a restart", () => {
  it.each([
    {
      name: "turns peer collaboration off under a workflow that uses it",
      files: {
        "workflows/team.yaml": workflow("agent: fake, prompt: hi, collaboration: { group: team, can: [receive] }"),
      },
      before: `${AGENTS}${PEERS}experimental: { peer-collaboration: true }\n`,
      after: `${AGENTS}${PEERS}experimental: { peer-collaboration: false }\n`,
      says: "workflow 'team' uses peer collaboration, and the peer-collaboration feature is off",
    },
    {
      name: "turns hooks off under a workflow that has some",
      files: { "workflows/team.yaml": workflow("agent: fake, prompt: hi", HOOKED) },
      before: `version: 3\nhooks: { http: { allowedUrls: ["https://hooks.example.com/*"] } }\n${AGENTS}experimental: { hooks: true }\n`,
      after: `${AGENTS}experimental: { hooks: false }\n`,
      says: `the workflow file ${join("workflows", "team.yaml")} has hooks, and the hooks feature is off.`,
    },
    {
      name: "turns tailnet hosts off under a remote that needs them",
      files: {},
      before: `${AGENTS}${REMOTE}experimental: { tailnet-hosts: true }\n`,
      after: `${AGENTS}${REMOTE}experimental: { tailnet-hosts: false }\n`,
      says: "the remote 'box' is reached over a tailnet, and the tailnet-hosts feature is off.",
    },
    {
      name: "names a template file that is not there",
      files: {},
      before: AGENTS,
      after: `${AGENTS}templates: [prompts/missing.md]\nlimits: { maxAgentSessions: 3 }\n`,
      says: `the prompt template file ${join("prompts", "missing.md")} cannot be read.`,
    },
    {
      name: "removes the agent a workflow uses",
      files: { "workflows/team.yaml": workflow("agent: fake, prompt: hi") },
      before: AGENTS,
      after: "agents: []\nworkflows: [workflows/*.yaml]\n",
      says: "workflow 'team' is not valid with it (workflow(team).nodes.a.agent).",
    },
  ])("is refused at review and at save when it $name", async ({ files, before, after, says }) => {
    const { file, model, start } = await daemon(before, files);
    const read = await model.get();
    const params = { document: "config" as const, expectedRevision: read.config.revision, text: after };
    const review = await model.set({ ...params, validateOnly: true });
    expect(review.validation?.errors).toHaveLength(1);
    const { message } = review.validation!.errors[0]!;
    expect(message.startsWith(START_PROBLEM)).toBe(true);
    expect(message).toContain(says);
    await expect(model.set(params)).rejects.toMatchObject({
      code: "CONFIG_INVALID",
      details: { errors: [{ message }] },
    });
    expect(await readFile(file, "utf8")).toBe(before);

    // A file changed by hand gets the same answer from apply, and a start refuses it.
    await writeFile(file, after);
    const edited = await model.get();
    const applied = await model.apply({
      expectedRevision: edited.config.revision,
      expectedGeneration: read.generation!.activeGeneration,
    });
    expect(applied).toMatchObject({ outcome: "invalid", validation: { errors: [{ message }] } });
    await expect(start()).rejects.toThrow();
  });

  it("is saved when a daemon can start with it, judged by its own opt-ins", async () => {
    // The feature is off in the running daemon and turned on by the same save that a workflow file needs.
    const { directory, model, start } = await daemon(AGENTS, {});
    const read = await model.get();
    await mkdir(join(directory, "workflows"), { recursive: true });
    await writeFile(
      join(directory, "workflows", "team.yaml"),
      workflow("agent: fake, prompt: hi, collaboration: { group: team, can: [receive] }"),
    );
    const text = `${AGENTS}${PEERS}experimental: { peer-collaboration: true }\n`;
    const saved = await model.set({ document: "config", expectedRevision: read.config.revision, text });
    expect(saved.generation?.state).toBe("restart-required");
    expect(featureEnabled("peer-collaboration")).toBe(false);
    await expect(start()).resolves.toBeDefined();
  });

  it("does not judge what a plugin could register", async () => {
    const { model } = await daemon(AGENTS, {});
    const read = await model.get();
    const review = await model.set({
      document: "config",
      expectedRevision: read.config.revision,
      text: `${AGENTS}plugins: [./plugin.mjs]\n`,
      validateOnly: true,
    });
    expect(review.validation?.errors).toEqual([]);
  });

  it("is refused when it turns consolidation on and lists no workflow for it, and saved once it does (#2688)", async () => {
    const { directory, model } = await daemon(AGENTS, {});
    const read = await model.get();
    const text = `${AGENTS}templates: [templates/**/*.md]\nroles: { reviewer: fake }\nexperimental: { project-memory: true }\nmemory: { consolidate: { enabled: true } }\n`;
    const params = { document: "config" as const, expectedRevision: read.config.revision, text };
    const review = await model.set({ ...params, validateOnly: true });
    expect(review.validation?.errors).toEqual([
      {
        path: "memory.consolidate.workflow",
        message: expect.stringContaining("'memory-consolidate' is not one of them"),
      },
    ]);
    await expect(model.set(params)).rejects.toMatchObject({ code: "CONFIG_INVALID" });
    // With the feature off nothing would run, so nothing is missing.
    const off = await model.set({ ...params, text: text.replace("project-memory: true", ""), validateOnly: true });
    expect(off.validation?.errors).toEqual([]);

    const shipped = fileURLToPath(new URL("../../../", import.meta.url));
    for (const name of ["workflows/memory-consolidate.yaml", "templates/memory/consolidate.md"]) {
      await mkdir(dirname(join(directory, name)), { recursive: true });
      await copyFile(join(shipped, name), join(directory, name));
    }
    expect((await model.set(params)).written).toBe(true);
  });
});
