// Workflow drafts over real files, as scripts (see workspace.mjs). The scripts are those of
// packages/daemon/test/workflow-drafts-service, -create-1373, -launch-inputs-1376, workflow-delete-1378 and
// workflow-rename-1378, and some between them.
import { readFileSync } from "node:fs";
import { play } from "./workspace.mjs";

const repo = new URL("../../../", import.meta.url);
const CONFIG = "workflows: ['workflows/*.yaml']\ntemplates: []\n";
const TINY = `# A tiny workflow for the draft tests.
id: tiny
name: Tiny
version: "1"
start: start
nodes:
  start: { type: start }

  # The one step.
  work:
    type: set
    vars: { done: true }

  done: { type: end }
edges:
  - { from: start, to: work }
  - { from: work, to: done }
`;
const RENAME = { op: "setWorkflow", name: "Renamed" };

const at = (expectedRevision, workflowId = "tiny") => ({ workflowId, expectedRevision });
const call = (name, params, rest = {}) => ({ call: name, params, ...rest });
const open = (as, workflowId = "tiny") => call("open", { workflowId }, as ? { as } : {});
const get = (as, workflowId = "tiny") => call("get", { workflowId }, as ? { as } : {});
const apply = (revision, ops, rest, workflowId) =>
  call("apply", { ...at(revision, workflowId), ops: [ops].flat() }, rest);
const review = (revision, workflowId, rest) => call("review", at(revision, workflowId), rest);
const publish = (revision, workflowId, rest) =>
  call("publish", { ...at(revision, workflowId), reviewToken: "<review.reviewToken>" }, rest);
const tiny = (files = {}) => ({ "orrery.config.yaml": CONFIG, "workflows/tiny.yaml": TINY, ...files });

