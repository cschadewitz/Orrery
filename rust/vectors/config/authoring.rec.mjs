// What the app's prompt template editor asks of a daemon, over the engine's real generations: the cases of
// packages/daemon/test/template-authoring-integration.test.ts that go through the app's adapter, or that ask
// what a run comes from, and more. The app's real classes are played here; activations.rec.mjs says how.
// templates.rec.mjs has the service by itself, with every refusal.
import { readFile } from "node:fs/promises";
import { TemplateAdapter } from "../../../packages/app/renderer/src/template-authoring/adapter.js";
import { TemplateAuthoringController } from "../../../packages/app/renderer/src/template-authoring/controller.js";
import { CONFIG, play } from "./activations.mjs";
import { held, same, scripts } from "./app-editors.mjs";

const shipped = (path) => readFile(new URL(`../../../templates/${path}`, import.meta.url), "utf8");
const REVIEW = await shipped("sdlc/review.md");
const FLOW = `# Workflow comment
id: review-work
name: Review work
version: '1'
start: start
nodes:
  start: {type: start}
  review: {type: agent, agent: {role: reviewer}, template: sdlc/review}
  end: {type: end}
edges:
  - {from: start, to: review}
  - {from: review, to: end}
`;
const DECISION = FLOW.replace(
  "{type: agent, agent: {role: reviewer}, template: sdlc/review}",
  "{type: decision, source: {kind: agent, agent: {role: reviewer}, template: sdlc/review}, options: [ship]}",
);
const SETTINGS = `# Config comment
agents: [{id: worker, command: synthetic, roles: [reviewer], env: {API_TOKEN: configured-secret-canary}}]
roles: {reviewer: worker}
`;
const FILES = {
  [CONFIG]: SETTINGS,
  "templates/review.md": REVIEW,
  "templates/partials/work-item-context.md": await shipped("partials/work-item-context.md"),
  "workflows/review.yaml": FLOW,
};
const FIXTURES = {
  values: { workItem: { title: "Synthetic request", acceptanceCriteria: [] } },
  artifacts: {
    spec: "Synthetic spec",
    implementation: "Synthetic implementation",
    "test-report": "Synthetic test report",
  },
};

/** The key of the template with that id, in the catalog the editor has. */
const key = ({ adapter }, id) => adapter.current.assets.find((asset) => asset.id === id).key;

/** Edits a template, reviews it and saves it. */
async function save(f, id, text) {
  f.controller.edit(key(f, id), text);
  await f.controller.validate();
  await f.controller.publish();
  same(f.controller.getSnapshot().edits, [], `the drafts after ${id} was saved`);
}

/** Has the saved templates be active, and reads the catalog of what is active then. */
async function apply({ adapter }, outcome = "applied") {
  same((await adapter.reviewPublication()).outcome, "validated", "the review of an apply");
  same((await adapter.applyPublication()).outcome, outcome, "the apply");
  await adapter.read();
}

/** Has the step of the workflow use the template, as the workflow editor does. */
async function assign({ ask, target, adapter }, templateId, version) {
  const { result: catalog } = await ask("templates.get");
  const [assignment] = catalog.assignments;
  const command = {
    target: { workspaceId: target.workspaceId, instanceId: target.instanceId },
    expectedCatalogRevision: catalog.catalogRevision,
    expectedConfigGeneration: catalog.generation,
    key: assignment.key,
    expectedSourceRevision: assignment.revision,
    templateId,
    version,
  };
  const { result: reviewed } = await ask("templates.assign", { ...command, validateOnly: true });
  same(reviewed.written, false, "whether a review writes");
  const { ok } = await ask("templates.assign", { ...command, candidateRevision: reviewed.candidateRevision });
  same(ok, true, "whether it was assigned");
  await adapter.read();
}

const refused = async (promise) => {
  try {
    await promise;
  } catch (error) {
    return error.message;
  }
  throw new Error("it was not refused");
};

