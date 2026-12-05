/**
 * Deleting a published workflow (#1378) over real files: the review names what refers to it,
 * a delete is refused while anything does (or cannot be checked, or a draft of it exists), and
 * a delete removes the file and its layout and activates a generation without it - or puts
 * both back when activation refuses.
 */
import { mkdir, mkdtemp, readFile, rm, stat, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { parseWorkflow, sha256 } from "@orrery/core";
import { WorkflowDeleteParamsSchema, type ConfigApplyResult } from "@orrery/protocol";
import { ConfigModel } from "../src/config-model.js";
import { WorkflowDraftService, workflowRefs, type DraftCaller } from "../src/workflow-drafts.js";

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
const caller: DraftCaller = { principalId: "casey", read: async () => {}, write: async () => {} };

async function fixture(
  options: { activation?: "invalid"; config?: string; editOnRead?: { call: number; text: string } } = {},
) {
  const dir = await mkdtemp(join(tmpdir(), "orrery-workflow-delete-"));
  dirs.push(dir);
  await mkdir(join(dir, "workflows", ".layout"), { recursive: true });
  await writeFile(
    join(dir, "orrery.config.yaml"),
    options.config ??
      "workflows: ['workflows/*.yaml']\ntemplates: []\nprogram: { workflow: keep, itemWorkflow: keep }\n",
  );
  const file = join(dir, "workflows", "old.yaml");
  const layout = join(dir, "workflows", ".layout", "old.json");
  await writeFile(file, OLD);
  await writeFile(layout, JSON.stringify({ v: 1, workflowId: "old", graphs: {} }));
  await writeFile(join(dir, "workflows", "keep.yaml"), workflow("keep"));
  const config = new ConfigModel({ configDir: dir });
  let reads = 0;
  const readConfig = async () => {
    if (++reads === options.editOnRead?.call) await writeFile(file, options.editOnRead.text);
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
    applyLocked: async (_params, recheck): Promise<ConfigApplyResult> => {
      await recheck();
      activations++;
      const status = (await readConfig()).generation;
      return options.activation === "invalid"
        ? { outcome: "invalid", status, validation: { errors: [{ path: "workflows", message: "refused" }] } }
        : { outcome: "applied", status, validation: { errors: [] } };
    },
  });
  return { dir, file, layout, service, activations: () => activations };
}
const gone = (path: string) =>
  stat(path).then(
    () => false,
    () => true,
  );