const editing = [
  {
    name: "a draft is opened, and opened again",
    input: {
      files: tiny(),
      steps: [
        open(),
        apply(0, { op: "setStart", id: "start" }),
        open(),
        open("robin"),
        get("robin"),
        apply(0, { op: "tidy" }, { as: "robin" }),
        call("undo", at(0), { as: "robin" }),
        review(0, "tiny", { as: "robin" }),
        call("discard", at(0), { as: "robin" }),
        call("dryRun", at(0), { as: "robin" }),
      ],
    },
  },
  {
    name: "nothing to open, and nothing opened",
    input: {
      files: tiny(),
      steps: [
        open("casey", "missing"),
        get("casey", "missing"),
        get(),
        apply(0, RENAME),
        call("undo", at(0)),
        call("redo", at(0)),
        review(0),
        publish(0),
        call("discard", at(0)),
        call("dryRun", at(0)),
        { files: { "workflows/tiny.yaml": "id: tiny\nname: [\n" } },
        open(),
        get(),
        { files: { "workflows/tiny.yaml": null } },
        open(),
        { files: { "orrery.config.yaml": "workflows: 3\n" } },
        open(),
        call("listNew"),
      ],
    },
  },
  {
    name: "an edit against an older revision",
    input: {
      files: tiny(),
      steps: [
        open(),
        apply(0, { op: "addNode", id: "extra", node: { type: "end" } }),
        apply(0, { op: "removeNode", id: "extra" }),
        apply(2, { op: "removeNode", id: "extra" }),
        call("undo", at(0)),
        call("discard", at(0)),
        review(0),
      ],
    },
  },
  {
    name: "a batch lands whole or not at all",
    input: {
      files: tiny(),
      steps: [
        open(),
        apply(0, [
          { op: "renameNode", id: "work", to: "build" },
          { op: "renameNode", id: "start", to: "begin" },
        ]),
        apply(1, [
          { op: "renameNode", id: "build", to: "work" },
          { op: "removeNode", id: "nobody" },
        ]),
        get(),
      ],
    },
  },
  {
    name: "a removed node's edges",
    input: {
      files: tiny(),
      steps: [
        open(),
        apply(0, { op: "removeNode", id: "work" }),
        review(1),
        call("dryRun", at(1)),
        call("undo", at(1)),
        apply(2, [
          { op: "removeNode", id: "work", detach: true },
          { op: "addEdge", from: "start", to: "done" },
        ]),
      ],
    },
  },
  {
    name: "what validation says of a draft",
    input: {
      files: tiny(),
      steps: [
        open(),
        apply(0, [
          { op: "addNode", id: "orphan", node: { type: "end" } },
          { op: "changeType", id: "work", type: "end" },
        ]),
        apply(1, { op: "addNode", id: "odd", node: { type: "custom:deploy", target: "prod" } }),
        apply(2, { op: "addNode", id: "wrong", node: { type: "agnet" } }),
      ],
    },
  },
  {
    name: "no active configuration to check it against",
    input: {
      files: tiny(),
      host: { context: null },
      steps: [open(), apply(0, RENAME), review(1), publish(1)],
    },
  },
  {
    name: "templates, workflows and agents that are not there",
    input: {
      files: tiny(),
      host: { context: { templates: ["known"], workflows: ["tiny"], agents: ["claude"] } },
      steps: [
        open(),
        apply(0, [
          { op: "insertNode", id: "plan", edge: 1, node: { type: "agent", agent: { id: "codex" }, template: "lost" } },
          { op: "insertNode", id: "sub", edge: 2, node: { type: "subworkflow", workflow: "gone" } },
        ]),
        apply(1, [
          { op: "updateNode", id: "plan", set: { agent: { id: "claude" }, template: "known" } },
          { op: "updateNode", id: "sub", set: { workflow: "tiny" } },
        ]),
      ],
    },
  },
  {
    name: "a drag is kept in the layout",
    input: {
      files: tiny(),
      steps: [
        open(),
        apply(0, { op: "place", id: "work", x: 310.4, y: 96 }),
        apply(1, { op: "place", id: "work", x: -0.4, y: 95.5 }),
        apply(2, { op: "unpin", id: "work" }),
        apply(3, { op: "place", id: "done", x: 1, y: 2 }),
        apply(4, { op: "tidy" }),
        apply(5, { op: "place", id: "nobody", x: 1, y: 2 }),
      ],
    },
  },
  {
    name: "undo and redo",
    input: {
      files: tiny(),
      steps: [
        open(),
        call("undo", at(0)),
        call("redo", at(0)),
        apply(0, [
          { op: "setWorkflow", name: "Tiny, renamed" },
          { op: "updateNode", id: "work", set: { name: "Do the work" } },
        ]),
        apply(1, { op: "place", id: "work", x: 1, y: 2 }),
        call("undo", at(2)),
        call("undo", at(3)),
        call("undo", at(4)),
        get(),
        call("redo", at(4)),
        call("redo", at(5)),
        call("redo", at(6)),
        call("undo", at(6)),
        apply(7, { op: "setWorkflow", name: "Another way" }),
        call("redo", at(8)),
      ],
    },
  },
  {
    name: "the workflow's launch inputs",
    input: {
      files: tiny({
        "workflows/tiny.yaml": TINY.replace(
          "start: start\n",
          `inputs:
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
`,
        ),
      }),
      steps: [
        open(),
        apply(0, {
          op: "setWorkflow",
          inputSchema: {
            unknown: "warn",
            fields: {
              title: { type: "string", required: true, minLength: 3 },
              count: { type: "integer", default: 1, minimum: 1 },
              dryRun: { type: "boolean", default: false, description: "Rehearse without publishing" },
            },
          },
        }),
        apply(1, {
          op: "setWorkflow",
          inputSchema: {
            unknown: "warn",
            fields: {
              title: { type: "string", required: true, minLength: 3 },
              count: { type: "integer", default: "three", minimum: 1 },
            },
          },
        }),
        apply(2, {
          op: "setWorkflow",
          vars: { channel: "stable", rounds: 2 },
          inputs: { title: "The release name" },
        }),
        apply(3, { op: "setWorkflow", vars: null, inputs: {} }),
        apply(4, { op: "setWorkflow", inputSchema: null }),
      ],
    },
  },
  {
    name: "the custom node types a configuration can run",
    input: {
      files: tiny(),
      host: { customNodeTypes: ["agent", "custom:plan-await", "custom:deploy", "custom:deploy", "custom:Bad"] },
      steps: [open(), { host: { customNodeTypes: [] } }, get()],
    },
  },
  {
    name: "who is asked for what",
    input: {
      files: tiny(),
      steps: [
        open("casey"),
        call("get", { workflowId: "tiny" }, { on: { read: { refuse: "no reading" } } }),
        call("get", { workflowId: "tiny" }, { on: { "read:2": { refuse: "no longer reading" } } }),
        call("listNew", {}, { on: { read: { refuse: "no reading" } } }),
        call("open", { workflowId: "tiny" }, { on: { write: { refuse: "no writing" } } }),
        ...["apply", "undo", "redo", "review", "publish", "discard", "dryRun"].flatMap((name) => {
          const params = {
            ...at(0),
            ...(name === "apply" ? { ops: [RENAME] } : {}),
            ...(name === "publish" ? { reviewToken: "x" } : {}),
          };
          return [
            call(name, params, { on: { write: { refuse: "no writing" } } }),
            call(name, params, { on: { "write:2": { refuse: "no longer writing" } } }),
          ];
        }),
        get(),
      ],
    },
  },
  {
    name: "a draft file that is not a draft",
    input: {
      files: tiny(),
      steps: [
        open(),
        { files: { "workflows/.drafts": null, "workflows/.drafts/readme.txt": "not a draft\n" } },
        open(),
        get(),
      ],
    },
  },
  {
    name: "two files with one id, and a workflow in a folder of its own",
    input: {
      files: tiny({ "workflows/again.yaml": TINY, "deep/er/one.yaml": TINY.replace("id: tiny", "id: one") }),
      steps: [
        open(),
        { files: { "orrery.config.yaml": "workflows: ['deep/**/*.yaml', './workflows/tiny.yaml']\n" } },
        open(),
        open("casey", "one"),
      ],
    },
  },
  {
    name: "a layout filed beside the workflow",
    input: {
      files: tiny({
        "workflows/.layout/tiny.json": JSON.stringify({
          v: 1,
          workflowId: "tiny",
          graphs: { "": { work: { x: 10, y: 20 } } },
        }),
      }),
      steps: [
        get(),
        open(),
        { files: { "workflows/.layout/tiny.json": "{}" } },
        get(),
        call("discard", at(0)),
        open(),
        { files: { "workflows/.layout/tiny.json": null, "workflows/.layout/tiny.json/x": "" } },
        get(),
      ],
    },
  },
  {
    name: "pins under any graph and node name",
    input: {
      files: tiny({
        "workflows/tiny.yaml": TINY.replace(
          "  done: { type: end }",
          `  __proto__:
    type: loop
    mode: until
    maxIterations: 1
    condition: "true"
    body:
      graph:
        start: s
        nodes:
          s: { type: start }
          pinned: { type: end }
          toString: { type: end }
          __proto__: { type: end }
        edges: [{ from: s, to: pinned }]
  constructor: { type: end }
  done: { type: end }`,
        ).replace("{ from: start, to: work }", "{ from: start, to: work }\n  - { from: start, to: constructor }"),
      }),
      steps: [
        open(),
        apply(0, { op: "place", graph: [{ node: "__proto__" }], id: "pinned", x: 1.4, y: 2.5 }),
        open(),
        apply(1, { op: "place", graph: [], id: "constructor", x: 3, y: 4 }),
        apply(2, [
          { op: "unpin", graph: [{ node: "__proto__" }], id: "toString" },
          { op: "removeNode", graph: [{ node: "__proto__" }], id: "toString" },
          { op: "place", graph: [{ node: "__proto__" }], id: "__proto__", x: 5, y: 6 },
        ]),
        get(),
        apply(3, { op: "renameNode", graph: [], id: "__proto__", to: "toString" }),
        apply(4, { op: "renameNode", graph: [], id: "constructor", to: "valueOf" }),
        apply(5, { op: "place", graph: [{ node: "toString" }], id: "pinned", x: 7, y: 8 }),
        apply(6, { op: "unpin", graph: [{ node: "toString" }], id: "pinned" }),
        call("undo", at(7)),
        apply(8, { op: "removeNode", graph: [], id: "toString" }),
        call("undo", at(9)),
        review(10),
        publish(10),
        get(),
        open(),
        apply(0, { op: "removeNode", graph: [], id: "toString" }),
      ].map((step) => ({ ...step, unread: true })),
    },
  },
  {
    name: "a managed release is read-only",
    input: {
      files: { "orrery.config.yaml": "workflows: ['${ORRERY_RELEASE}/workflows/*.yaml']\ntemplates: []\n" },
      steps: [call("create", { workflowId: "x", name: "X" }), call("listNew"), open(), get()],
    },
  },
];

