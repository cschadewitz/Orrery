/**
 * What a person edits, across the switch from one daemon to the other: drafts with their undo history and
 * pins, a review that nobody published, templates and their history, configuration that is saved and not
 * applied, judged rules. Every second daemon is the one under comparison, and each goes on with what the one
 * before it left. Two are killed while a publication waits for the lock of its draft, so the lock of the
 * configuration stays behind with a dead owner, and the successor has to take it. It does that on Linux only:
 * elsewhere nothing proves the owner dead, and a person clears the lock (docs/storage/file-locks.md).
 */
import { existsSync, readFileSync, readdirSync, rmSync } from "node:fs";
import { join } from "node:path";
import { withFileLock } from "../../../../packages/store/dist/index.js";
import { prepare as authored } from "./templates.mjs";

export const about = "drafts, templates and configuration that go from one daemon to the other and back";
export const prepare = authored;

const TURNS = [
  { by: "node", end: "SIGTERM" },
  { by: undefined, end: "SIGKILL" },
  { by: "node", end: "SIGKILL" },
  { by: undefined, end: "SIGTERM" },
  { by: "node", end: "SIGTERM" },
];

/** The files a person looks after, and which locks are still there. */
function kept(workspace) {
  const files = readdirSync(workspace, { recursive: true, withFileTypes: true })
    .map((entry) => ({ entry, name: join(entry.parentPath, entry.name).slice(workspace.length + 1) }))
    .filter(({ name }) => !/^\.orrery\/|node_modules/.test(name));
  const own = /^(greet|second|third).*\.yaml$|^templates\/|\.drafts\/|\.layout\/|^orrery\.(config|permissions)/;
  return {
    files: files
      .filter(({ entry, name }) => entry.isFile() && own.test(name) && !name.includes(".lock/"))
      .map(({ name }) => [name, readFileSync(join(workspace, name), "utf8").split("\n")])
      .sort(([a], [b]) => (a < b ? -1 : 1)),
    locks: files
      .filter(({ entry, name }) => entry.isDirectory() && name.endsWith(".lock"))
      .map(({ name }) => name)
      .sort(),
  };
}

