/**
 * #1376: the workflow editor edits what Launch work asks for - the workflow's `vars`, its
 * `inputs` descriptions and its typed `inputSchema` - through `setWorkflow`, and a draft names
 * the `custom:*` node types the active configuration can run so the palette can offer them.
 */
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { parse } from "yaml";
import { DraftOperationSchema, type ConfigApplyResult } from "@orrery/protocol";
import { ConfigModel } from "../src/config-model.js";
import { validateDraft, WorkflowDraftService, type DraftCaller } from "../src/workflow-drafts.js";

const dirs: string[] = [];
afterEach(async () => {
  for (const dir of dirs.splice(0)) await rm(dir, { recursive: true, force: true });
});

const RELEASE = `id: release
name: Release
version: "1"
inputs:
  title: What is being released # shown at launch
vars:
  channel: beta
inputSchema:
  unknown: warn
  fields:
    # The headline.
    title: { type: string, required: true, minLength: 3 }
    count: { type: integer, default: 1, minimum: 1 }
start: start
nodes:
  start: { type: start }
  done: { type: end }
edges:
  - { from: start, to: done }
`;

const casey: DraftCaller = { principalId: "casey", read: async () => {}, write: async () => {} };

async function fixture(customNodeTypes?: () => readonly string[] | undefined) {
  const dir = await mkdtemp(join(tmpdir(), "orrery-launch-inputs-"));
  dirs.push(dir);
  await mkdir(join(dir, "workflows"));
  await writeFile(join(dir, "orrery.config.yaml"), "workflows: ['workflows/*.yaml']\ntemplates: []\n");
  await writeFile(join(dir, "workflows", "release.yaml"), RELEASE);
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
  const service = new WorkflowDraftService({
    baseDir: dir,
    readConfig,
    exclusive: async (command) => command(),
    validationContext: () => ({}),
    ...(customNodeTypes ? { customNodeTypes } : {}),
    applyLocked: async (): Promise<ConfigApplyResult> => ({
      outcome: "applied",
      status: (await readConfig()).generation,
      validation: { errors: [] },
    }),
  });
  return service;
}

describe("launch inputs and variables in the editor (#1376)", () => {
  it("opens a workflow that declares inputs without changing it", async () => {
    const service = await fixture();
    const view = await service.open("release", casey);
    expect(view.text).toBe(RELEASE);
    expect(view.dirty).toBe(false);
    expect(view.issues.filter((issue) => issue.severity === "error")).toEqual([]);
  });

  it("adds a typed launch input, keeping the comments beside the ones that did not change", async () => {
    const service = await fixture();
    await service.open("release", casey);
    const view = await service.apply(
      {
        workflowId: "release",
        expectedRevision: 0,
        ops: [
          {
            op: "setWorkflow",
            inputSchema: {
              unknown: "warn",
              fields: {
                title: { type: "string", required: true, minLength: 3 },
                count: { type: "integer", default: 1, minimum: 1 },
                dryRun: { type: "boolean", default: false, description: "Rehearse without publishing" },
              },
            },
          },
        ],
      },
      casey,
    );
    expect(parse(view.text).inputSchema.fields.dryRun).toEqual({
      type: "boolean",
      default: false,
      description: "Rehearse without publishing",
    });
    expect(view.text).toContain("# The headline.");
    expect(view.text).toContain("# shown at launch");
    expect(view.issues.filter((issue) => issue.severity === "error")).toEqual([]);
  });

  it("keeps an invalid declaration and names it on its own path", async () => {
    const service = await fixture();
    await service.open("release", casey);
    const view = await service.apply(
      {
        workflowId: "release",
        expectedRevision: 0,
        ops: [
          {
            op: "setWorkflow",
            inputSchema: {
              unknown: "warn",
              fields: {
                title: { type: "string", required: true, minLength: 3 },
                count: { type: "integer", default: "three", minimum: 1 },
              },
            },
          },
        ],
      },
      casey,
    );
    expect(view.issues).toContainEqual(
      expect.objectContaining({ severity: "error", path: "inputSchema.fields.count.default", graph: [] }),
    );
    expect(view.publishBlocked).toMatch(/validation error/);
  });

  it("sets and removes the workflow's vars and input descriptions", async () => {
    const service = await fixture();
    await service.open("release", casey);
    const set = await service.apply(
      {
        workflowId: "release",
        expectedRevision: 0,
        ops: [{ op: "setWorkflow", vars: { channel: "stable", rounds: 2 }, inputs: { title: "The release name" } }],
      },
      casey,
    );
    expect(parse(set.text)).toMatchObject({
      vars: { channel: "stable", rounds: 2 },
      inputs: { title: "The release name" },
    });
    const cleared = await service.apply(
      { workflowId: "release", expectedRevision: set.revision, ops: [{ op: "setWorkflow", vars: null, inputs: {} }] },
      casey,
    );
    expect(parse(cleared.text)).not.toHaveProperty("vars");
    expect(parse(cleared.text)).not.toHaveProperty("inputs");
    const none = await service.apply(
      { workflowId: "release", expectedRevision: cleared.revision, ops: [{ op: "setWorkflow", inputSchema: null }] },
      casey,
    );
    expect(parse(none.text)).not.toHaveProperty("inputSchema");
  });

  it("refuses a malformed operation at the wire", () => {
    expect(
      DraftOperationSchema.safeParse({ op: "setWorkflow", inputSchema: { fields: { x: "string" } } }).success,
    ).toBe(false);
    expect(DraftOperationSchema.safeParse({ op: "setWorkflow", inputs: { x: 3 } }).success).toBe(false);
    expect(DraftOperationSchema.safeParse({ op: "setWorkflow", vars: { "": 1 } }).success).toBe(false);
  });
});