const scoped = TINY.replace(
  'version: "1"\n',
  `version: "1"
capabilities:
  # Shared with the step below.
  mcpServers: &servers
    enable: [github] # the tracker
  skills:
    disable:
      - review # too slow here
`,
).replace(
  "    vars: { done: true }\n",
  `    vars: { done: true }
    capabilities:
      mcpServers: *servers
      skills:
        # Only these.
        replace: [lint]
`,
);
const twin = TINY.replace(
  "  work:\n    type: set\n    vars: { done: true }\n",
  `  work: &step
    type: set
    vars: { done: true }
    capabilities:
      skills: { disable: [review] }
  twin: *step
`,
).replace("  - { from: work, to: done }\n", "  - { from: work, to: twin }\n  - { from: twin, to: done }\n");

const capabilities = [
  {
    name: "a capability scope is set and removed",
    input: {
      files: tiny(),
      steps: [
        open(),
        apply(0, { op: "setWorkflow", capabilities: { skills: { disable: ["review"] } } }),
        apply(1, { op: "setWorkflow", capabilities: null }),
        apply(2, { op: "setWorkflow", capabilities: {} }),
        apply(3, { op: "setWorkflow", capabilities: { mcpServers: { replace: [] } } }),
      ],
    },
  },
  {
    name: "a capability scope is edited node by node",
    input: {
      files: tiny({ "workflows/tiny.yaml": scoped }),
      steps: [
        open(),
        apply(0, {
          op: "setWorkflow",
          capabilities: { mcpServers: { enable: ["github"] }, skills: { disable: ["review", "deploy"] } },
        }),
        apply(1, {
          op: "updateNode",
          id: "work",
          set: { capabilities: { mcpServers: { enable: ["github"] }, skills: { replace: ["lint", "format"] } } },
        }),
        apply(2, { op: "updateNode", id: "work", set: { capabilities: { mcpServers: { enable: ["jira"] } } } }),
        apply(2, { op: "setWorkflow", capabilities: { skills: { disable: ["review"] } } }),
        apply(2, { op: "setWorkflow", capabilities: null }),
      ],
    },
  },
  {
    name: "a step shared through an anchor",
    input: {
      files: tiny({ "workflows/tiny.yaml": twin }),
      steps: [
        open(),
        apply(0, {
          op: "updateNode",
          id: "work",
          set: { capabilities: { skills: { disable: ["review", "deploy"] } } },
        }),
        apply(0, { op: "updateNode", id: "work", unset: ["capabilities"] }),
        apply(0, { op: "updateNode", id: "work", set: { capabilities: { skills: { disable: ["review"] } } } }),
        apply(0, { op: "renameNode", id: "work", to: "first" }),
        apply(0, { op: "removeNode", id: "work" }),
        apply(0, { op: "removeNode", id: "twin", detach: true }),
      ],
    },
  },
];

