/** Who may read the configuration, change it and put it into force, and that what is private in it stays there. */
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { everyFeature } from "../features.mjs";
import { HELLO, auditOf, credentialsOf, editCredential, withWorkflows } from "./wire-auth.mjs";

export const about = "config.get, set and apply by right, kept secrets and comments, who is told, authority taken back";
export const env = everyFeature;

/** A value somebody wrote straight into the file. */
const INLINE = "made-up-inline-value-9";

export function prepare(workspace) {
  withWorkflows(workspace);
  const file = join(workspace, "orrery.config.yaml");
  const text = readFileSync(file, "utf8").replace(
    /^( +)env: \{\}$/m,
    `$1env: # Keep this comment.\n$1  API_TOKEN: ${INLINE}`,
  );
  if (!text.includes(INLINE)) throw new Error("the configuration has no agent with an empty env");
  writeFileSync(file, text);
}

export async function session({ start, workspace }) {
  let daemon = await start();
  const { record } = daemon;
  const { issue, revoke } = credentialsOf(daemon, env);
  const audit = auditOf(daemon);
  const file = join(workspace, "orrery.config.yaml");
  const sidecar = join(workspace, "orrery.permissions.json");
  const people = {};
  const all = { workflows: "*", runs: "all" };
  for (const [name, options] of [
    ["owner", { preset: "owner" }],
    ["editor", { permissions: ["config.read", "config.write"], scope: all }],
    ["writer", { permissions: ["config.write"], scope: all }],
    ["reader", { permissions: ["config.read"], scope: all }],
    ["operator", { preset: "operator" }],
    ["viewer", { preset: "viewer" }],
    ["client", { preset: "client" }],
  ])
    people[name] = await issue(name, options);
  const as = (name, method, params = {}, more = {}) => daemon.call(method, params, { as: people[name].token, ...more });
  const read = async () => (await as("owner", "config.get", {}, { quiet: true })).result;
  const written = async (step) =>
    record(`the files ${step}`, {
      config: readFileSync(file, "utf8").split("\n"),
      inForce: (await read()).generation,
    });

  const sockets = {};
  for (const name of ["owner", "reader", "writer", "viewer"]) {
    const headers = { authorization: `Bearer ${people[name].token}` };
    sockets[name] = await daemon.socket(`${name} opens a socket`, { headers });
    await sockets[name].request("told", "subscribe", {});
    sockets[name].drain(`${name} wants to know`);
  }
  const told = async (step) => {
    for (const [name, socket] of Object.entries(sockets)) {
      await socket.request("done", "hello", HELLO);
      const of = socket.messages
        .splice(0)
        .filter(({ method }) => /^(config|workflows|agent|agents)\./.test(method ?? ""));
      const counts = {};
      for (const message of of) counts[JSON.stringify(message)] = (counts[JSON.stringify(message)] ?? 0) + 1;
      record(`${step}: what ${name} was told`, counts);
    }
  };

  // Every form of a change is refused before it is looked at; the reads say nothing without their right.
  const now = await read();
  const expectedRevision = now.config.revision;
  const expectedGeneration = now.generation.activeGeneration;
  const text = readFileSync(file, "utf8");
  for (const name of Object.keys(people)) {
    const { result } = await as(name, "hello", HELLO, { quiet: true });
    record(
      `what ${name} may do with the configuration`,
      result.methods.filter((method) => method.startsWith("config.")),
    );
    for (const params of [{}, { flatSchema: true }, { x: 1 }]) {
      const { result: got, error } = await as(name, "config.get", params, { quiet: true });
      record(`${name}: config.get ${JSON.stringify(params)}`, error ?? got);
    }
    for (const [method, params] of [
      ["config.set", { document: "config", expectedRevision, patch: [], validateOnly: true }],
      ["config.set", { document: "config", expectedRevision, text, validateOnly: true }],
      ["config.set", { document: "config", expectedRevision, edits: [], validateOnly: true }],
      ["config.set", { document: "permissions", expectedRevision: "none", patch: [], validateOnly: true }],
      ["config.set", { malformed: "private-diagnostics-canary" }],
      ["config.apply", { expectedRevision, expectedGeneration, validateOnly: true }],
      ["config.apply", { malformed: "private-diagnostics-canary" }],
    ])
      await as(name, method, params);
  }
  await audit("what was refused");
  await told("nothing was changed");

  // Saved is not in force. What is private and what is a comment stay as they are.
  const patch = [{ path: "roles", value: { builder: "scripted" } }];
  await as("editor", "config.set", { document: "config", expectedRevision, patch });
  await written("once it was saved");
  await told("saved");
  await as("editor", "config.set", { document: "config", expectedRevision, patch });
  const saved = await read();
  await as("writer", "config.apply", { expectedRevision, expectedGeneration });
  await as("writer", "config.apply", { expectedRevision: saved.config.revision, expectedGeneration });
  await written("once it was applied");
  await told("applied");
  const rules = (decision) =>
    JSON.stringify({ version: 1, agents: { scripted: { rules: [{ match: { kind: "execute" }, decision }] } } });
  const permissions = { document: "permissions", expectedRevision: (await read()).permissions?.revision ?? "none" };
  await as("editor", "config.set", { ...permissions, text: rules("maybe") });
  await as("editor", "config.set", { ...permissions, text: rules("allow") });
  record("the permissions file", readFileSync(sidecar, "utf8").split("\n"));
  await as("editor", "config.set", { ...permissions, text: rules("deny") });
  await told("the permissions were saved");
  await audit("what was changed");

  // The right is the one that is there when it is asked, on a socket that was open before too.
  const { revision } = (await read()).config;
  const change = { document: "config", expectedRevision: revision, patch: [{ path: "roles", value: {} }] };
  const headers = { authorization: `Bearer ${people.editor.token}` };
  const open = await daemon.socket("the editor opens a socket", { headers });
  record("asked while it may", (await open.request("one", "config.get", {})).ok);
  editCredential(workspace, people.editor.id, (credential) => (credential.permissions = ["config.read"]));
  open.messages.length = 0;
  record("asked once it may only read", await open.request("two", "config.set", change));
  await as("editor", "config.set", change);
  await revoke(people.editor.id);
  await open.wait(({ closed }) => closed !== undefined, 60_000);
  record("the socket of a credential that is gone", open.messages.at(-1));
  await as("editor", "config.set", change);
  await as("editor", "config.get");
  await written("after refusals");
  for (const socket of Object.values(sockets)) socket.close();
  await audit("authority taken back");
  await daemon.stop();

  // One that only reads takes no change, whoever asks.
  daemon = await start({ args: ["--read-only"] });
  const { result } = await as("owner", "hello", HELLO, { quiet: true });
  daemon.record(
    "what a reader offers of the configuration",
    result.methods.filter((method) => method.startsWith("config.")),
  );
  await as("owner", "config.set", change);
  await as("owner", "config.apply", { expectedRevision: revision, expectedGeneration });
  await daemon.stop();
}
