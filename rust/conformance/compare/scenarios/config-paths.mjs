/** Paths of a change that leave the document, what a save does beside the file, and folders that are links. */
import { chmodSync, mkdirSync, readdirSync, readFileSync, rmSync, statSync, symlinkSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { everyFeature } from "../features.mjs";
import { HELLO, credentialsOf } from "./wire-auth.mjs";
import { prepare as templates } from "./templates.mjs";

export const about =
  "paths that leave a document, a judge's odd limits, permissions of saved files, linked draft folders";
export const env = everyFeature;
export const prepare = templates;

export async function run(daemon) {
  const { call, must, record, workspace } = daemon;
  const { issue } = credentialsOf(daemon, env);
  const owner = await issue("owner", { preset: "owner" });
  // This one may write the configuration, and may not grant.
  const editor = await issue("editor", {
    permissions: ["config.read", "config.write"],
    scope: { workflows: "*", runs: "all" },
  });
  const as = ({ token }, method, params, more) => call(method, params, { as: token, ...more });
  await as(owner, "hello", HELLO);
  const file = join(workspace, "orrery.config.yaml");
  const sidecar = join(workspace, "orrery.permissions.json");
  const own = readFileSync(file, "utf8");
  const read = async () => (await as(owner, "config.get", {}, { quiet: true })).result;
  const beside = () => readdirSync(workspace).filter((name) => /^orrery\..*\.(tmp|lock)$/.test(name));

  const set = async (who, document, change) => {
    const expectedRevision = (await read())[document].revision;
    return as(who, "config.set", { document, expectedRevision, ...change });
  };
  for (const [name, document, text] of [
    ["the file", "config", own],
    ["a blank file", "config", "\n"],
    ["no file", "config", undefined],
    ["the permissions", "permissions", undefined],
    ["the permissions there are", "permissions", '{"version":1,"agents":{"scripted":{"rules":[]}}}'],
  ]) {
    const at = document === "config" ? file : sidecar;
    if (text === undefined) rmSync(at, { force: true });
    else writeFileSync(at, text);
    record(name, null);
    for (const patch of [
      [{ path: "__proto__.injected", value: 1 }],
      [{ path: "__proto__.injected" }],
      [{ path: "agents.__proto__.injected", value: 1 }],
      [{ path: "agents.constructor.prototype.injected", value: 1 }],
      [{ path: "__proto__.permissions", value: { rules: [{ match: { kind: "execute" }, decision: "allow" }] } }],
      [{ path: "made[4000000000]", value: 1 }],
      [{ path: "made[1]", value: 1 }],
      [{ path: "made[0][7]", value: 1 }],
      [{ path: "agents[90].id", value: "far" }],
      [{ path: "agents[90].id" }],
      [
        { path: "made[0]", value: 1 },
        { path: "made.length", value: 4_000_000_000 },
      ],
      [
        { path: "made[0].id", value: "a" },
        { path: "made[1].id", value: "b" },
        { path: "made[0].id", value: "c" },
      ],
    ])
      await set(editor, document, { patch, validateOnly: true });
    if (document === "config")
      for (const path of [
        ["hosts", 4_000_000_000],
        ["hosts", 0, "roles", 2],
        ["hosts", 0],
      ])
        await set(editor, document, { edits: [{ kind: "set", path, value: "a" }], validateOnly: true });
    record("nothing is beside the documents", beside());
  }
  writeFileSync(file, own);
  rmSync(sidecar);
  record("nobody has a rule", (await read()).effective);

  // A limit that JSON writes as null is another one than the default.
  const limited = (limit) =>
    `${own}\nreview:\n  plainRules:\n    enabled: true\n    judge: { provider: { kind: acp }, limits: { maxCallsPerDay: ${limit} } }\n`;
  for (const limit of [".inf", "-.inf", ".nan"]) {
    writeFileSync(file, limited(limit));
    await set(editor, "config", { text: limited("null") });
    await set(editor, "config", { text: `${limited(limit)}# the same\n` });
    await set(owner, "config", { text: limited("null") });
  }
  writeFileSync(file, own);

  // The permissions that a file has are its owner's choice.
  if (process.platform !== "win32")
    for (const mode of [0o600, 0o664]) {
      writeFileSync(sidecar, '{"version":1,"agents":{}}');
      for (const at of [file, sidecar]) chmodSync(at, mode);
      await set(editor, "config", { text: `${own}# saved with ${mode.toString(8)}\n` });
      await set(editor, "permissions", { text: '{"version":1,"agents":{"scripted":{"rules":[]}}}' });
      const criterion = "Reading the docs.";
      await as(owner, "permissions.saveJudgedRule", { agentId: "scripted", match: { kind: "read" }, criterion });
      record("their permissions", { modes: [file, sidecar].map((at) => (statSync(at).mode & 0o777).toString(8)), beside: beside() }); // prettier-ignore
    }

  // Folders beside a workflow that lead elsewhere.
  const workflowId = "greet";
  for (const name of [".drafts", ".layout"]) {
    const elsewhere = join(workspace, `elsewhere${name}`);
    const at = join(workspace, name);
    mkdirSync(elsewhere);
    const graphs = { "": { hello: { x: 1, y: 2 } } };
    writeFileSync(join(elsewhere, `${workflowId}.json`), JSON.stringify({ v: 1, workflowId, graphs }));
    rmSync(at, { recursive: true, force: true });
    symlinkSync(elsewhere, at, "junction");
    const asOwner = (method, params) => as(owner, `workflowDrafts.${method}`, { workflowId, ...params });
    await asOwner("get");
    await asOwner("open");
    await asOwner("apply", { expectedRevision: 0, ops: [{ op: "setWorkflow", name: "Moved" }] });
    await asOwner("deleteWorkflow", { validateOnly: true });
    await asOwner("renameWorkflow", { newId: "greeted", validateOnly: true });
    record("what is elsewhere", readdirSync(elsewhere));
    rmSync(at);
    const { revision } = (await asOwner("open")).result ?? {};
    await asOwner("get");
    await asOwner("discard", { expectedRevision: revision ?? 0 });
  }

  // A long run of what a token begins with is read once.
  const catalog = await must("templates.get", {}, { as: owner.token });
  const asset = catalog.assets.find(({ id }) => id === "unused");
  const fence = {
    target: catalog.target,
    expectedCatalogRevision: catalog.catalogRevision,
    expectedConfigGeneration: catalog.generation,
  };
  const body = "eyJ".repeat(80_000);
  const text = "---\nid: unused\n---\n{{ body }} sk-abcdefghijklmnop0123 eyJhbGci.eyJzdWIi.c2ln.\n";
  const started = performance.now();
  const shown = await as(
    owner,
    "templates.preview",
    {
      candidate: { ...fence, key: asset.key, expectedSourceRevision: asset.revision, draftSequence: 1, text },
      ...fence,
      id: "unused",
      fixtures: { values: { body }, artifacts: {} },
    },
    { quiet: true },
  );
  record("the preview", {
    error: shown.error,
    text: shown.result?.text.replace(body, "<body>"),
    soon: performance.now() - started < 5_000,
  });
}