const publishing = [
  {
    name: "published as reviewed",
    input: {
      files: tiny(),
      steps: [
        open(),
        apply(0, [
          { op: "renameNode", id: "work", to: "build" },
          { op: "place", id: "build", x: 200, y: 40 },
        ]),
        review(1),
        publish(1),
        get(),
        open(),
        review(0),
        publish(0),
        apply(0, { op: "tidy" }),
        review(1),
        publish(1),
      ],
    },
  },
  {
    name: "a review that is out of date",
    input: {
      files: tiny(),
      steps: [
        open(),
        apply(0, { op: "updateNode", id: "work", set: { name: "Work" } }),
        review(1),
        call("publish", { ...at(1), reviewToken: "not-it" }),
        { files: { "workflows/tiny.yaml": TINY.replace("# The one step.", "# Edited by hand.") } },
        publish(1),
        get(),
        review(1),
      ],
    },
  },
  {
    name: "a layout that changed after the review",
    input: {
      files: tiny(),
      steps: [
        open(),
        apply(0, { op: "place", id: "work", x: 1, y: 2 }),
        review(1),
        {
          files: {
            "workflows/.layout/tiny.json": JSON.stringify({
              v: 1,
              workflowId: "tiny",
              graphs: { "": { done: { x: 5, y: 5 } } },
            }),
          },
        },
        publish(1),
        get(),
        review(1),
        publish(1),
      ],
    },
  },
  ...["invalid", undefined].map((activation) => ({
    name: `the workflow is put back when activation ${activation ? "refuses it" : "fails"}`,
    input: {
      files: tiny(),
      host: activation ? { activation } : { on: { activate: { refuse: "activation failed" } } },
      steps: [
        open(),
        apply(0, [
          { op: "updateNode", id: "work", set: { name: "Work" } },
          { op: "place", id: "work", x: 1, y: 2 },
        ]),
        review(1),
        publish(1),
        get(),
      ],
    },
  })),
  {
    name: "somebody else's bytes stay when activation fails",
    input: {
      files: tiny(),
      host: { on: { activate: { files: { "workflows/tiny.yaml": "# theirs\n" }, refuse: "activation failed" } } },
      steps: [open(), apply(0, RENAME), review(1), publish(1)],
    },
  },
  ...[1, 2, 3, 4].flatMap((n) =>
    [
      ["the workflow changes", { files: { "workflows/tiny.yaml": `${TINY}# by hand\n` } }],
      ["authority ends", { refuse: "no longer writing" }],
    ].map(([what, then]) => ({
      name: `${what} when publish asks for the ${["first", "second", "third", "fourth"][n - 1]} time`,
      input: {
        files: tiny(),
        steps: [open(), apply(0, RENAME), review(1), publish(1, "tiny", { on: { [`write:${n}`]: then } }), get()],
      },
    })),
  ),
  {
    name: "discarded by its owner, at the revision seen",
    input: {
      files: tiny(),
      steps: [open(), call("discard", at(0), { as: "robin" }), call("discard", at(1)), call("discard", at(0)), get()],
    },
  },
  {
    name: "a workflow reached through a link",
    input: {
      outside: {
        "far.yaml": TINY.replace("id: tiny", "id: far"),
        "folder/near.yaml": TINY.replace("id: tiny", "id: near"),
      },
      files: tiny({
        "workflows/far.yaml": { link: "<outside>/far.yaml" },
        linked: { link: "<outside>/folder" },
        "orrery.config.yaml": "workflows: ['workflows/*.yaml', 'linked/*.yaml', '<outside>/*.yaml']\n",
      }),
      steps: [open("casey", "far"), get("casey", "far"), open("casey", "near"), get("casey", "near")],
    },
  },
];

const approval = [
  {
    name: "an approval that refuses at each effect",
    input: {
      files: tiny(),
      steps: [
        open(),
        apply(0, RENAME, { instance: "refuse" }),
        review(0, "tiny", { instance: "refuse" }),
        call("dryRun", at(0), { instance: "refuse" }),
        call("discard", at(0), { instance: "refuse" }),
        call("undo", at(0), { instance: "refuse" }),
        call("open", { workflowId: "tiny" }, { instance: "refuse" }),
        call("get", { workflowId: "tiny" }, { instance: "refuse" }),
        call("listNew", {}, { instance: "refuse" }),
        get(),
      ],
    },
  },
  {
    name: "an approval that allows",
    input: {
      files: tiny(),
      steps: [
        open(),
        apply(0, RENAME, { instance: "allow" }),
        review(1, "tiny", { instance: "allow" }),
        publish(1, "tiny", { instance: "refuse" }),
        publish(1, "tiny", { instance: "allow" }),
        open("casey"),
        call("open", { workflowId: "tiny" }, { instance: "allow" }),
        call("discard", at(0), { instance: "allow" }),
      ],
    },
  },
  {
    name: "an approval never makes a draft",
    input: {
      files: tiny(),
      steps: [
        call("open", { workflowId: "tiny" }, { instance: "refuse" }),
        call("open", { workflowId: "tiny" }, { instance: "allow" }),
        call("create", { workflowId: "fresh", name: "Fresh" }, { instance: "refuse" }),
        call("create", { workflowId: "fresh", name: "Fresh" }, { instance: "allow" }),
        get(),
        call("listNew"),
      ],
    },
  },
  {
    name: "a draft replaced while the call waited",
    input: {
      files: tiny(),
      steps: [
        open(),
        apply(0, RENAME, {
          instance: "allow",
          on: { "write:1": { steps: [call("discard", at(0)), open()] } },
        }),
        get(),
      ],
    },
  },
  {
    name: "a dry run",
    input: {
      files: tiny(),
      steps: [
        open(),
        call("dryRun", at(0)),
        call("dryRun", at(0), { instance: "allow" }),
        call("dryRun", at(0), { instance: ["allow", "refuse"] }),
        call("dryRun", at(0), { instance: ["allow", "allow", "refuse"] }),
        call("dryRun", at(0), { between: [call("discard", at(0)), open()] }),
        call("dryRun", at(0), { instance: "allow", between: [call("discard", at(0)), open()] }),
        call("dryRun", at(0), { between: [apply(0, RENAME)] }),
        call("dryRun", at(1), { between: [call("discard", at(1))] }),
      ],
    },
  },
];

