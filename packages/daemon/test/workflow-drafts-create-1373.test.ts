/**
 * Creating a workflow (#1373): a draft with an empty base that publishes with an exclusive
 * create. Over real files, with a stand-in for generation activation, as the draft tests are.
 */
import { lstat, mkdir, mkdtemp, readFile, readdir, rm, symlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { parse } from "yaml";
import { parseWorkflow } from "@orrery/core";
import type { ConfigApplyResult } from "@orrery/protocol";
import { ConfigModel } from "../src/config-model.js";
import {
  coveredBy,
  createTarget,
  workflowText,
  WorkflowDraftService,
  type DraftCaller,
} from "../src/workflow-drafts.js";

/* An unlink that fails for one path, to show a rollback that cannot undo is not swallowed. */
const stuck = vi.hoisted(() => ({ path: undefined as string | undefined }));
vi.mock("node:fs/promises", async (importOriginal) => {
  const actual = await importOriginal<typeof import("node:fs/promises")>();
  return {
    ...actual,
    unlink: async (path: Parameters<typeof actual.unlink>[0]) => {
      if (stuck.path !== undefined && String(path) === stuck.path)
        throw Object.assign(new Error("EBUSY: resource busy or locked"), { code: "EBUSY" });
      return actual.unlink(path);
    },
  };
});

const dirs: string[] = [];
afterEach(async () => {
  stuck.path = undefined;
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
  const dir = await mkdtemp(join(tmpdir(), "orrery-workflow-create-"));
  dirs.push(dir);
  await mkdir(join(dir, "workflows"));
  await writeFile(
    join(dir, "orrery.config.yaml"),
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
    expect(createTarget(["${ORRERY_RELEASE}/workflows/*.yaml"], "/c")).toEqual({
      reason: "Workflows from a managed release are read-only here.",
    });
  });

  it("matches exact paths and globs", () => {
    expect(coveredBy(["workflows/new.yaml"], "workflows/new.yaml", "/c")).toBe(true);
    expect(coveredBy(["./workflows/*.yaml"], "workflows/new.yaml", "/c")).toBe(true);
    expect(coveredBy(["workflows/*.json"], "workflows/new.yaml", "/c")).toBe(false);
    expect(coveredBy(["/c/flows/*.yaml"], "flows/new.yaml", "/c")).toBe(true);
    expect(coveredBy(["/elsewhere/flows/*.yaml"], "flows/new.yaml", "/c")).toBe(false);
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
    const f = await fixture({ config: "workflows: ['${ORRERY_RELEASE}/workflows/*.yaml']\ntemplates: []\n" });
    await expect(f.service.create({ workflowId: "x", name: "X" }, casey)).rejects.toThrow(/managed release/);
    expect(await f.service.listNew(casey)).toEqual({
      reason: "Workflows from a managed release are read-only here.",
      drafts: [],
      sources: ["blank", "workflow", "starter", "run"],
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
    await writeFile(join(f.dir, "orrery.config.yaml"), "workflows: ['first-run/workflow.yaml', 'workflows/*.yaml']\n");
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

  it("keeps the draft and removes its own file when writing the layout fails, then publishes on a retry", async () => {
    const f = await fixture();
    await f.service.create({ workflowId: "fresh", name: "Fresh" }, casey);
    // A file where the layout folder should be: the layout write fails after the workflow write.
    await rm(join(f.dir, "workflows", ".layout"), { recursive: true });
    await writeFile(join(f.dir, "workflows", ".layout"), "in the way\n");
    // Refused by the layout folder, after the workflow file was written.
    await expect(publish(f.service, "fresh")).rejects.toMatchObject({ code: expect.stringMatching(/EEXIST|ENOTDIR/) });
    expect(await exists(join(f.dir, "workflows", "fresh.yaml"))).toBe(false);
    expect(f.activations).toEqual([]);
    expect((await f.service.listNew(casey)).drafts).toMatchObject([{ workflowId: "fresh" }]);
    expect((await f.service.get("fresh", casey)).draft).toMatchObject({ created: { path: "workflows/fresh.yaml" } });

    await rm(join(f.dir, "workflows", ".layout"));
    expect((await publish(f.service, "fresh")).result.version).toBe("1");
  });

  it("leaves a file somebody else wrote in its place when activation fails", async () => {
    const f = await fixture({ reject: true });
    await f.service.create({ workflowId: "fresh", name: "Fresh" }, casey);
    const draft = (await f.service.get("fresh", casey)).draft!;
    const review = await f.service.review({ workflowId: "fresh", expectedRevision: draft.revision }, casey);
    // Activation is where the file is replaced by hand; the stand-in then fails.
    const path = join(f.dir, "workflows", "fresh.yaml");
    const original = f.service as unknown as { options: { applyLocked: (...args: unknown[]) => Promise<unknown> } };
    const apply = original.options.applyLocked;
    original.options.applyLocked = async () => {
      await writeFile(path, "# theirs\n");
      throw new Error("activation failed");
    };
    await expect(
      f.service.publish(
        { workflowId: "fresh", expectedRevision: draft.revision, reviewToken: review.reviewToken },
        casey,
      ),
    ).rejects.toThrow(/activation failed/);
    original.options.applyLocked = apply;
    expect(await readFile(path, "utf8")).toBe("# theirs\n");
  });

  it("refuses a folder that leaves the configuration directory through a symlink, creating nothing", async () => {
    const f = await fixture({ config: "workflows: ['flows/*.yaml']\ntemplates: []\n" });
    const outside = await mkdtemp(join(tmpdir(), "orrery-workflow-outside-"));
    dirs.push(outside);
    await symlink(outside, join(f.dir, "flows"));
    await f.service.create({ workflowId: "fresh", name: "Fresh" }, casey);
    await expect(publish(f.service, "fresh")).rejects.toThrow(/inside the configuration directory|symlink/);
    expect(await readdir(outside)).toEqual([]);
  });

  it("creates a folder that does not exist yet, inside the configuration directory", async () => {
    const f = await fixture({ config: "workflows: ['flows/team/*.yaml']\ntemplates: []\n" });
    const draft = await f.service.create({ workflowId: "fresh", name: "Fresh" }, casey);
    expect(draft.created).toEqual({ path: "flows/team/fresh.yaml", covered: true });
    expect((await publish(f.service, "fresh")).result.version).toBe("1");
    expect(await exists(join(f.dir, "flows", "team", "fresh.yaml"))).toBe(true);
  });

  it("makes a new workflow's folder only past the effect boundary, and removes it when publish fails after (#1892)", async () => {
    const f = await fixture({ config: "workflows: ['flows/team/*.yaml']\ntemplates: []\n", reject: true });
    await f.service.create({ workflowId: "fresh", name: "Fresh" }, casey);
    const draft = (await f.service.get("fresh", casey)).draft!;
    const review = await f.service.review({ workflowId: "fresh", expectedRevision: draft.revision }, casey);
    expect(review.writes).toEqual({
      path: "flows/team/fresh.yaml",
      templates: [],
      layout: { path: "flows/team/.layout/fresh.json", before: null, after: expect.any(String) },
    });
    const params = { workflowId: "fresh", expectedRevision: draft.revision, reviewToken: review.reviewToken };
    // Refused at the boundary: the folder it would have made was never made.
    const seen: unknown[] = [];
    const refusing: DraftCaller = {
      ...casey,
      instance: (d) => {
        seen.push(d);
        throw new Error("refused at the boundary");
      },
    };
    await expect(f.service.publish(params, refusing)).rejects.toThrow(/refused at the boundary/);
    expect(seen).toEqual([expect.objectContaining({ reviewToken: review.reviewToken, writes: review.writes })]);
    expect(await exists(join(f.dir, "flows"))).toBe(false);
    // Past it, activation fails: everything publish wrote and every folder it made is gone again.
    await expect(f.service.publish(params, casey)).rejects.toThrow(/activation failed/);
    expect(await exists(join(f.dir, "flows"))).toBe(false);
    expect((await f.service.get("fresh", casey)).draft?.revision).toBe(draft.revision);
  });

  it("treats an absolute pattern inside the configuration directory as covering, whatever the working directory", async () => {
    const g = await fixture();
    const absolute = join(g.dir, "flows", "*.yaml").replaceAll("\\", "/");
    await writeFile(join(g.dir, "orrery.config.yaml"), `workflows: [${JSON.stringify(absolute)}]\ntemplates: []\n`);
    expect(process.cwd()).not.toBe(g.dir);
    expect((await g.service.listNew(casey)).target).toEqual({ folder: "flows", covered: true });
    const draft = await g.service.create({ workflowId: "fresh", name: "Fresh" }, casey);
    expect(draft.created).toEqual({ path: "flows/fresh.yaml", covered: true });
    expect(draft.publishBlocked).toBeUndefined();
    expect((await g.service.listNew(casey)).drafts[0]).toMatchObject({ covered: true });
    expect((await publish(g.service, "fresh")).result.version).toBe("1");
    expect(await exists(join(g.dir, "flows", "fresh.yaml"))).toBe(true);
  });

  it("refuses a layout folder that leaves the configuration directory through a symlink, writing nothing", async () => {
    const f = await fixture();
    const outside = await mkdtemp(join(tmpdir(), "orrery-workflow-outside-"));
    dirs.push(outside);
    await rm(join(f.dir, "workflows", ".layout"), { recursive: true });
    await symlink(outside, join(f.dir, "workflows", ".layout"));
    await f.service.create({ workflowId: "fresh", name: "Fresh" }, casey);
    await expect(publish(f.service, "fresh")).rejects.toThrow(/layout file must live inside .*without a symlink/);
    expect(await readdir(outside)).toEqual([]);
    expect(await exists(join(f.dir, "workflows", "fresh.yaml"))).toBe(false);
    expect(f.activations).toEqual([]);
    expect((await f.service.listNew(casey)).drafts).toMatchObject([{ workflowId: "fresh" }]);
  });

  it("refuses a drafts folder that leaves the configuration directory through a symlink, writing nothing", async () => {
    const f = await fixture();
    const outside = await mkdtemp(join(tmpdir(), "orrery-workflow-outside-"));
    dirs.push(outside);
    await mkdir(join(outside, "new"));
    await symlink(outside, join(f.dir, ".drafts"));
    await expect(f.service.create({ workflowId: "fresh", name: "Fresh" }, casey)).rejects.toThrow(
      /drafts folder must live inside .*without a symlink/,
    );
    await expect(f.service.listNew(casey)).rejects.toThrow(/drafts folder must live inside/);
    expect(await readdir(join(outside, "new"))).toEqual([]);
  });

  it("says which file it could not remove when undoing a failed publish", async () => {
    const f = await fixture({ reject: true });
    await f.service.create({ workflowId: "fresh", name: "Fresh" }, casey);
    stuck.path = join(f.dir, "workflows", "fresh.yaml");
    await expect(publish(f.service, "fresh")).rejects.toThrow(
      /Publishing failed \(activation failed\) and could not undo its own writes: workflows\/fresh\.yaml \(EBUSY/,
    );
    // The layout it wrote was still removed, and the draft is kept for a retry.
    expect(await exists(join(f.dir, "workflows", ".layout", "fresh.json"))).toBe(false);
    expect((await f.service.listNew(casey)).drafts).toMatchObject([{ workflowId: "fresh" }]);
  });
});

describe("a workflow from a starter (#1377)", () => {
  const repo = join(import.meta.dirname, "..", "..", "..");
  async function starter() {
    const text = await readFile(join(repo, "workflows", "ai-sdlc.yaml"), "utf8");
    const ids = [
      "sdlc/plan",
      "sdlc/design",
      "sdlc/build",
      "sdlc/test",
      "sdlc/review",
      "sdlc/deploy",
      "partials/work-item-context",
      "partials/upstream-context",
    ];
    const templates = await Promise.all(
      ids.map(async (id) => ({ id, text: await readFile(join(repo, "templates", `${id}.md`), "utf8") })),
    );
    return { kind: "starter" as const, starterId: "ai-sdlc", text, templates };
  }

  it("keeps a template already in the workspace, writes the rest on publish, and validates meanwhile", async () => {
    const f = await fixture({
      config: "workflows: ['workflows/*.yaml']\ntemplates: ['templates/**/*.md']\n",
    });
    await mkdir(join(f.dir, "templates", "sdlc"), { recursive: true });
    const mine = "---\nid: sdlc/plan\nname: My plan\n---\nMy own plan prompt.\n";
    await writeFile(join(f.dir, "templates", "sdlc", "plan.md"), mine);
    // Only the file already there is registered; roles are what the configuration's agents fill.
    const service = f.service as unknown as { options: { validationContext: () => unknown } };
    service.options.validationContext = () => ({
      hasTemplate: (id: string) => id === "sdlc/plan",
      hasAgent: () => true,
    });
    const draft = await f.service.create({ workflowId: "my-sdlc", name: "My SDLC", from: await starter() }, casey);
    expect(parse(draft.text)).toMatchObject({ id: "my-sdlc", name: "My SDLC", version: "0" });
    expect(draft.created?.templates).toContainEqual({
      id: "sdlc/plan",
      path: "templates/sdlc/plan.md",
      kept: true,
      covered: true,
    });
    expect(draft.created?.templates?.filter((t) => !t.kept)).toHaveLength(7);
    expect(draft.issues.filter((issue) => issue.severity === "error")).toEqual([]);
    expect(draft.publishBlocked).toBeUndefined();

    expect((await publish(f.service, "my-sdlc")).result.version).toBe("1");
    expect(await readFile(join(f.dir, "templates", "sdlc", "plan.md"), "utf8")).toBe(mine);
    expect(await readFile(join(f.dir, "templates", "sdlc", "build.md"), "utf8")).toBe(
      await readFile(join(repo, "templates", "sdlc", "build.md"), "utf8"),
    );
    expect(await exists(join(f.dir, "templates", "partials", "upstream-context.md"))).toBe(true);
  });

  /** A starter draft over a covered templates folder, with validation satisfied. */
  async function starterFixture() {
    const f = await fixture({ config: "workflows: ['workflows/*.yaml']\ntemplates: ['templates/**/*.md']\n" });
    const service = f.service as unknown as { options: { validationContext: () => unknown } };
    service.options.validationContext = () => ({ hasTemplate: () => false, hasAgent: () => true });
    await f.service.create({ workflowId: "my-sdlc", name: "My SDLC", from: await starter() }, casey);
    const draft = (await f.service.get("my-sdlc", casey)).draft!;
    const review = await f.service.review({ workflowId: "my-sdlc", expectedRevision: draft.revision }, casey);
    const publishReviewed = (who: DraftCaller = casey) =>
      f.service.publish(
        { workflowId: "my-sdlc", expectedRevision: draft.revision, reviewToken: review.reviewToken },
        who,
      );
    return { ...f, publishReviewed };
  }

  it("asks for a new review when a template it would write appears after review, and never overwrites it", async () => {
    const f = await starterFixture();
    const theirs = "---\nid: sdlc/build\nname: Theirs\n---\nTheir build prompt.\n";
    await mkdir(join(f.dir, "templates", "sdlc"), { recursive: true });
    await writeFile(join(f.dir, "templates", "sdlc", "build.md"), theirs);
    await expect(f.publishReviewed()).rejects.toThrow(/changed after review/);
    expect(await readFile(join(f.dir, "templates", "sdlc", "build.md"), "utf8")).toBe(theirs);
    expect(await exists(join(f.dir, "workflows", "my-sdlc.yaml"))).toBe(false);
    expect(await exists(join(f.dir, "templates", "sdlc", "plan.md"))).toBe(false);
    // A new review shows it kept, and publishing that plan keeps it.
    expect((await f.service.get("my-sdlc", casey)).draft?.created?.templates).toContainEqual(
      expect.objectContaining({ id: "sdlc/build", kept: true }),
    );
    expect((await publish(f.service, "my-sdlc")).result.version).toBe("1");
    expect(await readFile(join(f.dir, "templates", "sdlc", "build.md"), "utf8")).toBe(theirs);
  });

  it("asks for a new review when a kept template changes after review", async () => {
    const f = await fixture({ config: "workflows: ['workflows/*.yaml']\ntemplates: ['templates/**/*.md']\n" });
    const service = f.service as unknown as { options: { validationContext: () => unknown } };
    service.options.validationContext = () => ({ hasTemplate: () => false, hasAgent: () => true });
    await mkdir(join(f.dir, "templates", "sdlc"), { recursive: true });
    await writeFile(join(f.dir, "templates", "sdlc", "plan.md"), "---\nid: sdlc/plan\n---\nMine.\n");
    await f.service.create({ workflowId: "my-sdlc", name: "My SDLC", from: await starter() }, casey);
    const draft = (await f.service.get("my-sdlc", casey)).draft!;
    const review = await f.service.review({ workflowId: "my-sdlc", expectedRevision: draft.revision }, casey);
    await writeFile(join(f.dir, "templates", "sdlc", "plan.md"), "---\nid: sdlc/plan\n---\nMine, edited.\n");
    await expect(
      f.service.publish(
        { workflowId: "my-sdlc", expectedRevision: draft.revision, reviewToken: review.reviewToken },
        casey,
      ),
    ).rejects.toThrow(/changed after review/);
    expect(await exists(join(f.dir, "workflows", "my-sdlc.yaml"))).toBe(false);
  });

  it("refuses review of a kept template reached through a symlink, before reading it", async () => {
    const f = await fixture({ config: "workflows: ['workflows/*.yaml']\ntemplates: ['templates/**/*.md']\n" });
    const service = f.service as unknown as { options: { validationContext: () => unknown } };
    service.options.validationContext = () => ({ hasTemplate: () => false, hasAgent: () => true });
    const outside = await mkdtemp(join(tmpdir(), "orrery-workflow-outside-"));
    dirs.push(outside);
    await writeFile(join(outside, "plan.md"), "---\nid: sdlc/plan\n---\nOutside.\n");
    await mkdir(join(f.dir, "templates"));
    await symlink(outside, join(f.dir, "templates", "sdlc"));
    const draft = await f.service.create({ workflowId: "my-sdlc", name: "My SDLC", from: await starter() }, casey);
    await expect(f.service.review({ workflowId: "my-sdlc", expectedRevision: draft.revision }, casey)).rejects.toThrow(
      /template 'sdlc\/plan' must live inside the configuration directory, reached without a symlink/,
    );
  });

  it("refuses review when a kept template's bytes cannot be verified", async () => {
    const f = await fixture({ config: "workflows: ['workflows/*.yaml']\ntemplates: ['templates/**/*.md']\n" });
    const service = f.service as unknown as { options: { validationContext: () => unknown } };
    service.options.validationContext = () => ({ hasTemplate: () => false, hasAgent: () => true });
    // A folder where the template file would be: there is something, but no bytes to bind.
    await mkdir(join(f.dir, "templates", "sdlc", "plan.md"), { recursive: true });
    const draft = await f.service.create({ workflowId: "my-sdlc", name: "My SDLC", from: await starter() }, casey);
    expect(draft.created?.templates).toContainEqual(expect.objectContaining({ id: "sdlc/plan", kept: true }));
    await expect(f.service.review({ workflowId: "my-sdlc", expectedRevision: draft.revision }, casey)).rejects.toThrow(
      /'sdlc\/plan' at templates\/sdlc\/plan\.md cannot be verified/,
    );
  });

  it("stops, and undoes its own writes, when a template appears between its checks and its write", async () => {
    const f = await starterFixture();
    let writes = 0;
    const racing: DraftCaller = {
      principalId: "casey",
      read: async () => {},
      // The second write check is publish's last before it writes: somebody's file lands then.
      write: async () => {
        if (++writes === 2) {
          await mkdir(join(f.dir, "templates", "sdlc"), { recursive: true });
          await writeFile(join(f.dir, "templates", "sdlc", "test.md"), "theirs\n");
        }
      },
    };
    await expect(f.publishReviewed(racing)).rejects.toThrow(/appeared at templates\/sdlc\/test\.md after review/);
    expect(await readFile(join(f.dir, "templates", "sdlc", "test.md"), "utf8")).toBe("theirs\n");
    expect(await exists(join(f.dir, "workflows", "my-sdlc.yaml"))).toBe(false);
    expect(f.activations).toEqual([]);
    expect((await f.service.listNew(casey)).drafts).toMatchObject([{ workflowId: "my-sdlc" }]);
  });

  it("refuses a starter whose draft would be too large to open again, saving nothing", async () => {
    const f = await fixture({ config: "workflows: ['workflows/*.yaml']\ntemplates: ['templates/**/*.md']\n" });
    // Each template is within its own bound in characters, but two bytes a character in UTF-8.
    const big = "é".repeat(200_000);
    const templates = Array.from({ length: 30 }, (_, i) => ({ id: `big/t${i}`, text: big }));
    const from = { ...(await starter()), templates };
    await expect(f.service.create({ workflowId: "huge", name: "Huge", from }, casey)).rejects.toThrow(
      /too large to save/,
    );
    expect((await f.service.listNew(casey)).drafts).toEqual([]);
    await expect(f.service.get("huge", casey)).rejects.toMatchObject({ code: "WORKFLOW_NOT_FOUND" });
  });

  it("names the agent roles validation still needs when no agent fills them", async () => {
    const f = await fixture({ config: "workflows: ['workflows/*.yaml']\ntemplates: ['templates/**/*.md']\n" });
    const service = f.service as unknown as { options: { validationContext: () => unknown } };
    service.options.validationContext = () => ({ hasTemplate: () => false, hasAgent: () => false });
    const draft = await f.service.create({ workflowId: "my-sdlc", name: "My SDLC", from: await starter() }, casey);
    const errors = draft.issues.filter((issue) => issue.severity === "error").map((issue) => issue.message);
    expect(errors.length).toBeGreaterThan(0);
    expect(errors.join("\n")).not.toMatch(/template/i);
  });

  it("removes the templates it wrote when activation refuses the workflow", async () => {
    const f = await fixture({
      config: "workflows: ['workflows/*.yaml']\ntemplates: ['templates/**/*.md']\n",
      activation: "invalid",
    });
    await f.service.create({ workflowId: "my-sdlc", name: "My SDLC", from: await starter() }, casey);
    await expect(publish(f.service, "my-sdlc")).rejects.toThrow(/Activation refused/);
    expect(await exists(join(f.dir, "templates", "sdlc", "build.md"))).toBe(false);
    expect(await exists(join(f.dir, "workflows", "my-sdlc.yaml"))).toBe(false);
  });

  it("blocks publish while no templates path covers them, naming the pattern to add", async () => {
    const f = await fixture({ config: "workflows: ['workflows/*.yaml']\ntemplates: []\n" });
    const draft = await f.service.create({ workflowId: "my-sdlc", name: "My SDLC", from: await starter() }, casey);
    expect(draft.created?.templatePattern).toBe("templates/**/*.md");
    expect(draft.publishBlocked).toMatch(/not in the configuration's templates paths: add templates\/\*\*\/\*\.md/);
    await expect(publish(f.service, "my-sdlc")).rejects.toThrow(/templates paths/);
    expect(await exists(join(f.dir, "templates"))).toBe(false);
  });

  it("refuses a template that does not parse or names itself differently", async () => {
    const f = await fixture();
    const base = await starter();
    await expect(
      f.service.create(
        {
          workflowId: "x",
          name: "X",
          from: { ...base, templates: [{ id: "sdlc/plan", text: "---\nid: sdlc/other\n---\nbody\n" }] },
        },
        casey,
      ),
    ).rejects.toThrow(/names itself 'sdlc\/other'/);
  });
});

describe("a recorded graph written as a workflow (#2446)", () => {
  /** What a record holds: a definition as loaded, every default filled in. */
  const record = parseWorkflow(`id: orrery-one-off-${"0".repeat(32)}
name: Tidy up
version: "1"
vars: { area: app, version: "3", empty: {} }
inputSchema: { fields: { area: { type: string, required: true } } }
start: s
nodes:
  s: { type: start }
  each:
    type: parallel
    concurrency: 2
    forEach:
      items: vars.files
      body:
        graph:
          start: s
          nodes:
            s: { type: start }
            fix:
              type: agent
              agent: claude
              prompt: "Fix {{ vars.item }}\\n\\n- keep: 'quotes'\\n  and indents\\n"
              completion: { mode: artifact-present }
              produces: [{ kind: notes, path: notes.md }]
            e: { type: end }
          edges: [{ from: s, to: fix }, { from: fix, to: e }]
  until:
    type: loop
    mode: until
    condition: "vars.done"
    body: { graph: { start: a, nodes: { a: { type: start }, b: { type: end } }, edges: [{ from: a, to: b }] } }
  e: { type: end, outcome: failure }
edges: [{ from: s, to: each }, { from: each, to: until }, { from: until, to: e }]
`);

  it("loads as the same graph under the new id and name, at every depth", () => {
    const text = workflowText(record, "tidy", "Tidy: #1");
    expect(parseWorkflow(text)).toEqual({ ...record, id: "tidy", name: "Tidy: #1", version: "0" });
  });

  it("writes what was chosen and leaves out what a load fills in", () => {
    const written = parse(workflowText(record, "tidy", "Tidy")) as Record<string, any>;
    expect(Object.keys(written)).toEqual(["id", "name", "version", "vars", "inputSchema", "start", "nodes", "edges"]);
    expect(written.vars).toEqual({ area: "app", version: "3", empty: {} });
    const { each, until, s, e } = written.nodes;
    expect(s).toEqual({ type: "start" });
    expect(e).toEqual({ type: "end", outcome: "failure" });
    expect(Object.keys(each)).toEqual(["type", "forEach", "concurrency"]);
    expect(each.forEach.body.graph.nodes.fix).toEqual({
      type: "agent",
      agent: "claude",
      prompt: "Fix {{ vars.item }}\n\n- keep: 'quotes'\n  and indents\n",
      completion: { mode: "artifact-present" },
      produces: [{ kind: "notes", path: "notes.md" }],
    });
    expect(Object.keys(until).sort()).toEqual(["body", "condition", "mode", "type"]);
  });

  it("refuses a run source with no reader for it, and checks authority again before writing", async () => {
    const { service, dir } = await fixture();
    const from = { kind: "run" as const, runId: "r" };
    const params = { workflowId: "tidy", name: "Tidy", from };
    await expect(service.create(params, casey)).rejects.toMatchObject({ code: "CONFIG_INVALID" });
    let asked = 0;
    const revoked: DraftCaller = {
      ...casey,
      write: async () => {
        if (++asked > 1) throw new Error("hidden since");
      },
    };
    await expect(service.create(params, revoked, async () => record)).rejects.toThrow("hidden since");
    expect(await exists(join(dir, ".drafts", "new", "tidy.json"))).toBe(false);
    expect((await service.listNew(casey)).drafts).toEqual([]);
    expect(await service.create(params, casey, async () => record)).toMatchObject({ workflowId: "tidy" });
  });
});
