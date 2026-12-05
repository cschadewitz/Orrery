/**
 * Renaming a published workflow (#1378) over real files: the review names every reference it
 * rewrites and binds them with a token; a rename rewrites the workflow, the steps that run it
 * and the program settings, moves the file and its layout, and activates one generation - or
 * puts every file back when activation refuses.
 */
import { mkdir, mkdtemp, readFile, rm, stat, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { parse } from "yaml";
import { parseWorkflow } from "@orrery/core";
import { WorkflowRenameParamsSchema, type ConfigApplyResult } from "@orrery/protocol";
import { ConfigModel } from "../src/config-model.js";
import { rewriteRefs, WorkflowDraftService, type DraftCaller } from "../src/workflow-drafts.js";

const dirs: string[] = [];
afterEach(async () => {
  for (const dir of dirs.splice(0)) await rm(dir, { recursive: true, force: true });
});

const workflow = (id: string, extra = "") => `id: ${id}
name: ${id}
version: "1"
start: start
nodes:
  start: { type: start }
${extra}  done: { type: end }
edges:
  - { from: start, to: done }
`;
const OLD = workflow("old");
const CALLER = workflow(
  "caller",
  `  # Runs the old workflow.
  child: { type: subworkflow, workflow: old }
  repeat:
    type: loop
    mode: while
    condition: "false"
    body: { workflow: old }
`,
);
const CONFIG =
  "workflows: ['workflows/*.yaml']\ntemplates: []\n# The program.\nprogram: { workflow: old, itemWorkflow: keep }\n";
const caller: DraftCaller = { principalId: "casey", read: async () => {}, write: async () => {} };

async function fixture(options: { activation?: "invalid"; oldName?: string; config?: string } = {}) {
  const dir = await mkdtemp(join(tmpdir(), "orrery-workflow-rename-"));
  dirs.push(dir);
  await mkdir(join(dir, "workflows", ".layout"), { recursive: true });
  const configFile = join(dir, "orrery.config.yaml");
  await writeFile(configFile, options.config ?? CONFIG);
  const file = join(dir, "workflows", options.oldName ?? "old.yaml");
  const layout = join(dir, "workflows", ".layout", "old.json");
  await writeFile(file, OLD);
  await writeFile(layout, JSON.stringify({ v: 1, workflowId: "old", graphs: { "": { done: { x: 1, y: 2 } } } }));
  await writeFile(join(dir, "workflows", "keep.yaml"), workflow("keep"));
  const callerFile = join(dir, "workflows", "caller.yaml");
  await writeFile(callerFile, CALLER);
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
  let activations = 0;
  const service = new WorkflowDraftService({
    baseDir: dir,
    readConfig,
    exclusive: async (command) => command(),
    validationContext: () => ({}),
    applyLocked: async (params, recheck): Promise<ConfigApplyResult> => {
      await recheck();
      // As the config model does: the saved file must be the revision named.
      expect(params.expectedRevision).toBe((await config.get()).config.revision);
      activations++;
      const status = (await readConfig()).generation;
      return options.activation === "invalid"
        ? { outcome: "invalid", status, validation: { errors: [{ path: "workflows", message: "refused" }] } }
        : { outcome: "applied", status, validation: { errors: [] } };
    },
  });
  return { dir, file, layout, callerFile, configFile, service, activations: () => activations };
}
const gone = (path: string) =>
  stat(path).then(
    () => false,
    () => true,
  );

describe("renaming a workflow (#1378)", () => {
  it("reviews, then rewrites the workflow, its references and the program setting in one generation", async () => {
    const f = await fixture();
    const review = await f.service.renameWorkflow({ workflowId: "old", newId: "fresh", validateOnly: true }, caller);
    expect(review).toMatchObject({
      renamed: false,
      path: "workflows/old.yaml",
      newPath: "workflows/fresh.yaml",
      updates: ["setting:program.workflow", "workflow:caller:child", "workflow:caller:repeat"],
      unchecked: [],
      drafts: 0,
    });
    expect(await readFile(f.file, "utf8")).toBe(OLD);

    const done = await f.service.renameWorkflow(
      { workflowId: "old", newId: "fresh", reviewToken: review.reviewToken },
      caller,
    );
    expect(done).toMatchObject({ renamed: true, apply: { outcome: "applied" } });
    expect(f.activations()).toBe(1);
    expect(await gone(f.file)).toBe(true);
    const renamed = parseWorkflow(await readFile(join(f.dir, "workflows", "fresh.yaml"), "utf8"), "fresh.yaml");
    expect(renamed).toMatchObject({ id: "fresh", version: "1" });
    const callerText = await readFile(f.callerFile, "utf8");
    expect(callerText).toContain("# Runs the old workflow.");
    const rewritten = parseWorkflow(callerText, "caller.yaml");
    expect(rewritten.version).toBe("2");
    expect(rewritten.nodes.child).toMatchObject({ workflow: "fresh" });
    expect(rewritten.nodes.repeat).toMatchObject({ body: { workflow: "fresh" } });
    const configText = await readFile(f.configFile, "utf8");
    expect(configText).toContain("# The program.");
    expect(parse(configText).program).toEqual({ workflow: "fresh", itemWorkflow: "keep" });
    expect(await gone(f.layout)).toBe(true);
    expect(JSON.parse(await readFile(join(f.dir, "workflows", ".layout", "fresh.json"), "utf8"))).toMatchObject({
      workflowId: "fresh",
      graphs: { "": { done: { x: 1, y: 2 } } },
    });
  });

  it("keeps a file that is not named for its id where it is", async () => {
    const f = await fixture({ oldName: "custom.yaml" });
    const review = await f.service.renameWorkflow({ workflowId: "old", newId: "fresh", validateOnly: true }, caller);
    expect(review.newPath).toBe("workflows/custom.yaml");
    await f.service.renameWorkflow({ workflowId: "old", newId: "fresh", reviewToken: review.reviewToken }, caller);
    expect(parseWorkflow(await readFile(f.file, "utf8"), "custom.yaml").id).toBe("fresh");
  });

  it("keeps the filename when no configured pattern would register the new path", async () => {
    const f = await fixture({
      config:
        "workflows: ['workflows/old.yaml', 'workflows/keep.yaml', 'workflows/caller.yaml']\ntemplates: []\nprogram: { workflow: keep, itemWorkflow: keep }\n",
    });
    const review = await f.service.renameWorkflow({ workflowId: "old", newId: "fresh", validateOnly: true }, caller);
    expect(review.newPath).toBe("workflows/old.yaml");
    await f.service.renameWorkflow({ workflowId: "old", newId: "fresh", reviewToken: review.reviewToken }, caller);
    expect(parseWorkflow(await readFile(f.file, "utf8"), "old.yaml").id).toBe("fresh");
    // Still registered, under its new id: the draft service finds it through the same patterns.
    expect(await f.service.get("fresh", caller)).toMatchObject({ editable: true });
    await expect(f.service.get("old", caller)).rejects.toMatchObject({ code: "WORKFLOW_NOT_FOUND" });
  });

  it("refuses when a file it updates changed since review, and changes nothing", async () => {
    const f = await fixture();
    const review = await f.service.renameWorkflow({ workflowId: "old", newId: "fresh", validateOnly: true }, caller);
    const edited = CALLER.replace("name: caller", "name: Edited");
    await writeFile(f.callerFile, edited);
    await expect(
      f.service.renameWorkflow({ workflowId: "old", newId: "fresh", reviewToken: review.reviewToken }, caller),
    ).rejects.toMatchObject({ code: "CONFIG_STALE" });
    expect(await readFile(f.file, "utf8")).toBe(OLD);
    expect(await readFile(f.callerFile, "utf8")).toBe(edited);
    expect(await readFile(f.configFile, "utf8")).toBe(CONFIG);
  });

  it("puts every file back when activation refuses the rename", async () => {
    const f = await fixture({ activation: "invalid" });
    const layoutBefore = await readFile(f.layout, "utf8");
    const review = await f.service.renameWorkflow({ workflowId: "old", newId: "fresh", validateOnly: true }, caller);
    await expect(
      f.service.renameWorkflow({ workflowId: "old", newId: "fresh", reviewToken: review.reviewToken }, caller),
    ).rejects.toMatchObject({ code: "CONFIG_INVALID", message: expect.stringMatching(/Activation refused/) });
    expect(await readFile(f.file, "utf8")).toBe(OLD);
    expect(await readFile(f.callerFile, "utf8")).toBe(CALLER);
    expect(await readFile(f.configFile, "utf8")).toBe(CONFIG);
    expect(await readFile(f.layout, "utf8")).toBe(layoutBefore);
    expect(await gone(join(f.dir, "workflows", "fresh.yaml"))).toBe(true);
    expect(await gone(join(f.dir, "workflows", ".layout", "fresh.json"))).toBe(true);
  });

  it("refuses a step that chooses its workflow at run time, a draft, and a taken id", async () => {
    const f = await fixture();
    await expect(
      f.service.renameWorkflow({ workflowId: "old", newId: "keep", validateOnly: true }, caller),
    ).rejects.toMatchObject({ code: "CONFIG_INVALID", message: expect.stringMatching(/'keep' already exists/) });

    await f.service.open("old", { ...caller, principalId: "robin" });
    let review = await f.service.renameWorkflow({ workflowId: "old", newId: "fresh", validateOnly: true }, caller);
    expect(review.drafts).toBe(1);
    await expect(
      f.service.renameWorkflow({ workflowId: "old", newId: "fresh", reviewToken: review.reviewToken }, caller),
    ).rejects.toMatchObject({ code: "CONFIG_INVALID", message: expect.stringMatching(/unpublished draft/) });

    const g = await fixture();
    await writeFile(
      join(g.dir, "workflows", "fan.yaml"),
      workflow(
        "fan",
        `  each:\n    type: parallel\n    forEach: { items: "=vars.list", workflow: "=item.workflow" }\n`,
      ),
    );
    review = await g.service.renameWorkflow({ workflowId: "old", newId: "fresh", validateOnly: true }, caller);
    expect(review.unchecked).toEqual(["workflow:fan:each"]);
    await expect(
      g.service.renameWorkflow({ workflowId: "old", newId: "fresh", reviewToken: review.reviewToken }, caller),
    ).rejects.toMatchObject({ code: "CONFIG_INVALID", message: expect.stringMatching(/at run time/) });
    expect(await readFile(g.file, "utf8")).toBe(OLD);
    expect(g.activations()).toBe(0);
  });

  it("refuses when the layout changed since review, and moves nothing", async () => {
    const f = await fixture();
    const review = await f.service.renameWorkflow({ workflowId: "old", newId: "fresh", validateOnly: true }, caller);
    const moved = JSON.stringify({ v: 1, workflowId: "old", graphs: { "": { done: { x: 9, y: 9 } } } });
    await writeFile(f.layout, moved);
    await expect(
      f.service.renameWorkflow({ workflowId: "old", newId: "fresh", reviewToken: review.reviewToken }, caller),
    ).rejects.toMatchObject({ code: "CONFIG_STALE" });
    expect(await readFile(f.layout, "utf8")).toBe(moved);
    expect(await readFile(f.file, "utf8")).toBe(OLD);
    expect(await gone(join(f.dir, "workflows", ".layout", "fresh.json"))).toBe(true);
  });

  it("refuses a run-time choice on a node that also names the workflow in a branch", async () => {
    const f = await fixture();
    await writeFile(
      join(f.dir, "workflows", "fan.yaml"),
      workflow(
        "fan",
        `  each:
    type: parallel
    branches:
      a: { workflow: old }
    forEach: { items: "=vars.list", workflow: "=item.workflow" }
`,
      ),
    );
    const review = await f.service.renameWorkflow({ workflowId: "old", newId: "fresh", validateOnly: true }, caller);
    expect(review.updates).toContain("workflow:fan:each");
    expect(review.unchecked).toEqual(["workflow:fan:each"]);
    await expect(
      f.service.renameWorkflow({ workflowId: "old", newId: "fresh", reviewToken: review.reviewToken }, caller),
    ).rejects.toMatchObject({ code: "CONFIG_INVALID", message: expect.stringMatching(/at run time/) });
  });

  it("requires a review token, and a new id that differs", async () => {
    expect(WorkflowRenameParamsSchema.safeParse({ workflowId: "old", newId: "fresh" }).success).toBe(false);
    const f = await fixture();
    await expect(
      f.service.renameWorkflow({ workflowId: "old", newId: "old", validateOnly: true }, caller),
    ).rejects.toMatchObject({ code: "CONFIG_INVALID" });
  });
});

describe("rewriteRefs", () => {
  it("rewrites quoted literals and inline graphs, and refuses a reference through an alias", () => {
    const text = workflow(
      "fan",
      `  fan:
    type: parallel
    branches:
      b:
        graph:
          start: inner
          nodes:
            inner: { type: start }
            nested: { type: subworkflow, workflow: old }
            out: { type: end }
          edges:
            - { from: inner, to: nested }
            - { from: nested, to: out }
  each:
    type: parallel
    forEach: { items: "=vars.list", workflow: "'old'" }
`,
    );
    const next = parseWorkflow(rewriteRefs(text, "old", "fresh", "fan.yaml"), "fan.yaml");
    expect(next.version).toBe("2");
    expect(JSON.stringify(next.nodes)).not.toContain('"old"');
    expect(next.nodes.each).toMatchObject({ forEach: { workflow: "'fresh'" } });

    // Two fields on one node, beside one that already names the new id: each is checked.
    const two = workflow(
      "two",
      `  fan:
    type: parallel
    branches:
      a: { workflow: old }
      b: { workflow: old }
      c: { workflow: fresh }
`,
    );
    const rewritten = parseWorkflow(rewriteRefs(two, "old", "fresh", "two.yaml"), "two.yaml");
    expect(rewritten.nodes.fan).toMatchObject({
      branches: { a: { workflow: "fresh" }, b: { workflow: "fresh" }, c: { workflow: "fresh" } },
    });

    const aliased = workflow(
      "two",
      `  a: { type: subworkflow, workflow: &target old }
  b: { type: subworkflow, workflow: *target }
`,
    );
    expect(() => rewriteRefs(aliased, "old", "fresh", "two.yaml")).toThrow(/alias/);
  });
});