const casey = (params, rest) => call("create", params, rest);
const fresh = { workflowId: "fresh", name: "Fresh" };
const BOTH = "workflows: ['workflows/*.yaml', 'flows/*.yaml']\ntemplates: []\n";
const publishFresh = (revision = 0) => [review(revision, "fresh"), publish(revision, "fresh")];
const creating = [
  {
    name: "a blank workflow",
    input: {
      files: tiny({ "orrery.config.yaml": `${CONFIG}agents:\n  - { id: claude, command: claude }\n` }),
      steps: [
        casey(fresh),
        casey(fresh),
        casey(fresh, { as: "robin" }),
        casey({ workflowId: "tiny", name: "Again" }),
        call("listNew", {}, { as: "robin" }),
        get("casey", "fresh"),
        open("robin", "fresh"),
        apply(0, { op: "setWorkflow", name: "Fresher" }, {}, "fresh"),
        apply(1, { op: "tidy" }, { as: "robin" }, "fresh"),
        call("listNew"),
        call("discard", at(1, "fresh"), { as: "robin" }),
        call("discard", at(1, "fresh")),
        call("listNew"),
        get("casey", "fresh"),
        casey({ workflowId: "fresh", name: "Fresh again" }),
      ],
    },
  },
  {
    name: "published as version 1",
    input: {
      files: tiny(),
      steps: [casey(fresh), ...publishFresh(), call("listNew"), open("casey", "fresh"), casey(fresh)],
    },
  },
  {
    name: "a copy keeps comments and layout",
    input: {
      files: tiny({
        "workflows/.layout/tiny.json": JSON.stringify({
          v: 1,
          workflowId: "tiny",
          graphs: { "": { work: { x: 10, y: 20 } } },
        }),
      }),
      steps: [
        casey({ workflowId: "tiny-copy", name: "Tiny copy", from: { kind: "workflow", workflowId: "tiny" } }),
        review(0, "tiny-copy"),
        publish(0, "tiny-copy"),
        casey({ workflowId: "x", name: "X", from: { kind: "workflow", workflowId: "nope" } }),
      ],
    },
  },
  {
    name: "a file at its path",
    input: {
      files: tiny({ "workflows/stray.yaml": "not: a workflow\n" }),
      steps: [
        casey({ workflowId: "stray", name: "Stray" }),
        casey(fresh),
        { files: { "workflows/fresh.yaml": "# somebody else's\n" } },
        get("casey", "fresh"),
        call("listNew"),
        ...publishFresh(),
        { files: { "workflows/fresh.yaml": TINY.replace("id: tiny", "id: fresh") } },
        get("casey", "fresh"),
        call("listNew"),
        open("casey", "fresh"),
      ],
    },
  },
  ...["invalid", undefined].map((activation) => ({
    name: `removed again when activation ${activation ? "refuses it" : "fails"}`,
    input: {
      files: tiny({ "orrery.config.yaml": "workflows: ['flows/team/*.yaml']\ntemplates: []\n" }),
      host: activation ? { activation } : { on: { activate: { refuse: "activation failed" } } },
      steps: [
        casey(fresh),
        review(0, "fresh"),
        publish(0, "fresh", { instance: "refuse" }),
        publish(0, "fresh"),
        get("casey", "fresh"),
        call("listNew"),
      ],
    },
  })),
  {
    name: "somebody else's file stays when activation fails",
    input: {
      files: tiny(),
      host: { on: { activate: { files: { "workflows/fresh.yaml": "# theirs\n" }, refuse: "activation failed" } } },
      steps: [casey(fresh), ...publishFresh()],
    },
  },
  {
    name: "a folder that no pattern covers",
    input: {
      files: { "orrery.config.yaml": "workflows: ['first-run/workflow.yaml']\ntemplates: []\n" },
      steps: [
        casey(fresh),
        ...publishFresh(),
        call("listNew"),
        { files: { "orrery.config.yaml": "workflows: ['first-run/workflow.yaml', 'workflows/*.yaml']\n" } },
        get("casey", "fresh"),
        ...publishFresh(),
      ],
    },
  },
  {
    name: "something where the layout folder belongs",
    input: {
      files: tiny({ "workflows/.layout": "in the way\n" }),
      steps: [
        casey(fresh),
        ...publishFresh(),
        call("listNew"),
        get("casey", "fresh"),
        { files: { "workflows/.layout": null } },
        ...publishFresh(),
      ],
    },
  },
  {
    name: "folders that lead outside",
    input: {
      outside: { "new/keep.txt": "" },
      files: tiny({
        "orrery.config.yaml": "workflows: ['flows/*.yaml']\ntemplates: []\n",
        flows: { link: "<outside>" },
      }),
      steps: [
        casey(fresh),
        ...publishFresh(),
        { files: { flows: null, ".drafts": null } },
        { files: { ".drafts": { link: "<outside>" } } },
        casey(fresh),
        call("listNew"),
      ],
    },
  },
  {
    name: "a layout folder that leads outside",
    input: {
      outside: { "keep.txt": "" },
      files: tiny({ "workflows/.layout": { link: "<outside>" } }),
      steps: [casey(fresh), ...publishFresh(), call("listNew"), get(), open()],
    },
  },
  {
    name: "a role when no agent is configured, and the first agent when one is",
    input: {
      files: tiny(),
      steps: [
        casey({ workflowId: "solo", name: "Solo: a name, with #marks" }),
        { files: { "orrery.config.yaml": `${CONFIG}agents:\n  - { id: codex, command: codex }\n` } },
        casey({ workflowId: "duo", name: "yes" }),
      ],
    },
  },
];