describe("custom node types on the draft (#1376)", () => {
  it("lists the custom types the configuration can run, sorted, and nothing else", async () => {
    const service = await fixture(() => ["agent", "custom:plan-await", "custom:deploy", "custom:deploy", "custom:Bad"]);
    const view = await service.open("release", casey);
    expect(view.customNodeTypes).toEqual(["custom:deploy", "custom:plan-await"]);
  });

  it("leaves the field out when nothing is known", async () => {
    const without = await (await fixture()).open("release", casey);
    expect(without).not.toHaveProperty("customNodeTypes");
    const throwing = await (
      await fixture(() => {
        throw new Error("no generation");
      })
    ).open("release", casey);
    expect(throwing).not.toHaveProperty("customNodeTypes");
  });
});

describe("a step's field errors land on the field (#1376)", () => {
  const workflow = (nodes: string) => `id: w
name: W
version: "1"
start: s
nodes:
  s: { type: start }
${nodes}
  e: { type: end }
edges:
  - { from: s, to: e }
`;
  const brief = (text: string) => validateDraft(text, "w", {}).map(({ path, node, graph }) => ({ path, node, graph }));

  it("names the agent step's own field, not its type", () => {
    const issues = validateDraft(
      workflow("  a: { type: agent, agent: { role: b }, prompt: hi, produces: foo, maxAttempts: -1 }"),
      "w",
      {},
    );
    expect(issues.map((issue) => issue.path).sort()).toEqual(["nodes.a.maxAttempts", "nodes.a.produces"]);
    expect(issues.every((issue) => issue.node === "a" && !/custom:/.test(issue.message))).toBe(true);
  });

  it("follows a container into its inner graph", () => {
    expect(
      brief(
        workflow(`  l:
    type: loop
    mode: while
    condition: "false"
    body:
      graph:
        start: s
        nodes:
          s: { type: start }
          a: { type: agent, agent: { role: b }, prompt: hi, vars: [1] }
        edges: [{ from: s, to: a }]`),
      ),
    ).toEqual([{ path: "nodes.l.body.graph.nodes.a.vars", node: "a", graph: [{ node: "l" }] }]);
  });

  it("says a type an object inherits is not a node type, rather than throwing", () => {
    for (const type of ["constructor", "toString", "__proto__", "hasOwnProperty", "valueOf"])
      expect(validateDraft(workflow(`  d: { type: "${type}" }`), "w", {})).toEqual([
        expect.objectContaining({
          severity: "error",
          path: "nodes.d.type",
          node: "d",
          message: expect.stringMatching(/is not a node type/),
        }),
      ]);
  });

  it("says a misspelt type is not a node type", () => {
    expect(validateDraft(workflow("  d: { type: agnet }"), "w", {})).toEqual([
      expect.objectContaining({
        path: "nodes.d.type",
        node: "d",
        message: expect.stringMatching(/'agnet' is not a node type/),
      }),
    ]);
  });
});
