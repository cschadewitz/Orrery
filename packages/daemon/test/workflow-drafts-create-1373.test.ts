/**
 * Creating a workflow (#1373): a draft with an empty base that publishes with an exclusive
 * create. Over real files, with a stand-in for generation activation, as the draft tests are.
 */
import { lstat, mkdir, mkdtemp, readFile, readdir, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { parse } from "yaml";
import type { ConfigApplyResult } from "@orca/protocol";
import { ConfigModel } from "../src/config-model.js";
import { coveredBy, createTarget, WorkflowDraftService, type DraftCaller } from "../src/workflow-drafts.js";

const dirs: string[] = [];
afterEach(async () => {
  for (const dir of dirs.splice(0)) await rm(dir, { recursive: true, force: true });
});

const TINY = `# A tiny workflow to copy.
id: tiny
name: Tiny
version: "3"
start: start
nodes:
  start: { type: start }
  # The one step.
  work: { type: set, vars: { done: true } }
  done: { type: end }
edges:
  - { from: start, to: work }
  - { from: work, to: done }
`;

const caller = (principalId: string): DraftCaller => ({ principalId, read: async () => {}, write: async () => {} });
const casey = caller("casey");
const robin = caller("robin");

async function fixture(options: { config?: string; activation?: "applied" | "invalid"; reject?: boolean } = {}) {
  const dir = await mkdtemp(join(tmpdir(), "orca-workflow-create-"));
  dirs.push(dir);
  await mkdir(join(dir, "workflows"));
  await writeFile(
    join(dir, "orca.config.yaml"),
    options.config ??
      "workflows: ['workflows/*.yaml']\ntemplates: []\nagents:\n  - { id: claude, command: claude-agent-acp }\n",
  );
  await writeFile(join(dir, "workflows", "tiny.yaml"), TINY);
  await mkdir(join(dir, "workflows", ".layout"));
  await writeFile(
    join(dir, "workflows", ".layout", "tiny.json"),
    JSON.stringify({ v: 1, workflowId: "tiny", graphs: { "": { work: { x: 10, y: 20 } } } }),
  );
  const config = new ConfigModel({ configDir: dir });
  const readConfig = async () => {
    const view = await config.get();
    return {
      ...view,
      generation: {
        savedRevision: view.config.revision,
        activeRevision: view.config.revision,
        activeGeneration: "11111111-1111-4111-8111-111111111111",
        state: "active" as const,
        restartRequired: [],
      },
    };
  };
  const activations: string[][] = [];
  const service = new WorkflowDraftService({
    baseDir: dir,
    readConfig,
    exclusive: async (command) => command(),
    validationContext: () => ({}),
    applyLocked: async (_params, recheck): Promise<ConfigApplyResult> => {
      await recheck();
      activations.push((await readdir(join(dir, "workflows"))).filter((name) => name.endsWith(".yaml")).sort());
      if (options.reject) throw new Error("activation failed");
      const status = (await readConfig()).generation;
      return options.activation === "invalid"
        ? { outcome: "invalid", status, validation: { errors: [{ path: "workflows", message: "refused" }] } }
        : { outcome: "applied", status, validation: { errors: [] } };
    },
  });
  return { dir, service, activations };
}

const exists = (path: string) =>
  lstat(path).then(
    () => true,
    () => false,
  );

async function publish(service: WorkflowDraftService, workflowId: string, who = casey) {
  const draft = (await service.get(workflowId, who)).draft!;
  const review = await service.review({ workflowId, expectedRevision: draft.revision }, who);
  return {
    review,
    result: await service.publish(
      { workflowId, expectedRevision: draft.revision, reviewToken: review.reviewToken },
      who,
    ),
  };
}

describe("where a new workflow goes", () => {
  it("takes the folder of the first pattern that covers a new yaml file", () => {
    expect(createTarget(["workflows/*.yaml"], "/c")).toEqual({ folder: "workflows", covered: true });
    expect(createTarget(["first-run/workflow.yaml", "flows/**/*.{yaml,yml}"], "/c")).toEqual({
      folder: "flows",
      covered: true,
    });
    expect(createTarget(["*.yaml"], "/c")).toEqual({ folder: ".", covered: true });
  });

  it("falls back to workflows/ with the pattern to add when nothing covers it", () => {
    expect(createTarget(["first-run/workflow.yaml"], "/c")).toEqual({
      folder: "workflows",
      covered: false,
      pattern: "workflows/*.yaml",
    });
    expect(createTarget(["../elsewhere/*.yaml", "flows/*.json"], "/c")).toMatchObject({ covered: false });
  });

  it("refuses a managed release", () => {
    expect(createTarget(["${ORCA_RELEASE}/workflows/*.yaml"], "/c")).toEqual({
      reason: "Workflows from a managed release are read-only here.",
    });
  });

  it("matches exact paths and globs", () => {
    expect(coveredBy(["workflows/new.yaml"], "workflows/new.yaml")).toBe(true);
    expect(coveredBy(["./workflows/*.yaml"], "workflows/new.yaml")).toBe(true);
    expect(coveredBy(["workflows/*.json"], "workflows/new.yaml")).toBe(false);
  });
});

describe("creating a workflow", () => {
  it("makes a blank draft (start, one agent step, end) with an empty base, and touches no workflow file", async () => {
    const f = await fixture();
    const draft = await f.service.create({ workflowId: "review-loop", name: "Review loop" }, casey);
    expect(draft).toMatchObject({
      workflowId: "review-loop",
      revision: 0,
      owner: { principalId: "casey", you: true },
      base: { version: "0", text: "", current: true },
      dirty: true,
      created: { path: "workflows/review-loop.yaml", covered: true },
    });
    expect(draft.publishBlocked).toBeUndefined();
    const parsed = parse(draft.text) as Record<string, unknown>;
    expect(parsed).toMatchObject({
      id: "review-loop",
      name: "Review loop",
      start: "start",
      nodes: { start: { type: "start" }, work: { type: "agent", agent: { id: "claude" } }, done: { type: "end" } },
    });
    expect(await exists(join(f.dir, "workflows", "review-loop.yaml"))).toBe(false);
    expect(await readdir(join(f.dir, ".drafts", "new"))).toEqual(
      expect.arrayContaining([expect.stringMatching(/^review-loop@[0-9a-f]{16}\.json$/)]),
    );
  });

  it("uses a role when no agent is configured", async () => {
    const f = await fixture({ config: "workflows: ['workflows/*.yaml']\ntemplates: []\n" });
    const draft = await f.service.create({ workflowId: "solo", name: "Solo" }, casey);
    expect(parse(draft.text)).toMatchObject({ nodes: { work: { agent: { role: "builder" } } } });
  });

  it("copies a registered workflow under the new id and name, comments and layout included", async () => {
    const f = await fixture();
    const draft = await f.service.create(
      { workflowId: "tiny-copy", name: "Tiny copy", from: { kind: "workflow", workflowId: "tiny" } },
      casey,
    );
    expect(draft.text).toContain("# The one step.");
    expect(parse(draft.text)).toMatchObject({ id: "tiny-copy", name: "Tiny copy", version: "0" });
    expect(draft.layout).toEqual({ graphs: { "": { work: { x: 10, y: 20 } } } });
  });

  it("refuses an id that is taken, naming it, and writes nothing", async () => {
    const f = await fixture();
    await expect(f.service.create({ workflowId: "tiny", name: "Again" }, casey)).rejects.toMatchObject({
      code: "CONFIG_INVALID",
      message: expect.stringContaining("'tiny' already exists"),
    });
    await f.service.create({ workflowId: "fresh", name: "Fresh" }, casey);
    await expect(f.service.create({ workflowId: "fresh", name: "Fresh" }, casey)).rejects.toThrow(
      /already have a new workflow 'fresh'/,
    );
    await expect(f.service.create({ workflowId: "fresh", name: "Fresh" }, robin)).rejects.toThrow(
      /Someone else is already drafting a new workflow 'fresh'/,
    );
    expect(await exists(join(f.dir, ".drafts", "new", "tiny@"))).toBe(false);
  });

  it("refuses a file already at the target path, naming it", async () => {
    const f = await fixture();
    await writeFile(join(f.dir, "workflows", "stray.yaml"), "not: a workflow\n");
    await expect(f.service.create({ workflowId: "stray", name: "Stray" }, casey)).rejects.toThrow(
      /A file already exists at workflows\/stray\.yaml/,
    );
    expect(await readFile(join(f.dir, "workflows", "stray.yaml"), "utf8")).toBe("not: a workflow\n");
  });

  it("refuses to copy a workflow that does not exist", async () => {
    const f = await fixture();
    await expect(
      f.service.create({ workflowId: "x", name: "X", from: { kind: "workflow", workflowId: "nope" } }, casey),
    ).rejects.toMatchObject({ code: "WORKFLOW_NOT_FOUND" });
  });

  it("is read-only for a managed release", async () => {
    const f = await fixture({ config: "workflows: ['${ORCA_RELEASE}/workflows/*.yaml']\ntemplates: []\n" });
    await expect(f.service.create({ workflowId: "x", name: "X" }, casey)).rejects.toThrow(/managed release/);
    expect(await f.service.listNew(casey)).toEqual({
      reason: "Workflows from a managed release are read-only here.",
      drafts: [],
    });
  });
});

describe("a never-published draft", () => {
  it("is listed, found by get and open, edited like any draft, and its owner only", async () => {
    const f = await fixture();
    await f.service.create({ workflowId: "fresh", name: "Fresh" }, casey);
    const listed = await f.service.listNew(robin);
    expect(listed).toMatchObject({
      target: { folder: "workflows", covered: true },
      drafts: [
        {
          workflowId: "fresh",
          name: "Fresh",
          path: "workflows/fresh.yaml",
          covered: true,
          owner: { principalId: "casey", you: false },
        },
      ],
    });
    expect(await f.service.get("fresh", casey)).toMatchObject({ editable: true, draft: { workflowId: "fresh" } });
    expect((await f.service.open("fresh", robin)).owner.you).toBe(false);
    const edited = await f.service.apply(
      { workflowId: "fresh", expectedRevision: 0, ops: [{ op: "setWorkflow", name: "Fresher" }] },
      casey,
    );
    expect(edited.revision).toBe(1);
    expect((await f.service.listNew(casey)).drafts[0]).toMatchObject({ name: "Fresher", owner: { you: true } });
    await expect(
      f.service.apply({ workflowId: "fresh", expectedRevision: 1, ops: [{ op: "tidy" }] }, robin),
    ).rejects.toMatchObject({ code: "CONFIG_INVALID" });
  });

  it("publishes as v1 with an exclusive create, then is an ordinary workflow", async () => {
    const f = await fixture();
    await f.service.create({ workflowId: "fresh", name: "Fresh" }, casey);
    const { review, result } = await publish(f.service, "fresh");
    expect(review).toMatchObject({ baseVersion: "0", nextVersion: "1", baseText: "" });
    expect(result).toMatchObject({ workflowId: "fresh", version: "1", apply: { outcome: "applied" } });
    const file = await readFile(join(f.dir, "workflows", "fresh.yaml"), "utf8");
    expect(file).toBe(review.text);
    expect(parse(file)).toMatchObject({ id: "fresh", version: "1" });
    expect(f.activations).toEqual([["fresh.yaml", "tiny.yaml"]]);
    expect((await f.service.listNew(casey)).drafts).toEqual([]);
    // The file is now the workflow: a new open takes it as its base.
    const reopened = await f.service.open("fresh", casey);
    expect(reopened).toMatchObject({ base: { version: "1", text: file }, dirty: false });
    expect(reopened.created).toBeUndefined();
  });

  it("never overwrites a file that appeared at its path, and says so", async () => {
    const f = await fixture();
    await f.service.create({ workflowId: "fresh", name: "Fresh" }, casey);
    await writeFile(join(f.dir, "workflows", "fresh.yaml"), "# somebody else's\n");
    const draft = (await f.service.get("fresh", casey)).draft!;
    expect(draft.base.current).toBe(false);
    expect(draft.publishBlocked).toMatch(/A file already exists at workflows\/fresh\.yaml/);
    await expect(f.service.review({ workflowId: "fresh", expectedRevision: 0 }, casey)).rejects.toMatchObject({
      code: "CONFIG_STALE",
    });
    expect(await readFile(join(f.dir, "workflows", "fresh.yaml"), "utf8")).toBe("# somebody else's\n");
  });

  it("removes the file again when activation refuses it", async () => {
    const f = await fixture({ activation: "invalid" });
    await f.service.create({ workflowId: "fresh", name: "Fresh" }, casey);
    await expect(publish(f.service, "fresh")).rejects.toThrow(/Activation refused/);
    expect(await exists(join(f.dir, "workflows", "fresh.yaml"))).toBe(false);
    expect(await exists(join(f.dir, "workflows", ".layout", "fresh.json"))).toBe(false);
    expect((await f.service.listNew(casey)).drafts).toHaveLength(1);
  });

  it("removes the file again when activation fails", async () => {
    const f = await fixture({ reject: true });
    await f.service.create({ workflowId: "fresh", name: "Fresh" }, casey);
    await expect(publish(f.service, "fresh")).rejects.toThrow(/activation failed/);
    expect(await exists(join(f.dir, "workflows", "fresh.yaml"))).toBe(false);
  });

  it("is not published to a folder the configuration does not cover, and names the pattern to add", async () => {
    const f = await fixture({ config: "workflows: ['first-run/workflow.yaml']\ntemplates: []\n" });
    const draft = await f.service.create({ workflowId: "fresh", name: "Fresh" }, casey);
    expect(draft.created).toEqual({ path: "workflows/fresh.yaml", covered: false, pattern: "workflows/*.yaml" });
    expect(draft.publishBlocked).toMatch(/add workflows\/\*\.yaml to the configuration/);
    await expect(publish(f.service, "fresh")).rejects.toThrow(/not in the configuration's workflows paths/);
    expect(await exists(join(f.dir, "workflows", "fresh.yaml"))).toBe(false);

    // Once the folder is added, the same draft publishes.
    await writeFile(join(f.dir, "orca.config.yaml"), "workflows: ['first-run/workflow.yaml', 'workflows/*.yaml']\n");
    expect((await f.service.get("fresh", casey)).draft).toMatchObject({ created: { covered: true } });
    expect((await publish(f.service, "fresh")).result.version).toBe("1");
  });

  it("is removed whole by discard, so its row goes", async () => {
    const f = await fixture();
    await f.service.create({ workflowId: "fresh", name: "Fresh" }, casey);
    await expect(f.service.discard({ workflowId: "fresh", expectedRevision: 0 }, robin)).rejects.toMatchObject({
      code: "CONFIG_INVALID",
    });
    expect(await f.service.discard({ workflowId: "fresh", expectedRevision: 0 }, casey)).toEqual({ discarded: true });
    expect((await f.service.listNew(casey)).drafts).toEqual([]);
    await expect(f.service.get("fresh", casey)).rejects.toMatchObject({ code: "WORKFLOW_NOT_FOUND" });
    // And the id is free again.
    await f.service.create({ workflowId: "fresh", name: "Fresh again" }, casey);
  });
});