const fromRun = { ...fresh, from: { kind: "run", runId: "run_1" } };
const recorded = `id: orrery-one-off-${"0".repeat(32)}\n${TINY.slice(TINY.indexOf("\n") + 1)}`;
const saving = [
  {
    name: "a run's graph (#2446)",
    input: {
      files: tiny(),
      steps: [
        casey(fromRun),
        casey(fromRun, { recorded, on: { "write:2": { refuse: "hidden since" } } }),
        casey(fromRun, { recorded, on: { recorded: { refuse: "no such run" } } }),
        casey(fromRun, { recorded: "nothing: here" }),
        call("listNew"),
        casey({ ...fromRun, workflowId: "tiny" }, { recorded }),
        casey(fromRun, { recorded }),
        ...publishFresh(),
        call("listNew"),
      ],
    },
  },
];

const text = (path) => readFileSync(new URL(path, repo), "utf8");
const starter = {
  kind: "starter",
  starterId: "ai-sdlc",
  text: text("workflows/ai-sdlc.yaml"),
  templates: [
    "sdlc/plan",
    "sdlc/design",
    "sdlc/build",
    "sdlc/test",
    "sdlc/review",
    "sdlc/deploy",
    "partials/work-item-context",
    "partials/upstream-context",
  ].map((id) => ({ id, text: text(`templates/${id}.md`) })),
};
const small = {
  kind: "starter",
  starterId: "small",
  text: `id: small
name: Small
version: "7"
start: start
nodes:
  start: { type: start }
  plan: { type: agent, agent: { role: planner }, template: small/plan }
  done: { type: end }
edges:
  - { from: start, to: plan }
  - { from: plan, to: done }
`,
  templates: [
    { id: "small/plan", text: "---\nid: small/plan\nname: Plan\n---\n{{> partials/context }}\nPlan it.\n" },
    { id: "partials/context", text: "---\nid: partials/context\n---\nSome context.\n" },
  ],
};
const WITH_TEMPLATES = "workflows: ['workflows/*.yaml']\ntemplates: ['templates/**/*.md']\n";
const satisfied = { context: { templates: false, agents: true } };
const make = (from, rest) => casey({ workflowId: "mine", name: "My own", from }, rest);
const publishMine = [review(0, "mine"), publish(0, "mine")];
const starters = [
  {
    name: "the first starter, with a template already there",
    input: {
      files: {
        "orrery.config.yaml": WITH_TEMPLATES,
        "templates/sdlc/plan.md": "---\nid: sdlc/plan\nname: My plan\n---\nMy own.\n",
      },
      host: { context: { templates: ["sdlc/plan"], agents: true } },
      steps: [make(starter), ...publishMine],
    },
  },
  {
    name: "templates are written with the workflow",
    input: {
      files: { "orrery.config.yaml": WITH_TEMPLATES },
      host: satisfied,
      steps: [make(small), get("casey", "mine"), call("listNew"), ...publishMine, open("casey", "mine")],
    },
  },
  {
    name: "a template appears after the review",
    input: {
      files: { "orrery.config.yaml": WITH_TEMPLATES },
      host: satisfied,
      steps: [
        make(small),
        review(0, "mine"),
        { files: { "templates/small/plan.md": "---\nid: small/plan\n---\nTheirs.\n" } },
        publish(0, "mine"),
        get("casey", "mine"),
        ...publishMine,
      ],
    },
  },
  {
    name: "a kept template changes after the review",
    input: {
      files: { "orrery.config.yaml": WITH_TEMPLATES, "templates/small/plan.md": "---\nid: small/plan\n---\nMine.\n" },
      host: satisfied,
      steps: [
        make(small),
        review(0, "mine"),
        { files: { "templates/small/plan.md": "---\nid: small/plan\n---\nMine, edited.\n" } },
        publish(0, "mine"),
      ],
    },
  },
  {
    name: "a template appears between the checks and the write",
    input: {
      files: { "orrery.config.yaml": WITH_TEMPLATES },
      host: satisfied,
      steps: [
        make(small),
        review(0, "mine"),
        ...[1, 2, 3].flatMap((n) => [
          publish(0, "mine", { on: { [`write:${n}`]: { files: { "templates/partials/context.md": "theirs\n" } } } }),
          { files: { "templates/partials/context.md": null } },
        ]),
        call("listNew"),
      ],
    },
  },
  {
    name: "a kept template through a link, and one that is a folder",
    input: {
      outside: { "plan.md": "---\nid: small/plan\n---\nOutside.\n" },
      files: { "orrery.config.yaml": WITH_TEMPLATES, "templates/small": { link: "<outside>" } },
      host: satisfied,
      steps: [
        make(small),
        review(0, "mine"),
        { files: { "templates/small": null, "templates/small/plan.md/x": "" } },
        get("casey", "mine"),
        review(0, "mine"),
      ],
    },
  },
  {
    name: "the templates go again when activation refuses the workflow",
    input: {
      files: { "orrery.config.yaml": WITH_TEMPLATES },
      host: { ...satisfied, activation: "invalid" },
      steps: [make(small), ...publishMine, get("casey", "mine")],
    },
  },
  {
    name: "no templates path covers them",
    input: {
      files: { "orrery.config.yaml": "workflows: ['workflows/*.yaml']\ntemplates: []\n" },
      host: satisfied,
      steps: [
        make(small),
        ...publishMine,
        { files: { "orrery.config.yaml": WITH_TEMPLATES } },
        get("casey", "mine"),
        ...publishMine,
      ],
    },
  },
  {
    name: "agents that nobody fills",
    input: {
      files: { "orrery.config.yaml": WITH_TEMPLATES },
      host: { context: { templates: false, agents: false } },
      steps: [make(small)],
    },
  },
  {
    name: "starters that are refused",
    input: {
      files: tiny({ "orrery.config.yaml": WITH_TEMPLATES }),
      host: satisfied,
      steps: [
        make({ ...small, templates: [{ id: "small/plan", text: "---\nid: small/other\n---\nbody\n" }] }),
        make({ ...small, templates: [{ id: "small/plan", text: "---\nid: [\n---\nbody\n" }] }),
        make({ ...small, templates: [small.templates[0], small.templates[0]] }),
        make({ ...small, text: "id: [" }),
        make({
          ...small,
          // Each is within its own bound in characters, but two bytes a character in UTF-8.
          templates: Array.from({ length: 30 }, (_, i) => ({ id: `big/t${i}`, text: { repeat: "é", times: 200_000 } })),
        }),
        call("listNew"),
        get("casey", "mine"),
        make({ ...small, text: "name: no id\n" }),
        call("listNew"),
        get("casey", "mine"),
      ],
    },
  },
];