/** One daemon's turn. `left` is what a client still holds from the turn before. */
async function turn(daemon, number, left) {
  const { call, must, workspace, record } = daemon;
  const workflowId = left.workflowId ?? "greet";
  await call("hello", { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" });

  // What the one before left, as this one sees it.
  await call("config.get", { flatSchema: false });
  await call("workflows.get", { id: workflowId });
  await call("workflowDrafts.get", { workflowId });
  await call("workflowDrafts.listNew", {});
  let revision = (await must("workflowDrafts.open", { workflowId })).revision;
  const step = async (method, params = {}) => {
    const answer = await call(method, { workflowId, expectedRevision: revision, ...params });
    if (answer.ok && typeof answer.result.revision === "number") revision = answer.result.revision;
    return answer;
  };

  // A review of the daemon before, for the draft as it still is; or that draft's history, back and forth.
  if (number === 2 || number === 3) {
    await step("workflowDrafts.publish", { reviewToken: left.reviewToken });
    revision = (await must("workflowDrafts.open", { workflowId })).revision;
  }
  for (const method of ["undo", "undo", "redo", "undo", "redo", "redo"]) await step(`workflowDrafts.${method}`);

  const id = `turn-${number}`;
  for (const op of [
    { op: "insertNode", graph: [], id, node: { type: "set", vars: { turn: `“${number}” – é` } }, edge: 0 },
    { op: "place", graph: [], id, x: number * 100.5, y: -number },
    { op: "updateNode", graph: [], id: "check", set: { question: `Good for ${number}?` } },
  ])
    await step("workflowDrafts.apply", { ops: [op] });
  await step("workflowDrafts.undo");

  // Every daemon publishes, and leaves a draft of which it published nothing.
  const review = await step("workflowDrafts.review");
  await step("workflowDrafts.publish", { reviewToken: review.result?.reviewToken ?? "none" });
  revision = (await must("workflowDrafts.open", { workflowId })).revision;
  await step("workflowDrafts.apply", { ops: [{ op: "setWorkflow", description: `Left by ${number}.` }] });
  await step("workflowDrafts.apply", { ops: [{ op: "place", graph: [], id: "done", x: number, y: number }] });

  // Templates: the review of a rename by the one before, then a change, a publication and what it says of both.
  let catalog;
  const fence = async () => {
    catalog = await must("templates.get", {});
    return {
      target: catalog.target,
      expectedCatalogRevision: catalog.catalogRevision,
      expectedConfigGeneration: catalog.generation,
    };
  };
  const source = (name) => {
    const asset = catalog.assets.find((one) => one.id === name);
    return { key: asset?.key ?? "none", expectedSourceRevision: asset?.revision ?? "0".repeat(64) };
  };
  if (left.renaming) await call("templates.rename", left.renaming);
  let now = await fence();
  const tone = catalog.assets.find(({ id: name }) => name.startsWith("tone"))?.id ?? "tone";
  const text = `---\nid: ${tone}\nname: Tone\nversion: "${number + 2}"\n---\nBe plain, says ${number}.\n`;
  const candidate = { ...now, ...source(tone), draftSequence: number, text };
  const checked = await call("templates.validate", candidate);
  await call("templates.save", { candidate, candidateRevision: checked.result?.candidateRevision ?? "none" });
  now = await fence();
  await call("templates.publish", { ...now, expectedConfigRevision: catalog.configRevision });
  now = await fence();
  await call("templates.history", { target: catalog.target, key: source(tone).key });
  const naming = { ...now, ...source(tone), newId: `tone-${number}` };
  const renaming = {
    ...naming,
    reviewToken: (await must("templates.rename", { ...naming, validateOnly: true })).reviewToken,
  };

  // Configuration: apply what the one before saved, and leave a change of one's own.
  const { config, generation } = await must("config.get", { flatSchema: false });
  await call("config.apply", {
    expectedRevision: config.revision,
    expectedGeneration: generation.activeGeneration,
  });
  await call("config.set", {
    document: "config",
    expectedRevision: config.revision,
    patch: [{ path: "planning.planName", value: `The plan of ${number}: with a colon` }],
  });
  const rule = { agentId: "scripted", match: { kind: "read", pathPrefix: "docs/" }, criterion: "Only public pages." };
  await call("permissions.saveJudgedRule", rule);
  await call("permissions.saveJudgedRule", { ...rule, criterion: `Only what ${number} may see.` });

  const reviewed = await step("workflowDrafts.review");
  record(`what turn ${number} leaves`, kept(workspace));
  return { workflowId, reviewToken: reviewed.result?.reviewToken, renaming, revision };
}

/**
 * End the daemon while it publishes. The lock of the draft is taken here, so the daemon has the configuration's
 * and waits for this one; nothing of the publication is on disk yet.
 */
async function cutOff(daemon, { workflowId, reviewToken, revision: expectedRevision }) {
  const { workspace, record } = daemon;
  const taken = join(workspace, "orrery.config.yaml.lock");
  await withFileLock(join(workspace, ".drafts", `${workflowId}.lock`), async () => {
    const asked = daemon.call("workflowDrafts.publish", { workflowId, expectedRevision, reviewToken }, { quiet: true });
    for (let left = 100; !existsSync(taken); left--) {
      if (left === 0) throw new Error("the publication did not take the lock of the configuration");
      await new Promise((resolve) => setTimeout(resolve, 50));
    }
    await new Promise((resolve) => setTimeout(resolve, 300));
    await daemon.stop("SIGKILL");
    record("the answer to a publication that was cut off", { hungUp: "hungUp" in (await asked) });
  });
  record("what a killed daemon leaves", kept(workspace));
  if (process.platform !== "linux") rmSync(taken, { recursive: true });
}

export async function session({ start }) {
  let left = {};
  for (const [at, { by, end }] of TURNS.entries()) {
    const daemon = await start({ by });
    left = await turn(daemon, at + 1, left);
    if (end === "SIGKILL") await cutOff(daemon, left);
    else await daemon.stop();
  }
}