const STORIES = [
  {
    name: "edits shipped review, derives a strict pack, previews fixtures, saves then explicitly Applies and assigns",
    async story(f) {
      const { controller } = f;
      const review = key(f, "sdlc/review");
      await save(f, "sdlc/review", `${REVIEW}\nReview {{workItem.title}}.\n`);
      await controller.createVariant(review, "strict");
      const [variant] = controller.getSnapshot().edits;
      controller.edit(variant.key, `${variant.text}\nStrict instruction.\n`);
      await controller.preview("sdlc/review", "strict", FIXTURES);
      same(controller.getSnapshot().preview.resolvedId, "strict/sdlc/review", "the preview");
      await controller.preview("sdlc/review", "missing", FIXTURES);
      same(controller.getSnapshot().preview.fallback, true, "the preview of a pack without it");
      await controller.validate();
      await controller.publish();
      same(controller.getSnapshot().blocked, undefined, "what blocks the editor");
      // Nothing is active before it is applied.
      f.provenance("review-work");
      await apply(f);
      await assign(f, "strict/sdlc/review", "2");
      await apply(f);
      const { template } = f.provenance("review-work").selections[0];
      same([template.value, template.partials.length], ["strict/sdlc/review", 1], "what a run comes from");
      same(JSON.stringify(f.told).includes("configured-secret-canary"), false, "whether a secret is told");
    },
  },
  {
    name: "app adapter rejects target movement and retains unacknowledged source",
    async story(f) {
      f.controller.edit(key(f, "sdlc/review"), `${REVIEW}\nDraft\n`);
      await f.controller.validate();
      f.move();
      await f.controller.publish();
      const { blocked, edits } = f.controller.getSnapshot();
      same([blocked.includes("lost"), edits.length], [true, 1], "the editor");
    },
  },
  {
    name: "does not discard a draft on a false source Save acknowledgement",
    async story(f) {
      const { transport, controller, adapter } = f;
      const call = transport.call;
      transport.call = async (method, params) =>
        method === "templates.save"
          ? {
              ok: true,
              result: { status: "saved", candidateRevision: params.candidateRevision, snapshot: adapter.current },
            }
          : call(method, params);
      controller.edit(key(f, "sdlc/review"), `${REVIEW}\nRetained after false receipt\n`);
      await controller.validate();
      await controller.publish();
      const { blocked, edits } = controller.getSnapshot();
      same([blocked.includes("lost"), edits.length], [true, 1], "the editor");
    },
  },
  {
    // The TypeScript's test makes both answers up. Here the daemon gives them, about two states of a file.
    name: "keeps the newest catalog when read responses arrive out of order",
    async story({ transport, adapter, byHand }) {
      const { call } = transport;
      const [wait, release] = held((answer) => answer);
      let first = true;
      transport.call = async (method, params) => {
        const late = first;
        first = false;
        const answer = await call(method, params);
        return late ? wait(answer) : answer;
      };
      const older = refused(adapter.read());
      await new Promise((resolve) => setTimeout(resolve, 200));
      await byHand({ "templates/review.md": `${REVIEW}\nNewer.\n` });
      await adapter.read();
      const newest = adapter.current.catalogRevision;
      release();
      same(await older, "A newer catalog read superseded this response.", "the older read");
      same(adapter.current.catalogRevision, newest, "the catalog");
    },
  },
  {
    // The TypeScript's test keeps the workflow's version, so its publish answers `invalid`, and what it then
    // looks at is the workflow from before. Both are here: the refusal, and the decision once it is active.
    name: "captures decision-agent instruction digests without substituting an agent role",
    async story(f) {
      await f.byHand({ "workflows/review.yaml": DECISION });
      await f.adapter.read();
      const reason = await refused(f.adapter.reviewPublication());
      same(reason.includes("bump its version"), true, "why it is refused");
      same(f.provenance("review-work").workflow.version, "1", "the active version");
      await f.byHand({ "workflows/review.yaml": DECISION.replace("version: '1'", "version: '2'") });
      await f.adapter.read();
      await apply(f);
      const { workflow, selections } = f.provenance("review-work");
      const [{ role, agent, template }] = selections;
      same(workflow.version, "2", "the active version");
      same([role, agent.value, template.value], ["reviewer", "worker", "sdlc/review"], "what a run comes from");
    },
  },

  // What the TypeScript's test does not have.
  {
    name: "a template of one's own is made, saved, applied, given another name, and deleted",
    async story(f) {
      const { controller, adapter } = f;
      same((await controller.createTemplate("review", "Taken")).ok, false, "a file that is there");
      const made = await controller.createTemplate("security", "Security review");
      same(made.ok, true, "whether it was made");
      controller.edit(made.key, `${controller.exportSource(made.key)}Check {{ workItem.title }}.\n`);
      await controller.validate();
      await controller.publish();
      await apply(f);
      await assign(f, "security", "2");
      await apply(f);
      await f.adapter.history(key(f, "security"));
      // A rename applies what it wrote by itself.
      const security = key(f, "security");
      const { review, handle } = await adapter.reviewRename(security, "safety");
      same(review.renamed, false, "whether a review renames");
      same((await adapter.renameReviewed(handle, security, "safety")).apply.outcome, "applied", "the rename");
      f.provenance("review-work");
      // One that is used is not deleted, and one that is not is.
      const used = await adapter.reviewDelete(key(f, "safety"));
      same(await refused(adapter.deleteReviewed(used.handle, key(f, "safety"))).then(Boolean), true, "a refusal");
      const unused = await adapter.reviewDelete(key(f, "sdlc/review"));
      await adapter.deleteReviewed(unused.handle, key(f, "sdlc/review"));
      await apply(f);
      f.provenance("review-work");
    },
  },
  {
    name: "a file that is changed by hand after its review, and after it was saved",
    async story(f) {
      const { controller, adapter, byHand } = f;
      controller.edit(key(f, "sdlc/review"), `${REVIEW}\nMine.\n`);
      await controller.validate();
      await byHand({ "templates/review.md": `${REVIEW}\nTheirs.\n` });
      await controller.publish();
      same(controller.getSnapshot().blocked.includes("conflicted"), true, "what blocks the editor");
      controller.reconcile(await adapter.read(), true);
      await controller.validate();
      await controller.publish();
      same(controller.getSnapshot().edits, [], "the drafts");
      await adapter.reviewPublication();
      await byHand({ "templates/review.md": `${REVIEW}\nTheirs again.\n` });
      same(await refused(adapter.applyPublication()).then(Boolean), true, "whether the apply is refused");
      f.provenance("review-work");
    },
  },
  {
    name: "the configuration is changed between a save and its apply, and needs a restart after",
    async story(f) {
      const { adapter, byHand } = f;
      await save(f, "sdlc/review", `${REVIEW}\nMine.\n`);
      await byHand({ [CONFIG]: `${SETTINGS}program: {}\n` });
      same(await refused(adapter.reviewPublication()).then(Boolean), true, "whether it is refused");
      await adapter.read();
      await apply(f);
      await byHand({ [CONFIG]: `${SETTINGS}storeDir: another\n` });
      await adapter.read();
      same(await refused(adapter.reviewPublication()).then(Boolean), true, "whether it is refused");
    },
  },
  {
    name: "drafts that are not valid, and previews of them",
    async story(f) {
      const { controller } = f;
      const review = key(f, "sdlc/review");
      for (const text of [
        "no front matter",
        "---\nid: other\n---\nBody\n",
        "---\nid: sdlc/review\nname: [\n---\nBody\n",
        "---\nid: sdlc/review\n---\n{{#each items as item}}",
        "---\nid: sdlc/review\n---\n{{> nowhere}} {{ workItem.title }} 👋\n",
      ]) {
        controller.edit(review, text);
        await controller.validate();
        await controller.preview("sdlc/review", undefined, FIXTURES);
        await controller.publish();
      }
    },
  },
];

/** The editor over a daemon, for a story. */
async function tell(daemon, { story }) {
  daemon.methods = [
    ...["get", "history", "validate", "preview", "variant", "create", "save", "delete", "rename", "publish"].map(
      (name) => `templates.${name}`,
    ),
  ];
  const { ask, target, bridge } = daemon;
  const transport = { call: ask };
  const adapter = new TemplateAdapter(target, bridge, {
    call: (method, params) => transport.call(method, params),
  });
  const controller = new TemplateAuthoringController(await adapter.read(), adapter);
  await story({ ...daemon, transport, adapter, controller });
}

const given = { files: FILES, started: true, numbered: true };

export default {
  stories: {
    run: play,
    cases: () =>
      scripts(
        STORIES.map((story) => ({ given, ...story })),
        tell,
      ),
  },
};