const workflow = (id, extra = "") => `id: ${id}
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
const LAYOUT = JSON.stringify({ v: 1, workflowId: "old", graphs: { "": { done: { x: 1, y: 2 } } } });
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
const RUNTIME = workflow(
  "fan",
  `  each:
    type: parallel
    forEach: { items: "=vars.list", workflow: "=item.workflow" }
`,
);
const PROGRAM =
  "workflows: ['workflows/*.yaml']\ntemplates: []\n# The program.\nprogram: { workflow: keep, itemWorkflow: keep }\n";
const USED = PROGRAM.replace("workflow: keep,", "workflow: old,");
const old = (files = {}) => ({
  "orrery.config.yaml": PROGRAM,
  "workflows/old.yaml": OLD,
  "workflows/.layout/old.json": LAYOUT,
  "workflows/keep.yaml": workflow("keep"),
  ...files,
});
const seeDelete = call("deleteWorkflow", { workflowId: "old", validateOnly: true });
const doDelete = call("deleteWorkflow", {
  workflowId: "old",
  expectedSourceRevision: "<deleteWorkflow.sourceRevision>",
});
const seeRename = call("renameWorkflow", { workflowId: "old", newId: "fresh", validateOnly: true });
const doRename = call("renameWorkflow", {
  workflowId: "old",
  newId: "fresh",
  reviewToken: "<renameWorkflow.reviewToken>",
});
const both = (name, files, extra = {}, steps = []) => [
  { name: `delete: ${name}`, input: { files, ...extra, steps: [...steps, seeDelete, doDelete] } },
  { name: `rename: ${name}`, input: { files, ...extra, steps: [...steps, seeRename, doRename] } },
];
const moving = [
  ...both("nothing uses it", old()),
  ...both("a setting and steps use it", old({ "orrery.config.yaml": USED, "workflows/caller.yaml": CALLER })),
  ...both("a workflow that does not parse", old({ "workflows/broken.yaml": "id: [not a workflow\n" })),
  ...both("a step that chooses at run time", old({ "workflows/fan.yaml": RUNTIME })),
  ...both(
    "a step that chooses at run time and names it in a branch",
    old({
      "workflows/fan.yaml": RUNTIME.replace("    forEach", "    branches:\n      a: { workflow: old }\n    forEach"),
    }),
  ),
  ...both("a draft of it", old(), {}, [open("robin", "old")]),
  ...both(
    "it runs itself",
    old({ "workflows/old.yaml": workflow("old", "  me: { type: subworkflow, workflow: old }\n") }),
  ),
  ...both("two files have its id", old({ "workflows/twin.yaml": OLD })),
  ...both("activation refuses", old({ "orrery.config.yaml": USED, "workflows/caller.yaml": CALLER }), {
    host: { activation: "invalid" },
  }),
  ...both("activation refuses, unused", old(), { host: { activation: "invalid" } }),
  ...both("activation fails", old(), { host: { on: { activate: { refuse: "activation failed" } } } }),
  ...both("somebody writes there meanwhile", old(), {
    host: {
      on: {
        activate: {
          files: { "workflows/old.yaml": "# theirs\n", "workflows/fresh.yaml": "# theirs too\n" },
          refuse: "activation failed",
        },
      },
    },
  }),
  ...both(
    "no layout, and a file with another name",
    old({
      "workflows/.layout/old.json": null,
      "workflows/old.yaml": null,
      "workflows/custom.yaml": OLD,
    }),
  ),
  ...both(
    "patterns that name each file",
    old({
      "orrery.config.yaml":
        "workflows: ['workflows/old.yaml', 'workflows/keep.yaml']\ntemplates: []\nprogram: { workflow: keep, itemWorkflow: keep }\n",
    }),
  ),
  ...[
    ["the file", { "workflows/old.yaml": OLD.replace('version: "1"', 'version: "2"') }],
    ["its layout", { "workflows/.layout/old.json": LAYOUT.replace('"x":1', '"x":9') }],
    ["a caller", { "workflows/caller.yaml": CALLER.replace("name: caller", "name: Edited") }],
    ["the configuration", { "orrery.config.yaml": `${USED}# edited\n` }],
    ["a new caller", { "workflows/later.yaml": CALLER.replace("id: caller", "id: later") }],
  ].flatMap(([what, files]) => [
    {
      name: `delete: ${what} changed since the review`,
      input: { files: old(), steps: [seeDelete, { files }, doDelete] },
    },
    {
      name: `rename: ${what} changed since the review`,
      input: {
        files: old({ "orrery.config.yaml": USED, "workflows/caller.yaml": CALLER }),
        steps: [seeRename, { files }, doRename],
      },
    },
    {
      name: `rename: ${what} changes at the last check`,
      input: {
        files: old({ "orrery.config.yaml": USED, "workflows/caller.yaml": CALLER }),
        steps: [
          seeRename,
          ...[1, 2, 3].flatMap((n) => [
            { ...doRename, on: { [`write:${n}`]: { files } } },
            {
              files: {
                "workflows/later.yaml": null,
                ...old({ "orrery.config.yaml": USED, "workflows/caller.yaml": CALLER }),
              },
            },
          ]),
        ],
      },
    },
  ]),
  {
    name: "delete: an edit after the workflow was looked up",
    input: {
      files: old(),
      host: {
        activation: "invalid",
        on: { "config:2": { files: { "workflows/old.yaml": OLD.replace("name: old", "name: Edited") } } },
      },
      steps: [seeDelete, doDelete, { host: { on: {} } }, seeDelete, doDelete],
    },
  },
  {
    name: "one that is not there, and one never published",
    input: {
      files: old(),
      steps: [
        call("deleteWorkflow", { workflowId: "missing", validateOnly: true }),
        call("renameWorkflow", { workflowId: "missing", newId: "x", validateOnly: true }),
        casey(fresh),
        call("deleteWorkflow", { workflowId: "fresh", validateOnly: true }),
        call("renameWorkflow", { workflowId: "fresh", newId: "x", validateOnly: true }),
        seeRename,
        doRename,
      ],
    },
  },
  {
    name: "rename: the new id is taken, or the same",
    input: {
      files: old({ "workflows/other.yaml": workflow("another") }),
      steps: [
        call("renameWorkflow", { workflowId: "old", newId: "keep", validateOnly: true }),
        call("renameWorkflow", { workflowId: "old", newId: "old", validateOnly: true }),
        call("renameWorkflow", { workflowId: "old", newId: "other", validateOnly: true }),
        call("renameWorkflow", { workflowId: "old", newId: "fresh", reviewToken: "not-it" }),
      ],
    },
  },
  {
    name: "rename: then it is found by its new name",
    input: {
      files: old({ "orrery.config.yaml": USED, "workflows/caller.yaml": CALLER }),
      steps: [seeRename, doRename, get("casey", "fresh"), get("casey", "old"), open("casey", "caller")],
    },
  },
  {
    name: "who is asked before a delete and a rename",
    input: {
      files: old(),
      steps: [
        ...["read", "write:1", "write:2", "write:3"].flatMap((when) =>
          [seeDelete, doDelete, seeRename, doRename].map((step) => ({
            ...step,
            on: { [when]: { refuse: `no ${when}` } },
          })),
        ),
        seeDelete,
        { ...doDelete, on: { "write:2": { refuse: "no longer" } } },
        seeRename,
        { ...doRename, on: { "write:2": { refuse: "no longer" } } },
        { ...doRename, on: { "write:3": { refuse: "no longer" } } },
      ],
    },
  },
  {
    name: "the old name in a setting that an alias shares",
    input: {
      files: old({
        "orrery.config.yaml":
          "workflows: ['workflows/*.yaml']\ntemplates: []\nprogram: { workflow: &w old, itemWorkflow: *w }\n",
      }),
      steps: [seeRename, doRename, seeDelete],
    },
  },
  ...[".drafts", ".layout"].map((folder) => ({
    name: `a workflow whose ${folder} is a link`,
    input: {
      outside: {
        "tiny.json": JSON.stringify({ v: 1, workflowId: "tiny", graphs: { "": { start: { x: 1, y: 2 } } } }),
      },
      files: old({ ...tiny(), "flows/deep.yaml": TINY.replace("id: tiny", "id: deep"), "orrery.config.yaml": BOTH }),
      steps: [
        open("casey"),
        apply(0, [RENAME]),
        casey(fresh),
        call("apply", { ...at(0, "fresh"), ops: [{ op: "place", graph: [], id: "start", x: 3, y: 4 }] }),
        { files: { [`workflows/${folder}`]: null } },
        { files: { [`workflows/${folder}`]: { link: "<outside>" } } },
        get("casey"),
        call("get", { workflowId: "tiny" }, { on: { read: { refuse: "not a reader" } } }),
        open("casey"),
        apply(1, [RENAME]),
        call("undo", at(1)),
        call("redo", at(1)),
        review(1),
        publish(1),
        call("discard", at(1)),
        get("casey", "fresh"),
        ...publishFresh(1),
        call("listNew"),
        seeDelete,
        doDelete,
        seeRename,
        doRename,
        // A folder of another workflow is not in the way.
        open("casey", "deep"),
        { files: { [`workflows/${folder}`]: null } },
        { files: { [`workflows/${folder}`]: { link: "nowhere" } } },
        get("casey"),
        open("casey"),
        { files: { [`workflows/${folder}`]: null } },
        get("casey"),
      ],
    },
  })),
];

export default {
  scripts: {
    run: play,
    cases: [...editing, ...capabilities, ...publishing, ...approval, ...creating, ...saving, ...starters, ...moving],
  },
};