describe("deleting a workflow (#1378)", () => {
  it("reviews, then deletes the file and its layout and activates a generation without it", async () => {
    const f = await fixture();
    const review = await f.service.deleteWorkflow({ workflowId: "old", validateOnly: true }, caller);
    expect(review).toEqual({
      deleted: false,
      path: "workflows/old.yaml",
      sourceRevision: sha256(OLD),
      usedBy: [],
      unchecked: [],
      drafts: 0,
    });
    expect(await readFile(f.file, "utf8")).toBe(OLD);
    expect(f.activations()).toBe(0);

    const done = await f.service.deleteWorkflow(
      { workflowId: "old", expectedSourceRevision: review.sourceRevision },
      caller,
    );
    expect(done).toMatchObject({ deleted: true, path: "workflows/old.yaml", apply: { outcome: "applied" } });
    expect(await gone(f.file)).toBe(true);
    expect(await gone(f.layout)).toBe(true);
    expect(f.activations()).toBe(1);
  });

  it("refuses while a program setting or another workflow's step runs it, naming each use", async () => {
    const f = await fixture({
      config: "workflows: ['workflows/*.yaml']\ntemplates: []\nprogram: { workflow: old, itemWorkflow: keep }\n",
    });
    await writeFile(
      join(f.dir, "workflows", "caller.yaml"),
      workflow(
        "caller",
        `  child: { type: subworkflow, workflow: old }
  repeat:
    type: loop
    mode: while
    condition: "false"
    body: { workflow: old }
`,
      ),
    );
    const review = await f.service.deleteWorkflow({ workflowId: "old", validateOnly: true }, caller);
    expect(review.usedBy).toEqual(["setting:program.workflow", "workflow:caller:child", "workflow:caller:repeat"]);
    await expect(
      f.service.deleteWorkflow({ workflowId: "old", expectedSourceRevision: review.sourceRevision }, caller),
    ).rejects.toMatchObject({
      code: "CONFIG_INVALID",
      message: expect.stringMatching(/the program.workflow setting, step child of caller, step repeat of caller/),
    });
    expect(await readFile(f.file, "utf8")).toBe(OLD);
    expect(f.activations()).toBe(0);
  });

  it("fails closed when a configured workflow does not parse", async () => {
    const f = await fixture();
    await writeFile(join(f.dir, "workflows", "broken.yaml"), "id: [not a workflow\n");
    const review = await f.service.deleteWorkflow({ workflowId: "old", validateOnly: true }, caller);
    expect(review.unchecked).toEqual(["workflows/broken.yaml"]);
    await expect(
      f.service.deleteWorkflow({ workflowId: "old", expectedSourceRevision: review.sourceRevision }, caller),
    ).rejects.toMatchObject({ code: "CONFIG_INVALID", message: expect.stringMatching(/broken\.yaml/) });
    expect(await readFile(f.file, "utf8")).toBe(OLD);
  });

  it("refuses while anyone has an unpublished draft of it", async () => {
    const f = await fixture();
    await f.service.open("old", { ...caller, principalId: "robin" });
    const review = await f.service.deleteWorkflow({ workflowId: "old", validateOnly: true }, caller);
    expect(review.drafts).toBe(1);
    await expect(
      f.service.deleteWorkflow({ workflowId: "old", expectedSourceRevision: review.sourceRevision }, caller),
    ).rejects.toMatchObject({ code: "CONFIG_INVALID", message: expect.stringMatching(/unpublished draft/) });
    expect(await readFile(f.file, "utf8")).toBe(OLD);
  });

  it("refuses a delete against a revision the file no longer has", async () => {
    const f = await fixture();
    const review = await f.service.deleteWorkflow({ workflowId: "old", validateOnly: true }, caller);
    await writeFile(f.file, OLD.replace('version: "1"', 'version: "2"'));
    await expect(
      f.service.deleteWorkflow({ workflowId: "old", expectedSourceRevision: review.sourceRevision }, caller),
    ).rejects.toMatchObject({ code: "CONFIG_STALE" });
    expect(await gone(f.file)).toBe(false);
  });

  it("puts the file and layout back when activation refuses the configuration without it", async () => {
    const f = await fixture({ activation: "invalid" });
    const review = await f.service.deleteWorkflow({ workflowId: "old", validateOnly: true }, caller);
    await expect(
      f.service.deleteWorkflow({ workflowId: "old", expectedSourceRevision: review.sourceRevision }, caller),
    ).rejects.toMatchObject({ code: "CONFIG_INVALID", message: expect.stringMatching(/Activation refused/) });
    expect(await readFile(f.file, "utf8")).toBe(OLD);
    expect(JSON.parse(await readFile(f.layout, "utf8"))).toMatchObject({ workflowId: "old" });
  });

  it("refuses a workflow that was never published, and one it cannot find", async () => {
    const f = await fixture();
    await expect(f.service.deleteWorkflow({ workflowId: "missing", validateOnly: true }, caller)).rejects.toMatchObject(
      {
        code: "WORKFLOW_NOT_FOUND",
      },
    );
    await f.service.create({ workflowId: "fresh", name: "Fresh" }, caller);
    await expect(f.service.deleteWorkflow({ workflowId: "fresh", validateOnly: true }, caller)).rejects.toMatchObject({
      code: "CONFIG_INVALID",
      message: expect.stringMatching(/never published/),
    });
  });

  it("refuses while a step in another workflow chooses its workflow at run time", async () => {
    const f = await fixture();
    await writeFile(
      join(f.dir, "workflows", "fan.yaml"),
      workflow(
        "fan",
        `  each:
    type: parallel
    forEach: { items: "=vars.list", workflow: "=item.workflow" }
`,
      ),
    );
    const review = await f.service.deleteWorkflow({ workflowId: "old", validateOnly: true }, caller);
    expect(review).toMatchObject({ usedBy: [], unchecked: ["workflow:fan:each"] });
    await expect(
      f.service.deleteWorkflow({ workflowId: "old", expectedSourceRevision: review.sourceRevision }, caller),
    ).rejects.toMatchObject({
      code: "CONFIG_INVALID",
      message: expect.stringMatching(/Could not rule out a use of 'old' by step each of fan/),
    });
    expect(await readFile(f.file, "utf8")).toBe(OLD);
    expect(f.activations()).toBe(0);
  });

  it("puts back the bytes its final check read, not an earlier read, when activation refuses", async () => {
    const edited = OLD.replace("name: old", "name: Edited");
    // The file changes after the delete looked the workflow up and before its review read it.
    const f = await fixture({ activation: "invalid", editOnRead: { call: 2, text: edited } });
    await expect(
      f.service.deleteWorkflow({ workflowId: "old", expectedSourceRevision: sha256(edited) }, caller),
    ).rejects.toMatchObject({ code: "CONFIG_INVALID", message: expect.stringMatching(/Activation refused/) });
    expect(await readFile(f.file, "utf8")).toBe(edited);
  });

  it("requires the reviewed revision for a delete", () => {
    expect(WorkflowDeleteParamsSchema.safeParse({ workflowId: "old" }).success).toBe(false);
    expect(WorkflowDeleteParamsSchema.safeParse({ workflowId: "old", validateOnly: true }).success).toBe(true);
  });
});

describe("workflowRefs", () => {
  it("finds parallel branches and inline graphs, and counts a run-time forEach workflow as unchecked", () => {
    const definition = parseWorkflow(
      workflow(
        "fan",
        `  fan:
    type: parallel
    branches:
      a: { workflow: old }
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
    forEach: { items: "=vars.list", workflow: "=vars.which" }
  dynamic:
    type: parallel
    forEach: { items: "=vars.list", workflow: "=item.workflow" }
`,
      ),
      "fan.yaml",
    );
    expect(workflowRefs(definition, "old")).toEqual({ uses: ["fan::b::nested", "fan"], dynamic: ["each", "dynamic"] });
    // A quoted literal is decided now: it names the target, or rules it out.
    const literal = parseWorkflow(
      workflow(
        "lit",
        `  named:
    type: parallel
    forEach: { items: "=vars.list", workflow: "'old'" }
  other:
    type: parallel
    forEach: { items: "=vars.list", workflow: "'keep'" }
  escaped:
    type: parallel
    forEach: { items: "=vars.list", workflow: '"o\\x6cd"' }
`,
      ),
      "lit.yaml",
    );
    // One with an escape is left to the lexer, so it stays unchecked.
    expect(workflowRefs(literal, "old")).toEqual({ uses: ["named"], dynamic: ["escaped"] });
  });
});
